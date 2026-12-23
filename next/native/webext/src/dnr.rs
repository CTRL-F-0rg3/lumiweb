//! `declarativeNetRequest`: rules from extensions that block, allow, upgrade or
//! redirect network requests. Content blockers (uBlock Origin Lite and others) are
//! made of these.
//!
//! <https://developer.mozilla.org/docs/Mozilla/Add-ons/WebExtensions/API/declarativeNetRequest>
//!
//! Static rulesets (`declarative_net_request.rule_resources` with `"enabled": true`)
//! are one RuleSet; dynamic and session rules (`updateDynamicRules`…) another, kept
//! by `Host` (lib.rs); `decide_among` asks both. Header modification is not supported.
//!
//! Rule sets reach tens of thousands of rules, so rules are indexed by the domain
//! they are about (`requestDomains`, or the `||domain^` start of `urlFilter`): a
//! request only looks at the rules filed under its host's domains. Rules about any
//! domain are filed under one whole word of their pattern ("banner" for
//! `/banner/*.gif`), and a request looks only under the words of its URL; the
//! few left without such a word are tried on every request, after a substring
//! check of their longest literal piece.

pub mod abp;

use std::collections::HashMap;

use regex::Regex;
use serde::Deserialize;
use url::Url;

// --- what the engine asks ------------------------------------------------------------

/// Kinds of requests, as DNR names them (`resourceTypes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceType {
    MainFrame,
    SubFrame,
    Stylesheet,
    Script,
    Image,
    Font,
    Object,
    XmlHttpRequest,
    Ping,
    CspReport,
    Media,
    WebSocket,
    Other,
}

impl ResourceType {
    fn parse(name: &str) -> Option<ResourceType> {
        Some(match name {
            "main_frame" => ResourceType::MainFrame,
            "sub_frame" => ResourceType::SubFrame,
            "stylesheet" => ResourceType::Stylesheet,
            "script" => ResourceType::Script,
            "image" => ResourceType::Image,
            "font" => ResourceType::Font,
            "object" => ResourceType::Object,
            "xmlhttprequest" => ResourceType::XmlHttpRequest,
            "ping" => ResourceType::Ping,
            "csp_report" => ResourceType::CspReport,
            "media" => ResourceType::Media,
            "websocket" => ResourceType::WebSocket,
            "other" | "webtransport" | "webbundle" => ResourceType::Other,
            _ => return None,
        })
    }

    fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

/// One request to decide about.
pub struct Request<'a> {
    pub url: &'a Url,
    /// Upper case, e.g. "GET".
    pub method: &'a str,
    pub resource_type: ResourceType,
    /// Host of the document that made the request (none for a new top-level page).
    pub initiator: Option<&'a str>,
}

/// What to do with a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// No rule matched, or an allow rule won.
    Continue,
    Block,
    /// Let this page and everything it loads through (`allowAllRequests` on a frame).
    AllowAll,
    Redirect(Url),
}

// --- rules as written in the JSON files ------------------------------------------------

#[derive(Deserialize, Debug)]
struct RawRule {
    #[serde(default)]
    id: i64,
    #[serde(default = "one")]
    priority: i64,
    action: RawAction,
    #[serde(default)]
    condition: RawCondition,
}

fn one() -> i64 {
    1
}

#[derive(Deserialize, Debug)]
struct RawAction {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    redirect: Option<RawRedirect>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawRedirect {
    url: Option<String>,
    extension_path: Option<String>,
    regex_substitution: Option<String>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawCondition {
    url_filter: Option<String>,
    regex_filter: Option<String>,
    is_url_filter_case_sensitive: Option<bool>,
    request_domains: Option<Vec<String>>,
    excluded_request_domains: Option<Vec<String>>,
    initiator_domains: Option<Vec<String>>,
    excluded_initiator_domains: Option<Vec<String>>,
    // Older names of initiatorDomains / excludedInitiatorDomains.
    domains: Option<Vec<String>>,
    excluded_domains: Option<Vec<String>>,
    resource_types: Option<Vec<String>>,
    excluded_resource_types: Option<Vec<String>>,
    request_methods: Option<Vec<String>>,
    excluded_request_methods: Option<Vec<String>>,
    domain_type: Option<String>,
}

// --- compiled rules --------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ActionKind {
    // Ordered by precedence at equal priority (highest last).
    Redirect,
    UpgradeScheme,
    Block,
    AllowAllRequests,
    Allow,
}

#[derive(Debug)]
enum Target {
    None,
    Url(String),
    /// A path inside the extension, made absolute when the rule is loaded.
    Substitution(String),
}

#[derive(Debug)]
struct Rule {
    priority: i64,
    action: ActionKind,
    target: Target,
    url_filter: Option<UrlFilter>,
    regex: Option<Regex>,
    request_domains: Vec<String>,
    excluded_request_domains: Vec<String>,
    initiator_domains: Vec<String>,
    excluded_initiator_domains: Vec<String>,
    /// Bit set of `ResourceType`s.
    types: u16,
    methods: Vec<String>,
    excluded_methods: Vec<String>,
    /// Some(true) = only third-party requests, Some(false) = only first-party.
    third_party: Option<bool>,
}

/// All loaded rules, indexed.
#[derive(Default)]
pub struct RuleSet {
    rules: Vec<Rule>,
    /// Domain -> rules about requests to that domain (or its subdomains).
    by_domain: HashMap<String, Vec<u32>>,
    /// Word of the pattern -> rules about any domain containing it.
    by_token: HashMap<String, Vec<u32>>,
    generic: Vec<u32>,
}

impl RuleSet {
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Adds the rules of one ruleset file. `extension_base` is the extension's
    /// `moz-extension://…/` URL, for `extensionPath` redirects. Returns how many
    /// rules were added; rules this implementation cannot honour are skipped.
    pub fn add_json(&mut self, json: &str, extension_base: &str) -> Result<usize, String> {
        let raw: Vec<serde_json::Value> = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Ok(self.add_values(&raw, extension_base))
    }

    /// Adds rules given as JSON values (dynamic and session rules). Returns how
    /// many were added.
    pub fn add_values(&mut self, raw: &[serde_json::Value], extension_base: &str) -> usize {
        let mut added = 0;
        for value in raw {
            let Ok(rule) = serde_json::from_value::<RawRule>(value.clone()) else { continue };
            if let Some(rule) = compile(rule, extension_base) {
                self.insert(rule);
                added += 1;
            }
        }
        added
    }

    fn insert(&mut self, rule: Rule) {
        let index = self.rules.len() as u32;
        let keys: Vec<String> = if !rule.request_domains.is_empty() {
            rule.request_domains.clone()
        } else if let Some(domain) = rule.url_filter.as_ref().and_then(UrlFilter::anchored_domain) {
            vec![domain]
        } else {
            Vec::new()
        };
        if keys.is_empty() {
            match rule.url_filter.as_ref().and_then(UrlFilter::index_token) {
                Some(token) => self.by_token.entry(token).or_default().push(index),
                None => self.generic.push(index),
            }
        } else {
            for key in keys {
                self.by_domain.entry(key).or_default().push(index);
            }
        }
        self.rules.push(rule);
    }

    /// Decides about one request: the matching rule with the highest priority wins
    /// (at equal priority: allow, allowAllRequests, block, upgradeScheme, redirect).
    pub fn decide(&self, request: &Request) -> Decision {
        decide_among(&[self], request)
    }

    /// The winning rule of this set for `request`, if any.
    fn best(&self, request: &Request) -> Option<&Rule> {
        let host = request.url.host_str()?;
        let host = host.to_ascii_lowercase();
        let href = request.url.as_str();
        let lower = href.to_ascii_lowercase();
        let host_range = host_range(href);

        let mut best: Option<&Rule> = None;
        let mut consider = |index: u32| {
            let rule = &self.rules[index as usize];
            if let Some(current) = best {
                if (rule.priority, rule.action) <= (current.priority, current.action) {
                    return;
                }
            }
            if rule.matches(request, &host, href, &lower, host_range) {
                best = Some(rule);
            }
        };
        let mut domain = host.as_str();
        loop {
            if let Some(list) = self.by_domain.get(domain) {
                list.iter().for_each(|&i| consider(i));
            }
            match domain.find('.') {
                Some(dot) => domain = &domain[dot + 1..],
                None => break,
            }
        }
        let mut seen: Vec<&str> = Vec::new();
        for token in words(&lower) {
            if seen.contains(&token) {
                continue;
            }
            seen.push(token);
            if let Some(list) = self.by_token.get(token) {
                list.iter().for_each(|&i| consider(i));
            }
        }
        self.generic.iter().for_each(|&i| consider(i));
        best
    }
}

/// Decides about one request with several rule sets (static, dynamic): the best
/// rule of all wins, by the same order as within one set.
pub fn decide_among(sets: &[&RuleSet], request: &Request) -> Decision {
    let mut best: Option<&Rule> = None;
    for set in sets {
        if let Some(rule) = set.best(request) {
            if best.is_none_or(|current| (rule.priority, rule.action) > (current.priority, current.action)) {
                best = Some(rule);
            }
        }
    }
    let Some(rule) = best else { return Decision::Continue };
    let href = request.url.as_str();
    match rule.action {
        ActionKind::Allow => Decision::Continue,
        ActionKind::AllowAllRequests => Decision::AllowAll,
        ActionKind::Block => Decision::Block,
        ActionKind::UpgradeScheme => {
            if request.url.scheme() == "http" {
                let mut upgraded = request.url.clone();
                let _ = upgraded.set_scheme("https");
                Decision::Redirect(upgraded)
            } else {
                Decision::Continue
            }
        }
        ActionKind::Redirect => rule.redirect_target(href).map(Decision::Redirect).unwrap_or(Decision::Continue),
    }
}

fn compile(raw: RawRule, extension_base: &str) -> Option<Rule> {
    let _ = raw.id;
    let c = raw.condition;
    let action = match raw.action.kind.as_str() {
        "block" => ActionKind::Block,
        "allow" => ActionKind::Allow,
        "allowAllRequests" => ActionKind::AllowAllRequests,
        "upgradeScheme" => ActionKind::UpgradeScheme,
        "redirect" => ActionKind::Redirect,
        _ => return None, // modifyHeaders: not supported
    };
    let target = match (&raw.action.redirect, action) {
        (Some(r), ActionKind::Redirect) => {
            if let Some(url) = &r.url {
                Target::Url(url.clone())
            } else if let Some(path) = &r.extension_path {
                Target::Url(format!("{}{}", extension_base, path.trim_start_matches('/')))
            } else if let Some(sub) = &r.regex_substitution {
                Target::Substitution(sub.clone())
            } else {
                return None;
            }
        }
        (None, ActionKind::Redirect) => return None,
        _ => Target::None,
    };
    let case_sensitive = c.is_url_filter_case_sensitive.unwrap_or(false);
    let regex = match &c.regex_filter {
        Some(source) => {
            let source = if case_sensitive { source.clone() } else { format!("(?i){source}") };
            Some(Regex::new(&source).ok()?)
        }
        None => None,
    };
    let lower = |list: Option<Vec<String>>| -> Vec<String> {
        list.unwrap_or_default().into_iter().map(|d| d.to_ascii_lowercase()).collect()
    };
    let parse_types = |list: &Option<Vec<String>>| -> u16 {
        list.iter().flatten().filter_map(|t| ResourceType::parse(t)).fold(0, |bits, t| bits | t.bit())
    };
    let all_types: u16 = (1 << (ResourceType::Other as u16 + 1)) - 1;
    let types = match (&c.resource_types, &c.excluded_resource_types) {
        (Some(_), _) => parse_types(&c.resource_types),
        (None, Some(_)) => all_types & !parse_types(&c.excluded_resource_types),
        // Without resourceTypes a rule leaves top-level pages alone.
        (None, None) => all_types & !ResourceType::MainFrame.bit(),
    };
    let upper = |list: Option<Vec<String>>| -> Vec<String> {
        list.unwrap_or_default().into_iter().map(|m| m.to_ascii_uppercase()).collect()
    };
    Some(Rule {
        priority: raw.priority,
        action,
        target,
        url_filter: c.url_filter.as_deref().map(|f| UrlFilter::parse(f, case_sensitive)),
        regex,
        request_domains: lower(c.request_domains),
        excluded_request_domains: lower(c.excluded_request_domains),
        initiator_domains: lower(c.initiator_domains.or(c.domains)),
        excluded_initiator_domains: lower(c.excluded_initiator_domains.or(c.excluded_domains)),
        types,
        methods: upper(c.request_methods),
        excluded_methods: upper(c.excluded_request_methods),
        third_party: match c.domain_type.as_deref() {
            Some("thirdParty") => Some(true),
            Some("firstParty") => Some(false),
            _ => None,
        },
    })
}

impl Rule {
    fn matches(&self, request: &Request, host: &str, href: &str, lower: &str, host_range: (usize, usize)) -> bool {
        if self.types & request.resource_type.bit() == 0 {
            return false;
        }
        if !self.methods.is_empty() && !self.methods.iter().any(|m| m == request.method) {
            return false;
        }
        if self.excluded_methods.iter().any(|m| m == request.method) {
            return false;
        }
        if !self.request_domains.is_empty() && !self.request_domains.iter().any(|d| is_subdomain(host, d)) {
            return false;
        }
        if self.excluded_request_domains.iter().any(|d| is_subdomain(host, d)) {
            return false;
        }
        let initiator = request.initiator.map(str::to_ascii_lowercase);
        if !self.initiator_domains.is_empty() {
            match &initiator {
                Some(i) if self.initiator_domains.iter().any(|d| is_subdomain(i, d)) => {}
                _ => return false,
            }
        }
        if let Some(i) = &initiator {
            if self.excluded_initiator_domains.iter().any(|d| is_subdomain(i, d)) {
                return false;
            }
        }
        if let Some(third) = self.third_party {
            let is_third = match &initiator {
                Some(i) => site(i) != site(host),
                None => false,
            };
            if is_third != third {
                return false;
            }
        }
        if let Some(filter) = &self.url_filter {
            let subject = if filter.case_sensitive { href } else { lower };
            if !filter.matches(subject, host_range) {
                return false;
            }
        }
        if let Some(regex) = &self.regex {
            if !regex.is_match(href) {
                return false;
            }
        }
        true
    }

    fn redirect_target(&self, href: &str) -> Option<Url> {
        match &self.target {
            Target::None => None,
            Target::Url(url) => Url::parse(url).ok(),
            Target::Substitution(sub) => {
                let regex = self.regex.as_ref()?;
                // DNR writes captures as \1; the regex crate as ${1}.
                let mut template = String::new();
                let mut chars = sub.chars().peekable();
                while let Some(c) = chars.next() {
                    match (c, chars.peek()) {
                        ('\\', Some(d)) if d.is_ascii_digit() => {
                            template.push_str(&format!("${{{d}}}"));
                            chars.next();
                        }
                        ('$', _) => template.push_str("$$"),
                        _ => template.push(c),
                    }
                }
                let caps = regex.captures(href)?;
                let mut out = String::new();
                caps.expand(&template, &mut out);
                Url::parse(&out).ok()
            }
        }
    }
}

/// `host` is `domain` or one of its subdomains.
/// The alphanumeric runs of a (lower-case) URL.
fn words(url: &str) -> impl Iterator<Item = &str> {
    url.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| w.len() >= MIN_TOKEN)
}

/// Shorter words ("js", "ad") are in too many URLs to narrow anything down.
const MIN_TOKEN: usize = 3;

fn is_subdomain(host: &str, domain: &str) -> bool {
    host == domain || (host.len() > domain.len() && host.ends_with(domain) && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

/// Rough "site" of a host (last two labels, three for short second-level labels such
/// as co.uk), for first/third-party checks. TODO: use the Public Suffix List.
fn site(host: &str) -> &str {
    let labels: Vec<&str> = host.rsplitn(4, '.').collect();
    if labels.len() >= 3 && labels[1].len() <= 3 && labels[0].len() == 2 {
        let keep = labels[0].len() + labels[1].len() + labels[2].len() + 2;
        &host[host.len() - keep..]
    } else if labels.len() >= 2 {
        let keep = labels[0].len() + labels[1].len() + 1;
        &host[host.len() - keep..]
    } else {
        host
    }
}

/// Byte range of the host in an absolute URL string.
fn host_range(href: &str) -> (usize, usize) {
    let start = href.find("://").map(|i| i + 3).unwrap_or(0);
    let after = &href[start..];
    let after = after.rsplit_once('@').filter(|(user, _)| !user.contains('/')).map(|(_, rest)| rest).unwrap_or(after);
    let start = href.len() - after.len();
    let end = start + after.find(['/', ':', '?', '#']).unwrap_or(after.len());
    (start, end)
}

// --- urlFilter -------------------------------------------------------------------------

/// The `urlFilter` syntax: `*` any run, `^` a separator (or the end), `|` at the
/// start/end anchors there, `||` at the start anchors at the start of a domain label.
#[derive(Debug)]
struct UrlFilter {
    anchor: Anchor,
    anchor_end: bool,
    tokens: Vec<Token>,
    case_sensitive: bool,
    /// Longest literal piece, for a quick substring check first.
    literal: String,
}

#[derive(Debug, PartialEq)]
enum Anchor {
    None,
    Start,
    Domain,
}

#[derive(Debug)]
enum Token {
    Literal(String),
    Any,
    Separator,
}

impl UrlFilter {
    fn parse(filter: &str, case_sensitive: bool) -> UrlFilter {
        let (anchor, mut body) = if let Some(rest) = filter.strip_prefix("||") {
            (Anchor::Domain, rest)
        } else if let Some(rest) = filter.strip_prefix('|') {
            (Anchor::Start, rest)
        } else {
            (Anchor::None, filter)
        };
        let anchor_end = body.ends_with('|');
        if anchor_end {
            body = &body[..body.len() - 1];
        }
        let body = if case_sensitive { body.to_string() } else { body.to_ascii_lowercase() };
        let mut tokens = Vec::new();
        let mut literal = String::new();
        for c in body.chars() {
            match c {
                '*' | '^' => {
                    if !literal.is_empty() {
                        tokens.push(Token::Literal(std::mem::take(&mut literal)));
                    }
                    if c == '*' {
                        if !matches!(tokens.last(), Some(Token::Any)) {
                            tokens.push(Token::Any);
                        }
                    } else {
                        tokens.push(Token::Separator);
                    }
                }
                c => literal.push(c),
            }
        }
        if !literal.is_empty() {
            tokens.push(Token::Literal(literal));
        }
        let longest = tokens
            .iter()
            .filter_map(|t| if let Token::Literal(l) = t { Some(l.as_str()) } else { None })
            .max_by_key(|l| l.len())
            .unwrap_or("")
            .to_string();
        UrlFilter { anchor, anchor_end, tokens, case_sensitive, literal: longest }
    }

    /// A word the URL must contain as a whole word for this filter to match: the
    /// longest alphanumeric run of a literal piece that is bounded on both sides
    /// (by other characters of the piece, a `^`, or an anchor). None if there is none.
    fn index_token(&self) -> Option<String> {
        let mut best: Option<&str> = None;
        let count = self.tokens.len();
        for (k, token) in self.tokens.iter().enumerate() {
            let Token::Literal(piece) = token else { continue };
            let left_bound = if k == 0 { self.anchor != Anchor::None } else { matches!(self.tokens[k - 1], Token::Separator) };
            let right_bound = if k + 1 == count { self.anchor_end } else { matches!(self.tokens[k + 1], Token::Separator) };
            let bytes = piece.as_bytes();
            let mut start = 0;
            while start < bytes.len() {
                if !bytes[start].is_ascii_alphanumeric() {
                    start += 1;
                    continue;
                }
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                    end += 1;
                }
                let bounded = (start > 0 || left_bound) && (end < bytes.len() || right_bound);
                if bounded && end - start >= MIN_TOKEN && best.map_or(true, |b| end - start > b.len()) {
                    best = Some(&piece[start..end]);
                }
                start = end;
            }
        }
        best.map(str::to_ascii_lowercase)
    }

    /// For `||example.com^…`: "example.com", to file the rule under.
    fn anchored_domain(&self) -> Option<String> {
        if self.anchor != Anchor::Domain {
            return None;
        }
        let Some(Token::Literal(first)) = self.tokens.first() else { return None };
        let domain: String = first.chars().take_while(|c| c.is_alphanumeric() || *c == '.' || *c == '-').collect();
        // Only a whole domain can be a key: what follows must end the host
        // (`||ads.com^`, `||ads.com/x`), not continue it (`||ads.com*` also
        // matches ads.community).
        let rest = &first[domain.len()..];
        let whole = if rest.is_empty() {
            matches!(self.tokens.get(1), None | Some(Token::Separator))
        } else {
            rest.starts_with(['/', ':'])
        };
        (whole && domain.contains('.') && !domain.starts_with('.')).then(|| domain.to_ascii_lowercase())
    }

    fn matches(&self, url: &str, host: (usize, usize)) -> bool {
        if !self.literal.is_empty() && !url.contains(self.literal.as_str()) {
            return false;
        }
        match self.anchor {
            Anchor::Start => self.match_at(0, url, 0),
            Anchor::Domain => {
                let (start, end) = host;
                if self.match_at(0, url, start) {
                    return true;
                }
                (start + 1..end).any(|i| url.as_bytes()[i - 1] == b'.' && self.match_at(0, url, i))
            }
            Anchor::None => (0..=url.len()).any(|i| url.is_char_boundary(i) && self.match_at(0, url, i)),
        }
    }

    fn match_at(&self, token: usize, url: &str, pos: usize) -> bool {
        let Some(t) = self.tokens.get(token) else {
            return !self.anchor_end || pos == url.len();
        };
        match t {
            Token::Literal(l) => url[pos..].starts_with(l.as_str()) && self.match_at(token + 1, url, pos + l.len()),
            Token::Separator => {
                if pos == url.len() {
                    self.match_at(token + 1, url, pos)
                } else if is_separator(url.as_bytes()[pos]) {
                    self.match_at(token + 1, url, pos + 1)
                } else {
                    false
                }
            }
            Token::Any => (pos..=url.len()).any(|p| url.is_char_boundary(p) && self.match_at(token + 1, url, p)),
        }
    }
}

fn is_separator(c: u8) -> bool {
    !(c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'%')) && c < 0x80
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(rules: &str, url: &str, kind: ResourceType, initiator: Option<&str>) -> Decision {
        let mut set = RuleSet::default();
        set.add_json(rules, "moz-extension://ext/").unwrap();
        let url = Url::parse(url).unwrap();
        set.decide(&Request { url: &url, method: "GET", resource_type: kind, initiator })
    }

    #[test]
    fn index_tokens() {
        let token = |f: &str| UrlFilter::parse(f, false).index_token();
        assert_eq!(token("/banner/*.gif"), Some("banner".into()));
        assert_eq!(token("ads*"), None);                 // "ads" may be the start of "adserver"
        assert_eq!(token("-advert-"), Some("advert".into()));
        assert_eq!(token("^pixel^"), Some("pixel".into()));
        assert_eq!(token("|https://track"), Some("https".into()));
        assert_eq!(token("&utm_source="), Some("source".into()));     // the longest word
    }

    #[test]
    fn url_filters() {
        let f = |p: &str, u: &str| {
            let filter = UrlFilter::parse(p, false);
            let u = u.to_ascii_lowercase();
            filter.matches(&u, host_range(&u))
        };
        assert!(f("||ads.example.com^", "https://ads.example.com/x.js"));
        assert!(f("||example.com^", "https://cdn.example.com/x"));
        assert!(!f("||example.com^", "https://badexample.com/x"));
        assert!(!f("||example.com^", "https://example.community/"));
        assert!(f("/banner/*/img^", "https://a.com/banner/foo/img?x"));
        assert!(f("|https://a.com/x|", "https://a.com/x"));
        assert!(!f("|https://a.com/x|", "https://a.com/xy"));
        assert!(f("ad.js^", "https://a.com/ad.js"));
    }

    #[test]
    fn decisions() {
        let rules = r#"[
            {"id": 1, "action": {"type": "block"}, "condition": {"urlFilter": "||tracker.com^"}},
            {"id": 2, "action": {"type": "block"}, "condition": {"requestDomains": ["ads.net"], "resourceTypes": ["script"]}},
            {"id": 3, "priority": 2, "action": {"type": "allow"}, "condition": {"urlFilter": "||tracker.com/ok"}},
            {"id": 4, "action": {"type": "block"}, "condition": {"urlFilter": "/adframe.", "domainType": "thirdParty"}},
            {"id": 5, "action": {"type": "redirect", "redirect": {"extensionPath": "/noop.js"}}, "condition": {"urlFilter": "||cdn.com/ga.js", "resourceTypes": ["script"]}},
            {"id": 6, "action": {"type": "modifyHeaders"}, "condition": {}}
        ]"#;
        use ResourceType::*;
        assert_eq!(decide(rules, "https://x.tracker.com/p", Image, Some("a.com")), Decision::Block);
        assert_eq!(decide(rules, "https://tracker.com/ok", Image, Some("a.com")), Decision::Continue);
        assert_eq!(decide(rules, "https://tracker.com/p", MainFrame, None), Decision::Continue);
        assert_eq!(decide(rules, "https://ads.net/a.js", Script, Some("a.com")), Decision::Block);
        assert_eq!(decide(rules, "https://ads.net/a.png", Image, Some("a.com")), Decision::Continue);
        assert_eq!(decide(rules, "https://b.com/adframe.html", SubFrame, Some("a.com")), Decision::Block);
        assert_eq!(decide(rules, "https://www.a.com/adframe.html", SubFrame, Some("a.com")), Decision::Continue);
        assert_eq!(
            decide(rules, "https://cdn.com/ga.js", Script, Some("a.com")),
            Decision::Redirect(Url::parse("moz-extension://ext/noop.js").unwrap())
        );
    }
}
