//! Password manager, engine side. The passwords themselves are kept (encrypted) by
//! lumicore and offered to the user by the UI; the engine only
//!
//! - reports logins the user sends (`logins.js`, a user script in every page and
//!   frame): `kind::LOGIN_SUBMITTED` with text "origin\tuser\tpassword",
//! - fills a saved login into a page when the UI asks (`lw_view_fill_login`, with
//!   `login_fill.js`).
//!
//! The script reports through the console with a token that is random per run, and a
//! report counts only if its origin is the tab's own: a login typed into a frame of
//! another site is not offered for saving under the tab's site. Reports never reach
//! the console output (LUMIWEB_CONSOLE).

use std::io::Read;
use std::rc::Rc;

use servo::{UserContentManager, UserScript};
use url::Url;

const CAPTURE_JS: &str = include_str!("logins.js");
const FILL_JS: &str = include_str!("login_fill.js");
const PREFIX: &str = "lumi-login:";

pub struct Logins {
    token: String,
}

impl Logins {
    pub fn new() -> Logins {
        Logins { token: random_token() }
    }

    pub fn install(&self, content: &UserContentManager) {
        let source = CAPTURE_JS.replace("__LUMI_LOGIN_TOKEN__", &self.token);
        content.add_script(Rc::new(UserScript::new(source, None)));
    }

    /// Whether a console message is a login report (whatever the outcome, it must
    /// not be printed).
    pub fn is_report(&self, message: &str) -> bool {
        message.starts_with(PREFIX)
    }

    /// The event text for a valid report from a page at `page`: "origin\tuser\tpassword".
    pub fn take(&self, message: &str, page: Option<&Url>) -> Option<String> {
        let rest = message.strip_prefix(PREFIX)?;
        let mut fields = rest.splitn(4, '\t');
        let (token, origin, user, password) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
        if token != self.token || password.is_empty() {
            return None;
        }
        if origin != origin_of(page?)? {
            return None;
        }
        Some(format!("{origin}\t{user}\t{password}"))
    }
}

/// The script that fills `user` / `password` into the page, if it is still at `page`'s origin.
pub fn fill_script(page: &Url, user: &str, password: &str) -> Option<String> {
    let origin = origin_of(page)?;
    Some(
        FILL_JS
            .replace("__ORIGIN__", &js_string(&origin))
            .replace("__USER__", &js_string(user))
            .replace("__PASSWORD__", &js_string(password)),
    )
}

/// "https://host[:port]" of an http(s) URL.
fn origin_of(url: &Url) -> Option<String> {
    if url.scheme() != "https" && url.scheme() != "http" {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

/// A JavaScript string literal (double quotes) holding `value` exactly.
fn js_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            // Line breaks and anything that could end a <script> or confuse a parser.
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' || c == '<' || c == '>' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn random_token() -> String {
    let mut bytes = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if read.is_err() {
        // Not expected on Linux; still differs per run.
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        bytes[..16].copy_from_slice(&(nanos ^ (std::process::id() as u128) << 64).to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_need_token_and_same_origin() {
        let logins = Logins { token: "abc".into() };
        let page = Url::parse("https://example.com/login").unwrap();
        let good = "lumi-login:abc\thttps://example.com\tjan\tse\tcret";
        assert_eq!(logins.take(good, Some(&page)).as_deref(), Some("https://example.com\tjan\tse\tcret"));
        assert!(logins.take("lumi-login:xyz\thttps://example.com\tjan\tpw", Some(&page)).is_none());
        assert!(logins.take("lumi-login:abc\thttps://evil.test\tjan\tpw", Some(&page)).is_none());
        assert!(logins.take("lumi-login:abc\thttps://example.com\tjan\t", Some(&page)).is_none());
    }

    #[test]
    fn strings_are_escaped() {
        assert_eq!(js_string("a\"b\\c\n</script>"), "\"a\\\"b\\\\c\\u000a\\u003c/script\\u003e\"");
    }
}
