//! Add-ons: finding Firefox extensions on addons.mozilla.org (AMO), installing
//! them into `<profile>/extensions`, and managing what is installed there.
//!
//! The engine runs what is in that folder (native/webext); this module only puts
//! files in place — one unpacked folder per extension, a file named `disabled` in
//! it switches it off — the same layout `next/extensions.sh` uses. After a change
//! the UI asks the engine to reload its extensions (lw_engine_reload_extensions).
//!
//! Searching and installing run on a thread each; the UI polls `ldb_addons_changes`
//! (and is woken like for downloads) and reads `ldb_addons_results` /
//! `ldb_addons_status`.
//!
//! Installing: the .xpi comes from AMO's own download URL over HTTPS and must
//! match the SHA-256 AMO lists for it; it is unpacked with every path checked to
//! stay inside the new folder, and only folders with a readable manifest.json are
//! kept. Mozilla's signature is not checked (AMO over HTTPS is the source of trust).

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{give_set, text, ResultSet};

const AMO_SEARCH: &str = "https://addons.mozilla.org/api/v5/addons/search/";
const USER_AGENT: &str = "LumiWeb (Firefox-compatible add-ons)";
/// Biggest .xpi accepted, and biggest unpacked size.
const MAX_XPI: u64 = 64 * 1024 * 1024;
const MAX_UNPACKED: u64 = 256 * 1024 * 1024;

/// What the last install did (`ldb_addons_status`).
pub const IDLE: u32 = 0;
pub const SEARCHING: u32 = 1;
pub const INSTALLING: u32 = 2;
pub const INSTALLED: u32 = 3;
pub const FAILED: u32 = 4;

/// One search result.
#[derive(Clone, Default)]
struct Found {
    guid: String,
    slug: String,
    name: String,
    summary: String,
    users: i64,
    rating: f64,
    xpi_url: String,
    sha256: String,
    version: String,
    size: i64,
    /// API permissions and host permissions, one per line.
    permissions: String,
    recommended: bool,
}

struct Addons {
    dir: PathBuf,
    wake: Option<extern "C" fn()>,
    changes: AtomicU32,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    status: u32,
    message: String,
    results: Vec<Found>,
    /// Bumped by each search, so an older answer arriving late is dropped.
    search_id: u64,
}

static ADDONS: OnceLock<Addons> = OnceLock::new();

/// Called by ldb_open.
pub(crate) fn start(profile: &Path, wake: usize) {
    let wake = if wake == 0 { None } else { Some(unsafe { std::mem::transmute::<usize, extern "C" fn()>(wake) }) };
    let dir = std::env::var_os("LUMIWEB_EXTENSIONS").map(PathBuf::from).unwrap_or_else(|| profile.join("extensions"));
    let _ = ADDONS.set(Addons { dir, wake, changes: AtomicU32::new(1), state: Mutex::new(State::default()) });
}

impl Addons {
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Relaxed);
        if let Some(wake) = self.wake {
            wake();
        }
    }

    fn set_status(&self, status: u32, message: impl Into<String>) {
        {
            let mut state = self.state.lock().unwrap();
            state.status = status;
            state.message = message.into();
        }
        self.changed();
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent(USER_AGENT)
        .build()
}

// --- searching -------------------------------------------------------------------------

/// A field AMO gives either as a string or as {"pl": …, "en-US": …}. A missing
/// translation comes as `"pl": null` with `"_default": "en-US"` naming the original.
fn localized(value: &Value, language: &str) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            let text = |key: &str| map.get(key).and_then(Value::as_str).filter(|t| !t.is_empty());
            text(language)
                .or_else(|| map.get("_default").and_then(Value::as_str).and_then(text))
                .or_else(|| text("en-US"))
                .or_else(|| map.iter().filter(|(k, _)| *k != "_default").find_map(|(_, v)| v.as_str()))
                .unwrap_or("")
                .to_string()
        }
        _ => String::new(),
    }
}

fn parse_results(json: &Value, language: &str) -> Vec<Found> {
    let Some(results) = json.get("results").and_then(Value::as_array) else { return Vec::new() };
    results
        .iter()
        .filter(|r| r.get("type").and_then(Value::as_str) == Some("extension"))
        .filter_map(|r| {
            let version = r.get("current_version")?;
            let file = version.get("file")?;
            let list = |key: &str| -> Vec<String> {
                file.get(key)
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default()
            };
            let mut permissions = list("permissions");
            permissions.extend(list("host_permissions"));
            let recommended = r
                .get("promoted")
                .and_then(Value::as_array)
                .is_some_and(|p| p.iter().any(|x| x.get("category").and_then(Value::as_str) == Some("recommended")));
            Some(Found {
                guid: r.get("guid")?.as_str()?.to_string(),
                slug: r.get("slug")?.as_str()?.to_string(),
                name: localized(r.get("name")?, language),
                summary: localized(r.get("summary").unwrap_or(&Value::Null), language),
                users: r.get("average_daily_users").and_then(Value::as_i64).unwrap_or(0),
                rating: r.get("ratings").and_then(|x| x.get("average")).and_then(Value::as_f64).unwrap_or(0.0),
                xpi_url: file.get("url")?.as_str()?.to_string(),
                sha256: file
                    .get("hash")
                    .and_then(Value::as_str)
                    .and_then(|h| h.strip_prefix("sha256:"))
                    .unwrap_or("")
                    .to_string(),
                version: version.get("version").and_then(Value::as_str).unwrap_or("").to_string(),
                size: file.get("size").and_then(Value::as_i64).unwrap_or(0),
                permissions: permissions.join("\n"),
                recommended,
            })
        })
        .collect()
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Starts a search on AMO (an empty query lists the recommended extensions).
#[no_mangle]
pub unsafe extern "C" fn ldb_addons_search(query: *const u8, len: usize, language: *const u8, language_len: usize) {
    let Some(a) = ADDONS.get() else { return };
    let query = text(query, len).trim().to_string();
    let language = text(language, language_len).to_string();
    let id = {
        let mut state = a.state.lock().unwrap();
        state.search_id += 1;
        state.status = SEARCHING;
        state.message.clear();
        state.search_id
    };
    a.changed();
    std::thread::spawn(move || {
        let lang = if language.is_empty() { "en-US".to_string() } else { language };
        let url = if query.is_empty() {
            format!("{AMO_SEARCH}?type=extension&app=firefox&promoted=recommended&sort=users&page_size=30&lang={}", percent_encode(&lang))
        } else {
            format!("{AMO_SEARCH}?q={}&type=extension&app=firefox&page_size=30&lang={}", percent_encode(&query), percent_encode(&lang))
        };
        let answer = agent()
            .get(&url)
            .call()
            .map_err(|e| e.to_string())
            .and_then(|r| r.into_string().map_err(|e| e.to_string()))
            .and_then(|body| serde_json::from_str::<Value>(&body).map_err(|e| e.to_string()));
        let mut state = a.state.lock().unwrap();
        if state.search_id != id {
            return; // a newer search is running
        }
        match answer {
            Ok(json) => {
                state.results = parse_results(&json, &lang);
                state.status = IDLE;
                state.message.clear();
            }
            Err(e) => {
                state.results.clear();
                state.status = FAILED;
                state.message = format!("Nie udało się połączyć z addons.mozilla.org: {e}");
            }
        }
        drop(state);
        a.changed();
    });
}

/// Columns: 0 guid, 1 slug, 2 name, 3 summary, 4 daily users, 5 rating (0–5),
/// 6 version, 7 size in bytes, 8 permissions (one per line), 9 recommended (0/1),
/// 10 installed (0/1).
#[no_mangle]
pub extern "C" fn ldb_addons_results() -> u32 {
    let Some(a) = ADDONS.get() else { return give_set(ResultSet::new(Vec::new())) };
    let installed = installed_ids(&a.dir);
    let rows = a
        .state
        .lock()
        .unwrap()
        .results
        .iter()
        .map(|f| {
            vec![
                f.guid.clone(),
                f.slug.clone(),
                f.name.clone(),
                f.summary.clone(),
                f.users.to_string(),
                format!("{:.1}", f.rating),
                f.version.clone(),
                f.size.to_string(),
                f.permissions.clone(),
                (f.recommended as u8).to_string(),
                (installed.contains(&f.guid) as u8).to_string(),
            ]
        })
        .collect();
    give_set(ResultSet::new(rows))
}

#[no_mangle]
pub extern "C" fn ldb_addons_changes() -> u32 {
    ADDONS.get().map_or(0, |a| a.changes.load(Ordering::Relaxed))
}

/// One of IDLE, SEARCHING, INSTALLING, INSTALLED, FAILED.
#[no_mangle]
pub extern "C" fn ldb_addons_status() -> u32 {
    ADDONS.get().map_or(IDLE, |a| a.state.lock().unwrap().status)
}

/// What the last search or install said (an error, or the installed name).
#[no_mangle]
pub extern "C" fn ldb_addons_message() -> *const std::ffi::c_char {
    let message = ADDONS.get().map(|a| a.state.lock().unwrap().message.clone()).unwrap_or_default();
    crate::give_text(&message)
}

// --- installing ------------------------------------------------------------------------

/// Installs search result `guid` (it must be in the current results).
#[no_mangle]
pub unsafe extern "C" fn ldb_addon_install(guid: *const u8, len: usize) {
    let Some(a) = ADDONS.get() else { return };
    let guid = text(guid, len).to_string();
    let Some(found) = a.state.lock().unwrap().results.iter().find(|f| f.guid == guid).cloned() else { return };
    a.set_status(INSTALLING, found.name.clone());
    std::thread::spawn(move || match install(&a.dir, &found) {
        Ok(()) => a.set_status(INSTALLED, found.name.clone()),
        Err(e) => a.set_status(FAILED, format!("{}: {e}", found.name)),
    });
}

fn install(dir: &Path, found: &Found) -> Result<(), String> {
    if !found.xpi_url.starts_with("https://addons.mozilla.org/") {
        return Err("adres pliku spoza addons.mozilla.org".into());
    }
    let response = agent().get(&found.xpi_url).call().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    response.into_reader().take(MAX_XPI + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_XPI {
        return Err("plik jest za duży".into());
    }
    if found.sha256.is_empty() {
        return Err("AMO nie podało sumy kontrolnej".into());
    }
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if !digest.eq_ignore_ascii_case(&found.sha256) {
        return Err("suma SHA-256 pobranego pliku się nie zgadza".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let folder = folder_name(&found.slug);
    if folder.is_empty() {
        return Err("zła nazwa dodatku".into());
    }
    let target = dir.join(&folder);
    let staging = dir.join(format!(".{folder}.new"));
    let _ = std::fs::remove_dir_all(&staging);
    let unpacked = unpack(&bytes, &staging).and_then(|_| {
        let manifest = std::fs::read_to_string(staging.join("manifest.json")).map_err(|_| "brak manifest.json".to_string())?;
        serde_json::from_str::<Value>(&strip_json_comments(&manifest)).map_err(|e| format!("manifest.json: {e}"))?;
        Ok(())
    });
    if let Err(e) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    // Replacing an older version keeps it switched off if it was.
    let was_disabled = target.join("disabled").exists();
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(&staging, &target).map_err(|e| e.to_string())?;
    if was_disabled {
        let _ = std::fs::write(target.join("disabled"), b"");
    }
    // Where it came from, for updates and the AMO page.
    let source = serde_json::json!({ "guid": found.guid, "slug": found.slug, "version": found.version });
    let _ = std::fs::write(target.join(".lumiweb-source.json"), source.to_string());
    Ok(())
}

/// Unpacks a zip into `dest`, refusing paths that leave it and oversized content.
fn unpack(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| format!("zły plik .xpi: {e}"))?;
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(relative) = entry.enclosed_name() else { return Err(format!("niebezpieczna ścieżka: {}", entry.name())) };
        if relative.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(format!("niebezpieczna ścieżka: {}", entry.name()));
        }
        let path = dest.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
            continue;
        }
        total += entry.size();
        if total > MAX_UNPACKED {
            return Err("rozpakowany dodatek jest za duży".into());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        let mut buffer = Vec::new();
        entry.by_ref().take(MAX_UNPACKED).read_to_end(&mut buffer).map_err(|e| e.to_string())?;
        out.write_all(&buffer).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A folder name: lower case, [a-z0-9._-] (as extensions.sh makes them).
fn folder_name(name: &str) -> String {
    let lowered: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '-' })
        .collect();
    lowered.trim_matches(|c| c == '-' || c == '.').to_string()
}

/// manifest.json may contain // comments on their own lines (Firefox allows them).
fn strip_json_comments(text: &str) -> String {
    text.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n")
}

// --- what is installed -----------------------------------------------------------------

struct Installed {
    folder: String,
    id: String,
    name: String,
    version: String,
    description: String,
    enabled: bool,
    icon: String,
    options: String,
    slug: String,
}

/// A manifest field, with __MSG_name__ resolved from the default locale.
fn resolve(folder: &Path, manifest: &Value, value: &str) -> String {
    let Some(key) = value.strip_prefix("__MSG_").and_then(|v| v.strip_suffix("__")) else { return value.to_string() };
    let locales: Vec<String> = ["pl", "pl_PL"]
        .iter()
        .map(|s| s.to_string())
        .chain(manifest.get("default_locale").and_then(Value::as_str).map(String::from))
        .collect();
    for locale in locales {
        let Ok(text) = std::fs::read_to_string(folder.join("_locales").join(&locale).join("messages.json")) else { continue };
        let Ok(messages) = serde_json::from_str::<Value>(&text) else { continue };
        if let Some(Value::Object(map)) = Some(messages) {
            if let Some(entry) = map.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v) {
                if let Some(message) = entry.get("message").and_then(Value::as_str) {
                    return message.to_string();
                }
            }
        }
    }
    value.to_string()
}

fn read_installed(dir: &Path) -> Vec<Installed> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut list: Vec<Installed> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .filter_map(|folder| {
            let text = std::fs::read_to_string(folder.join("manifest.json")).ok()?;
            let manifest: Value = serde_json::from_str(&strip_json_comments(&text)).ok()?;
            let field = |key: &str| manifest.get(key).and_then(Value::as_str).unwrap_or("").to_string();
            let id = manifest
                .pointer("/browser_specific_settings/gecko/id")
                .or_else(|| manifest.pointer("/applications/gecko/id"))
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| folder.file_name().unwrap().to_string_lossy().into_owned());
            // The biggest icon up to 64 px.
            let icon = manifest
                .get("icons")
                .and_then(Value::as_object)
                .and_then(|icons| {
                    let mut sizes: Vec<(u32, &str)> =
                        icons.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?))).collect();
                    sizes.sort();
                    sizes.iter().rev().find(|(s, _)| *s <= 64).or(sizes.first()).map(|(_, p)| p.trim_start_matches('/').to_string())
                })
                .map(|p| folder.join(p).to_string_lossy().into_owned())
                .unwrap_or_default();
            let options = manifest
                .pointer("/options_ui/page")
                .or_else(|| manifest.get("options_page"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let slug = std::fs::read_to_string(folder.join(".lumiweb-source.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v.get("slug").and_then(Value::as_str).map(String::from))
                .unwrap_or_default();
            Some(Installed {
                folder: folder.file_name()?.to_string_lossy().into_owned(),
                id,
                name: resolve(&folder, &manifest, &field("name")),
                version: field("version"),
                description: resolve(&folder, &manifest, &field("description")),
                enabled: !folder.join("disabled").exists(),
                icon,
                options,
                slug,
            })
        })
        .collect();
    list.sort_by_key(|i| i.name.to_lowercase());
    list
}

fn installed_ids(dir: &Path) -> Vec<String> {
    read_installed(dir).into_iter().map(|i| i.id).collect()
}

/// Columns: 0 folder, 1 id, 2 name, 3 version, 4 description, 5 enabled (0/1),
/// 6 icon file ("" = none), 7 options page (path in the extension, "" = none),
/// 8 AMO slug ("" = not from AMO).
#[no_mangle]
pub extern "C" fn ldb_addons_installed() -> u32 {
    let Some(a) = ADDONS.get() else { return give_set(ResultSet::new(Vec::new())) };
    let rows = read_installed(&a.dir)
        .into_iter()
        .map(|i| {
            vec![i.folder, i.id, i.name, i.version, i.description, (i.enabled as u8).to_string(), i.icon, i.options, i.slug]
        })
        .collect();
    give_set(ResultSet::new(rows))
}

/// The extension folder `folder` inside the extensions directory, if it is one.
fn installed_folder(a: &Addons, folder: &str) -> Option<PathBuf> {
    if folder.is_empty() || folder.contains('/') || folder.starts_with('.') {
        return None;
    }
    let path = a.dir.join(folder);
    path.join("manifest.json").is_file().then_some(path)
}

/// Switches an installed extension on (1) or off (0).
#[no_mangle]
pub unsafe extern "C" fn ldb_addon_set_enabled(folder: *const u8, len: usize, enabled: u32) {
    let Some(a) = ADDONS.get() else { return };
    let Some(path) = installed_folder(a, text(folder, len)) else { return };
    let flag = path.join("disabled");
    let _ = if enabled != 0 { std::fs::remove_file(flag) } else { std::fs::write(flag, b"") };
    a.changed();
}

/// Removes an installed extension (its files; its stored data stays in the profile).
#[no_mangle]
pub unsafe extern "C" fn ldb_addon_remove(folder: *const u8, len: usize) {
    let Some(a) = ADDONS.get() else { return };
    let Some(path) = installed_folder(a, text(folder, len)) else { return };
    let _ = std::fs::remove_dir_all(path);
    a.changed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names_and_localized_fields() {
        assert_eq!(folder_name("Dark Reader"), "dark-reader");
        assert_eq!(folder_name("../x"), "x");
        assert_eq!(localized(&serde_json::json!({"pl": "Ciemny", "en-US": "Dark"}), "pl"), "Ciemny");
        assert_eq!(localized(&serde_json::json!({"de": "Dunkel"}), "pl"), "Dunkel");
        assert_eq!(localized(&serde_json::json!("Plain"), "pl"), "Plain");
    }

    #[test]
    fn search_results_are_parsed() {
        let json = serde_json::json!({ "results": [{
            "type": "extension", "guid": "addon@darkreader.org", "slug": "darkreader",
            "name": {"pl": "Dark Reader"}, "summary": {"en-US": "Dark mode", "pl": null, "_default": "en-US"},
            "average_daily_users": 10, "ratings": {"average": 4.5},
            "promoted": [{"category": "recommended"}],
            "current_version": { "version": "4.9", "file": {
                "url": "https://addons.mozilla.org/firefox/downloads/file/1/darkreader.xpi",
                "hash": "sha256:abc", "size": 5, "permissions": ["tabs", "<all_urls>"], "host_permissions": []
            }}
        }, { "type": "statictheme", "guid": "t", "slug": "t", "name": "T", "current_version": {"file": {"url": "x"}} }]});
        let found = parse_results(&json, "pl");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Dark Reader");
        assert_eq!(found[0].sha256, "abc");
        assert_eq!(found[0].permissions, "tabs\n<all_urls>");
        assert!(found[0].recommended);
    }

    #[test]
    fn unpacking_refuses_escaping_paths() {
        let mut bytes = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut bytes));
            zip.start_file("../evil.txt", zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(b"x").unwrap();
            zip.finish().unwrap();
        }
        let dest = std::env::temp_dir().join(format!("lumicore-unpack-{}", std::process::id()));
        assert!(unpack(&bytes, &dest).is_err());
        let _ = std::fs::remove_dir_all(&dest);
    }
}
