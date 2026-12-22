//! Firefox extensions in Servo: the engine side of native/webext.
//!
//! - their content scripts become Servo user scripts (every page and frame),
//! - `moz-extension://` is a Servo protocol: extension files and the `__lumiweb/api`
//!   calls of content scripts,
//! - every request a page makes is checked against their declarativeNetRequest rules
//!   (`Delegate::load_web_resource` calls `decide`).
//!
//! Extensions are loaded once at start-up from `<profile>/extensions` (or
//! LUMIWEB_EXTENSIONS); `next/extensions.sh` installs them there.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use content_security_policy::Destination;
use http::header::{HeaderValue, ACCESS_CONTROL_ALLOW_ORIGIN, CONTENT_TYPE};
use lumi_webext::{Decision, Registry, Request, ResourceType, Resource, SCHEME};
use servo::protocol_handler::{
    DoneChannel, FetchContext, HttpStatus, NetworkError, ProtocolHandler, ProtocolRegistry,
    Request as NetRequest, ResourceFetchTiming, Response, ResponseBody,
};
use servo::{UserContentManager, UserScript, WebResourceRequest};

/// Loads the installed extensions.
pub fn load(profile_dir: &str) -> Arc<Registry> {
    let profile = PathBuf::from(profile_dir);
    let dir = std::env::var_os("LUMIWEB_EXTENSIONS").map(PathBuf::from).unwrap_or_else(|| profile.join("extensions"));
    let registry = Registry::load(&dir, &profile.join("extension-storage"), &language());
    for extension in &registry.extensions {
        eprintln!("lumiweb: extension: {} {}", extension.name, extension.manifest.version);
    }
    if !registry.rules.is_empty() {
        eprintln!("lumiweb: {} network rules from extensions", registry.rules.len());
    }
    Arc::new(registry)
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

/// Adds every extension's content script to the pages' user scripts.
pub fn install_scripts(registry: &Registry, content: &UserContentManager) {
    for (extension, source) in registry.extensions.iter().zip(registry.content_scripts()) {
        let origin = Some(extension.dir.join("manifest.json"));
        content.add_script(Rc::new(UserScript::new(source, origin)));
    }
}

/// Servo's protocols plus `moz-extension`.
pub fn protocols(registry: Arc<Registry>, blocker: &crate::blocker::Blocker) -> ProtocolRegistry {
    let mut protocols = ProtocolRegistry::default();
    if protocols.register(SCHEME, ExtensionProtocol { registry }).is_err() {
        eprintln!("lumiweb: cannot register {SCHEME}://");
    }
    if protocols.register(crate::blocker::SCHEME, blocker.protocol()).is_err() {
        eprintln!("lumiweb: cannot register {}://", crate::blocker::SCHEME);
    }
    protocols
}

struct ExtensionProtocol {
    registry: Arc<Registry>,
}

impl ProtocolHandler for ExtensionProtocol {
    fn load<'a>(
        &'a self,
        request: &'a mut NetRequest,
        _done_chan: &mut DoneChannel,
        _context: &FetchContext,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        let url = request.current_url();
        let (bytes, mime) = match self.registry.resource(url.as_url()) {
            Resource::File { bytes, mime } => (bytes, mime),
            Resource::Api(json) => (json.into_bytes(), "application/json"),
            Resource::NotFound => {
                let error = NetworkError::ResourceLoadError(format!("{url} not found"));
                return Box::pin(std::future::ready(Response::network_error(error)));
            }
        };
        let mut response = Response::new(url, ResourceFetchTiming::new(request.timing_type()));
        *response.body.lock() = ResponseBody::Done(bytes);
        response.headers.insert(CONTENT_TYPE, HeaderValue::from_static(mime));
        // Content scripts call the API from the page's origin.
        response.headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
        response.status = HttpStatus::default();
        Box::pin(std::future::ready(response))
    }

    /// Pages may fetch() extension URLs (web_accessible_resources, the API).
    fn is_fetchable(&self) -> bool {
        true
    }

    /// Loading them from https pages is not mixed content.
    fn is_secure(&self) -> bool {
        true
    }
}

/// declarativeNetRequest's decision about a request a page makes.
pub fn decide(registry: &Registry, request: &WebResourceRequest, page_host: Option<&str>) -> Decision {
    if registry.rules.is_empty() {
        return Decision::Continue;
    }
    decide_with(request, page_host, |r| registry.decide(r))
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
