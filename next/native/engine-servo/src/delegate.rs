//! Servo → LumiWeb: turns `WebViewDelegate` callbacks into `lw_*` events.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use serde_json::{json, Value};

use euclid::Scale;
use http::header::{HeaderMap, HeaderValue, LOCATION};
use http::StatusCode;
use lumi_engine_common::{kind, Events, Pixels};
use lumi_webext::{Decision, Host};
use lumi_sitepolicy::key;
use servo::{
    CreateNewWebViewRequest, Cursor, LoadStatus, NavigationRequest, PermissionFeature, PermissionRequest, PixelFormat,
    RenderingContext, SoftwareRenderingContext, WebResourceLoad, WebResourceResponse, WebView, WebViewDelegate,
    WebViewId,
};

use crate::blocker::{self, Blocker};
use crate::downloads;
use crate::extension_api::{self, Tabs};
use crate::extensions::{self, ExtensionPages, ViewIds};
use crate::logins::Logins;
use url::Url;

/// Favicon converted to premultiplied RGBA8.
struct Favicon {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
}

pub struct Delegate {
    pub events: Events,
    /// Servo's WebView ids → our view handles (shared with the moz-extension handler).
    ids: ViewIds,
    /// Which WebViews show extensions' own pages (see extensions::ExtensionPages).
    pub extension_pages: ExtensionPages,
    favicons: RefCell<HashMap<u32, Favicon>>,
    /// WebViews created by pages (window.open), waiting to be registered by the engine.
    opened: RefCell<Vec<(WebView, Rc<SoftwareRenderingContext>)>>,
    /// Size and scale for views created by pages: the size of the last view we made.
    default_size: Cell<(u32, u32, f32)>,
    print_console: bool,
    /// Installed Firefox extensions (their network rules are applied here, and
    /// they hear of tab changes).
    pub host: Arc<Host>,
    /// What extensions see of the views.
    pub tabs: Tabs,
    /// Views whose current page an extension let through entirely
    /// (declarativeNetRequest `allowAllRequests`).
    allow_all: RefCell<HashSet<WebViewId>>,
    /// The built-in ad and tracker blocker.
    blocker: Blocker,
    /// Requests blocked on each view's current page.
    blocked: RefCell<HashMap<u32, u32>>,
    /// Permission requests waiting for the user, by request id.
    pending_permissions: RefCell<HashMap<u32, PermissionRequest>>,
    next_permission: Cell<u32>,
    /// The password manager's login reports (see logins.rs).
    pub logins: Logins,
}

impl Delegate {
    pub fn new(events: Events, ids: ViewIds, extension_pages: ExtensionPages, host: Arc<Host>, blocker: Blocker) -> Self {
        Self {
            events,
            ids,
            extension_pages,
            favicons: RefCell::default(),
            opened: RefCell::default(),
            default_size: Cell::new((800, 600, 1.0)),
            print_console: std::env::var_os("LUMIWEB_CONSOLE").is_some(),
            host,
            tabs: Tabs::default(),
            allow_all: RefCell::default(),
            blocker,
            blocked: RefCell::default(),
            pending_permissions: RefCell::default(),
            next_permission: Cell::new(0),
            logins: Logins::new(),
        }
    }

    pub fn blocked_count(&self, id: u32) -> u32 {
        self.blocked.borrow().get(&id).copied().unwrap_or(0)
    }

    /// The user's answer to a PERMISSION_REQUEST.
    pub fn permission_reply(&self, request: u32, allow: bool) {
        if let Some(pending) = self.pending_permissions.borrow_mut().remove(&request) {
            if allow { pending.allow() } else { pending.deny() }
        }
    }

    fn count_blocked(&self, id: u32) {
        let count = {
            let mut blocked = self.blocked.borrow_mut();
            let count = blocked.entry(id).or_insert(0);
            *count += 1;
            *count
        };
        self.events.push_value(kind::BLOCKED_COUNT, id, count as f32);
    }

    pub fn register(&self, webview: WebViewId, id: u32) {
        self.ids.lock().unwrap().insert(webview, id);
    }

    pub fn unregister(&self, webview: WebViewId) {
        let removed = self.ids.lock().unwrap().remove(&webview);
        if let Some(id) = removed {
            self.favicons.borrow_mut().remove(&id);
            self.blocked.borrow_mut().remove(&id);
        }
    }

    pub fn set_default_size(&self, width: u32, height: u32, scale: f32) {
        self.default_size.set((width, height, scale));
    }

    pub fn default_size(&self) -> (u32, u32, f32) {
        self.default_size.get()
    }

    pub fn take_opened(&self) -> Vec<(WebView, Rc<SoftwareRenderingContext>)> {
        std::mem::take(&mut *self.opened.borrow_mut())
    }

    pub fn favicon(&self, id: u32) -> Pixels {
        match self.favicons.borrow().get(&id) {
            // The Vec is only replaced on the next favicon change, so the address stays
            // valid as long as the C contract promises.
            Some(icon) => Pixels {
                address: icon.pixels.as_ptr() as usize,
                width: icon.width,
                height: icon.height,
                stride: icon.width * 4,
            },
            None => Pixels::default(),
        }
    }

    fn id(&self, webview: &WebView) -> u32 {
        self.ids.lock().unwrap().get(&webview.id()).copied().unwrap_or(0)
    }

    /// tabs.onUpdated for extensions, when the view is a tab.
    fn tab_updated(&self, webview: &WebView, change: Value) {
        let id = self.id(webview);
        if self.tabs.is_tab(id) {
            let tab = extension_api::tab_json(id, webview, &self.tabs);
            self.host.hub.event(None, "tabs.onUpdated", json!([id, change, tab]));
        }
    }
}

/// Workaround for Servo 0.9: an SVG favicon is rasterized asynchronously, and when the
/// rasterization finishes Servo only repaints layout nodes; the favicon is never sent
/// to the embedder. Re-setting the icon link's href makes Servo look the image up
/// again, and this time it finds the finished raster in its cache. Heavy SVGs (blur
/// filters) can take seconds to rasterize, hence the later passes; each pass is a cache
/// lookup, cheap and harmless once the icon is set. Remove once Servo fixes
/// `Window::handle_image_rasterization_complete_notification`.
const RETRY_SVG_FAVICON: &str = r#"(() => {
  const retry = () => {
    for (const link of document.querySelectorAll('link[rel~="icon" i][href]')) {
      link.setAttribute('href', link.getAttribute('href'));
    }
  };
  for (const ms of [0, 500, 1500, 3000, 6000]) setTimeout(retry, ms);
})();"#;

impl WebViewDelegate for Delegate {
    /// Every request of every page: extensions' declarativeNetRequest rules, then
    /// the built-in blocker, may block or redirect it. Returning without touching
    /// `load` lets it through.
    fn load_web_resource(&self, webview: WebView, load: WebResourceLoad) {
        let request = load.request();
        let top_level = extensions::is_top_level(request);
        let id = self.id(&webview);
        if top_level {
            self.blocked.borrow_mut().remove(&id);
            self.events.push_value(kind::BLOCKED_COUNT, id, 0.0);
        }
        if !top_level && self.allow_all.borrow().contains(&webview.id()) {
            return;
        }
        // The page's host: for a new page, the one being loaded.
        let page_host = if top_level {
            request.url.host_str().map(String::from)
        } else {
            webview.url().and_then(|u| u.host_str().map(String::from))
        };
        let mut decision = extensions::decide(&self.host, request, page_host.as_deref());
        if decision == Decision::Continue && blocker::enabled_for(page_host.as_deref()) {
            decision = extensions::decide_with(request, page_host.as_deref(), |r| self.blocker.decide(r));
        }
        if top_level {
            let mut allow_all = self.allow_all.borrow_mut();
            if decision == Decision::AllowAll { allow_all.insert(webview.id()) } else { allow_all.remove(&webview.id()) };
        }
        match decision {
            Decision::Continue | Decision::AllowAll => {}
            // Cancelling makes it a network error, as a blocked request is in Firefox.
            Decision::Block => {
                self.count_blocked(id);
                let url = request.url.clone().into_url();
                load.intercept(WebResourceResponse::new(url)).cancel();
            }
            Decision::Redirect(target) => {
                let url = request.url.clone().into_url();
                let mut headers = HeaderMap::new();
                if let Ok(location) = HeaderValue::from_str(target.as_str()) {
                    headers.insert(LOCATION, location);
                }
                let response = WebResourceResponse::new(url).status_code(StatusCode::FOUND).headers(headers);
                load.intercept(response).finish();
            }
        }
    }

    /// Links to files (archives, installers…) are downloads: the UI saves them
    /// instead of the tab showing an error page.
    fn request_navigation(&self, webview: WebView, navigation: NavigationRequest) {
        if downloads::is_download(&navigation.url) {
            self.events.push_text(kind::DOWNLOAD_REQUESTED, self.id(&webview), navigation.url.to_string());
            navigation.deny();
        } else {
            navigation.allow();
        }
    }

    /// Camera, microphone, location, notifications: the site's setting decides;
    /// without one the UI asks the user (PERMISSION_REQUEST, answered by
    /// `permission_reply`). Features LumiWeb has no setting for are denied.
    fn request_permission(&self, webview: WebView, request: PermissionRequest) {
        let key = match request.feature() {
            PermissionFeature::Camera => key::CAMERA,
            PermissionFeature::Microphone => key::MICROPHONE,
            PermissionFeature::Geolocation => key::GEOLOCATION,
            PermissionFeature::Notifications => key::NOTIFICATIONS,
            _ => return request.deny(),
        };
        let host = webview.url().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
        match lumi_sitepolicy::get(&host, key) {
            lumi_sitepolicy::ALLOW => request.allow(),
            lumi_sitepolicy::BLOCK => request.deny(),
            _ => {
                let id = self.next_permission.get().wrapping_add(1).max(1);
                self.next_permission.set(id);
                self.pending_permissions.borrow_mut().insert(id, request);
                let domain = lumi_sitepolicy::normalize(&host);
                self.events.push_full(kind::PERMISSION_REQUEST, self.id(&webview), format!("{key}\t{domain}"), id as f32);
            }
        }
    }

    fn notify_new_frame_ready(&self, webview: WebView) {
        self.events.push(kind::FRAME_READY, self.id(&webview));
    }

    fn notify_url_changed(&self, webview: WebView, url: Url) {
        extensions::note_page(&self.extension_pages, webview.id(), &url);
        self.tab_updated(&webview, json!({ "url": url.as_str() }));
        self.events.push_text(kind::URL_CHANGED, self.id(&webview), url.to_string());
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
        self.tab_updated(&webview, json!({ "title": title.as_deref().unwrap_or("") }));
        self.events.push_text(kind::TITLE_CHANGED, self.id(&webview), title.unwrap_or_default());
    }

    fn notify_status_text_changed(&self, webview: WebView, status: Option<String>) {
        self.events.push_text(kind::STATUS_TEXT, self.id(&webview), status.unwrap_or_default());
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        let id = self.id(&webview);
        // Servo reports stages, not bytes; map them to rough progress values.
        match status {
            LoadStatus::Started => {
                self.tabs.set_loading(id, true);
                self.tab_updated(&webview, json!({ "status": "loading" }));
                self.events.push(kind::LOAD_STARTED, id);
                self.events.push_value(kind::LOAD_PROGRESS, id, 0.15);
            }
            LoadStatus::HeadParsed => self.events.push_value(kind::LOAD_PROGRESS, id, 0.6),
            LoadStatus::Complete | LoadStatus::Stopped => {
                self.tabs.set_loading(id, false);
                self.tab_updated(&webview, json!({ "status": "complete" }));
                if webview.favicon().is_none() {
                    webview.evaluate_javascript(RETRY_SVG_FAVICON, |_| {});
                }
                self.events.push_value(kind::LOAD_PROGRESS, id, 1.0);
                self.events.push(kind::LOAD_FINISHED, id);
            }
        }
    }

    fn notify_cursor_changed(&self, webview: WebView, cursor: Cursor) {
        self.events.push_value(kind::CURSOR_CHANGED, self.id(&webview), cursor_number(cursor) as f32);
    }

    fn show_console_message(&self, webview: WebView, level: servo::ConsoleLogLevel, message: String) {
        // Login reports of the password manager (logins.rs) are never printed.
        if self.logins.is_report(&message) {
            if let Some(text) = self.logins.take(&message, webview.url().as_ref()) {
                self.events.push_text(kind::LOGIN_SUBMITTED, self.id(&webview), text);
            }
            return;
        }
        // Development aid: LUMIWEB_CONSOLE=1 prints the pages' console to stderr.
        if self.print_console {
            eprintln!("[page {level:?}] {message}");
        }
    }

    fn notify_favicon_changed(&self, webview: WebView) {
        let id = self.id(&webview);
        let icon = webview.favicon().and_then(|image| to_rgba(image.width, image.height, image.format, image.data()));
        match icon {
            Some(icon) => {
                self.favicons.borrow_mut().insert(id, icon);
            }
            None => {
                self.favicons.borrow_mut().remove(&id);
            }
        }
        self.events.push(kind::FAVICON_CHANGED, id);
    }

    fn notify_history_changed(&self, webview: WebView, _entries: Vec<Url>, _current: usize) {
        self.events.push(kind::HISTORY_CHANGED, self.id(&webview));
    }

    fn notify_closed(&self, webview: WebView) {
        self.events.push(kind::CLOSE_REQUESTED, self.id(&webview));
    }

    fn notify_crashed(&self, webview: WebView, reason: String, _backtrace: Option<String>) {
        self.events.push_text(kind::CRASHED, self.id(&webview), reason);
    }

    fn request_create_new(&self, parent: WebView, request: CreateNewWebViewRequest) {
        let (width, height, scale) = self.default_size.get();
        let Ok(context) = crate::new_context(width, height) else { return };
        let context = Rc::new(context);
        let mut builder = request
            .builder(context.clone() as Rc<dyn RenderingContext>)
            .hidpi_scale_factor(Scale::new(scale))
            .delegate(parent.delegate());
        // Popups share the opener's user content (forced dark mode).
        if let Some(content) = parent.user_content_manager() {
            builder = builder.user_content_manager(content);
        }
        let webview = builder.build();
        self.opened.borrow_mut().push((webview, context));
    }
}

/// Servo cursors → lumigfx cursor numbers (lg_window_set_cursor).
fn cursor_number(cursor: Cursor) -> i32 {
    match cursor {
        Cursor::Pointer => 1,
        Cursor::Text | Cursor::VerticalText => 2,
        Cursor::Grab => 3,
        Cursor::Grabbing => 4,
        Cursor::Wait => 5,
        Cursor::Progress => 6,
        Cursor::NotAllowed | Cursor::NoDrop => 7,
        Cursor::EResize | Cursor::WResize | Cursor::EwResize | Cursor::ColResize => 8,
        Cursor::NResize | Cursor::SResize | Cursor::NsResize | Cursor::RowResize => 9,
        Cursor::NeResize | Cursor::SwResize | Cursor::NeswResize => 10,
        Cursor::NwResize | Cursor::SeResize | Cursor::NwseResize => 11,
        Cursor::Move | Cursor::AllScroll => 12,
        _ => 0,
    }
}

fn to_rgba(width: u32, height: u32, format: PixelFormat, data: &[u8]) -> Option<Favicon> {
    let count = (width * height) as usize;
    let mut pixels = Vec::with_capacity(count * 4);
    match format {
        PixelFormat::RGBA8 if data.len() >= count * 4 => pixels.extend_from_slice(&data[..count * 4]),
        PixelFormat::BGRA8 if data.len() >= count * 4 => {
            for px in data[..count * 4].chunks_exact(4) {
                pixels.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        }
        _ => return None,
    }
    // Servo's images are not premultiplied; the UI's textures are.
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3] as u16;
        for c in &mut px[..3] {
            *c = ((*c as u16 * a + 127) / 255) as u8;
        }
    }
    Some(Favicon { pixels, width, height })
}
