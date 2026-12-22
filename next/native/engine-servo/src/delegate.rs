//! Servo → LumiWeb: turns `WebViewDelegate` callbacks into `lw_*` events.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use dpi::PhysicalSize;
use euclid::Scale;
use lumi_engine_common::{kind, Events, Pixels};
use servo::{
    CreateNewWebViewRequest, Cursor, LoadStatus, PixelFormat, RenderingContext, SoftwareRenderingContext, WebView,
    WebViewDelegate, WebViewId,
};
use url::Url;

/// Favicon converted to premultiplied RGBA8.
struct Favicon {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
}

pub struct Delegate {
    pub events: Events,
    /// Servo's WebView ids → our view handles.
    ids: RefCell<HashMap<WebViewId, u32>>,
    favicons: RefCell<HashMap<u32, Favicon>>,
    /// WebViews created by pages (window.open), waiting to be registered by the engine.
    opened: RefCell<Vec<(WebView, Rc<SoftwareRenderingContext>)>>,
    /// Size and scale for views created by pages: the size of the last view we made.
    default_size: Cell<(u32, u32, f32)>,
    print_console: bool,
}

impl Delegate {
    pub fn new(events: Events) -> Self {
        Self {
            events,
            ids: RefCell::default(),
            favicons: RefCell::default(),
            opened: RefCell::default(),
            default_size: Cell::new((800, 600, 1.0)),
            print_console: std::env::var_os("LUMIWEB_CONSOLE").is_some(),
        }
    }

    pub fn register(&self, webview: WebViewId, id: u32) {
        self.ids.borrow_mut().insert(webview, id);
    }

    pub fn unregister(&self, webview: WebViewId) {
        if let Some(id) = self.ids.borrow_mut().remove(&webview) {
            self.favicons.borrow_mut().remove(&id);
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
        self.ids.borrow().get(&webview.id()).copied().unwrap_or(0)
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
    fn notify_new_frame_ready(&self, webview: WebView) {
        self.events.push(kind::FRAME_READY, self.id(&webview));
    }

    fn notify_url_changed(&self, webview: WebView, url: Url) {
        self.events.push_text(kind::URL_CHANGED, self.id(&webview), url.to_string());
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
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
                self.events.push(kind::LOAD_STARTED, id);
                self.events.push_value(kind::LOAD_PROGRESS, id, 0.15);
            }
            LoadStatus::HeadParsed => self.events.push_value(kind::LOAD_PROGRESS, id, 0.6),
            LoadStatus::Complete | LoadStatus::Stopped => {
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

    fn show_console_message(&self, _webview: WebView, level: servo::ConsoleLogLevel, message: String) {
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
        let Ok(context) = SoftwareRenderingContext::new(PhysicalSize::new(width, height)) else { return };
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
