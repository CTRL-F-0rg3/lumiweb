//! Per-domain settings ("may this site run JavaScript?"), shared by everything in
//! the engine process: engine-servo writes them (from the UI, `lw_engine_set_site_setting`)
//! and reads them for network decisions; the patched servo-script reads them where
//! Servo has no switch of its own (scripting, canvas read-back, clipboard, WebRTC).
//!
//! A setting is a small integer under a key, for a domain. Lookups walk from the
//! host up its parent domains ("a.b.example.com", "b.example.com", "example.com")
//! and end at the global default (domain ""), so one setting covers a whole site.
//! The keys live in [`key`], the values in [`ALLOW`]/[`BLOCK`]/[`ASK`].

use std::collections::HashMap;
use std::sync::RwLock;

/// No setting: use the built-in default of that key.
pub const DEFAULT: i32 = 0;
pub const ALLOW: i32 = 1;
pub const BLOCK: i32 = 2;
/// Ask the user each time (permissions).
pub const ASK: i32 = 3;

/// Keys known to the engine. The UI may store more; unknown keys are kept but unused.
pub mod key {
    pub const JAVASCRIPT: &str = "js";
    /// Built-in ad and tracker blocker: BLOCK = turned off for the site.
    pub const BLOCKER: &str = "blocker";
    /// Reading pixels back from a canvas (fingerprinting).
    pub const CANVAS: &str = "canvas";
    /// navigator.clipboard (the user's own Ctrl+C/V always works).
    pub const CLIPBOARD: &str = "clipboard";
    pub const WEBRTC: &str = "webrtc";
    pub const CAMERA: &str = "camera";
    pub const MICROPHONE: &str = "microphone";
    pub const GEOLOCATION: &str = "geolocation";
    pub const NOTIFICATIONS: &str = "notifications";
}

static SETTINGS: RwLock<Option<HashMap<String, HashMap<String, i32>>>> = RwLock::new(None);

/// Sets `key` for `domain` ("" = every site without its own value). DEFAULT removes it.
pub fn set(domain: &str, key: &str, value: i32) {
    let domain = normalize(domain);
    let mut guard = SETTINGS.write().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if value == DEFAULT {
        if let Some(site) = map.get_mut(&domain) {
            site.remove(key);
            if site.is_empty() {
                map.remove(&domain);
            }
        }
    } else {
        map.entry(domain).or_default().insert(key.to_string(), value);
    }
}

/// Forgets every setting.
pub fn clear() {
    *SETTINGS.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The value for `host` (a host name or a whole URL), or DEFAULT.
pub fn get(host: &str, key: &str) -> i32 {
    let guard = SETTINGS.read().unwrap_or_else(|e| e.into_inner());
    let Some(map) = guard.as_ref() else { return DEFAULT };
    let host = normalize(host);
    let mut domain = host.as_str();
    loop {
        if let Some(value) = map.get(domain).and_then(|site| site.get(key)) {
            return *value;
        }
        if domain.is_empty() {
            return DEFAULT;
        }
        domain = domain.split_once('.').map(|(_, parent)| parent).unwrap_or("");
    }
}

/// Is `key` blocked for `host`? `blocked_by_default` decides for DEFAULT (and ASK,
/// which only permission prompts understand).
pub fn blocked(host: &str, key: &str, blocked_by_default: bool) -> bool {
    match get(host, key) {
        ALLOW => false,
        BLOCK => true,
        _ => blocked_by_default,
    }
}

/// "https://www.Example.com:8080/x" or "www.example.com" -> "example.com".
pub fn normalize(host: &str) -> String {
    let rest = host.split_once("://").map(|(_, r)| r).unwrap_or(host);
    let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
    let rest = rest.rsplit_once('@').map(|(_, h)| h).unwrap_or(rest);
    let rest = match rest.find(']') {
        Some(end) if rest.starts_with('[') => &rest[..=end],     // IPv6: [::1]:80
        _ => rest.split(':').next().unwrap_or(rest),
    };
    let lower = rest.trim_end_matches('.').to_ascii_lowercase();
    lower.strip_prefix("www.").map(String::from).unwrap_or(lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_walk_up_to_the_default() {
        set("", key::WEBRTC, BLOCK);
        set("example.com", key::JAVASCRIPT, BLOCK);
        set("www.Example.com", key::CANVAS, ALLOW);
        assert_eq!(get("https://a.b.example.com/x", key::JAVASCRIPT), BLOCK);
        assert_eq!(get("example.com", key::CANVAS), ALLOW);
        assert_eq!(get("other.org", key::JAVASCRIPT), DEFAULT);
        assert_eq!(get("other.org", key::WEBRTC), BLOCK);
        assert!(blocked("other.org", key::JAVASCRIPT, false) == false);
        set("example.com", key::JAVASCRIPT, DEFAULT);
        assert_eq!(get("example.com", key::JAVASCRIPT), DEFAULT);
        assert_eq!(normalize("http://user@[::1]:80/"), "[::1]");
    }
}
