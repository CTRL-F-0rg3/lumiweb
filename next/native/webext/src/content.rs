//! Content scripts: one generated JavaScript per extension, which the engine runs in
//! every page (Servo: a UserScript). It carries the extension's scripts and CSS and
//! decides in the page whether they apply, using the match patterns turned into
//! regular expressions (pattern.rs).
//!
//! Each content-script entry's files run together in one function that receives
//! `browser` and `chrome` (content_api.js), so the page never sees those objects.
//! Unlike Firefox there is no separate "isolated world": extension code shares the
//! page's globals.

use serde_json::{json, Value};

use crate::manifest::ContentScript;
use crate::pattern::{glob_regex, MatchPattern};
use crate::Extension;

const API: &str = include_str!("content_api.js");

/// The script for `extension`. Every extension gets one, even without content
/// scripts: it also gives the extension's own pages their API.
pub fn script(extension: &Extension, language: &str) -> String {
    let mut groups = Vec::new();
    for entry in &extension.manifest.content_scripts {
        match group(extension, entry) {
            Ok(Some(g)) => groups.push(g),
            Ok(None) => {}
            Err(e) => eprintln!("lumiweb: extension {}: {e}", extension.name),
        }
    }
    let ext = json!({
        "id": extension.id,
        "uuid": extension.uuid,
        "name": extension.name,
        "base": extension.base_url(),
        "language": language,
        "manifest": extension.raw_manifest,
        "messages": Value::Object(extension.messages.table.clone()),
    });
    format!(
        "(function () {{\n\
         const EXT = {ext};\n\
         {API}\n\
         const api = lumiwebMakeApi(EXT);\n\
         if (location.protocol === 'moz-extension:') {{\n\
             // The extension's own pages (options, popup) get the API as globals.\n\
             if (location.host === EXT.uuid) {{ window.browser = api.browser; window.chrome = api.chrome; }}\n\
             return;\n\
         }}\n\
         const GROUPS = [{groups}];\n\
         {RUNNER}\n\
         }})();\n",
        groups = groups.join(",\n"),
    )
}

/// One `content_scripts` entry as a JavaScript object literal.
fn group(extension: &Extension, entry: &ContentScript) -> Result<Option<String>, String> {
    if entry.js.is_empty() && entry.css.is_empty() {
        return Ok(None);
    }
    let patterns = |list: &[String]| -> Result<Vec<String>, String> {
        list.iter().map(|p| MatchPattern::parse(p).map(|m| m.source)).collect()
    };
    let globs = |list: &[String]| -> Vec<String> { list.iter().map(|g| glob_regex(g)).collect() };
    let mut css = String::new();
    for file in &entry.css {
        css.push_str(&extension.read_text(file)?);
        css.push('\n');
    }
    let mut js = String::new();
    for file in &entry.js {
        js.push_str(&extension.read_text(file)?);
        js.push_str(";\n");
    }
    let meta = json!({
        "matches": patterns(&entry.matches)?,
        "excludeMatches": patterns(&entry.exclude_matches)?,
        "includeGlobs": globs(&entry.include_globs),
        "excludeGlobs": globs(&entry.exclude_globs),
        "allFrames": entry.all_frames,
        "runAt": entry.run_at.as_str(),
        "css": css,
    });
    // The code goes in as a function, not a string: no eval, and syntax errors show
    // up with the extension's name in the console.
    Ok(Some(format!("Object.assign({meta}, {{ js: function (browser, chrome) {{\n{js}\n}} }})")))
}

const RUNNER: &str = r#"
const href = location.href.split('#')[0];
const isTop = window.top === window;
const any = (list, text) => list.some(source => new RegExp(source).test(text));
for (const g of GROUPS) {
    if (!g.allFrames && !isTop) continue;
    if (!any(g.matches, href) || any(g.excludeMatches, href)) continue;
    if (g.includeGlobs.length && !any(g.includeGlobs, href)) continue;
    if (any(g.excludeGlobs, href)) continue;
    if (g.css) {
        const style = document.createElement('style');
        style.dataset.lumiwebExtension = EXT.id;
        style.textContent = g.css;
        (document.head || document.documentElement).appendChild(style);
    }
    const run = () => {
        try { g.js.call(window, api.browser, api.chrome); }
        catch (e) { console.error('[' + EXT.name + ']', e); }
    };
    if (g.runAt === 'document_start') {
        run();
    } else if (document.readyState === 'loading') {
        const later = g.runAt === 'document_end' ? run : () => setTimeout(run, 0);
        document.addEventListener('DOMContentLoaded', later, { once: true });
    } else {
        g.runAt === 'document_end' ? run() : setTimeout(run, 0);
    }
}
"#;
