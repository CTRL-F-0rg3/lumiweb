//! lumigfx: a thin wgpu + winit wrapper with a flat C ABI, made for xore.
//!
//! Design rules (they follow from what xore 0.1 can do):
//! * only `i32`, `u32`, `u64`, `usize`, `f32`, `f64` cross the boundary (xore does not
//!   sign-extend 8/16-bit integers),
//! * strings go in as `(pointer, length)`: strings built at run time in xore are not
//!   NUL-terminated,
//! * strings come out as NUL-terminated pointers that stay valid **until the next call
//!   that returns a string**; xore copies them right away (`f"{...}"`),
//! * objects are `u32` handles, 0 means "none" or "error" (see `lg_last_error`),
//! * nothing calls back into xore: events are queued and pulled (`lg_event_next`).
//!
//! Everything runs on the main thread except `lg_wake`, which any thread may call.
//! The full list of functions is mirrored in `next/ui/lib/lumigfx/lib.xrh`.

mod event;
mod font;
mod gpu;
mod images;
mod palette;
mod slab;
mod window;

use std::cell::RefCell;
use std::ffi::{c_char, CString};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use winit::event_loop::{EventLoop, EventLoopProxy};
use winit::platform::pump_events::EventLoopExtPumpEvents;
use winit::window::{CursorIcon, ResizeDirection};

use event::Event;
use window::{App, Wake, WindowRequest};

/// Version of the C ABI; bump the major part on any incompatible change.
pub const ABI_VERSION: u32 = 1;

struct Shim {
    event_loop: EventLoop<Wake>,
    app: App,
    fonts: font::Fonts,
    images: images::Images,
    start: Instant,
    /// The event returned by the last `lg_event_next`.
    current: Event,
    /// Backing store for strings handed to xore.
    out_text: CString,
    last_error: CString,
}

thread_local! {
    static SHIM: RefCell<Option<Shim>> = const { RefCell::new(None) };
}

/// Shared with other threads for `lg_wake`.
static PROXY: OnceLock<Mutex<EventLoopProxy<Wake>>> = OnceLock::new();

fn with<R: Default>(f: impl FnOnce(&mut Shim) -> R) -> R {
    SHIM.with(|cell| match cell.borrow_mut().as_mut() {
        Some(shim) => f(shim),
        None => R::default(),
    })
}

impl Shim {
    fn fail(&mut self, message: impl Into<String>) {
        let message = message.into();
        eprintln!("lumigfx: {message}");
        self.last_error = to_cstring(message);
    }

    fn give_text(&mut self, text: &str) -> *const c_char {
        self.out_text = to_cstring(text.to_string());
        self.out_text.as_ptr()
    }

    fn ok_or_fail(&mut self, result: Result<u32, String>) -> u32 {
        result.unwrap_or_else(|e| {
            self.fail(e);
            0
        })
    }
}

fn to_cstring(text: String) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

/// # Safety
/// `ptr` must point to `len` readable bytes (or `len` must be 0).
unsafe fn text_arg<'a>(ptr: *const u8, len: usize) -> &'a str {
    if ptr.is_null() || len == 0 {
        return "";
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).unwrap_or("")
}

/// # Safety
/// `ptr` must point to `len` readable bytes (or `len` must be 0).
unsafe fn bytes_arg<'a>(ptr: usize, len: usize) -> &'a [u8] {
    if ptr == 0 || len == 0 {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(ptr as *const u8, len) }
}

// ---------------------------------------------------------------------------------
// Lifecycle, time, errors
// ---------------------------------------------------------------------------------

/// Starts the library. Returns `ABI_VERSION`, or 0 on failure.
#[no_mangle]
pub extern "C" fn lg_init() -> u32 {
    SHIM.with(|cell| {
        if cell.borrow().is_some() {
            return ABI_VERSION;
        }
        let event_loop = match EventLoop::<Wake>::with_user_event().build() {
            Ok(el) => el,
            Err(e) => {
                eprintln!("lumigfx: cannot start the event loop: {e}");
                return 0;
            }
        };
        let _ = PROXY.set(Mutex::new(event_loop.create_proxy()));
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        *cell.borrow_mut() = Some(Shim {
            event_loop,
            app: App::new(instance),
            fonts: Default::default(),
            images: Default::default(),
            start: Instant::now(),
            current: Event::default(),
            out_text: CString::default(),
            last_error: CString::default(),
        });
        ABI_VERSION
    })
}

/// Seconds since `lg_init`.
#[no_mangle]
pub extern "C" fn lg_time() -> f64 {
    with(|s| s.start.elapsed().as_secs_f64())
}

/// Description of the last error (empty if none).
#[no_mangle]
pub extern "C" fn lg_last_error() -> *const c_char {
    SHIM.with(|cell| match cell.borrow().as_ref() {
        Some(shim) => shim.last_error.as_ptr(),
        None => c"lumigfx is not initialised".as_ptr(),
    })
}

/// Thread-safe: wakes `lg_pump` up and queues a WAKE event.
#[no_mangle]
pub extern "C" fn lg_wake() {
    if let Some(proxy) = PROXY.get() {
        if let Ok(proxy) = proxy.lock() {
            let _ = proxy.send_event(Wake);
        }
    }
}

/// Address of `lg_wake`, for libraries that need a "wake the UI" callback (the web
/// engine). xore only passes the number along; it never calls it.
#[no_mangle]
pub extern "C" fn lg_wake_callback() -> usize {
    lg_wake as extern "C" fn() as usize
}

// ---------------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------------

/// Runs the platform event loop once. Waits up to `timeout_ms` for something to
/// happen (0 = don't wait, negative = wait until there is an event).
#[no_mangle]
pub extern "C" fn lg_pump(timeout_ms: i32) {
    with(|s| {
        let timeout = (timeout_ms >= 0).then(|| Duration::from_millis(timeout_ms as u64));
        let _ = s.event_loop.pump_app_events(timeout, &mut s.app);
    })
}

/// Takes the next queued event and returns its kind (0 = queue empty).
#[no_mangle]
pub extern "C" fn lg_event_next() -> i32 {
    with(|s| match s.app.events.pop_front() {
        Some(event) => {
            s.current = event;
            s.current.kind
        }
        None => {
            s.current = Event::default();
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn lg_event_window() -> u32 { with(|s| s.current.window) }
#[no_mangle]
pub extern "C" fn lg_event_x() -> f32 { with(|s| s.current.x) }
#[no_mangle]
pub extern "C" fn lg_event_y() -> f32 { with(|s| s.current.y) }
#[no_mangle]
pub extern "C" fn lg_event_dx() -> f32 { with(|s| s.current.dx) }
#[no_mangle]
pub extern "C" fn lg_event_dy() -> f32 { with(|s| s.current.dy) }
#[no_mangle]
pub extern "C" fn lg_event_button() -> i32 { with(|s| s.current.button) }
#[no_mangle]
pub extern "C" fn lg_event_key() -> i32 { with(|s| s.current.key) }
#[no_mangle]
pub extern "C" fn lg_event_codepoint() -> u32 { with(|s| s.current.codepoint) }
#[no_mangle]
pub extern "C" fn lg_event_mods() -> u32 { with(|s| s.current.mods) }
#[no_mangle]
pub extern "C" fn lg_event_repeat() -> u32 { with(|s| s.current.repeat as u32) }
#[no_mangle]
pub extern "C" fn lg_event_width() -> u32 { with(|s| s.current.width) }
#[no_mangle]
pub extern "C" fn lg_event_height() -> u32 { with(|s| s.current.height) }
#[no_mangle]
pub extern "C" fn lg_event_scale() -> f32 { with(|s| s.current.scale) }

#[no_mangle]
pub extern "C" fn lg_event_text() -> *const c_char {
    SHIM.with(|cell| match cell.borrow_mut().as_mut() {
        Some(s) => {
            let text = s.current.text.clone();
            s.give_text(&text)
        }
        None => c"".as_ptr(),
    })
}

// ---------------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------------

/// Opens a window (`flags`: 1 = undecorated, 2 = transparent, 4 = maximised, 8 = no focus).
/// Returns its handle, or 0. The first window also brings up the GPU device, so
/// texture/pipeline functions only work after it.
///
/// # Safety
/// `title` must point to `title_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_window_open(title: *const u8, title_len: usize, width: u32, height: u32, flags: u32) -> u32 {
    let title = unsafe { text_arg(title, title_len) }.to_string();
    with(|s| {
        s.app.requests.push_back(WindowRequest { title, width, height, flags });
        // Windows can only be created inside a winit callback, so let it run.
        for _ in 0..100 {
            let _ = s.event_loop.pump_app_events(Some(Duration::ZERO), &mut s.app);
            if let Some(result) = s.app.opened.pop_front() {
                return s.ok_or_fail(result);
            }
        }
        s.fail("the window system did not create the window");
        0
    })
}

#[no_mangle]
pub extern "C" fn lg_window_close(window: u32) {
    with(|s| {
        s.app.windows.remove(window);
    })
}

fn with_window<R: Default>(window: u32, f: impl FnOnce(&window::WindowSlot) -> R) -> R {
    with(|s| s.app.windows.get(window).map(f).unwrap_or_default())
}

#[no_mangle]
pub extern "C" fn lg_window_width(window: u32) -> u32 { with_window(window, |w| w.window.inner_size().width) }
#[no_mangle]
pub extern "C" fn lg_window_height(window: u32) -> u32 { with_window(window, |w| w.window.inner_size().height) }
#[no_mangle]
pub extern "C" fn lg_window_scale(window: u32) -> f32 { with_window(window, |w| w.scale()) }
/// The system's own scale factor, without the zoom of `lg_window_set_zoom` (for
/// content that has a zoom of its own, like web pages).
#[no_mangle]
pub extern "C" fn lg_window_device_scale(window: u32) -> f32 { with_window(window, |w| w.window.scale_factor() as f32) }
/// Zooms everything drawn in the window and every logical coordinate (events,
/// sizes) by `zoom` (clamped to 0.5–3); 1 = the system's scale only.
#[no_mangle]
pub extern "C" fn lg_window_set_zoom(window: u32, zoom: f32) {
    with(|s| {
        if let Some(slot) = s.app.windows.get_mut(window) {
            slot.zoom = if zoom.is_finite() { zoom.clamp(0.5, 3.0) } else { 1.0 };
            slot.window.request_redraw();
        }
    })
}
/// Refresh rate of the monitor the window is on, in Hz (60 when unknown).
#[no_mangle]
pub extern "C" fn lg_window_refresh_hz(window: u32) -> f32 {
    with_window(window, |w| {
        w.window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .map_or(60.0, |mhz| (mhz as f32 / 1000.0).clamp(24.0, 500.0))
    })
}
#[no_mangle]
pub extern "C" fn lg_window_is_maximized(window: u32) -> u32 { with_window(window, |w| w.window.is_maximized() as u32) }

#[no_mangle]
pub extern "C" fn lg_window_request_redraw(window: u32) { with_window(window, |w| w.window.request_redraw()) }

/// Starts moving the window with the mouse (call on MOUSE_DOWN in a custom title bar).
#[no_mangle]
pub extern "C" fn lg_window_drag(window: u32) {
    with_window(window, |w| {
        let _ = w.window.drag_window();
    })
}

/// Starts resizing from an edge: 0 N, 1 NE, 2 E, 3 SE, 4 S, 5 SW, 6 W, 7 NW.
#[no_mangle]
pub extern "C" fn lg_window_drag_resize(window: u32, edge: i32) {
    let direction = match edge {
        0 => ResizeDirection::North,
        1 => ResizeDirection::NorthEast,
        2 => ResizeDirection::East,
        3 => ResizeDirection::SouthEast,
        4 => ResizeDirection::South,
        5 => ResizeDirection::SouthWest,
        6 => ResizeDirection::West,
        _ => ResizeDirection::NorthWest,
    };
    with_window(window, |w| {
        let _ = w.window.drag_resize_window(direction);
    })
}

#[no_mangle]
pub extern "C" fn lg_window_minimize(window: u32) { with_window(window, |w| w.window.set_minimized(true)) }

#[no_mangle]
pub extern "C" fn lg_window_toggle_maximize(window: u32) {
    with_window(window, |w| w.window.set_maximized(!w.window.is_maximized()))
}

/// 0 default, 1 pointer (hand), 2 text, 3 grab, 4 grabbing, 5 wait, 6 progress,
/// 7 not-allowed, 8 ew-resize, 9 ns-resize, 10 nesw-resize, 11 nwse-resize, 12 move.
#[no_mangle]
pub extern "C" fn lg_window_set_cursor(window: u32, cursor: i32) {
    let icon = match cursor {
        1 => CursorIcon::Pointer,
        2 => CursorIcon::Text,
        3 => CursorIcon::Grab,
        4 => CursorIcon::Grabbing,
        5 => CursorIcon::Wait,
        6 => CursorIcon::Progress,
        7 => CursorIcon::NotAllowed,
        8 => CursorIcon::EwResize,
        9 => CursorIcon::NsResize,
        10 => CursorIcon::NeswResize,
        11 => CursorIcon::NwseResize,
        12 => CursorIcon::Move,
        _ => CursorIcon::Default,
    };
    with_window(window, |w| w.window.set_cursor(icon))
}

/// # Safety
/// `title` must point to `title_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_window_set_title(window: u32, title: *const u8, title_len: usize) {
    let title = unsafe { text_arg(title, title_len) };
    with_window(window, |w| w.window.set_title(title))
}

/// Saves the next frame drawn in `window` as a PNG file (for tests and bug reports).
///
/// # Safety
/// `path` must point to `path_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_window_capture(window: u32, path: *const u8, path_len: usize) {
    let path = unsafe { text_arg(path, path_len) }.to_string();
    with(|s| {
        if let Some(slot) = s.app.windows.get_mut(window) {
            slot.target.capture = Some(path);
            slot.window.request_redraw();
        }
    })
}

// ---------------------------------------------------------------------------------
// GPU: textures, pipelines, frames
// ---------------------------------------------------------------------------------

/// Format 1 = RGBA8 (premultiplied), 2 = R8. Returns a handle or 0.
#[no_mangle]
pub extern "C" fn lg_texture_create(width: u32, height: u32, format: u32) -> u32 {
    with(|s| {
        let result = match s.app.gpu.as_mut() {
            Some(gpu) => gpu.create_texture(width, height, format),
            None => Err("open a window before creating textures".into()),
        };
        s.ok_or_fail(result)
    })
}

/// Uploads `height` rows of `bytes_per_row` bytes from memory at `data`.
/// Returns 1 on success.
///
/// # Safety
/// `data` must point to `bytes_per_row * height` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_texture_write(
    texture: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    data: usize,
    bytes_per_row: u32,
) -> u32 {
    let bytes = unsafe { bytes_arg(data, bytes_per_row as usize * height as usize) };
    with(|s| {
        let result = match s.app.gpu.as_ref() {
            Some(gpu) => gpu.write_texture(texture, x, y, width, height, bytes, bytes_per_row),
            None => Err("no GPU yet".into()),
        };
        match result {
            Ok(()) => 1,
            Err(e) => {
                s.fail(e);
                0
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn lg_texture_destroy(texture: u32) {
    with(|s| {
        if let Some(gpu) = s.app.gpu.as_mut() {
            gpu.textures.remove(texture);
        }
    })
}

/// Compiles a WGSL shader into a pipeline. `layout` describes one vertex, e.g.
/// `"f32x2 f32x2 f32x4"`. Returns a handle or 0 (see `lg_last_error`).
///
/// # Safety
/// Both pointers must point to the given number of bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_pipeline_create(wgsl: *const u8, wgsl_len: usize, layout: *const u8, layout_len: usize) -> u32 {
    let wgsl = unsafe { text_arg(wgsl, wgsl_len) };
    let layout = unsafe { text_arg(layout, layout_len) };
    with(|s| {
        let result = match s.app.gpu.as_mut() {
            Some(gpu) => gpu.create_pipeline(wgsl, layout),
            None => Err("open a window before creating pipelines".into()),
        };
        s.ok_or_fail(result)
    })
}

/// Starts a frame for `window`, cleared to the given (straight-alpha) colour.
/// Returns 1 if drawing may proceed, 0 if this frame should be skipped.
#[no_mangle]
pub extern "C" fn lg_frame_begin(window: u32, r: f32, g: f32, b: f32, a: f32) -> u32 {
    with(|s| {
        let time = s.start.elapsed().as_secs_f32();
        let (Some(gpu), Some(slot)) = (s.app.gpu.as_ref(), s.app.windows.get_mut(window)) else { return 0 };
        let scale = slot.scale();
        let clear = wgpu::Color { r: (r * a) as f64, g: (g * a) as f64, b: (b * a) as f64, a: a as f64 };
        gpu.begin_frame(&mut slot.target, clear, time, scale) as u32
    })
}

/// Sets the clip rectangle (physical pixels) for the following draws.
#[no_mangle]
pub extern "C" fn lg_frame_scissor(window: u32, x: u32, y: u32, width: u32, height: u32) {
    with(|s| {
        if let Some(frame) = s.app.windows.get_mut(window).and_then(|w| w.target.frame.as_mut()) {
            frame.scissor = Some([x, y, width, height]);
        }
    })
}

#[no_mangle]
pub extern "C" fn lg_frame_scissor_reset(window: u32) {
    with(|s| {
        if let Some(frame) = s.app.windows.get_mut(window).and_then(|w| w.target.frame.as_mut()) {
            frame.scissor = None;
        }
    })
}

/// Queues `vertex_count` vertices (a triangle list) stored at `vertices`
/// (`byte_len` bytes, laid out as the pipeline's vertex layout). The data is copied.
///
/// # Safety
/// `vertices` must point to `byte_len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_frame_draw(
    window: u32,
    pipeline: u32,
    texture: u32,
    vertices: usize,
    byte_len: usize,
    vertex_count: u32,
) {
    let bytes = unsafe { bytes_arg(vertices, byte_len) };
    with(|s| {
        let Some(frame) = s.app.windows.get_mut(window).and_then(|w| w.target.frame.as_mut()) else { return };
        if bytes.is_empty() || vertex_count == 0 {
            return;
        }
        let byte_offset = frame.vertices.len() as u64;
        frame.vertices.extend_from_slice(bytes);
        // Vertex buffer offsets must stay 4-byte aligned.
        while frame.vertices.len() % 4 != 0 {
            frame.vertices.push(0);
        }
        frame.draws.push(gpu::DrawCommand {
            pipeline,
            texture,
            byte_offset,
            byte_len: bytes.len() as u64,
            vertex_count,
            scissor: frame.scissor,
        });
    })
}

/// Submits the frame and shows it.
#[no_mangle]
pub extern "C" fn lg_frame_end(window: u32) {
    with(|s| {
        let (Some(gpu), Some(slot)) = (s.app.gpu.as_ref(), s.app.windows.get_mut(window)) else { return };
        gpu.end_frame(&mut slot.target, &slot.window);
    })
}

// ---------------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------------

/// Path of the system font best matching a family name (fontconfig), "" if none.
/// `weight` uses CSS numbers (400 regular, 700 bold).
///
/// # Safety
/// `family` must point to `family_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_font_find(family: *const u8, family_len: usize, weight: u32, italic: u32) -> *const c_char {
    let family = unsafe { text_arg(family, family_len) };
    let path = font::find(family, weight, italic != 0).unwrap_or_default();
    SHIM.with(|cell| match cell.borrow_mut().as_mut() {
        Some(s) => s.give_text(&path),
        None => c"".as_ptr(),
    })
}

/// # Safety
/// `path` must point to `path_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_font_load(path: *const u8, path_len: usize) -> u32 {
    let path = unsafe { text_arg(path, path_len) }.to_string();
    with(|s| {
        let result = s.fonts.load(&path);
        s.ok_or_fail(result)
    })
}

#[no_mangle]
pub extern "C" fn lg_font_ascent(font: u32, size: f32) -> f32 { with(|s| s.fonts.ascent(font, size)) }
#[no_mangle]
pub extern "C" fn lg_font_descent(font: u32, size: f32) -> f32 { with(|s| s.fonts.descent(font, size)) }
#[no_mangle]
pub extern "C" fn lg_font_line_gap(font: u32, size: f32) -> f32 { with(|s| s.fonts.line_gap(font, size)) }
#[no_mangle]
pub extern "C" fn lg_font_has_glyph(font: u32, codepoint: u32) -> u32 {
    with(|s| s.fonts.has_glyph(font, codepoint) as u32)
}
#[no_mangle]
pub extern "C" fn lg_font_advance(font: u32, codepoint: u32, size: f32) -> f32 {
    with(|s| s.fonts.advance(font, codepoint, size))
}
#[no_mangle]
pub extern "C" fn lg_font_kern(font: u32, a: u32, b: u32, size: f32) -> f32 { with(|s| s.fonts.kern(font, a, b, size)) }

/// Rasterises one glyph; read the result with `lg_glyph_*`. Returns 1 on success.
#[no_mangle]
pub extern "C" fn lg_glyph_raster(font: u32, codepoint: u32, size: f32) -> u32 {
    with(|s| s.fonts.raster(font, codepoint, size) as u32)
}

#[no_mangle]
pub extern "C" fn lg_glyph_width() -> u32 { with(|s| s.fonts.glyph.width) }
#[no_mangle]
pub extern "C" fn lg_glyph_height() -> u32 { with(|s| s.fonts.glyph.height) }
#[no_mangle]
pub extern "C" fn lg_glyph_left() -> f32 { with(|s| s.fonts.glyph.left) }
#[no_mangle]
pub extern "C" fn lg_glyph_top() -> f32 { with(|s| s.fonts.glyph.top) }
#[no_mangle]
pub extern "C" fn lg_glyph_advance() -> f32 { with(|s| s.fonts.glyph.advance) }
/// Address of `width * height` coverage bytes; valid until the next `lg_glyph_raster`.
#[no_mangle]
pub extern "C" fn lg_glyph_pixels() -> usize { with(|s| s.fonts.glyph.coverage.as_ptr() as usize) }

// ---------------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------------

/// # Safety
/// `path` must point to `path_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_image_load(path: *const u8, path_len: usize) -> u32 {
    let path = unsafe { text_arg(path, path_len) }.to_string();
    with(|s| {
        let result = s.images.load(&path);
        s.ok_or_fail(result)
    })
}

/// Decodes PNG/ICO/JPEG/WebP/GIF/BMP bytes from memory.
///
/// # Safety
/// `data` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn lg_image_decode(data: usize, len: usize) -> u32 {
    let bytes = unsafe { bytes_arg(data, len) };
    with(|s| {
        let result = s.images.decode(bytes);
        s.ok_or_fail(result)
    })
}

#[no_mangle]
pub extern "C" fn lg_image_width(image: u32) -> u32 { with(|s| s.images.images.get(image).map_or(0, |i| i.width)) }
#[no_mangle]
pub extern "C" fn lg_image_height(image: u32) -> u32 { with(|s| s.images.images.get(image).map_or(0, |i| i.height)) }
/// Address of premultiplied RGBA8 pixels (`width * 4` bytes per row).
#[no_mangle]
pub extern "C" fn lg_image_pixels(image: u32) -> usize {
    with(|s| s.images.images.get(image).map_or(0, |i| i.pixels.as_ptr() as usize))
}
#[no_mangle]
pub extern "C" fn lg_image_free(image: u32) {
    with(|s| {
        s.images.images.remove(image);
    })
}
