//! lumi-webext — Firefox WebExtensions for LumiWeb, independent of the engine.
//!
//! An engine backend (engine-servo today, engine-gecko some day) keeps one `Host`.
//! Its current `Registry` (the loaded extensions; `reload` replaces it) is used to:
//! - run `content_scripts()` in every page,
//! - open each extension's background page (`background_url()`) in a hidden view,
//! - serve `moz-extension://<uuid>/…` with `Host::respond` (extension files, the
//!   generated background page, and the `__lumiweb/api` calls extension code makes),
//! - ask `decide()` about every network request (declarativeNetRequest).
//! Messaging between the parts of an extension and calls that need the browser go
//! through the Host's `Hub` (hub.rs); the engine answers `hub.take_calls()`.
//!
//! Extensions are unpacked folders in one directory (lumicore's add-on manager or
//! `extensions.sh` install them there); a folder holding a file named `disabled` is
//! skipped.
//!
//! Not there yet (see next/README.md): webRequest, dynamic DNR rules, isolated
//! worlds for content scripts.

pub mod content;
pub mod cosmetic;
pub mod dnr;
pub mod hub;
pub mod i18n;
pub mod manifest;
pub mod pattern;
pub mod rules;
pub mod storage;

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde_json::{json, Value};
use url::Url;

pub use dnr::{Decision, Request, ResourceType};
pub use hub::{Call, Caller, Hub, Place, Reply};
use i18n::Messages;
use manifest::Manifest;
use storage::Storage;

/// URL scheme of extension files, as in Firefox.
pub const SCHEME: &str = "moz-extension";

/// One installed extension.
pub struct Extension {
    /// Folder name: stable, used for the extension's storage.
    pub key: String,
    /// The id the extension knows itself by (`runtime.id`): the Gecko id from the
    /// manifest, or the folder name.
    pub id: String,
    /// Host part of its moz-extension:// URLs.
    pub uuid: String,
    pub name: String,
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub raw_manifest: Value,
    pub messages: Messages,
}

impl Extension {
    fn load(dir: &Path, language: &str) -> Result<Extension, String> {
        let text = std::fs::read_to_string(dir.join("manifest.json")).map_err(|e| format!("manifest.json: {e}"))?;
        let (manifest, raw_manifest) = Manifest::parse(&text)?;
        let key = dir.file_name().and_then(|n| n.to_str()).unwrap_or("extension").to_string();
        let id = manifest.gecko_id().map(String::from).unwrap_or_else(|| key.clone());
        let uuid = uuid_for(&id);
        let mut messages = Messages::load(dir, manifest.default_locale.as_deref(), language);
        for (name, value) in [
            ("@@extension_id", uuid.as_str()),
            ("@@ui_locale", &language.replace('-', "_")),
            ("@@bidi_dir", "ltr"),
            ("@@bidi_reversed_dir", "rtl"),
            ("@@bidi_start_edge", "left"),
            ("@@bidi_end_edge", "right"),
        ] {
            messages.table.insert(name.into(), json!({ "message": value }));
        }
        let name = messages.localize(&manifest.name);
        Ok(Extension { key, id, uuid, name, dir: dir.to_path_buf(), manifest, raw_manifest, messages })
    }

    /// `moz-extension://<uuid>/`
    pub fn base_url(&self) -> String {
        format!("{SCHEME}://{}/", self.uuid)
    }

    /// A file of the extension, or None if the path leaves its folder.
    pub fn file(&self, path: &str) -> Option<PathBuf> {
        let relative = Path::new(path.trim_start_matches('/'));
        if relative.components().any(|c| !matches!(c, Component::Normal(_))) {
            return None;
        }
        Some(self.dir.join(relative))
    }

    /// Whether its manifest asks access to `url` (host_permissions, or host
    /// patterns among `permissions` as in Manifest V2). Such sites its pages may
    /// fetch without CORS, as in Firefox.
    pub fn has_host_access(&self, url: &str) -> bool {
        let patterns = self
            .manifest
            .host_permissions
            .iter()
            .map(String::as_str)
            .chain(self.manifest.permissions.iter().filter_map(Value::as_str))
            .filter(|p| *p == "<all_urls>" || p.contains("://"));
        patterns.into_iter().any(|p| pattern::MatchPattern::parse(p).is_ok_and(|m| m.matches(url)))
    }

    /// Whether it has a background page or scripts to run.
    pub fn has_background(&self) -> bool {
        self.manifest.background.as_ref().is_some_and(|b| b.page.is_some() || b.service_worker.is_some() || !b.scripts.is_empty())
    }

    /// The URL its background runs at: its own page, or one LumiWeb makes for its
    /// scripts / service worker.
    pub fn background_url(&self) -> Option<String> {
        let background = self.manifest.background.as_ref()?;
        match &background.page {
            Some(page) => Some(format!("{}{}", self.base_url(), page.trim_start_matches('/'))),
            None if self.has_background() => Some(format!("{}{BACKGROUND_PAGE}", self.base_url())),
            None => None,
        }
    }

    /// The page made for background scripts: they run in order; a service worker
    /// runs as a page script with `importScripts` (synchronous, like in a worker).
    fn background_html(&self) -> String {
        let Some(background) = &self.manifest.background else { return String::new() };
        let module = background.kind.as_deref() == Some("module");
        let kind = if module { " type=\"module\"" } else { "" };
        let mut scripts: Vec<&str> = background.scripts.iter().map(String::as_str).collect();
        if let Some(worker) = &background.service_worker {
            scripts.push(worker);
        }
        let tags: String = scripts
            .iter()
            .map(|s| format!("<script{kind} src=\"/{}\"></script>\n", html_attr(s.trim_start_matches('/'))))
            .collect();
        format!(
            "<!DOCTYPE html>\n<meta charset=\"utf-8\">\n<script>\n{IMPORT_SCRIPTS}\n</script>\n{tags}"
        )
    }

    pub fn read_text(&self, path: &str) -> Result<String, String> {
        let file = self.file(path).ok_or_else(|| format!("bad path {path}"))?;
        let bytes = std::fs::read(&file).map_err(|e| format!("{path}: {e}"))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Path of the page LumiWeb makes for background scripts.
const BACKGROUND_PAGE: &str = "__lumiweb/background.html";

/// `importScripts` for service workers run as a page: loads each file with a
/// synchronous request and runs it in the global scope, as a worker would.
const IMPORT_SCRIPTS: &str = r#"self.importScripts = (...urls) => {
  for (const url of urls) {
    const request = new XMLHttpRequest();
    request.open('GET', new URL(url, location.href).href, false);
    request.send();
    (0, eval)(request.responseText + '\n//# sourceURL=' + url);
  }
};"#;

fn html_attr(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

/// What a moz-extension:// URL resolves to.
pub enum Resource {
    File { bytes: Vec<u8>, mime: &'static str },
    /// Reply of an API call, as JSON.
    Api(String),
    NotFound,
}

pub struct Registry {
    pub extensions: Vec<Extension>,
    pub rules: dnr::RuleSet,
    storage: Storage,
    language: String,
}

impl Registry {
    /// Loads every extension folder in `dir`; `storage_dir` keeps their
    /// storage.local data. `language` is like "pl-PL". Problems are reported on
    /// stderr and skip only the extension (or rule set) concerned.
    pub fn load(dir: &Path, storage_dir: &Path, language: &str) -> Registry {
        let mut extensions = Vec::new();
        let mut folders: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|entries| entries.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect())
            .unwrap_or_default();
        folders.sort();
        for folder in folders {
            if folder.join("disabled").exists() {
                continue;
            }
            match Extension::load(&folder, language) {
                Ok(extension) => extensions.push(extension),
                Err(e) => eprintln!("lumiweb: extension {}: {e}", folder.display()),
            }
        }
        let mut rules = dnr::RuleSet::default();
        for extension in &extensions {
            let Some(dnr) = &extension.manifest.declarative_net_request else { continue };
            for set in dnr.rule_resources.iter().filter(|s| s.enabled) {
                let loaded = extension
                    .read_text(&set.path)
                    .and_then(|json| rules.add_json(&json, &extension.base_url()));
                if let Err(e) = loaded {
                    eprintln!("lumiweb: extension {}: rule set {}: {e}", extension.name, set.id);
                }
            }
        }
        Registry { extensions, rules, storage: Storage::new(storage_dir), language: language.to_string() }
    }

    /// One script per extension, to run in every page and frame.
    pub fn content_scripts(&self) -> Vec<String> {
        self.extensions.iter().map(|e| content::script(e, &self.language)).collect()
    }

    /// `code` wrapped to run in a tab with `extension`'s API (see content::injected).
    pub fn injected_script(&self, extension: &Extension, code: &str) -> String {
        content::injected(extension, &self.language, code)
    }

    pub fn by_uuid(&self, uuid: &str) -> Option<&Extension> {
        self.extensions.iter().find(|e| e.uuid == uuid)
    }

    /// Answers a moz-extension:// URL.
    pub fn resource(&self, url: &Url) -> Resource {
        let Some(extension) = url.host_str().and_then(|h| self.by_uuid(h)) else { return Resource::NotFound };
        let path = url.path();
        if path == format!("/{BACKGROUND_PAGE}") {
            return Resource::File { bytes: extension.background_html().into_bytes(), mime: "text/html; charset=utf-8" };
        }
        let decoded = percent_decode(path);
        match extension.file(&decoded).and_then(|f| std::fs::read(f).ok()) {
            Some(bytes) => Resource::File { bytes, mime: mime_for(&decoded) },
            None => Resource::NotFound,
        }
    }

    /// The decision of all extensions' network rules about one request.
    pub fn decide(&self, request: &Request) -> Decision {
        self.rules.decide(request)
    }

    /// storage.* calls (answered here, at once); None for other calls.
    fn storage_call(&self, extension: &Extension, call: &str, args: &Value) -> Option<Value> {
        let area = match args.get("area").and_then(Value::as_str) {
            Some("sync") => format!("{}.sync", extension.key),
            Some("session") => format!("{}.session", extension.key),
            _ => extension.key.clone(),
        };
        Some(match call {
            "storage.get" => self.storage.get(&area, args.get("keys").unwrap_or(&Value::Null)),
            "storage.set" => self.storage.set(&area, args.get("items").unwrap_or(&Value::Null)),
            "storage.remove" => self.storage.remove(&area, args.get("keys").unwrap_or(&Value::Null)),
            "storage.clear" => self.storage.clear(&area),
            // true the first time the extension's background runs (runtime.onInstalled).
            "runtime.firstRun" => {
                let meta = format!("{}.lumiweb", extension.key);
                let seen = self.storage.get(&meta, &json!("installed"));
                if seen.get("installed").is_some() {
                    json!(false)
                } else {
                    self.storage.set(&meta, &json!({ "installed": true }));
                    json!(true)
                }
            }
            _ => return None,
        })
    }
}

/// Calls the engine's main thread answers (they need the browser's tabs and views).
const MAIN_THREAD_CALLS: &[&str] = &["tabs.", "windows.", "scripting.", "action.", "runtime.openOptionsPage", "notifications."];

/// The extensions of one browser: the loaded set, which `reload` replaces as the
/// user installs or switches them, and the message hub.
pub struct Host {
    registry: RwLock<Arc<Registry>>,
    /// declarativeNetRequest's dynamic and session rules.
    changeable: RwLock<rules::Changeable>,
    pub hub: Hub,
    dir: PathBuf,
    storage_dir: PathBuf,
    language: String,
}

impl Host {
    /// `wake` wakes the engine's main thread (calls are queued for it).
    pub fn load(dir: &Path, storage_dir: &Path, language: &str, wake: Box<dyn Fn() + Send + Sync>) -> Host {
        let registry = Arc::new(Registry::load(dir, storage_dir, language));
        let mut changeable = rules::Changeable::default();
        changeable.sync(&registry);
        Host {
            registry: RwLock::new(registry),
            changeable: RwLock::new(changeable),
            hub: Hub::new(wake),
            dir: dir.to_path_buf(),
            storage_dir: storage_dir.to_path_buf(),
            language: language.to_string(),
        }
    }

    pub fn registry(&self) -> Arc<Registry> {
        self.registry.read().unwrap().clone()
    }

    /// Loads the extension folder again; returns (before, after) so the engine
    /// can start what is new and stop what is gone.
    pub fn reload(&self) -> (Arc<Registry>, Arc<Registry>) {
        let fresh = Arc::new(Registry::load(&self.dir, &self.storage_dir, &self.language));
        let old = std::mem::replace(&mut *self.registry.write().unwrap(), fresh.clone());
        self.changeable.write().unwrap().sync(&fresh);
        for extension in &old.extensions {
            if fresh.by_uuid(&extension.uuid).is_none() {
                self.hub.forget_extension(&extension.uuid);
            }
        }
        (old, fresh)
    }

    /// Whether any extension has network rules (else requests need no checking).
    pub fn has_rules(&self) -> bool {
        !self.registry().rules.is_empty() || !self.changeable.read().unwrap().compiled().is_empty()
    }

    /// The decision of all extensions' network rules (static, dynamic, session).
    pub fn decide(&self, request: &Request) -> Decision {
        let registry = self.registry();
        let changeable = self.changeable.read().unwrap().compiled();
        dnr::decide_among(&[&registry.rules, &changeable], request)
    }

    /// Answers a moz-extension:// URL. `tab`: the engine view the request comes
    /// from, if it is a tab (for a content script's `sender.tab`).
    /// `embedded`: the request comes from a frame of a web page (not from a view
    /// showing an extension page: background, popup, extension tab).
    pub async fn respond(&self, url: &Url, tab: Option<u32>, embedded: bool) -> Resource {
        let registry = self.registry();
        if url.path() != "/__lumiweb/api" {
            return registry.resource(url);
        }
        let Some(extension) = url.host_str().and_then(|h| registry.by_uuid(h)) else { return Resource::NotFound };
        let mut call = String::new();
        let mut args = Value::Null;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "call" => call = value.into_owned(),
                "args" => args = serde_json::from_str(&value).unwrap_or(Value::Null),
                _ => {}
            }
        }
        let reply = match registry.storage_call(extension, &call, &args) {
            Some(result) => Ok(result),
            None => self.api(extension, &call, &args, tab, embedded).await,
        };
        Resource::Api(match reply {
            Ok(result) => json!({ "ok": result }),
            Err(error) => json!({ "error": error }),
        }.to_string())
    }

    async fn api(&self, extension: &Extension, call: &str, args: &Value, tab: Option<u32>, embedded: bool) -> Result<Value, String> {
        let context = args.get("ctx").cloned().unwrap_or(Value::Null);
        let url = context.get("url").and_then(Value::as_str).unwrap_or("").to_string();
        let page = context.get("page").and_then(Value::as_bool).unwrap_or(false);
        let frame = context.get("frame").and_then(Value::as_u64).unwrap_or(0) as u32;
        let place = match (page, tab) {
            (false, Some(tab)) => Place::Content { tab, frame },
            _ => Place::Page,
        };
        let embedded_in = match (&place, tab) {
            (Place::Page, Some(tab)) if embedded => Some((tab, frame)),
            _ => None,
        };
        let caller = Caller { uuid: extension.uuid.clone(), id: extension.id.clone(), place, url, embedded_in };
        let number = |key: &str| args.get(key).and_then(Value::as_u64).unwrap_or(0);
        let inbox = number("inbox");
        let to_tab = || -> Option<(u32, Option<u32>)> {
            let tab = args.get("tabId").and_then(Value::as_u64)? as u32;
            Some((tab, args.get("frameId").and_then(Value::as_u64).map(|f| f as u32)))
        };
        match call {
            "hub.open" => Ok(json!(self.hub.open(&caller))),
            "hub.poll" => Ok(self.hub.poll(inbox).await),
            "hub.reply" => {
                let answered = args.get("answered").and_then(Value::as_bool).unwrap_or(false);
                self.hub.reply(number("id"), answered, args.get("response").cloned().unwrap_or(Value::Null));
                Ok(Value::Null)
            }
            "runtime.sendMessage" => self.hub.send(&caller, inbox, args.get("message").cloned().unwrap_or(Value::Null), None).await,
            "tabs.sendMessage" => match to_tab() {
                Some(target) => self.hub.send(&caller, inbox, args.get("message").cloned().unwrap_or(Value::Null), Some(target)).await,
                None => Err("tabs.sendMessage needs a tab id".into()),
            },
            "runtime.connect" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or("");
                self.hub.connect(&caller, inbox, name, None).map(|port| json!(port))
            }
            "tabs.connect" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or("");
                match to_tab() {
                    Some(target) => self.hub.connect(&caller, inbox, name, Some(target)).map(|port| json!(port)),
                    None => Err("tabs.connect needs a tab id".into()),
                }
            }
            "port.post" => {
                self.hub.post(number("port"), inbox, args.get("message").cloned().unwrap_or(Value::Null));
                Ok(Value::Null)
            }
            "port.disconnect" => {
                self.hub.disconnect(number("port"), inbox);
                Ok(Value::Null)
            }
            "webNavigation.getAllFrames" | "webNavigation.getFrame" => {
                let Some(tab) = args.get("tabId").and_then(Value::as_u64) else { return Err(format!("{call} needs a tab id")) };
                let frames = self.hub.frames(&extension.uuid, tab as u32);
                if call == "webNavigation.getAllFrames" {
                    return Ok(Value::Array(frames));
                }
                let wanted = args.get("frameId").and_then(Value::as_u64).unwrap_or(0);
                Ok(frames.into_iter().find(|f| f["frameId"].as_u64() == Some(wanted)).unwrap_or(Value::Null))
            }
            "dnr.getDynamicRules" => Ok(self.changeable.read().unwrap().get(extension, rules::Kind::Dynamic)),
            "dnr.getSessionRules" => Ok(self.changeable.read().unwrap().get(extension, rules::Kind::Session)),
            "dnr.updateDynamicRules" | "dnr.updateSessionRules" => {
                let kind = if call == "dnr.updateDynamicRules" { rules::Kind::Dynamic } else { rules::Kind::Session };
                let registry = self.registry();
                self.changeable.write().unwrap().update(&registry, extension, kind, args)
            }
            // The caller's own tab (tabs.getCurrent, a content script asking).
            "tabs.getCurrent" if matches!(caller.place, Place::Page) && tab.is_none() => Ok(Value::Null),
            _ if MAIN_THREAD_CALLS.iter().any(|prefix| call.starts_with(prefix)) => {
                let mut args = args.clone();
                if let (Some(tab), Some(object)) = (tab, args.as_object_mut()) {
                    object.insert("callerTab".into(), json!(tab));
                }
                self.hub.call(&caller, call, args).await
            }
            _ => Err(format!("{call} is not supported in LumiWeb yet")),
        }
    }
}

/// A stable UUID-shaped host for an extension id (ids like "x@y.org" or "{…}"
/// cannot be hosts). Firefox picks a random one per install; a stable one keeps
/// URLs the extension stored working across restarts.
fn uuid_for(id: &str) -> String {
    let hash = |seed: u64| {
        id.bytes().fold(seed, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
    };
    let (a, b) = (hash(0xcbf29ce484222325), hash(0x84222325cbf29ce4));
    let hex = format!("{a:016x}{b:016x}");
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn percent_decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&path[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mime_for(path: &str) -> &'static str {
    let extension = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_is_stable_and_valid_host() {
        let u = uuid_for("uBOLite@raymondhill.net");
        assert_eq!(u, uuid_for("uBOLite@raymondhill.net"));
        assert!(Url::parse(&format!("{SCHEME}://{u}/a.js")).unwrap().host_str() == Some(u.as_str()));
    }

    #[test]
    fn decoding_and_paths() {
        assert_eq!(percent_decode("/a%20b.js"), "/a b.js");
        let ext = Extension {
            key: "k".into(), id: "k".into(), uuid: "u".into(), name: "n".into(), dir: PathBuf::from("/x"),
            manifest: Manifest::default(), raw_manifest: Value::Null, messages: Messages::default(),
        };
        assert!(ext.file("../etc/passwd").is_none());
        assert_eq!(ext.file("/js/a.js"), Some(PathBuf::from("/x/js/a.js")));
    }
}
