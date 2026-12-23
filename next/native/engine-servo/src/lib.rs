//! LumiWeb engine backend built on Servo.
//!
//! Each view (tab) is a Servo `WebView` with its own offscreen rendering context.
//! After Servo paints, the frame is read back into memory and the UI uploads it to a
//! GPU texture (see `paint`). That copy is the simple, robust first version; sharing
//! the GPU surface directly (dmabuf) is the planned optimisation.
//!
//! Servo talks to us through a `WebViewDelegate`; the delegate only translates its
//! callbacks into `lw_*` events, so all the UI logic stays in xore.

mod blocker;
mod compat;
mod delegate;
mod downloads;
mod extension_api;
mod extensions;
mod features;
mod input;
mod scheme;
mod logins;
mod readback;
mod sitedata;

use std::path::PathBuf;
use std::rc::Rc;

use dpi::PhysicalSize;
use euclid::Scale;
use lumi_engine_common::{export_engine, Engine, Events, Pixels, Waker};
use servo::{
    EventLoopWaker, InputEvent, JSValue, Opts, RenderingContext, Servo, ServoBuilder,
    SoftwareRenderingContext, WebView, WebViewBuilder,
};

use delegate::Delegate;
use scheme::ColorScheme;

/// Servo's "wake the main loop" hook, forwarded to the UI (lumigfx's lg_wake).
#[derive(Clone)]
struct ServoWaker(Waker);

impl EventLoopWaker for ServoWaker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        self.0.wake();
    }
}

pub(crate) struct View {
    /// Created lazily by the first `load`, already pointed at its URL. Building a
    /// WebView on about:blank and loading right after races in Servo: the initial
    /// about:blank navigation can win and the requested page never shows.
    webview: Option<WebView>,
    context: Rc<SoftwareRenderingContext>,
    scale: f32,
    /// The last rendered frame, read back from the GPU when asked for (readback.rs).
    frame: readback::Frame,
}

pub struct ServoEngine {
    servo: Servo,
    delegate: Rc<Delegate>,
    scheme: ColorScheme,
    views: Vec<Option<View>>,
    /// Last id handed out by `eval`.
    next_eval: u32,
    /// Content scripts, background pages and button state of extensions.
    extensions: extension_api::State,
}

impl ServoEngine {
    fn view(&self, id: u32) -> Option<&View> {
        self.views.get((id as usize).checked_sub(1)?)?.as_ref()
    }

    fn view_mut(&mut self, id: u32) -> Option<&mut View> {
        self.views.get_mut((id as usize).checked_sub(1)?)?.as_mut()
    }

    fn webview(&self, id: u32) -> Option<WebView> {
        self.view(id)?.webview.clone()
    }

    /// Builds the view's WebView on its first navigation.
    fn build_webview(&mut self, id: u32, url: url::Url) {
        let Some(view) = self.view(id) else { return };
        let page = url.clone();
        let webview = WebViewBuilder::new(&self.servo, view.context.clone() as Rc<dyn RenderingContext>)
            .url(url)
            .hidpi_scale_factor(Scale::new(view.scale))
            .delegate(self.delegate.clone())
            .user_content_manager(self.scheme.content_manager())
            .build();
        self.scheme.apply(&webview);
        self.delegate.register(webview.id(), id);
        extensions::note_page(&self.delegate.extension_pages, webview.id(), &page);
        if let Some(view) = self.view_mut(id) {
            view.webview = Some(webview);
        }
        self.tab_created(id);
    }

    fn send(&self, id: u32, event: InputEvent) {
        if let Some(webview) = self.webview(id) {
            webview.notify_input_event(event);
        }
    }

    fn insert(&mut self, webview: Option<WebView>, context: Rc<SoftwareRenderingContext>, scale: f32) -> u32 {
        self.views.push(Some(View { webview: webview.clone(), context, scale, frame: readback::Frame::default() }));
        let id = self.views.len() as u32;
        if let Some(webview) = webview {
            self.delegate.register(webview.id(), id);
        }
        id
    }
}

impl Engine for ServoEngine {
    const NAME: &'static str = "servo";

    fn init(waker: Waker, events: Events, profile_dir: &str) -> Result<Self, String> {
        // Servo's networking uses rustls; it needs a process-wide crypto provider.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

        let mut opts = Opts::default();
        if !profile_dir.is_empty() {
            let dir = PathBuf::from(profile_dir);
            std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create profile {profile_dir}: {e}"))?;
            opts.config_dir = Some(dir);
        }
        let extensions = extensions::load(profile_dir, Box::new(move || waker.wake()));
        let ids = extensions::ViewIds::default();
        let pages = extensions::ExtensionPages::default();
        let blocker = blocker::Blocker::start(profile_dir, waker);
        let servo = ServoBuilder::default()
            .opts(opts)
            .protocol_registry(extensions::protocols(extensions.clone(), ids.clone(), pages.clone(), &blocker))
            .preferences(features::preferences())
            .event_loop_waker(Box::new(ServoWaker(waker)))
            .build();
        servo.setup_logging();

        let scheme = ColorScheme::new(&servo);
        compat::install(&scheme.content_manager());
        blocker::Blocker::install_script(&scheme.content_manager());
        // Development aid: LUMIWEB_USER_SCRIPT=file.js runs that script in every page
        // (with LUMIWEB_CONSOLE=1 its console output shows on stderr).
        if let Some(path) = std::env::var_os("LUMIWEB_USER_SCRIPT") {
            match std::fs::read_to_string(&path) {
                Ok(source) => scheme
                    .content_manager()
                    .add_script(Rc::new(servo::UserScript::new(source, Some(PathBuf::from(&path))))),
                Err(e) => eprintln!("lumiweb: LUMIWEB_USER_SCRIPT {}: {e}", PathBuf::from(&path).display()),
            }
        }
        let delegate = Rc::new(Delegate::new(events, ids, pages, extensions, blocker));
        delegate.logins.install(&scheme.content_manager());
        let mut engine =
            Self { servo, delegate, scheme, views: Vec::new(), next_eval: 0, extensions: extension_api::State::default() };
        engine.start_extensions();
        Ok(engine)
    }

    fn spin(&mut self) {
        self.servo.spin_event_loop();
        // Windows opened by pages during the spin become views of their own.
        for (webview, context) in self.delegate.take_opened() {
            let url = webview.url().map(|u| u.to_string()).unwrap_or_default();
            self.scheme.apply(&webview);
            let (_, _, scale) = self.delegate.default_size();
            let id = self.insert(Some(webview), context, scale);
            self.delegate.events.push_text(lumi_engine_common::kind::VIEW_OPENED, id, url);
            self.tab_created(id);
        }
        // Extensions' calls that need the tabs (extension_api.rs).
        let hub = &self.delegate.host.hub;
        hub.sweep();
        for call in hub.take_calls() {
            self.answer(call);
        }
    }

    fn set_color_scheme(&mut self, scheme: u32) {
        let views: Vec<WebView> = self.views.iter().flatten().filter_map(|v| v.webview.clone()).collect();
        self.scheme.set(scheme, views.into_iter());
    }

    fn set_page_fonts(&mut self, sans: &str, serif: &str, mono: &str, size: u32) {
        // Servo reads these when it resolves a generic family or the initial font size,
        // so pages loaded from now on use them.
        let mut preferences = servo::prefs::get().clone();
        preferences.fonts_sans_serif = sans.to_string();
        preferences.fonts_default = sans.to_string();
        preferences.fonts_serif = serif.to_string();
        preferences.fonts_monospace = mono.to_string();
        preferences.fonts_default_size = if size == 0 { 16 } else { size.clamp(8, 48) as u64 };
        servo::prefs::set(preferences);
    }

    fn create_view(&mut self, width: u32, height: u32, scale: f32) -> Result<u32, String> {
        let context = Rc::new(
            new_context(width, height)
                .map_err(|e| format!("cannot create a rendering context: {e}"))?,
        );
        self.delegate.set_default_size(width, height, scale);
        Ok(self.insert(None, context, scale))
    }

    fn destroy_view(&mut self, id: u32) {
        if let Some(slot) = self.views.get_mut((id as usize).wrapping_sub(1)) {
            if let Some(view) = slot.take() {
                if let Some(webview) = view.webview {
                    self.delegate.unregister(webview.id());
                }
                // Dropping the last handle closes the WebView in Servo.
                self.tab_destroyed(id);
            }
        }
    }

    fn load(&mut self, id: u32, url: &str) {
        self.note_load(id, url);
        match url::Url::parse(url) {
            Ok(url) => match self.webview(id) {
                Some(webview) => webview.load(url),
                None => self.build_webview(id, url),
            },
            Err(e) => self.delegate.events.push_text(lumi_engine_common::kind::CRASHED, id, format!("bad URL {url}: {e}")),
        }
    }

    fn reload(&mut self, id: u32) {
        if let Some(webview) = self.webview(id) {
            webview.reload();
        }
    }

    fn stop(&mut self, _id: u32) {
        // TODO(servo): the WebView API has no "stop loading" yet.
    }

    fn go_back(&mut self, id: u32) {
        if let Some(webview) = self.webview(id) {
            if webview.can_go_back() {
                webview.go_back(1);
            }
        }
    }

    fn go_forward(&mut self, id: u32) {
        if let Some(webview) = self.webview(id) {
            if webview.can_go_forward() {
                webview.go_forward(1);
            }
        }
    }

    fn resize(&mut self, id: u32, width: u32, height: u32, scale: f32) {
        let Some(view) = self.view_mut(id) else { return };
        view.scale = scale;
        if view.webview.is_none() {
            view.context.resize(PhysicalSize::new(width, height));
        }
        if let Some(webview) = self.webview(id) {
            webview.set_hidpi_scale_factor(Scale::new(scale));
            webview.resize(PhysicalSize::new(width, height));
        }
    }

    fn set_visible(&mut self, id: u32, visible: bool) {
        if let Some(webview) = self.webview(id) {
            if visible {
                self.tab_shown(id);
                webview.show();
            } else {
                webview.hide();
            }
        }
    }

    fn set_focused(&mut self, id: u32, focused: bool) {
        if let Some(webview) = self.webview(id) {
            webview.set_focused(focused);
        }
    }

    fn set_zoom(&mut self, id: u32, zoom: f32) {
        if let Some(webview) = self.webview(id) {
            webview.set_page_zoom(zoom);
        }
    }

    fn run_script(&mut self, id: u32, script: &str) {
        if let Some(webview) = self.webview(id) {
            webview.evaluate_javascript(script, |_| {});
        }
    }

    fn eval(&mut self, id: u32, script: &str) -> u32 {
        let Some(webview) = self.webview(id) else { return 0 };
        self.next_eval = self.next_eval.wrapping_add(1).max(1);
        let request = self.next_eval;
        let events = self.delegate.events.clone();
        webview.evaluate_javascript(script, move |result| {
            let text = match result {
                Ok(JSValue::String(s)) => s,
                Ok(JSValue::Number(n)) => n.to_string(),
                Ok(JSValue::Boolean(b)) => b.to_string(),
                _ => String::new(),
            };
            // Ids stay far below 2^24, so the f32 value carries them exactly.
            events.push_full(lumi_engine_common::kind::SCRIPT_RESULT, id, text, request as f32);
        });
        request
    }

    fn mouse_move(&mut self, id: u32, x: f32, y: f32) {
        self.send(id, input::mouse_move(x, y));
    }

    fn mouse_button(&mut self, id: u32, button: i32, pressed: bool, x: f32, y: f32) {
        if let Some(event) = input::mouse_button(button, pressed, x, y) {
            self.send(id, event);
        }
    }

    fn mouse_leave(&mut self, id: u32) {
        self.send(id, input::mouse_leave());
    }

    fn wheel(&mut self, id: u32, dx: f32, dy: f32, x: f32, y: f32) {
        self.send(id, input::wheel(dx, dy, x, y));
    }

    fn key(&mut self, id: u32, key: i32, codepoint: u32, mods: u32, pressed: bool) {
        if let Some(event) = input::key(key, codepoint, mods, pressed) {
            self.send(id, event);
        }
    }

    fn text(&mut self, id: u32, text: &str) {
        for event in input::text(text) {
            self.send(id, event);
        }
    }

    fn paint(&mut self, id: u32) -> bool {
        let Some(view) = self.view_mut(id) else { return false };
        let Some(webview) = &view.webview else { return false };
        webview.paint();
        readback::flush(&view.context);
        view.frame.painted();
        true
    }

    fn pixels(&self, id: u32) -> Pixels {
        match self.view(id) {
            Some(v) => v.frame.pixels(&v.context),
            None => Pixels::default(),
        }
    }

    fn favicon(&self, id: u32) -> Pixels {
        self.delegate.favicon(id)
    }

    fn url(&self, id: u32) -> String {
        self.webview(id).and_then(|w| w.url()).map(|u| u.to_string()).unwrap_or_default()
    }

    fn title(&self, id: u32) -> String {
        self.webview(id).and_then(|w| w.page_title()).unwrap_or_default()
    }

    fn can_go_back(&self, id: u32) -> bool {
        self.webview(id).is_some_and(|w| w.can_go_back())
    }

    fn can_go_forward(&self, id: u32) -> bool {
        self.webview(id).is_some_and(|w| w.can_go_forward())
    }

    /// Kept in lumi-sitepolicy, where the delegate and the patched servo-script read it.
    fn set_site_setting(&mut self, domain: &str, key: &str, value: i32) {
        lumi_sitepolicy::set(domain, key, value);
    }

    fn permission_reply(&mut self, _id: u32, request: u32, allow: bool) {
        self.delegate.permission_reply(request, allow);
    }

    fn blocked_count(&self, id: u32) -> u32 {
        self.delegate.blocked_count(id)
    }

    fn site_data(&self) -> String {
        sitedata::list(&self.servo)
    }

    fn clear_site_data(&mut self, site: &str, types: u32) {
        sitedata::clear(&self.servo, site, types);
    }

    fn cookies(&self, site: &str) -> String {
        sitedata::cookies(&self.servo, site)
    }

    fn limit_cookies(&mut self, site: &str, max_seconds: i64) -> u32 {
        sitedata::limit(&self.servo, site, max_seconds)
    }

    fn reload_extensions(&mut self) {
        self.reload_extensions_now();
    }

    fn extension_buttons(&self, view: u32) -> String {
        self.buttons(view)
    }

    fn extension_click(&mut self, uuid: &str, view: u32) {
        self.button_clicked(uuid, view);
    }

    fn extension_options_url(&self, id: &str) -> String {
        self.options_url(id)
    }

    fn extension_commands(&self) -> String {
        self.commands()
    }

    fn extension_command(&mut self, uuid: &str, name: &str, view: u32) {
        self.command(uuid, name, view);
    }

    fn fill_login(&mut self, view: u32, user: &str, password: &str) -> u32 {
        let Some(page) = self.webview(view).and_then(|w| w.url()) else { return 0 };
        match logins::fill_script(&page, user, password) {
            Some(script) => self.eval(view, &script),
            None => 0,
        }
    }
}

/// The off-screen surface a view renders into. Despite its name, Servo's
/// SoftwareRenderingContext renders on the GPU where the system's GL has one (surfman
/// picks the hardware driver on Linux; LUMIWEB_PERF prints which), and is read back
/// with `read_to_image`.
pub(crate) fn new_context(width: u32, height: u32) -> Result<SoftwareRenderingContext, String> {
    let context = SoftwareRenderingContext::new(PhysicalSize::new(width, height)).map_err(|e| format!("{e:?}"))?;
    if std::env::var_os("LUMIWEB_PERF").is_some() {
        use glow::HasContext;
        let gl = context.glow_gl_api();
        // SAFETY: a plain query on the context just created (current on this thread).
        let renderer = unsafe { gl.get_parameter_string(glow::RENDERER) };
        eprintln!("perf: strony renderuje {renderer}");
    }
    Ok(context)
}

export_engine!(ServoEngine);
