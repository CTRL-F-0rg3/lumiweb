//! The built-in ad and tracker blocker: Adblock Plus filter lists (EasyList,
//! EasyPrivacy, Polskie Filtry by default) compiled into lumi-webext's
//! declarativeNetRequest engine.
//!
//! Lists live in `<profile>/filters/`: `lists.txt` names their URLs (one per line,
//! `#` comments; the user may edit it), each list is saved next to it. Lists older
//! than `MAX_AGE` are fetched again in the background; until the first download
//! finishes the blocker simply has no rules.
//!
//! Network filters are applied in `Delegate::load_web_resource`; element hiding
//! filters reach pages as a style sheet, `lumiblock://css/<host>`, which a user
//! script links into every page. A site where the user turned the blocker off
//! (site setting "blocker" = BLOCK) gets neither.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use http::header::{HeaderValue, CONTENT_TYPE};
use lumi_engine_common::Waker;
use lumi_webext::cosmetic::Cosmetic;
use lumi_webext::dnr::RuleSet;
use lumi_webext::{Decision, Request};
use servo::protocol_handler::{
    DoneChannel, FetchContext, HttpStatus, NetworkError, ProtocolHandler, Request as NetRequest, ResourceFetchTiming,
    Response, ResponseBody,
};

pub const SCHEME: &str = "lumiblock";

const DEFAULT_LISTS: &str = "\
# Filter lists of LumiWeb's built-in blocker (Adblock Plus syntax), one URL per line.
# Changes apply on the next start; lists are fetched again every 4 days.
https://easylist.to/easylist/easylist.txt
https://easylist.to/easylist/easyprivacy.txt
https://raw.githubusercontent.com/MajkiIT/polish-ads-filter/master/polish-adblock-filters/adblock.txt
";

const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 3600);

/// Links the element hiding style sheet into each page.
const COSMETIC_SCRIPT: &str = r#"(() => {
  if (location.protocol !== 'http:' && location.protocol !== 'https:') return;
  const link = document.createElement('link');
  link.rel = 'stylesheet';
  link.href = 'lumiblock://css/' + location.hostname;
  (document.head || document.documentElement).appendChild(link);
})();"#;

#[derive(Default)]
struct Lists {
    rules: RuleSet,
    cosmetic: Cosmetic,
}

/// Shared by the delegate (UI thread), the protocol handler (network threads) and
/// the loader thread, which swaps in new lists when they are ready.
#[derive(Clone, Default)]
pub struct Blocker {
    lists: Arc<RwLock<Arc<Lists>>>,
}

impl Blocker {
    /// Loads the saved lists in the background and refreshes stale ones.
    pub fn start(profile_dir: &str, waker: Waker) -> Blocker {
        let blocker = Blocker::default();
        if std::env::var_os("LUMIWEB_NO_BLOCKER").is_some() || profile_dir.is_empty() {
            return blocker;
        }
        let dir = PathBuf::from(profile_dir).join("filters");
        let shared = blocker.clone();
        let spawned = std::thread::Builder::new().name("lumiweb-blocker".into()).spawn(move || {
            let urls = list_urls(&dir);
            shared.reload(&dir, &urls);
            let stale: Vec<&String> = urls.iter().filter(|u| is_stale(&dir.join(file_name(u)))).collect();
            if stale.is_empty() {
                return;
            }
            let mut fetched = false;
            for url in stale {
                match fetch(url) {
                    Ok(text) => {
                        let path = dir.join(file_name(url));
                        let tmp = path.with_extension("part");
                        if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).is_ok() {
                            fetched = true;
                        }
                    }
                    Err(e) => eprintln!("lumiweb: blocker: {url}: {e}"),
                }
            }
            if fetched {
                shared.reload(&dir, &urls);
                waker.wake();
            }
        });
        if let Err(e) = spawned {
            eprintln!("lumiweb: blocker: {e}");
        }
        blocker
    }

    fn reload(&self, dir: &Path, urls: &[String]) {
        let started = std::time::Instant::now();
        let mut lists = Lists::default();
        for url in urls {
            let Ok(text) = std::fs::read_to_string(dir.join(file_name(url))) else { continue };
            lists.rules.add_abp(&text, &mut lists.cosmetic);
        }
        if lists.rules.is_empty() && lists.cosmetic.is_empty() {
            return;
        }
        eprintln!(
            "lumiweb: blocker: {} network rules, {} hiding rules ({} ms)",
            lists.rules.len(),
            lists.cosmetic.len(),
            started.elapsed().as_millis()
        );
        *self.lists.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(lists);
    }

    fn current(&self) -> Arc<Lists> {
        self.lists.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn decide(&self, request: &Request) -> Decision {
        self.current().rules.decide(request)
    }

    pub fn install_script(content: &servo::UserContentManager) {
        content.add_script(std::rc::Rc::new(servo::UserScript::new(COSMETIC_SCRIPT.to_string(), None)));
    }

    pub fn protocol(&self) -> CosmeticProtocol {
        CosmeticProtocol { blocker: self.clone() }
    }
}

/// Is the blocker on for pages of `host`?
pub fn enabled_for(host: Option<&str>) -> bool {
    !host.is_some_and(|h| lumi_sitepolicy::blocked(h, lumi_sitepolicy::key::BLOCKER, false))
}

/// `lumiblock://css/<host>`: the element hiding style sheet for that site.
pub struct CosmeticProtocol {
    blocker: Blocker,
}

impl ProtocolHandler for CosmeticProtocol {
    fn load<'a>(
        &'a self,
        request: &'a mut NetRequest,
        _done_chan: &mut DoneChannel,
        _context: &FetchContext,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        let url = request.current_url();
        // lumiblock://css/<host>: the host is the URL's path.
        let host = url.as_url().path().trim_start_matches('/').to_string();
        if url.as_url().host_str() != Some("css") || host.is_empty() {
            let error = NetworkError::ResourceLoadError(format!("{url} not found"));
            return Box::pin(std::future::ready(Response::network_error(error)));
        }
        let css = if enabled_for(Some(&host)) { self.blocker.current().cosmetic.css_for(&host) } else { String::new() };
        let mut response = Response::new(url, ResourceFetchTiming::new(request.timing_type()));
        *response.body.lock() = ResponseBody::Done(css.into_bytes());
        response.headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/css"));
        response.status = HttpStatus::default();
        Box::pin(std::future::ready(response))
    }

    /// Servo only loads sub-resources (style sheets too) from fetchable schemes.
    fn is_fetchable(&self) -> bool {
        true
    }

    /// Linked from https pages: not mixed content.
    fn is_secure(&self) -> bool {
        true
    }
}

fn list_urls(dir: &Path) -> Vec<String> {
    let path = dir.join("lists.txt");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(&path, DEFAULT_LISTS);
            DEFAULT_LISTS.to_string()
        }
    };
    text.lines()
        .map(str::trim)
        .filter(|l| l.starts_with("https://") || l.starts_with("http://"))
        .map(String::from)
        .collect()
}

/// Where a list's copy is saved: its URL made into a file name.
fn file_name(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let name: String = rest.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    if name.ends_with(".txt") { name } else { format!("{name}.txt") }
}

fn is_stale(path: &Path) -> bool {
    let modified = std::fs::metadata(path).and_then(|m| m.modified());
    match modified {
        Ok(time) => SystemTime::now().duration_since(time).map_or(false, |age| age > MAX_AGE),
        Err(_) => true,
    }
}

fn fetch(url: &str) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(60)).build();
    let response = agent.get(url).set("User-Agent", "LumiWeb").call().map_err(|e| e.to_string())?;
    let text = response.into_string().map_err(|e| e.to_string())?;
    // A list starts with "[Adblock" or a comment; anything else (an HTML error
    // page) must not replace a good copy.
    if text.trim_start().starts_with('[') || text.trim_start().starts_with('!') {
        Ok(text)
    } else {
        Err("not a filter list".into())
    }
}
