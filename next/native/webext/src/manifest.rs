//! manifest.json of a WebExtension (Manifest V2 and V3), as far as LumiWeb uses it.
//!
//! Unknown keys are ignored, and every key is optional, so manifests written for
//! Chrome or newer Firefox versions still load. The raw JSON is kept as well:
//! `runtime.getManifest()` hands it to the extension unchanged.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Manifest {
    pub manifest_version: u32,
    pub name: String,
    pub version: String,
    pub description: String,
    pub default_locale: Option<String>,
    pub content_scripts: Vec<ContentScript>,
    pub background: Option<Background>,
    /// API names, and in Manifest V2 also host patterns.
    pub permissions: Vec<Value>,
    pub host_permissions: Vec<String>,
    pub declarative_net_request: Option<DeclarativeNetRequest>,
    pub browser_specific_settings: Option<BrowserSettings>,
    /// The Manifest V2 name of `browser_specific_settings`.
    pub applications: Option<BrowserSettings>,
    pub icons: BTreeMap<String, String>,
    pub options_ui: Option<Page>,
    pub options_page: Option<String>,
    pub action: Option<Action>,
    pub browser_action: Option<Action>,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct ContentScript {
    pub matches: Vec<String>,
    pub exclude_matches: Vec<String>,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
    pub js: Vec<String>,
    pub css: Vec<String>,
    pub run_at: RunAt,
    pub all_frames: bool,
    /// "MAIN": run as the page's own code, without the extension API
    /// (default "ISOLATED": with it).
    pub world: Option<String>,
}

#[derive(Deserialize, Default, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunAt {
    DocumentStart,
    DocumentEnd,
    #[default]
    DocumentIdle,
}

impl RunAt {
    pub fn as_str(self) -> &'static str {
        match self {
            RunAt::DocumentStart => "document_start",
            RunAt::DocumentEnd => "document_end",
            RunAt::DocumentIdle => "document_idle",
        }
    }
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Background {
    pub scripts: Vec<String>,
    pub page: Option<String>,
    pub service_worker: Option<String>,
    /// "module": the scripts (or the service worker) are ES modules.
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

/// The toolbar button: `action` (Manifest V3) or `browser_action` (V2).
#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct Action {
    pub default_popup: Option<String>,
    pub default_title: Option<String>,
    /// A path, or {"16": path, "32": path…}.
    pub default_icon: Option<Value>,
}

impl Action {
    /// The icon closest to `size` px (at least that big if there is one).
    pub fn icon(&self, size: u32) -> Option<String> {
        match self.default_icon.as_ref()? {
            Value::String(path) => Some(path.clone()),
            Value::Object(map) => {
                let mut sizes: Vec<(u32, &str)> =
                    map.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?))).collect();
                sizes.sort();
                sizes.iter().find(|(s, _)| *s >= size).or(sizes.last()).map(|(_, p)| p.to_string())
            }
            _ => None,
        }
    }
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct DeclarativeNetRequest {
    pub rule_resources: Vec<RuleResource>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct RuleResource {
    pub id: String,
    pub enabled: bool,
    pub path: String,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct BrowserSettings {
    pub gecko: Option<Gecko>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Gecko {
    pub id: Option<String>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
pub struct Page {
    pub page: String,
}

impl Manifest {
    /// Parses manifest.json; returns the typed manifest and the raw JSON.
    pub fn parse(text: &str) -> Result<(Manifest, Value), String> {
        let raw: Value = serde_json::from_str(&strip_comments(text)).map_err(|e| format!("manifest.json: {e}"))?;
        let manifest: Manifest = serde_json::from_value(raw.clone()).map_err(|e| format!("manifest.json: {e}"))?;
        Ok((manifest, raw))
    }

    /// The id Firefox knows the extension by, if the manifest names one.
    pub fn gecko_id(&self) -> Option<&str> {
        self.browser_specific_settings
            .as_ref()
            .or(self.applications.as_ref())
            .and_then(|s| s.gecko.as_ref())
            .and_then(|g| g.id.as_deref())
    }

    /// Whether the extension asked for an API permission such as "storage".
    pub fn has_permission(&self, name: &str) -> bool {
        self.permissions.iter().any(|p| p.as_str() == Some(name))
    }

    /// The toolbar button, if the extension has one (V3 `action` or V2 `browser_action`).
    pub fn button(&self) -> Option<&Action> {
        self.action.as_ref().or(self.browser_action.as_ref())
    }

    /// The icon closest to `size` px from `icons`.
    pub fn icon(&self, size: u32) -> Option<&str> {
        let mut sizes: Vec<(u32, &str)> = self.icons.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()))).collect();
        sizes.sort();
        sizes.iter().find(|(s, _)| *s >= size).or(sizes.last()).map(|(_, p)| *p)
    }

    /// The options page, if any (path inside the extension).
    pub fn options_page(&self) -> Option<&str> {
        self.options_ui.as_ref().map(|o| o.page.as_str()).or(self.options_page.as_deref())
    }
}

/// Chrome accepts `//` and `/* */` comments in manifest.json, so some extensions
/// ship them; JSON does not allow them.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_with_comments_and_unknown_keys() {
        let (m, raw) = Manifest::parse(
            r#"{
                // a comment
                "manifest_version": 2, "name": "__MSG_name__", "version": "1.0",
                "something_new": {"x": 1},
                "content_scripts": [{"matches": ["*://*/*"], "js": ["a.js"], "run_at": "document_start"}],
                "browser_specific_settings": {"gecko": {"id": "x@y"}},
                "permissions": ["storage", "<all_urls>", {"weird": true}]
            }"#,
        )
        .unwrap();
        assert_eq!(m.content_scripts[0].run_at, RunAt::DocumentStart);
        assert_eq!(m.gecko_id(), Some("x@y"));
        assert!(m.has_permission("storage"));
        assert_eq!(raw["name"], "__MSG_name__");
    }
}
