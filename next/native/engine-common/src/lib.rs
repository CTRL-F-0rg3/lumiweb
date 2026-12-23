//! Shared part of every LumiWeb engine backend.
//!
//! A backend implements [`Engine`] and calls [`export_engine!`] once; the macro emits
//! all `lw_*` functions of `next/native/engine-api/lumi_engine.h`. Backends therefore
//! only deal with Rust types, and the C ABI is defined in exactly one place.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{c_char, CString};
use std::rc::Rc;

pub const ABI_VERSION: u32 = 4;

/// Colour schemes (`LW_COLOR_SCHEME_*`).
pub mod color_scheme {
    pub const SITE: u32 = 0;
    pub const DARK: u32 = 1;
    pub const FORCE_DARK: u32 = 2;
}

/// Event kinds (`LW_EVENT_*`).
pub mod kind {
    pub const FRAME_READY: i32 = 1;
    pub const URL_CHANGED: i32 = 2;
    pub const TITLE_CHANGED: i32 = 3;
    pub const LOAD_STARTED: i32 = 4;
    pub const LOAD_PROGRESS: i32 = 5;
    pub const LOAD_FINISHED: i32 = 6;
    pub const FAVICON_CHANGED: i32 = 7;
    pub const HISTORY_CHANGED: i32 = 8;
    pub const CURSOR_CHANGED: i32 = 9;
    pub const VIEW_OPENED: i32 = 10;
    pub const CLOSE_REQUESTED: i32 = 11;
    pub const CRASHED: i32 = 12;
    pub const STATUS_TEXT: i32 = 13;
    pub const SCRIPT_RESULT: i32 = 14;
    pub const PERMISSION_REQUEST: i32 = 15;
    pub const DOWNLOAD_REQUESTED: i32 = 16;
    pub const BLOCKED_COUNT: i32 = 17;
    pub const LOGIN_SUBMITTED: i32 = 18;
    /// An extension asks to show tab `view` (tabs.update active).
    pub const VIEW_ACTIVATE: i32 = 19;
    /// Extensions' toolbar buttons changed (badge, icon, title, popup): ask again.
    pub const EXTENSIONS_CHANGED: i32 = 20;
    /// An extension's notification: `text` = "title\tmessage".
    pub const NOTIFY: i32 = 21;
}

/// Per-site setting values (`LW_SITE_*`).
pub mod site {
    pub const DEFAULT: i32 = 0;
    pub const ALLOW: i32 = 1;
    pub const BLOCK: i32 = 2;
    pub const ASK: i32 = 3;
}

/// Key codes and modifier bits shared with lumigfx.
pub mod keys {
    pub const ENTER: i32 = 1;
    pub const ESCAPE: i32 = 2;
    pub const BACKSPACE: i32 = 3;
    pub const TAB: i32 = 4;
    pub const SPACE: i32 = 5;
    pub const LEFT: i32 = 6;
    pub const RIGHT: i32 = 7;
    pub const UP: i32 = 8;
    pub const DOWN: i32 = 9;
    pub const DELETE: i32 = 10;
    pub const HOME: i32 = 11;
    pub const END: i32 = 12;
    pub const PAGE_UP: i32 = 13;
    pub const PAGE_DOWN: i32 = 14;
    pub const F1: i32 = 101;

    pub const MOD_SHIFT: u32 = 1;
    pub const MOD_CTRL: u32 = 2;
    pub const MOD_ALT: u32 = 4;
    pub const MOD_SUPER: u32 = 8;
}

#[derive(Debug, Clone, Default)]
pub struct Event {
    pub kind: i32,
    pub view: u32,
    pub text: String,
    pub value: f32,
}

/// Where a backend reports what happened. Cheap to clone; single-threaded.
#[derive(Clone, Default)]
pub struct Events(Rc<RefCell<VecDeque<Event>>>);

impl Events {
    pub fn push(&self, kind: i32, view: u32) {
        self.push_full(kind, view, String::new(), 0.0);
    }
    pub fn push_text(&self, kind: i32, view: u32, text: impl Into<String>) {
        self.push_full(kind, view, text.into(), 0.0);
    }
    pub fn push_value(&self, kind: i32, view: u32, value: f32) {
        self.push_full(kind, view, String::new(), value);
    }
    pub fn push_full(&self, kind: i32, view: u32, text: String, value: f32) {
        let mut queue = self.0.borrow_mut();
        // Many FRAME_READY in a row are one: the UI paints once anyway.
        if kind == kind::FRAME_READY && queue.iter().any(|e| e.kind == kind && e.view == view) {
            return;
        }
        // A counter only needs its latest value.
        if kind == kind::BLOCKED_COUNT {
            if let Some(queued) = queue.iter_mut().find(|e| e.kind == kind && e.view == view) {
                queued.value = value;
                return;
            }
        }
        queue.push_back(Event { kind, view, text, value });
    }
    pub fn pop(&self) -> Option<Event> {
        self.0.borrow_mut().pop_front()
    }
}

/// The UI's "please call lw_engine_spin" function. May be called from any thread.
#[derive(Clone, Copy)]
pub struct Waker(Option<extern "C" fn()>);

impl Waker {
    /// # Safety
    /// `address` must be 0 or the address of an `extern "C" fn()` that lives for the
    /// whole program.
    pub unsafe fn from_address(address: usize) -> Self {
        if address == 0 {
            Self(None)
        } else {
            Self(Some(unsafe { std::mem::transmute::<usize, extern "C" fn()>(address) }))
        }
    }
    pub fn wake(&self) {
        if let Some(f) = self.0 {
            f();
        }
    }
}

/// A frame (or favicon) in memory: premultiplied RGBA8.
#[derive(Clone, Copy, Default)]
pub struct Pixels {
    pub address: usize,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

/// What a web engine backend has to provide. Coordinates are physical pixels.
pub trait Engine: Sized + 'static {
    const NAME: &'static str;

    fn init(waker: Waker, events: Events, profile_dir: &str) -> Result<Self, String>;
    fn spin(&mut self);
    fn shutdown(&mut self) {}
    /// One of `color_scheme::*`; applies to all views, current and future.
    fn set_color_scheme(&mut self, _scheme: u32) {}
    /// Fonts for pages' generic families ("" = the system's choice) and the default
    /// text size in CSS px (0 = 16); for pages loaded afterwards.
    fn set_page_fonts(&mut self, _sans: &str, _serif: &str, _mono: &str, _size: u32) {}

    /// Loads the extensions folder again (after installing, removing, switching).
    fn reload_extensions(&mut self) {}
    /// Toolbar buttons of extensions for tab `view`: one line each,
    /// "uuid\tname\ttitle\ticon file\tbadge\tbadge colour 0xRRGGBBAA\tpopup URL".
    fn extension_buttons(&self, _view: u32) -> String { String::new() }
    /// A button without a popup was clicked on tab `view` (action.onClicked).
    fn extension_click(&mut self, _uuid: &str, _view: u32) {}
    /// The moz-extension:// URL of an extension's options page ("" = none).
    fn extension_options_url(&self, _id: &str) -> String { String::new() }
    /// Keyboard commands of extensions (manifest `commands`), one line each:
    /// "uuid\tcommand name\tsuggested shortcut\tdescription".
    fn extension_commands(&self) -> String { String::new() }
    /// The user pressed a command's shortcut on tab `view` (commands.onCommand).
    fn extension_command(&mut self, _uuid: &str, _name: &str, _view: u32) {}

    fn create_view(&mut self, width: u32, height: u32, scale: f32) -> Result<u32, String>;
    fn destroy_view(&mut self, view: u32);

    fn load(&mut self, view: u32, url: &str);
    fn reload(&mut self, view: u32);
    fn stop(&mut self, view: u32);
    fn go_back(&mut self, view: u32);
    fn go_forward(&mut self, view: u32);

    fn resize(&mut self, view: u32, width: u32, height: u32, scale: f32);
    fn set_visible(&mut self, view: u32, visible: bool);
    fn set_focused(&mut self, view: u32, focused: bool);
    fn set_zoom(&mut self, view: u32, zoom: f32);
    fn run_script(&mut self, view: u32, script: &str);
    /// Evaluates `script` and later pushes `kind::SCRIPT_RESULT` with the returned id
    /// as its value. 0 = not supported.
    fn eval(&mut self, _view: u32, _script: &str) -> u32 { 0 }

    fn mouse_move(&mut self, view: u32, x: f32, y: f32);
    fn mouse_button(&mut self, view: u32, button: i32, pressed: bool, x: f32, y: f32);
    fn mouse_leave(&mut self, view: u32);
    fn wheel(&mut self, view: u32, dx: f32, dy: f32, x: f32, y: f32);
    fn key(&mut self, view: u32, key: i32, codepoint: u32, mods: u32, pressed: bool);
    fn text(&mut self, view: u32, text: &str);

    fn paint(&mut self, view: u32) -> bool;
    fn pixels(&self, view: u32) -> Pixels;
    fn favicon(&self, view: u32) -> Pixels;

    fn url(&self, view: u32) -> String;
    fn title(&self, view: u32) -> String;
    fn can_go_back(&self, view: u32) -> bool;
    fn can_go_forward(&self, view: u32) -> bool;

    /// One of `site::*` for `key` on `domain` ("" = all sites); see lumi_engine.h.
    fn set_site_setting(&mut self, _domain: &str, _key: &str, _value: i32) {}
    /// Answer to a `kind::PERMISSION_REQUEST`.
    fn permission_reply(&mut self, _view: u32, _request: u32, _allow: bool) {}
    fn blocked_count(&self, _view: u32) -> u32 { 0 }

    // Site data (ABI 2): see lumi_engine.h, "site data".
    fn site_data(&self) -> String { String::new() }
    fn clear_site_data(&mut self, _site: &str, _types: u32) {}
    fn cookies(&self, _site: &str) -> String { String::new() }
    fn limit_cookies(&mut self, _site: &str, _max_seconds: i64) -> u32 { 0 }

    // --- ABI 3: password manager ---
    /// Fills a saved login into the view's page (only if it is still on the origin the
    /// page had when this was called). Returns the eval id (its result arrives as a
    /// SCRIPT_RESULT event: "ok", "origin" or "none"), 0 if nothing was run.
    fn fill_login(&mut self, _view: u32, _user: &str, _password: &str) -> u32 { 0 }
}

/// State kept by the generated exports.
pub struct Runtime<E> {
    pub engine: Option<E>,
    pub events: Events,
    pub current: Event,
    pub out_text: CString,
    pub last_error: CString,
}

impl<E> Default for Runtime<E> {
    fn default() -> Self {
        Self {
            engine: None,
            events: Events::default(),
            current: Event::default(),
            out_text: CString::default(),
            last_error: CString::default(),
        }
    }
}

impl<E> Runtime<E> {
    pub fn give_text(&mut self, text: String) -> *const c_char {
        self.out_text = CString::new(text.replace('\0', "")).unwrap_or_default();
        self.out_text.as_ptr()
    }
    pub fn fail(&mut self, message: String) {
        eprintln!("lumi engine: {message}");
        self.last_error = CString::new(message.replace('\0', "")).unwrap_or_default();
    }
}

/// # Safety
/// `ptr` must point to `len` readable bytes (or `len` must be 0).
pub unsafe fn text_arg<'a>(ptr: *const u8, len: usize) -> &'a str {
    if ptr.is_null() || len == 0 {
        return "";
    }
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, len) }).unwrap_or("")
}

/// Emits every `lw_*` function for an [`Engine`] implementation.
#[macro_export]
macro_rules! export_engine {
    ($engine:ty) => {
        mod lw_exports {
            use super::*;
            use std::cell::RefCell;
            use std::ffi::c_char;
            use $crate::{text_arg, Engine, Runtime, Waker};

            thread_local! {
                static RUNTIME: RefCell<Runtime<$engine>> = RefCell::new(Runtime::default());
            }

            fn with<R: Default>(f: impl FnOnce(&mut $engine) -> R) -> R {
                RUNTIME.with(|rt| match rt.borrow_mut().engine.as_mut() {
                    Some(engine) => f(engine),
                    None => R::default(),
                })
            }

            fn give(f: impl FnOnce(&$engine) -> String) -> *const c_char {
                RUNTIME.with(|rt| {
                    let mut rt = rt.borrow_mut();
                    let text = rt.engine.as_ref().map(f).unwrap_or_default();
                    rt.give_text(text)
                })
            }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_init(wake: usize, dir: *const u8, dir_len: usize) -> u32 {
                let dir = unsafe { text_arg(dir, dir_len) }.to_string();
                let waker = unsafe { Waker::from_address(wake) };
                RUNTIME.with(|rt| {
                    let mut rt = rt.borrow_mut();
                    if rt.engine.is_some() {
                        return $crate::ABI_VERSION;
                    }
                    match <$engine>::init(waker, rt.events.clone(), &dir) {
                        Ok(engine) => {
                            rt.engine = Some(engine);
                            $crate::ABI_VERSION
                        }
                        Err(e) => {
                            rt.fail(e);
                            0
                        }
                    }
                })
            }

            #[no_mangle]
            pub extern "C" fn lw_engine_spin() { with(|e| e.spin()) }

            #[no_mangle]
            pub extern "C" fn lw_engine_shutdown() {
                RUNTIME.with(|rt| {
                    if let Some(mut engine) = rt.borrow_mut().engine.take() {
                        engine.shutdown();
                    }
                })
            }

            #[no_mangle]
            pub extern "C" fn lw_engine_set_color_scheme(scheme: u32) { with(|e| e.set_color_scheme(scheme)) }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_set_page_fonts(
                sans: *const u8, sans_len: usize,
                serif: *const u8, serif_len: usize,
                mono: *const u8, mono_len: usize,
                size: u32,
            ) {
                let sans = $crate::text_arg(sans, sans_len).to_string();
                let serif = $crate::text_arg(serif, serif_len).to_string();
                let mono = $crate::text_arg(mono, mono_len).to_string();
                with(|e| e.set_page_fonts(&sans, &serif, &mono, size))
            }

            #[no_mangle]
            pub extern "C" fn lw_engine_name() -> *const c_char {
                RUNTIME.with(|rt| rt.borrow_mut().give_text(<$engine as Engine>::NAME.to_string()))
            }

            #[no_mangle]
            pub extern "C" fn lw_engine_last_error() -> *const c_char {
                RUNTIME.with(|rt| rt.borrow().last_error.as_ptr())
            }

            #[no_mangle]
            pub extern "C" fn lw_view_create(width: u32, height: u32, scale: f32) -> u32 {
                RUNTIME.with(|rt| {
                    let mut rt = rt.borrow_mut();
                    let result = match rt.engine.as_mut() {
                        Some(engine) => engine.create_view(width.max(1), height.max(1), scale),
                        None => Err("engine not initialised".to_string()),
                    };
                    result.unwrap_or_else(|e| {
                        rt.fail(e);
                        0
                    })
                })
            }

            #[no_mangle]
            pub extern "C" fn lw_view_destroy(view: u32) { with(|e| e.destroy_view(view)) }

            #[no_mangle]
            pub unsafe extern "C" fn lw_view_load(view: u32, url: *const u8, len: usize) {
                let url = unsafe { text_arg(url, len) }.to_string();
                with(|e| e.load(view, &url))
            }

            #[no_mangle]
            pub extern "C" fn lw_view_reload(view: u32) { with(|e| e.reload(view)) }
            #[no_mangle]
            pub extern "C" fn lw_view_stop(view: u32) { with(|e| e.stop(view)) }
            #[no_mangle]
            pub extern "C" fn lw_view_go_back(view: u32) { with(|e| e.go_back(view)) }
            #[no_mangle]
            pub extern "C" fn lw_view_go_forward(view: u32) { with(|e| e.go_forward(view)) }

            #[no_mangle]
            pub extern "C" fn lw_view_resize(view: u32, width: u32, height: u32, scale: f32) {
                with(|e| e.resize(view, width.max(1), height.max(1), scale))
            }
            #[no_mangle]
            pub extern "C" fn lw_view_set_visible(view: u32, visible: u32) { with(|e| e.set_visible(view, visible != 0)) }
            #[no_mangle]
            pub extern "C" fn lw_view_set_focused(view: u32, focused: u32) { with(|e| e.set_focused(view, focused != 0)) }
            #[no_mangle]
            pub extern "C" fn lw_view_set_zoom(view: u32, zoom: f32) { with(|e| e.set_zoom(view, zoom)) }

            #[no_mangle]
            pub unsafe extern "C" fn lw_view_run_script(view: u32, script: *const u8, len: usize) {
                let script = unsafe { text_arg(script, len) }.to_string();
                with(|e| e.run_script(view, &script))
            }

            #[no_mangle]
            pub unsafe extern "C" fn lw_view_eval(view: u32, script: *const u8, len: usize) -> u32 {
                let script = unsafe { text_arg(script, len) }.to_string();
                with(|e| e.eval(view, &script))
            }

            #[no_mangle]
            pub extern "C" fn lw_view_mouse_move(view: u32, x: f32, y: f32) { with(|e| e.mouse_move(view, x, y)) }
            #[no_mangle]
            pub extern "C" fn lw_view_mouse_button(view: u32, button: i32, pressed: u32, x: f32, y: f32) {
                with(|e| e.mouse_button(view, button, pressed != 0, x, y))
            }
            #[no_mangle]
            pub extern "C" fn lw_view_mouse_leave(view: u32) { with(|e| e.mouse_leave(view)) }
            #[no_mangle]
            pub extern "C" fn lw_view_wheel(view: u32, dx: f32, dy: f32, x: f32, y: f32) {
                with(|e| e.wheel(view, dx, dy, x, y))
            }
            #[no_mangle]
            pub extern "C" fn lw_view_key(view: u32, key: i32, codepoint: u32, mods: u32, pressed: u32) {
                with(|e| e.key(view, key, codepoint, mods, pressed != 0))
            }
            #[no_mangle]
            pub unsafe extern "C" fn lw_view_text(view: u32, text: *const u8, len: usize) {
                let text = unsafe { text_arg(text, len) }.to_string();
                with(|e| e.text(view, &text))
            }

            #[no_mangle]
            pub extern "C" fn lw_view_paint(view: u32) -> u32 { with(|e| e.paint(view) as u32) }
            #[no_mangle]
            pub extern "C" fn lw_view_pixels(view: u32) -> usize { with(|e| e.pixels(view).address) }
            #[no_mangle]
            pub extern "C" fn lw_view_pixels_width(view: u32) -> u32 { with(|e| e.pixels(view).width) }
            #[no_mangle]
            pub extern "C" fn lw_view_pixels_height(view: u32) -> u32 { with(|e| e.pixels(view).height) }
            #[no_mangle]
            pub extern "C" fn lw_view_pixels_stride(view: u32) -> u32 { with(|e| e.pixels(view).stride) }
            #[no_mangle]
            pub extern "C" fn lw_view_favicon_pixels(view: u32) -> usize { with(|e| e.favicon(view).address) }
            #[no_mangle]
            pub extern "C" fn lw_view_favicon_width(view: u32) -> u32 { with(|e| e.favicon(view).width) }
            #[no_mangle]
            pub extern "C" fn lw_view_favicon_height(view: u32) -> u32 { with(|e| e.favicon(view).height) }

            #[no_mangle]
            pub extern "C" fn lw_view_url(view: u32) -> *const c_char { give(|e| e.url(view)) }
            #[no_mangle]
            pub extern "C" fn lw_view_title(view: u32) -> *const c_char { give(|e| e.title(view)) }
            #[no_mangle]
            pub extern "C" fn lw_view_can_go_back(view: u32) -> u32 { with(|e| e.can_go_back(view) as u32) }
            #[no_mangle]
            pub extern "C" fn lw_view_can_go_forward(view: u32) -> u32 { with(|e| e.can_go_forward(view) as u32) }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_set_site_setting(
                domain: *const u8, domain_len: usize, key: *const u8, key_len: usize, value: i32,
            ) {
                let domain = unsafe { text_arg(domain, domain_len) }.to_string();
                let key = unsafe { text_arg(key, key_len) }.to_string();
                with(|e| e.set_site_setting(&domain, &key, value))
            }
            #[no_mangle]
            pub extern "C" fn lw_view_permission_reply(view: u32, request: u32, allow: u32) {
                with(|e| e.permission_reply(view, request, allow != 0))
            }
            #[no_mangle]
            pub extern "C" fn lw_view_blocked_count(view: u32) -> u32 { with(|e| e.blocked_count(view)) }

            #[no_mangle]
            pub extern "C" fn lw_engine_site_data() -> *const c_char { give(|e| e.site_data()) }

            #[no_mangle]
            pub extern "C" fn lw_engine_reload_extensions() { with(|e| e.reload_extensions()) }

            #[no_mangle]
            pub extern "C" fn lw_engine_extension_buttons(view: u32) -> *const c_char { give(|e| e.extension_buttons(view)) }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_extension_click(uuid: *const u8, len: usize, view: u32) {
                let uuid = $crate::text_arg(uuid, len).to_string();
                with(|e| e.extension_click(&uuid, view))
            }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_extension_options_url(id: *const u8, len: usize) -> *const c_char {
                let id = $crate::text_arg(id, len).to_string();
                give(|e| e.extension_options_url(&id))
            }

            #[no_mangle]
            pub extern "C" fn lw_engine_extension_commands() -> *const c_char {
                give(|e| e.extension_commands())
            }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_extension_command(
                uuid: *const u8, uuid_len: usize, name: *const u8, name_len: usize, view: u32,
            ) {
                let uuid = $crate::text_arg(uuid, uuid_len).to_string();
                let name = $crate::text_arg(name, name_len).to_string();
                with(|e| e.extension_command(&uuid, &name, view))
            }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_clear_site_data(site: *const u8, len: usize, types: u32) {
                let site = $crate::text_arg(site, len).to_string();
                with(|e| e.clear_site_data(&site, types))
            }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_cookies(site: *const u8, len: usize) -> *const c_char {
                let site = $crate::text_arg(site, len).to_string();
                give(|e| e.cookies(&site))
            }

            #[no_mangle]
            pub unsafe extern "C" fn lw_engine_limit_cookies(site: *const u8, len: usize, max_seconds: i64) -> u32 {
                let site = $crate::text_arg(site, len).to_string();
                with(|e| e.limit_cookies(&site, max_seconds))
            }

            #[no_mangle]
            pub unsafe extern "C" fn lw_view_fill_login(view: u32, user: *const u8, user_len: usize, password: *const u8, password_len: usize) -> u32 {
                let user = $crate::text_arg(user, user_len).to_string();
                let password = $crate::text_arg(password, password_len).to_string();
                with(|e| e.fill_login(view, &user, &password))
            }

            #[no_mangle]
            pub extern "C" fn lw_event_next() -> i32 {
                RUNTIME.with(|rt| {
                    let mut rt = rt.borrow_mut();
                    let event = rt.events.pop().unwrap_or_default();
                    let kind = event.kind;
                    rt.current = event;
                    kind
                })
            }
            #[no_mangle]
            pub extern "C" fn lw_event_view() -> u32 { RUNTIME.with(|rt| rt.borrow().current.view) }
            #[no_mangle]
            pub extern "C" fn lw_event_value() -> f32 { RUNTIME.with(|rt| rt.borrow().current.value) }
            #[no_mangle]
            pub extern "C" fn lw_event_text() -> *const c_char {
                RUNTIME.with(|rt| {
                    let mut rt = rt.borrow_mut();
                    let text = rt.current.text.clone();
                    rt.give_text(text)
                })
            }
        }
    };
}
