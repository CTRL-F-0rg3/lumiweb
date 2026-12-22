//! Match patterns (`*://*.example.com/*`, `<all_urls>`) and globs, the way
//! WebExtensions use them to say which pages a content script runs on.
//!
//! <https://developer.mozilla.org/docs/Mozilla/Add-ons/WebExtensions/Match_patterns>
//!
//! Each pattern becomes a regular expression over the URL without its fragment.
//! The same expression is used in Rust and handed to the content-script loader in
//! JavaScript (see content.rs), so both sides agree on what matches.

use regex::Regex;

/// Schemes `<all_urls>` covers in Firefox.
const ALL_URLS_SCHEMES: &str = "https?|wss?|ftp|file|data";
/// Schemes `*` covers in Firefox.
const STAR_SCHEMES: &str = "https?|wss?";

/// A parsed match pattern: its regular expression source.
#[derive(Debug, Clone)]
pub struct MatchPattern {
    pub source: String,
    regex: Regex,
}

impl MatchPattern {
    pub fn parse(pattern: &str) -> Result<MatchPattern, String> {
        let source = pattern_regex(pattern).ok_or_else(|| format!("invalid match pattern: {pattern}"))?;
        let regex = Regex::new(&source).map_err(|e| format!("{pattern}: {e}"))?;
        Ok(MatchPattern { source, regex })
    }

    /// `url` may include a fragment; it is ignored.
    pub fn matches(&self, url: &str) -> bool {
        self.regex.is_match(strip_fragment(url))
    }
}

/// A glob (`include_globs`/`exclude_globs`): `*` any run, `?` one character,
/// over the whole URL.
pub fn glob_regex(glob: &str) -> String {
    let mut out = String::from("^");
    for c in glob.chars() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            c => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    out.push('$');
    out
}

fn strip_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

fn pattern_regex(pattern: &str) -> Option<String> {
    if pattern == "<all_urls>" {
        return Some(format!("^({ALL_URLS_SCHEMES}):"));
    }
    let (scheme, rest) = pattern.split_once("://")?;
    let scheme_re = match scheme {
        "*" => STAR_SCHEMES.to_string(),
        "http" | "https" | "ws" | "wss" | "ftp" | "file" | "data" | "moz-extension" => regex::escape(scheme),
        _ => return None,
    };
    // file:///path has an empty host.
    let (host, path) = match rest.find('/') {
        Some(slash) => (&rest[..slash], &rest[slash..]),
        None => return None,
    };
    let host_re = if host == "*" {
        "[^/]*".to_string()
    } else if let Some(domain) = host.strip_prefix("*.") {
        if domain.contains('*') {
            return None;
        }
        format!("([^/]*\\.)?{}(:[0-9]+)?", regex::escape(domain))
    } else if host.contains('*') {
        return None;
    } else if host.is_empty() {
        if scheme != "file" {
            return None;
        }
        String::new()
    } else {
        format!("{}(:[0-9]+)?", regex::escape(host))
    };
    let mut path_re = String::new();
    for c in path.chars() {
        if c == '*' {
            path_re.push_str(".*");
        } else {
            path_re.push_str(&regex::escape(&c.to_string()));
        }
    }
    Some(format!("^({scheme_re})://{host_re}{path_re}$"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, url: &str) -> bool {
        MatchPattern::parse(p).unwrap().matches(url)
    }

    #[test]
    fn patterns() {
        assert!(m("<all_urls>", "https://a.b/c"));
        assert!(!m("<all_urls>", "about:blank"));
        assert!(m("*://*/*", "http://example.com/"));
        assert!(m("*://*.example.com/*", "https://example.com/x?y=1#z"));
        assert!(m("*://*.example.com/*", "https://a.b.example.com:8080/"));
        assert!(!m("*://*.example.com/*", "https://badexample.com/"));
        assert!(m("https://example.com/foo*", "https://example.com/foobar"));
        assert!(!m("https://example.com/foo*", "https://example.com/bar"));
        assert!(m("file:///home/*", "file:///home/me/a.html"));
        assert!(MatchPattern::parse("https://*foo.com/*").is_err());
    }

    #[test]
    fn globs() {
        let re = Regex::new(&glob_regex("*://*.wikipedia.org/wiki/?ain*")).unwrap();
        assert!(re.is_match("https://en.wikipedia.org/wiki/Main_Page"));
    }
}
