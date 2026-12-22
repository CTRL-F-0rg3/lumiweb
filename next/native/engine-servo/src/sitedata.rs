//! Data sites keep in the browser (cookies, localStorage, sessionStorage), for the
//! UI's cookie rules (ui/browser/cookies.xro). Built on Servo's `SiteDataManager`;
//! no Servo patch needed.
//!
//! Sites are registrable domains ("onet.pl"), as Servo groups them. Results go to
//! the UI as text, one line per item and tab-separated fields (see lumi_engine.h).

use servo::{CookieSource, Servo, StorageType};
use url::Url;

/// Every site with data: "site\ttypes" lines, types as LW_DATA_* bits.
pub fn list(servo: &Servo) -> String {
    let mut out = String::new();
    for site in servo.site_data_manager().site_data(StorageType::all()) {
        out.push_str(&format!("{}\t{}\n", site.name(), site.storage_types().bits()));
    }
    out
}

pub fn clear(servo: &Servo, site: &str, types: u32) {
    let types = StorageType::from_bits_truncate(types as u8);
    if site.is_empty() || types.is_empty() {
        return;
    }
    servo.site_data_manager().clear_site_data(&[site], types);
}

/// The addresses whose cookies stand for a site: the bare domain and "www.", where
/// most host-only cookies of a site live.
fn urls_of(site: &str) -> Vec<Url> {
    [format!("https://{site}/"), format!("https://www.{site}/")]
        .iter()
        .filter_map(|u| Url::parse(u).ok())
        .collect()
}

fn cookies_of(servo: &Servo, site: &str) -> Vec<(Url, cookie::Cookie<'static>)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for url in urls_of(site) {
        for cookie in servo.site_data_manager().cookies_for_url(url.clone(), CookieSource::HTTP) {
            let key = (cookie.name().to_string(), cookie.domain().map(String::from), cookie.path().map(String::from));
            if seen.insert(key) {
                out.push((url.clone(), cookie));
            }
        }
    }
    out
}

/// Cookies of a site: "name\tdomain\tpath\texpires\tflags\tvalue" lines; expires
/// in Unix seconds (0 = until the browser closes), flags 1 = Secure, 2 = HttpOnly,
/// value cut to 80 bytes.
pub fn cookies(servo: &Servo, site: &str) -> String {
    let mut out = String::new();
    for (url, c) in cookies_of(servo, site) {
        let expires = c.expires_datetime().map(|t| t.unix_timestamp()).unwrap_or(0);
        let flags = c.secure().unwrap_or(false) as u32 | (c.http_only().unwrap_or(false) as u32) << 1;
        let mut value = c.value().to_string();
        if value.len() > 80 {
            let mut cut = 80;
            while !value.is_char_boundary(cut) {
                cut -= 1;
            }
            value.truncate(cut);
            value.push('…');
        }
        let domain = c.domain().map(String::from).unwrap_or_else(|| url.host_str().unwrap_or("").to_string());
        out.push_str(&format!("{}\t{}\t{}\t{}\t{}\t{}\n", c.name(), domain, c.path().unwrap_or("/"), expires, flags, value));
    }
    out
}

/// Shortens every cookie of `site` that would live longer than `max_seconds` from
/// now to exactly that. Returns how many changed.
pub fn limit(servo: &Servo, site: &str, max_seconds: i64) -> u32 {
    if max_seconds <= 0 {
        return 0;
    }
    let limit = cookie::time::OffsetDateTime::now_utc() + cookie::time::Duration::seconds(max_seconds);
    let mut changed = 0;
    for (url, mut c) in cookies_of(servo, site) {
        match c.expires_datetime() {
            Some(t) if t > limit => {}
            _ => continue,      // a session cookie, or short enough
        }
        c.set_max_age(cookie::time::Duration::seconds(max_seconds));
        c.set_expires(limit);
        servo.site_data_manager().set_cookie_for_url(url, c, None);
        changed += 1;
    }
    changed
}
