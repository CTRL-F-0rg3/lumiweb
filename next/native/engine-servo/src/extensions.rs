//! Firefox extensions in Servo: the engine side of native/webext.
//!
//! - their content scripts become Servo user scripts (every page and frame),
//! - `moz-extension://` is a Servo protocol: extension files and the `__lumiweb/api`
//!   calls of their scripts, answered by `lumi_webext::Host` (some calls wait,
//!   such as an inbox poll, so the handler is asynchronous),
//! - every request a page makes is checked against their declarativeNetRequest rules
//!   (`Delegate::load_web_resource` calls `decide`).
//!
//! The browser-side calls (tabs, action buttons, scripting) are answered on the
//! main thread by extension_api.rs. Extensions are loaded from
//! `<profile>/extensions` (or LUMIWEB_EXTENSIONS); the UI installs them there and
//! calls `lw_engine_reload_extensions`.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use content_security_policy::Destination;
use http::header::{HeaderValue, ACCESS_CONTROL_ALLOW_ORIGIN, CONTENT_TYPE};
use lumi_webext::{Decision, Host, Registry, Request, ResourceType, Resource, SCHEME};
use servo::protocol_handler::{
    DoneChannel, FetchContext, HttpStatus, NetworkError, ProtocolHandler, ProtocolRegistry,
    Request as NetRequest, ResourceFetchTiming, Response, ResponseBody,
};
use servo::{UserContentManager, UserScript, WebResourceRequest, WebViewId};

/// Servo's WebView ids → our view handles, shared by the delegate (main thread)
/// and the protocol handler (network threads, to tell which tab calls).
pub type ViewIds = Arc<Mutex<HashMap<WebViewId, u32>>>;

/// WebViews showing an extension's own page (background, popup, options tab) →
/// that extension's uuid. Kept by the delegate as pages change (`note_page`);
/// read by the protocol handler to let those pages fetch without CORS.
pub type ExtensionPages = Arc<Mutex<HashMap<WebViewId, String>>>;

/// Records whether `webview` now shows a page of an extension.
pub fn note_page(pages: &ExtensionPages, webview: WebViewId, url: &url::Url) {
    let mut pages = pages.lock().unwrap();
    match (url.scheme(), url.host_str()) {
        (SCHEME, Some(uuid)) => {
            pages.insert(webview, uuid.to_string());
        }
        _ => {
            pages.remove(&webview);
        }
    }
}

/// Loads the installed extensions. `wake` wakes the main thread when an
/// extension's call waits for it.
pub fn load(profile_dir: &str, wake: Box<dyn Fn() + Send + Sync>) -> Arc<Host> {
    let profile = PathBuf::from(profile_dir);
    let dir = std::env::var_os("LUMIWEB_EXTENSIONS").map(PathBuf::from).unwrap_or_else(|| profile.join("extensions"));
    let host = Host::load(&dir, &profile.join("extension-storage"), &language(), wake);
    report(&host.registry());
    Arc::new(host)
}

/// Lists what is loaded on stderr.
pub fn report(registry: &Registry) {
    for extension in &registry.extensions {
        eprintln!("lumiweb: extension: {} {}", extension.name, extension.manifest.version);
    }
    if !registry.rules.is_empty() {
        eprintln!("lumiweb: {} network rules from extensions", registry.rules.len());
    }
}

/// The UI language for extensions ("pl-PL"), from the usual locale variables.
fn language() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
        .and_then(|v| v.split('.').next().map(|l| l.replace('_', "-")))
        .unwrap_or_else(|| "en-US".into())
}

/// The content scripts in Servo's user content, one per extension; `install`
/// replaces them all when the extensions change (pages pick the new ones up on
/// their next load).
#[derive(Default)]
pub struct Scripts(Vec<Rc<UserScript>>);

impl Scripts {
    pub fn install(&mut self, registry: &Registry, content: &UserContentManager) {
        for script in self.0.drain(..) {
            content.remove_script(script);
        }
        for (extension, source) in registry.extensions.iter().zip(registry.content_scripts()) {
            let script = Rc::new(UserScript::new(source, Some(extension.dir.join("manifest.json"))));
            content.add_script(script.clone());
            self.0.push(script);
        }
    }
}

/// Servo's protocols plus `moz-extension`.
pub fn protocols(host: Arc<Host>, ids: ViewIds, pages: ExtensionPages, blocker: &crate::blocker::Blocker) -> ProtocolRegistry {
    let mut protocols = ProtocolRegistry::default();
    if protocols.register(SCHEME, ExtensionProtocol { host, ids, pages }).is_err() {
        eprintln!("lumiweb: cannot register {SCHEME}://");
    }
    if protocols.register(crate::blocker::SCHEME, blocker.protocol()).is_err() {
        eprintln!("lumiweb: cannot register {}://", crate::blocker::SCHEME);
    }
    protocols
}

struct ExtensionProtocol {
    host: Arc<Host>,
    ids: ViewIds,
    pages: ExtensionPages,
}

impl ProtocolHandler for ExtensionProtocol {
    fn load<'a>(
        &'a self,
        request: &'a mut NetRequest,
        _done_chan: &mut DoneChannel,
        _context: &FetchContext,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        let url = request.current_url();
        let timing = request.timing_type();
        // Background pages are not views (id 0): they are no tab.
        let tab = request
            .target_webview_id
            .and_then(|webview| self.ids.lock().unwrap().get(&webview).copied())
            .filter(|id| *id != 0);
        // A web page's view: an extension page calling from it is in one of its frames.
        let embedded = request.target_webview_id.is_some_and(|webview| !self.pages.lock().unwrap().contains_key(&webview));
        Box::pin(async move {
            let (bytes, mime) = match self.host.respond(url.as_url(), tab, embedded).await {
                Resource::File { bytes, mime } => (bytes, mime),
                Resource::Api(json) => (json.into_bytes(), "application/json"),
                Resource::NotFound => {
                    return Response::network_error(NetworkError::ResourceLoadError(format!("{url} not found")));
                }
            };
            let mut response = Response::new(url, ResourceFetchTiming::new(timing));
            *response.body.lock() = ResponseBody::Done(bytes);
            response.headers.insert(CONTENT_TYPE, HeaderValue::from_static(mime));
            // Content scripts call the API from the page's origin.
            response.headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            response.status = HttpStatus::default();
            response
        })
    }

    /// Pages may fetch() extension URLs (web_accessible_resources, the API).
    fn is_fetchable(&self) -> bool {
        true
    }

    /// Loading them from https pages is not mixed content.
    fn is_secure(&self) -> bool {
        true
    }

    /// An extension's own pages (background, popup, options) fetch the sites its
    /// manifest asks access to without CORS, as in Firefox (patch in servo-net).
    /// Their origin is opaque (a non-special scheme), so the WebView tells which
    /// extension asks; an ordinary page has a real origin and never passes.
    fn allows_fetch_without_cors(&self, request: &NetRequest) -> bool {
        if !request.origin.is_opaque() {
            return false;
        }
        let Some(webview) = request.target_webview_id else { return false };
        let Some(uuid) = self.pages.lock().unwrap().get(&webview).cloned() else { return false };
        let registry = self.host.registry();
        registry.by_uuid(&uuid).is_some_and(|extension| extension.has_host_access(request.current_url().as_str()))
    }
}

/// declarativeNetRequest's decision about a request a page makes (static,
/// dynamic and session rules of every extension).
pub fn decide(host: &Host, request: &WebResourceRequest, page_host: Option<&str>) -> Decision {
    if !host.has_rules() {
        return Decision::Continue;
    }
    decide_with(request, page_host, |r| host.decide(r))
}

/// Asks `rules` about a page's request, described as DNR describes requests.
/// Browser-internal URLs (extensions, data:, blob:, about:) are never blocked.
pub fn decide_with(
    request: &WebResourceRequest,
    page_host: Option<&str>,
    rules: impl FnOnce(&Request) -> Decision,
) -> Decision {
    if matches!(request.url.scheme(), SCHEME | "data" | "blob" | "about" | crate::blocker::SCHEME) {
        return Decision::Continue;
    }
    let resource_type = resource_type(request);
    let initiator = if resource_type == ResourceType::MainFrame {
        None
    } else {
        page_host.or_else(|| request.referrer_url.as_ref().and_then(|r| r.host_str()))
    };
    rules(&Request { url: request.url.as_url(), method: request.method.as_str(), resource_type, initiator })
}

/// A new top-level page (not a frame or a resource of the page).
pub fn is_top_level(request: &WebResourceRequest) -> bool {
    resource_type(request) == ResourceType::MainFrame
}

fn resource_type(request: &WebResourceRequest) -> ResourceType {
    match request.destination {
        Destination::Document if request.is_for_main_frame => ResourceType::MainFrame,
        Destination::Document | Destination::IFrame | Destination::Frame => ResourceType::SubFrame,
        Destination::Script | Destination::Worker | Destination::SharedWorker | Destination::ServiceWorker
        | Destination::AudioWorklet | Destination::PaintWorklet => ResourceType::Script,
        Destination::Style | Destination::Xslt => ResourceType::Stylesheet,
        Destination::Image => ResourceType::Image,
        Destination::Font => ResourceType::Font,
        Destination::Audio | Destination::Video | Destination::Track => ResourceType::Media,
        Destination::Object | Destination::Embed => ResourceType::Object,
        Destination::Report => ResourceType::CspReport,
        // fetch() and XMLHttpRequest have no destination.
        Destination::None | Destination::Json | Destination::Text => ResourceType::XmlHttpRequest,
        _ => ResourceType::Other,
    }
}
