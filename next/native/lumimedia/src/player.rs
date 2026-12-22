//! One video: an mpv instance that renders into a memory buffer.
//!
//! mpv decodes and keeps time on its own threads. When it has a new frame it calls
//! `on_update` (from one of those threads), which only raises a flag and wakes the UI;
//! the UI thread then calls `update`, which drains mpv's events and renders the frame
//! into `pixels` (RGBA, alpha 255) for upload as a texture.
//!
//! Frames are rendered at the video's own size; the GPU scales them to the player
//! area. mpv's software renderer is single-threaded, which is why yt-dlp is asked
//! for at most 720p (see `YTDL_FORMAT`).

use std::ffi::{c_void, CStr, CString};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::mpv;

/// Prefer H.264 (cheapest to decode), at most 720p; fall back to anything ≤ 720p.
const YTDL_FORMAT: &str =
    "bv*[height<=?720][vcodec^=avc1]+ba/bv*[height<=?720]+ba/b[height<=?720]/b";

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum State {
    Loading = 0,
    Ready = 1,
    Ended = 2,
    Failed = 3,
}

/// Shared with mpv's threads through a raw pointer; freed after mpv is destroyed.
struct Signal {
    frame: AtomicBool,
    events: AtomicBool,
    wake: Option<extern "C" fn()>,
}

extern "C" fn on_update(data: *mut c_void) {
    let signal = unsafe { &*(data as *const Signal) };
    signal.frame.store(true, Ordering::Release);
    if let Some(wake) = signal.wake {
        wake();
    }
}

extern "C" fn on_event(data: *mut c_void) {
    let signal = unsafe { &*(data as *const Signal) };
    signal.events.store(true, Ordering::Release);
    if let Some(wake) = signal.wake {
        wake();
    }
}

pub struct Player {
    mpv: *mut mpv::Handle,
    render: *mut mpv::RenderContext,
    signal: *mut Signal,
    state: State,
    error: String,
    /// Frame memory with room to align the start to 64 bytes (mpv's SIMD paths).
    buffer: Vec<u8>,
    offset: usize,
    width: u32,
    height: u32,
}

fn cstr(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

impl Player {
    pub fn open(url: &str, wake: Option<extern "C" fn()>) -> Result<Player, String> {
        unsafe {
            let handle = mpv::mpv_create();
            if handle.is_null() {
                return Err("mpv_create failed".into());
            }
            let options: [(&str, &str); 11] = [
                ("vo", "libmpv"),
                ("hwdec", "auto-copy"),
                ("ytdl", "yes"),
                ("ytdl-format", YTDL_FORMAT),
                ("keep-open", "yes"),
                ("terminal", "no"),
                ("osc", "no"),
                ("input-default-bindings", "no"),
                ("audio-client-name", "LumiWeb"),
                ("sw-fast", "yes"),
                ("cache", "yes"),
            ];
            for (name, value) in options {
                // Unknown options (older mpv) are not fatal.
                mpv::mpv_set_option_string(handle, cstr(name).as_ptr(), cstr(value).as_ptr());
            }
            let status = mpv::mpv_initialize(handle);
            if status < 0 {
                mpv::mpv_terminate_destroy(handle);
                return Err(format!("mpv_initialize: {}", error_text(status)));
            }

            let api = cstr("sw");
            let mut params = [
                mpv::RenderParam { kind: mpv::RENDER_PARAM_API_TYPE, data: api.as_ptr() as *mut c_void },
                mpv::RenderParam { kind: mpv::RENDER_PARAM_INVALID, data: ptr::null_mut() },
            ];
            let mut render = ptr::null_mut();
            let status = mpv::mpv_render_context_create(&mut render, handle, params.as_mut_ptr());
            if status < 0 {
                mpv::mpv_terminate_destroy(handle);
                return Err(format!("mpv software renderer: {}", error_text(status)));
            }

            let signal = Box::into_raw(Box::new(Signal {
                frame: AtomicBool::new(false),
                events: AtomicBool::new(true),
                wake,
            }));
            mpv::mpv_render_context_set_update_callback(render, Some(on_update), signal as *mut c_void);
            mpv::mpv_set_wakeup_callback(handle, Some(on_event), signal as *mut c_void);

            let player = Player {
                mpv: handle,
                render,
                signal,
                state: State::Loading,
                error: String::new(),
                buffer: Vec::new(),
                offset: 0,
                width: 0,
                height: 0,
            };
            player.command(&["loadfile", url])?;
            Ok(player)
        }
    }

    fn command(&self, args: &[&str]) -> Result<(), String> {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let mut pointers: Vec<*const std::ffi::c_char> = owned.iter().map(|a| a.as_ptr()).collect();
        pointers.push(ptr::null());
        let status = unsafe { mpv::mpv_command(self.mpv, pointers.as_mut_ptr()) };
        if status < 0 {
            return Err(format!("mpv {}: {}", args[0], error_text(status)));
        }
        Ok(())
    }

    /// Handles mpv's events and renders a new frame if there is one.
    /// Returns true when `pixels` changed.
    pub fn update(&mut self) -> bool {
        let signal = unsafe { &*self.signal };
        if signal.events.swap(false, Ordering::AcqRel) {
            self.drain_events();
        }
        if !signal.frame.swap(false, Ordering::AcqRel) {
            return false;
        }
        let flags = unsafe { mpv::mpv_render_context_update(self.render) };
        if flags & mpv::RENDER_UPDATE_FRAME == 0 {
            return false;
        }
        self.render_frame()
    }

    fn drain_events(&mut self) {
        loop {
            let event = unsafe { &*mpv::mpv_wait_event(self.mpv, 0.0) };
            match event.event_id {
                mpv::EVENT_NONE => break,
                mpv::EVENT_FILE_LOADED => {
                    self.state = State::Ready;
                }
                mpv::EVENT_END_FILE if !event.data.is_null() => {
                    let end = unsafe { &*(event.data as *const mpv::EventEndFile) };
                    if end.reason == mpv::END_FILE_REASON_ERROR {
                        self.state = State::Failed;
                        self.error = error_text(end.error);
                    } else if end.reason == mpv::END_FILE_REASON_EOF {
                        self.state = State::Ended;
                    }
                }
                mpv::EVENT_SHUTDOWN => break,
                _ => {}
            }
        }
        // With keep-open, the end of the film shows as `eof-reached`, not END_FILE.
        if self.state == State::Ready && self.flag("eof-reached") {
            self.state = State::Ended;
        } else if self.state == State::Ended && !self.flag("eof-reached") {
            self.state = State::Ready;
        }
    }

    fn render_frame(&mut self) -> bool {
        let width = self.int("dwidth").max(0) as u32;
        let height = self.int("dheight").max(0) as u32;
        if width == 0 || height == 0 {
            return false;
        }
        let stride = (width as usize * 4 + 63) & !63;
        let size = stride * height as usize;
        if self.width != width || self.height != height || self.buffer.len() < size + 64 {
            self.buffer = vec![0; size + 64];
            self.offset = self.buffer.as_ptr().align_offset(64);
            self.width = width;
            self.height = height;
        }
        let mut dims: [i32; 2] = [width as i32, height as i32];
        let format = cstr("rgb0");
        let mut stride_value: usize = stride;
        let target = unsafe { self.buffer.as_mut_ptr().add(self.offset) };
        let mut params = [
            mpv::RenderParam { kind: mpv::RENDER_PARAM_SW_SIZE, data: dims.as_mut_ptr() as *mut c_void },
            mpv::RenderParam { kind: mpv::RENDER_PARAM_SW_FORMAT, data: format.as_ptr() as *mut c_void },
            mpv::RenderParam { kind: mpv::RENDER_PARAM_SW_STRIDE, data: &mut stride_value as *mut usize as *mut c_void },
            mpv::RenderParam { kind: mpv::RENDER_PARAM_SW_POINTER, data: target as *mut c_void },
            mpv::RenderParam { kind: mpv::RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        if unsafe { mpv::mpv_render_context_render(self.render, params.as_mut_ptr()) } < 0 {
            return false;
        }
        // "rgb0" leaves the 4th byte undefined; textures expect opaque alpha.
        let frame = &mut self.buffer[self.offset..self.offset + size];
        for row in frame.chunks_exact_mut(stride) {
            for pixel in row[..width as usize * 4].chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }
        true
    }

    pub fn pixels(&self) -> (usize, u32, u32, u32) {
        if self.width == 0 {
            return (0, 0, 0, 0);
        }
        let stride = (self.width as usize * 4 + 63) & !63;
        (self.buffer.as_ptr() as usize + self.offset, self.width, self.height, stride as u32)
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn set_paused(&mut self, paused: bool) {
        if !paused && self.state == State::Ended {
            // Play after the end starts over, like web players do.
            let _ = self.command(&["seek", "0", "absolute"]);
        }
        let mut flag: i32 = paused as i32;
        unsafe {
            mpv::mpv_set_property(self.mpv, cstr("pause").as_ptr(), mpv::FORMAT_FLAG, &mut flag as *mut i32 as *mut c_void);
        }
    }

    pub fn paused(&self) -> bool {
        self.flag("pause")
    }

    pub fn seek(&mut self, seconds: f64) {
        let _ = self.command(&["seek", &format!("{seconds:.3}"), "absolute"]);
    }

    pub fn position(&self) -> f64 {
        self.double("time-pos")
    }

    pub fn duration(&self) -> f64 {
        self.double("duration")
    }

    /// 0..100.
    pub fn set_volume(&mut self, volume: f64) {
        let mut value = volume.clamp(0.0, 100.0);
        unsafe {
            mpv::mpv_set_property(self.mpv, cstr("volume").as_ptr(), mpv::FORMAT_DOUBLE, &mut value as *mut f64 as *mut c_void);
        }
    }

    pub fn volume(&self) -> f64 {
        self.double("volume")
    }

    /// Fraction 0..1 of the film already downloaded ahead of the playhead, for the
    /// buffer bar; 0 when unknown.
    pub fn buffered(&self) -> f64 {
        let duration = self.duration();
        if duration <= 0.0 {
            return 0.0;
        }
        ((self.position() + self.double("demuxer-cache-duration")) / duration).clamp(0.0, 1.0)
    }

    fn double(&self, name: &str) -> f64 {
        let mut value: f64 = 0.0;
        let status = unsafe {
            mpv::mpv_get_property(self.mpv, cstr(name).as_ptr(), mpv::FORMAT_DOUBLE, &mut value as *mut f64 as *mut c_void)
        };
        if status < 0 { 0.0 } else { value }
    }

    fn int(&self, name: &str) -> i64 {
        let mut value: i64 = 0;
        let status = unsafe {
            mpv::mpv_get_property(self.mpv, cstr(name).as_ptr(), mpv::FORMAT_INT64, &mut value as *mut i64 as *mut c_void)
        };
        if status < 0 { 0 } else { value }
    }

    fn flag(&self, name: &str) -> bool {
        let mut value: i32 = 0;
        let status = unsafe {
            mpv::mpv_get_property(self.mpv, cstr(name).as_ptr(), mpv::FORMAT_FLAG, &mut value as *mut i32 as *mut c_void)
        };
        status >= 0 && value != 0
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            // The render context must go before the core; then no callback can run.
            mpv::mpv_render_context_free(self.render);
            mpv::mpv_terminate_destroy(self.mpv);
            drop(Box::from_raw(self.signal));
        }
    }
}

fn error_text(code: i32) -> String {
    unsafe {
        let text = mpv::mpv_error_string(code);
        if text.is_null() {
            return format!("error {code}");
        }
        CStr::from_ptr(text).to_string_lossy().into_owned()
    }
}
