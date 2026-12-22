//! lumi-webext — Firefox WebExtensions for LumiWeb, independent of the engine.
//!
//! An engine backend (engine-servo today, engine-gecko some day) uses a `Registry` to:
//! - run `content_scripts()` in every page,
//! - serve `moz-extension://<uuid>/…` with `resource()` (extension files, and the
//!   `__lumiweb/api` calls content scripts make),
//! - ask `decide()` about every network request (declarativeNetRequest).
//!
//! Extensions are unpacked folders in one directory (`extensions.sh` installs them
//! there from addons.mozilla.org or an .xpi file); a folder holding a file named
//! `disabled` is skipped.
//!
//! Not there yet (see next/README.md): background scripts and messaging, tabs,
//! browser actions/popups, webRequest, scripting, dynamic DNR rules.

pub mod content;
pub mod cosmetic;
pub mod dnr;
pub mod i18n;
pub mod manifest;
pub mod pattern;
pub mod storage;

use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};
use url::Url;

pub use dnr::{Decision, Request, ResourceType};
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

    pub fn read_text(&self, path: &str) -> Result<String, String> {
        let file = self.file(path).ok_or_else(|| format!("bad path {path}"))?;
        let bytes = std::fs::read(&file).map_err(|e| format!("{path}: {e}"))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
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

    pub fn by_uuid(&self, uuid: &str) -> Option<&Extension> {
        self.extensions.iter().find(|e| e.uuid == uuid)
    }

    /// Answers a moz-extension:// URL.
    pub fn resource(&self, url: &Url) -> Resource {
        let Some(extension) = url.host_str().and_then(|h| self.by_uuid(h)) else { return Resource::NotFound };
        let path = url.path();
        if path == "/__lumiweb/api" {
            return Resource::Api(self.api(extension, url).to_string());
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

    /// `__lumiweb/api?call=<name>&args=<json>` -> `{"ok": result}` or `{"error": text}`.
    fn api(&self, extension: &Extension, url: &Url) -> Value {
        let mut call = String::new();
        let mut args = Value::Null;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "call" => call = value.into_owned(),
                "args" => args = serde_json::from_str(&value).unwrap_or(Value::Null),
                _ => {}
            }
        }
        let area = match args.get("area").and_then(Value::as_str) {
            Some("sync") => format!("{}.sync", extension.key),
            Some("session") => format!("{}.session", extension.key),
            _ => extension.key.clone(),
        };
        let result = match call.as_str() {
            "storage.get" => self.storage.get(&area, args.get("keys").unwrap_or(&Value::Null)),
            "storage.set" => self.storage.set(&area, args.get("items").unwrap_or(&Value::Null)),
            "storage.remove" => self.storage.remove(&area, args.get("keys").unwrap_or(&Value::Null)),
            "storage.clear" => self.storage.clear(&area),
            _ => return json!({ "error": format!("{call} is not supported in LumiWeb yet") }),
        };
        json!({ "ok": result })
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
