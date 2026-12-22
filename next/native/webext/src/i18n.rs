//! Extension translations: `_locales/<lang>/messages.json`, `__MSG_name__` in the
//! manifest and `i18n.getMessage()`.
//!
//! <https://developer.mozilla.org/docs/Mozilla/Add-ons/WebExtensions/Internationalization>
//!
//! The messages of the chosen language (with the default locale's as fallback) are
//! merged into one table; content scripts get the same table as JSON and run the
//! same substitution in JavaScript (content_api.js).

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value};

/// Message name (lower case) -> `{ "message": …, "placeholders": … }`.
#[derive(Default, Debug, Clone)]
pub struct Messages {
    pub table: Map<String, Value>,
}

impl Messages {
    /// Loads the messages for `language` (e.g. "pl-PL"): exact, then the bare
    /// language ("pl"), then the extension's default locale.
    pub fn load(dir: &Path, default_locale: Option<&str>, language: &str) -> Messages {
        let mut table = Map::new();
        let language = language.replace('-', "_");
        let bare = language.split('_').next().unwrap_or("").to_string();
        // Lowest priority first; later ones overwrite.
        let mut order: Vec<String> = Vec::new();
        if let Some(default) = default_locale {
            order.push(default.to_string());
        }
        order.push(bare);
        order.push(language);
        for locale in order {
            let path = dir.join("_locales").join(&locale).join("messages.json");
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            match serde_json::from_str::<Map<String, Value>>(&text) {
                Ok(messages) => {
                    for (name, value) in messages {
                        table.insert(name.to_lowercase(), value);
                    }
                }
                Err(e) => eprintln!("lumiweb: {}: {e}", path.display()),
            }
        }
        Messages { table }
    }

    /// `i18n.getMessage(name, substitutions)`; empty if unknown.
    pub fn get(&self, name: &str, substitutions: &[&str]) -> String {
        let Some(entry) = self.table.get(&name.to_lowercase()) else { return String::new() };
        let message = entry.get("message").and_then(Value::as_str).unwrap_or("");
        let mut placeholders: BTreeMap<String, String> = BTreeMap::new();
        if let Some(Value::Object(map)) = entry.get("placeholders") {
            for (key, value) in map {
                let content = value.get("content").and_then(Value::as_str).unwrap_or("");
                placeholders.insert(key.to_lowercase(), substitute_numbers(content, substitutions));
            }
        }
        // $name$ -> placeholder, then $1…$9 -> substitutions, $$ -> $.
        let mut out = String::new();
        let mut rest = message;
        while let Some(start) = rest.find('$') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            if let Some(end) = after.find('$') {
                let key = &after[..end];
                if !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '@') {
                    if let Some(value) = placeholders.get(&key.to_lowercase()) {
                        out.push_str(value);
                        rest = &after[end + 1..];
                        continue;
                    }
                }
            }
            out.push('$');
            rest = after;
        }
        out.push_str(rest);
        substitute_numbers(&out, substitutions)
    }

    /// Replaces `__MSG_name__` in manifest strings.
    pub fn localize(&self, text: &str) -> String {
        match text.strip_prefix("__MSG_").and_then(|t| t.strip_suffix("__")) {
            Some(name) => {
                let value = self.get(name, &[]);
                if value.is_empty() { text.to_string() } else { value }
            }
            None => text.to_string(),
        }
    }
}

fn substitute_numbers(text: &str, substitutions: &[&str]) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('$') => {
                chars.next();
                out.push('$');
            }
            Some(d @ '1'..='9') => {
                chars.next();
                let index = d as usize - '1' as usize;
                out.push_str(substitutions.get(index).copied().unwrap_or(""));
            }
            _ => out.push('$'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitution() {
        let table: Map<String, Value> = serde_json::from_str(
            r#"{"hello": {"message": "Cześć $USER$, masz $1 wiadomości ($$)", "placeholders": {"user": {"content": "$2"}}}}"#,
        )
        .unwrap();
        let messages = Messages { table };
        assert_eq!(messages.get("Hello", &["3", "Ola"]), "Cześć Ola, masz 3 wiadomości ($)");
        assert_eq!(messages.localize("__MSG_missing__"), "__MSG_missing__");
    }
}
