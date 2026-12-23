//! Extension calls the main thread answers: the ones that need the browser's tabs
//! and views (`tabs.*`, `scripting.*`, `action.*`, `runtime.openOptionsPage`,
//! `notifications.*`). lumi_webext queues them (`Hub::take_calls`); `spin` hands
//! each to `ServoEngine::answer`, which replies at once or, for scripts run in a
//! page, when Servo returns the result.
//!
//! Also here: what extensions see of tabs (`Tabs`, `tab_json`), the state of their
//! toolbar buttons (`Button`), their background pages, and `reload`.
//!
//! LumiWeb has one window (id 1). A "tab" is any engine view the UI shows as a
//! page, which leaves out background pages (no view: id 0) and the popups of
//! extension buttons (`Tabs::popups`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use lumi_engine_common::kind;
use lumi_webext::pattern::MatchPattern;
use lumi_webext::{Call, Extension, Registry};
use serde_json::{json, Map, Value};
use servo::{JSValue, RenderingContext, SoftwareRenderingContext, WebView, WebViewBuilder};

use crate::ServoEngine;

/// LumiWeb's only window, as extensions see it.
const WINDOW: u32 = 1;

/// Which views are tabs, which one is shown, which still load.
#[derive(Default)]
pub struct Tabs {
    active: Cell<u32>,
    popups: RefCell<HashSet<u32>>,
    loading: RefCell<HashSet<u32>>,
}

impl Tabs {
    pub fn is_tab(&self, id: u32) -> bool {
        id != 0 && !self.popups.borrow().contains(&id)
    }

    pub fn active(&self) -> u32 {
        self.active.get()
    }

    pub fn set_loading(&self, id: u32, loading: bool) {
        if loading {
            self.loading.borrow_mut().insert(id);
        } else {
            self.loading.borrow_mut().remove(&id);
        }
    }

    fn forget(&self, id: u32) {
        self.popups.borrow_mut().remove(&id);
        self.loading.borrow_mut().remove(&id);
        if self.active.get() == id {
            self.active.set(0);
        }
    }
}

/// A tab as `tabs.Tab`.
pub fn tab_json(id: u32, webview: &WebView, tabs: &Tabs) -> Value {
    let active = tabs.active() == id;
    json!({
        "id": id,
        "index": id - 1,
        "windowId": WINDOW,
        "active": active,
        "highlighted": active,
        "selected": active,
        "pinned": false,
        "audible": false,
        "discarded": false,
        "incognito": false,
        "mutedInfo": { "muted": false },
        "url": webview.url().map(|u| u.to_string()).unwrap_or_default(),
        "title": webview.page_title().unwrap_or_default(),
        "status": if tabs.loading.borrow().contains(&id) { "loading" } else { "complete" },
        "width": webview.size().width as u32,
        "height": webview.size().height as u32,
    })
}

/// The state of an extension's toolbar button that its scripts can change
/// (action / browserAction). Unset fields fall back to the manifest.
#[derive(Default)]
struct Button {
    title: Option<String>,
    /// Path inside the extension.
    popup: Option<String>,
    icon: Option<String>,
    /// Badge text by tab; 0: every tab without its own.
    badge: HashMap<u32, String>,
    /// 0xRRGGBBAA; 0: the default colour.
    color: u32,
}

/// The engine's extension state besides lumi_webext::Host.
#[derive(Default)]
pub struct State {
    scripts: crate::extensions::Scripts,
    /// Background pages by extension uuid: views the UI never sees.
    backgrounds: HashMap<String, (WebView, Rc<SoftwareRenderingContext>)>,
    buttons: HashMap<String, Button>,
}

impl ServoEngine {
    /// Content scripts and background pages of the extensions loaded at start-up.
    pub(crate) fn start_extensions(&mut self) {
        let registry = self.delegate.host.registry();
        self.extensions.scripts.install(&registry, &self.scheme.content_manager());
        for extension in &registry.extensions {
            self.start_background(extension);
        }
    }

    /// Loads the extensions folder again: new content scripts, background pages of
    /// new or changed extensions started, those of removed ones stopped.
    pub(crate) fn reload_extensions_now(&mut self) {
        let (old, fresh) = self.delegate.host.reload();
        crate::extensions::report(&fresh);
        self.extensions.scripts.install(&fresh, &self.scheme.content_manager());
        let changed = |uuid: &str| match (old.by_uuid(uuid), fresh.by_uuid(uuid)) {
            (Some(before), Some(now)) => before.raw_manifest != now.raw_manifest,
            _ => true,
        };
        // Dropping the last handle closes the page.
        self.extensions.backgrounds.retain(|uuid, _| !changed(uuid));
        self.extensions.buttons.retain(|uuid, _| fresh.by_uuid(uuid).is_some());
        for extension in &fresh.extensions {
            if !self.extensions.backgrounds.contains_key(&extension.uuid) {
                self.start_background(extension);
            }
        }
        self.delegate.events.push(kind::EXTENSIONS_CHANGED, 0);
    }

    fn start_background(&mut self, extension: &Extension) {
        let Some(url) = extension.background_url().and_then(|u| url::Url::parse(&u).ok()) else { return };
        let context = match crate::new_context(64, 64) {
            Ok(context) => Rc::new(context),
            Err(e) => return eprintln!("lumiweb: extension {}: no background page: {e}", extension.name),
        };
        // Not registered with the delegate: its events carry view 0, which the UI
        // ignores, and the extension API sees no tab.
        let page = url.clone();
        let webview = WebViewBuilder::new(&self.servo, context.clone() as Rc<dyn RenderingContext>)
            .url(url)
            .delegate(self.delegate.clone())
            .user_content_manager(self.scheme.content_manager())
            .build();
        // Known as the extension's page before its first request.
        crate::extensions::note_page(&self.delegate.extension_pages, webview.id(), &page);
        self.extensions.backgrounds.insert(extension.uuid.clone(), (webview, context));
    }

    /// Called before the UI's `load`: a button's popup page is no tab.
    pub(crate) fn note_load(&self, id: u32, url: &str) {
        let registry = self.delegate.host.registry();
        let is_popup = registry.extensions.iter().any(|e| self.popup_url(e).is_some_and(|p| p == url));
        if is_popup {
            self.delegate.tabs.popups.borrow_mut().insert(id);
        }
    }

    /// A view was built for its first page.
    pub(crate) fn tab_created(&self, id: u32) {
        if let (true, Some(webview)) = (self.delegate.tabs.is_tab(id), self.webview(id)) {
            let tab = tab_json(id, &webview, &self.delegate.tabs);
            self.delegate.host.hub.event(None, "tabs.onCreated", json!([tab]));
        }
    }

    /// The UI showed view `id` (tabs.onActivated when it is another tab).
    pub(crate) fn tab_shown(&self, id: u32) {
        let tabs = &self.delegate.tabs;
        let previous = tabs.active();
        if !tabs.is_tab(id) || previous == id {
            return;
        }
        tabs.active.set(id);
        let info = json!({ "tabId": id, "windowId": WINDOW, "previousTabId": previous });
        self.delegate.host.hub.event(None, "tabs.onActivated", json!([info]));
    }

    pub(crate) fn tab_destroyed(&self, id: u32) {
        let was_tab = self.delegate.tabs.is_tab(id);
        self.delegate.tabs.forget(id);
        let hub = &self.delegate.host.hub;
        hub.forget_tab(id);
        if was_tab {
            hub.event(None, "tabs.onRemoved", json!([id, { "windowId": WINDOW, "isWindowClosing": false }]));
        }
    }

    // --- toolbar buttons ------------------------------------------------------------

    fn popup_url(&self, extension: &Extension) -> Option<String> {
        let action = extension.manifest.button()?;
        let state = self.extensions.buttons.get(&extension.uuid);
        let path = match state.and_then(|s| s.popup.clone()) {
            Some(path) => path,
            None => action.default_popup.clone()?,
        };
        (!path.is_empty()).then(|| format!("{}{}", extension.base_url(), path.trim_start_matches('/')))
    }

    /// One line per button: uuid, name, title, icon file, badge, badge colour,
    /// popup URL, separated by tabs (lw_engine_extension_buttons).
    pub(crate) fn buttons(&self, view: u32) -> String {
        let registry = self.delegate.host.registry();
        let mut lines = String::new();
        for extension in &registry.extensions {
            let Some(action) = extension.manifest.button() else { continue };
            let state = self.extensions.buttons.get(&extension.uuid);
            let title = state
                .and_then(|s| s.title.clone())
                .or_else(|| action.default_title.as_deref().map(|t| extension.messages.localize(t)))
                .unwrap_or_else(|| extension.name.clone());
            let icon = state
                .and_then(|s| s.icon.clone())
                .or_else(|| action.icon(32))
                .or_else(|| extension.manifest.icon(32).map(String::from))
                .and_then(|path| extension.file(&path))
                .map(|file| file.display().to_string())
                .unwrap_or_default();
            let badge = state
                .and_then(|s| s.badge.get(&view).or_else(|| s.badge.get(&0)).cloned())
                .unwrap_or_default();
            let color = state.map(|s| s.color).unwrap_or(0);
            let popup = self.popup_url(extension).unwrap_or_default();
            let fields = [extension.uuid.as_str(), &extension.name, &title, &icon, &badge, &format!("0x{color:08x}"), &popup];
            let line: Vec<String> = fields.iter().map(|f| f.replace(['\t', '\n'], " ")).collect();
            lines.push_str(&line.join("\t"));
            lines.push('\n');
        }
        lines
    }

    /// A click on a button without a popup: `action.onClicked` with the tab.
    pub(crate) fn button_clicked(&self, uuid: &str, view: u32) {
        let tab = self.webview(view).map(|w| tab_json(view, &w, &self.delegate.tabs)).unwrap_or(Value::Null);
        self.delegate.host.hub.event(Some(uuid), "action.onClicked", json!([tab, { "button": 0, "modifiers": [] }]));
    }

    /// Keyboard commands from the manifests: "uuid\tname\tshortcut\tdescription" lines.
    pub(crate) fn commands(&self) -> String {
        let registry = self.delegate.host.registry();
        let mut lines = String::new();
        for extension in &registry.extensions {
            let Some(commands) = extension.raw_manifest.get("commands").and_then(Value::as_object) else { continue };
            for (name, command) in commands {
                let keys = command.get("suggested_key");
                let shortcut = keys
                    .and_then(|k| k.get("linux").or_else(|| k.get("default")))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let description = command
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|d| extension.messages.localize(d))
                    .unwrap_or_default();
                let fields = [extension.uuid.as_str(), name, shortcut, &description];
                let line: Vec<String> = fields.iter().map(|f| f.replace(['\t', '\n'], " ")).collect();
                lines.push_str(&line.join("\t"));
                lines.push('\n');
            }
        }
        lines
    }

    /// A command's shortcut was pressed: `commands.onCommand` with the tab.
    pub(crate) fn command(&self, uuid: &str, name: &str, view: u32) {
        let tab = self.webview(view).map(|w| tab_json(view, &w, &self.delegate.tabs)).unwrap_or(Value::Null);
        self.delegate.host.hub.event(Some(uuid), "commands.onCommand", json!([name, tab]));
    }

    /// The options page of the extension with Firefox id `id`.
    pub(crate) fn options_url(&self, id: &str) -> String {
        let registry = self.delegate.host.registry();
        registry
            .extensions
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.manifest.options_page().map(|page| format!("{}{}", e.base_url(), page.trim_start_matches('/'))))
            .unwrap_or_default()
    }

    // --- calls ------------------------------------------------------------------------

    /// Answers one queued call.
    pub(crate) fn answer(&mut self, call: Call) {
        let registry = self.delegate.host.registry();
        let Some(extension) = registry.by_uuid(&call.caller.uuid) else {
            return call.reply.send(Err("the extension is gone".into()));
        };
        let args = &call.args;
        // The tab a call is about: its tabId, else the caller's tab, else the shown one.
        let caller_tab = args.get("callerTab").and_then(Value::as_u64).map(|t| t as u32);
        let target = args
            .get("tabId")
            .and_then(Value::as_u64)
            .map(|t| t as u32)
            .or(caller_tab.filter(|t| self.delegate.tabs.is_tab(*t)))
            .unwrap_or(self.delegate.tabs.active());
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(String::from);
        let result = match call.name.as_str() {
            "tabs.query" => Ok(self.query(args.get("info").unwrap_or(&Value::Null))),
            "tabs.get" => self.tab(target),
            // Content scripts ask hub-side; here an extension page: a tab of its own?
            "tabs.getCurrent" => match caller_tab {
                Some(tab) if self.delegate.tabs.is_tab(tab) => self.tab(tab),
                _ => Ok(Value::Null),
            },
            "tabs.create" => {
                let props = args.get("props").cloned().unwrap_or(Value::Null);
                let url = props.get("url").and_then(Value::as_str).unwrap_or("about:blank").to_string();
                self.open_tab(&url)
            }
            "tabs.duplicate" => match self.webview(target).and_then(|w| w.url()) {
                Some(url) => self.open_tab(url.as_str()),
                None => Err(format!("no tab {target}")),
            },
            "tabs.update" => {
                let props = args.get("props").cloned().unwrap_or(Value::Null);
                if let Some(url) = props.get("url").and_then(Value::as_str) {
                    use lumi_engine_common::Engine;
                    self.load(target, url);
                }
                if props.get("active").and_then(Value::as_bool) == Some(true) {
                    self.delegate.events.push(kind::VIEW_ACTIVATE, target);
                }
                self.tab(target)
            }
            "tabs.remove" => {
                let ids = args.get("tabIds").and_then(Value::as_array).cloned().unwrap_or_default();
                for id in ids.iter().filter_map(Value::as_u64) {
                    self.delegate.events.push(kind::CLOSE_REQUESTED, id as u32);
                }
                Ok(Value::Null)
            }
            "tabs.reload" => {
                if let Some(webview) = self.webview(target) {
                    webview.reload();
                }
                Ok(Value::Null)
            }
            "tabs.executeScript" | "scripting.executeScript" => {
                let mut files: Vec<String> = args
                    .get("files")
                    .and_then(Value::as_array)
                    .map(|list| list.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                files.extend(text("file"));
                match script_source(extension, &files, text("code")) {
                    Ok(code) => return self.run_injected(&registry, extension, target, &code, call),
                    Err(e) => Err(e),
                }
            }
            "tabs.insertCSS" | "scripting.insertCSS" => {
                let mut files: Vec<String> = args
                    .get("files")
                    .and_then(Value::as_array)
                    .map(|list| list.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                files.extend(text("file"));
                script_source(extension, &files, text("code")).and_then(|css| {
                    let webview = self.webview(target).ok_or_else(|| format!("no tab {target}"))?;
                    let css = Value::String(css);
                    webview.evaluate_javascript(
                        format!(
                            "(function () {{ const s = document.createElement('style'); s.textContent = {css}; \
                             (document.head || document.documentElement).appendChild(s); }})()"
                        ),
                        |_| {},
                    );
                    Ok(Value::Null)
                })
            }
            name if name.starts_with("action.") => self.button_call(extension, &name["action.".len()..], args),
            "runtime.openOptionsPage" => match extension.manifest.options_page() {
                Some(page) => self.open_tab(&format!("{}{}", extension.base_url(), page.trim_start_matches('/'))),
                None => Err("the extension has no options page".into()),
            },
            "notifications.create" => {
                let title = text("title").unwrap_or_default().replace(['\t', '\n'], " ");
                let message = text("message").unwrap_or_default().replace(['\t', '\n'], " ");
                self.delegate.events.push_text(kind::NOTIFY, self.delegate.tabs.active(), format!("{title}\t{message}"));
                Ok(json!(text("id").unwrap_or_else(|| format!("lumiweb-{}", extension.uuid))))
            }
            other => Err(format!("{other} is not supported in LumiWeb yet")),
        };
        call.reply.send(result);
    }

    fn tab(&self, id: u32) -> Result<Value, String> {
        match (self.delegate.tabs.is_tab(id), self.webview(id)) {
            (true, Some(webview)) => Ok(tab_json(id, &webview, &self.delegate.tabs)),
            _ => Err(format!("no tab {id}")),
        }
    }

    /// tabs.query: the tabs matching `info` (window filters: there is one window).
    fn query(&self, info: &Value) -> Value {
        let patterns: Vec<MatchPattern> = match info.get("url") {
            Some(Value::String(p)) => MatchPattern::parse(p).into_iter().collect(),
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).filter_map(|p| MatchPattern::parse(p).ok()).collect(),
            _ => Vec::new(),
        };
        let wants_url = info.get("url").is_some_and(|u| !u.is_null());
        let mut found = Vec::new();
        for id in 1..=self.views.len() as u32 {
            let Ok(tab) = self.tab(id) else { continue };
            if let Some(active) = info.get("active").and_then(Value::as_bool) {
                if tab["active"] != active {
                    continue;
                }
            }
            if let Some(status) = info.get("status").and_then(Value::as_str) {
                if tab["status"] != status {
                    continue;
                }
            }
            if wants_url && !patterns.iter().any(|p| p.matches(tab["url"].as_str().unwrap_or(""))) {
                continue;
            }
            found.push(tab);
        }
        Value::Array(found)
    }

    /// A new tab the UI adopts (VIEW_OPENED), like a page's window.open.
    fn open_tab(&mut self, url: &str) -> Result<Value, String> {
        use lumi_engine_common::Engine;
        let (width, height, scale) = self.delegate.default_size();
        let id = self.create_view(width, height, scale)?;
        self.load(id, url);
        self.delegate.events.push_text(kind::VIEW_OPENED, id, url.to_string());
        self.tab(id)
    }

    /// Runs code in a tab with the extension's API; replies with [its value].
    fn run_injected(&self, registry: &Registry, extension: &Extension, tab: u32, code: &str, call: Call) {
        let Some(webview) = self.webview(tab).filter(|_| self.delegate.tabs.is_tab(tab)) else {
            return call.reply.send(Err(format!("no tab {tab}")));
        };
        let reply = call.reply;
        webview.evaluate_javascript(registry.injected_script(extension, code), move |result| {
            reply.send(match result {
                Ok(value) => Ok(json!([to_json(value)])),
                Err(e) => Err(format!("the script failed: {e:?}")),
            });
        });
    }

    /// action.* (also browserAction.*, pageAction.*).
    fn button_call(&mut self, extension: &Extension, method: &str, args: &Value) -> Result<Value, String> {
        let tab = args.get("tabId").and_then(Value::as_u64).map(|t| t as u32).unwrap_or(0);
        let state = self.extensions.buttons.entry(extension.uuid.clone()).or_default();
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(String::from);
        let result = match method {
            "setBadgeText" => {
                match text("text").filter(|t| !t.is_empty()) {
                    Some(badge) => state.badge.insert(tab, badge),
                    None => state.badge.remove(&tab),
                };
                Value::Null
            }
            "getBadgeText" => json!(state.badge.get(&tab).or_else(|| state.badge.get(&0)).cloned().unwrap_or_default()),
            "setBadgeBackgroundColor" => {
                state.color = args.get("color").map(parse_color).unwrap_or(0);
                Value::Null
            }
            "setTitle" => {
                state.title = text("title");
                Value::Null
            }
            "getTitle" => {
                let fallback = extension.manifest.button().and_then(|a| a.default_title.clone()).unwrap_or_else(|| extension.name.clone());
                json!(state.title.clone().unwrap_or(fallback))
            }
            "setIcon" => {
                // A moz-extension URL of one of its files.
                state.icon = text("path").map(|url| match url.find("://").and_then(|s| url[s + 3..].find('/').map(|p| s + 3 + p)) {
                    Some(start) => url[start..].to_string(),
                    None => url,
                });
                Value::Null
            }
            "setPopup" => {
                state.popup = text("popup").map(|p| p.strip_prefix(&extension.base_url()).map(String::from).unwrap_or(p));
                Value::Null
            }
            "getPopup" => return Ok(json!(self.popup_url(extension).unwrap_or_default())),
            other => return Err(format!("action.{other} is not supported in LumiWeb yet")),
        };
        // getters change nothing.
        if method.starts_with("set") {
            self.delegate.events.push(kind::EXTENSIONS_CHANGED, 0);
        }
        Ok(result)
    }
}

/// The text of `files` (inside the extension) followed by `code`.
fn script_source(extension: &Extension, files: &[String], code: Option<String>) -> Result<String, String> {
    let mut source = String::new();
    for file in files {
        source.push_str(&extension.read_text(file.trim_start_matches('/'))?);
        source.push_str(";\n");
    }
    match code {
        Some(code) => source.push_str(&code),
        None if files.is_empty() => return Err("nothing to run: no code and no files".into()),
        None => {}
    }
    Ok(source)
}

/// A badge colour: "#rgb", "#rrggbb", or [r, g, b, a] → 0xRRGGBBAA.
fn parse_color(value: &Value) -> u32 {
    match value {
        Value::Array(parts) => {
            let c: Vec<u32> = parts.iter().map(|p| p.as_u64().unwrap_or(0).min(255) as u32).collect();
            match c.as_slice() {
                [r, g, b, a, ..] => r << 24 | g << 16 | b << 8 | a,
                [r, g, b] => r << 24 | g << 16 | b << 8 | 0xff,
                _ => 0,
            }
        }
        Value::String(text) => {
            let hex = text.trim_start_matches('#');
            let hex = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect() } else { hex.to_string() };
            u32::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 6).map(|rgb| rgb << 8 | 0xff).unwrap_or(0)
        }
        _ => 0,
    }
}

/// A script's value as JSON (DOM objects become null).
fn to_json(value: JSValue) -> Value {
    match value {
        JSValue::Boolean(b) => json!(b),
        JSValue::Number(n) => json!(n),
        JSValue::String(s) => json!(s),
        JSValue::Array(items) => Value::Array(items.into_iter().map(to_json).collect()),
        JSValue::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, to_json(v))).collect::<Map<_, _>>()),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge_colors() {
        assert_eq!(parse_color(&json!("#f00")), 0xff0000ff);
        assert_eq!(parse_color(&json!("#336699")), 0x336699ff);
        assert_eq!(parse_color(&json!([1, 2, 3, 4])), 0x01020304);
        assert_eq!(parse_color(&json!("red")), 0);
    }
}
