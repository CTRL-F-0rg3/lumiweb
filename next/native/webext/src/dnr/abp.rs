//! Adblock Plus filter lists (EasyList, EasyPrivacy, Polskie Filtry…) turned into
//! declarativeNetRequest rules, plus their element hiding filters.
//!
//! <https://help.adblockplus.org/hc/en-us/articles/360062733293>
//!
//! Network filters map almost one to one: the pattern syntax (`||`, `|`, `^`, `*`) is
//! the same as DNR's `urlFilter`, `@@` is an allow rule, `$important` outranks
//! allow rules, `@@…$document` lets a whole page through. Filters with options this
//! engine cannot honour (`$redirect`, `$csp`, `$removeparam`, `$popup`…) are skipped
//! rather than applied wrongly. Procedural cosmetic filters (`#?#`) and snippets
//! (`#$#`, `##+js`) are skipped too.

use super::{compile, RawAction, RawCondition, RawRule, RuleSet};
use crate::cosmetic::Cosmetic;

/// What one list contributed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub network: usize,
    pub cosmetic: usize,
    pub skipped: usize,
}

impl RuleSet {
    /// Adds an ABP-syntax list: network filters to this rule set, element hiding
    /// filters to `cosmetic`.
    pub fn add_abp(&mut self, text: &str, cosmetic: &mut Cosmetic) -> Stats {
        let mut stats = Stats::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
                continue;
            }
            if let Some(kept) = cosmetic_filter(line, cosmetic) {
                if kept { stats.cosmetic += 1 } else { stats.skipped += 1 }
                continue;
            }
            match network_filter(line, cosmetic) {
                Some(raw) => match compile(raw, "") {
                    Some(rule) => {
                        self.insert(rule);
                        stats.network += 1;
                    }
                    None => stats.skipped += 1,
                },
                None => stats.skipped += 1,
            }
        }
        stats
    }
}

/// `domains##selector`, `domains#@#selector`. None = not a cosmetic filter;
/// Some(false) = one we do not support.
fn cosmetic_filter(line: &str, cosmetic: &mut Cosmetic) -> Option<bool> {
    let (at, separator) = ["#@#", "#?#", "#$#", "#@$#", "#@?#", "##"]
        .iter()
        .filter_map(|s| line.find(s).map(|i| (i, *s)))
        .min_by_key(|(i, _)| *i)?;
    // "##" inside a URL pattern ("||a.com/#ad##") is rare; a cosmetic filter's
    // domain part has no '/'.
    let domains = &line[..at];
    if domains.contains('/') || domains.contains('$') {
        return None;
    }
    let selector = line[at + separator.len()..].trim();
    if selector.is_empty() || selector.starts_with("+js(") || selector.contains(":-abp-") || selector.contains(":has-text(") {
        return Some(false);
    }
    let domains: Vec<&str> = domains.split(',').map(str::trim).filter(|d| !d.is_empty()).collect();
    match separator {
        "##" => {
            cosmetic.add_hide(&domains, selector);
            Some(true)
        }
        "#@#" => {
            cosmetic.add_exception(&domains, selector);
            Some(true)
        }
        _ => Some(false),
    }
}

/// One network filter as a DNR rule; None if it uses something unsupported.
fn network_filter(line: &str, cosmetic: &mut Cosmetic) -> Option<RawRule> {
    let (allow, line) = match line.strip_prefix("@@") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    // Options start at the last '$' that is not part of a regex.
    let (pattern, options) = if line.starts_with('/') && line.len() > 1 && line[1..].contains('/') {
        let end = line.rfind('/').unwrap();
        match line[end..].find('$') {
            Some(d) => (&line[..end + d], &line[end + d + 1..]),
            None => (line, ""),
        }
    } else {
        match line.rfind('$') {
            Some(d) => (&line[..d], &line[d + 1..]),
            None => (line, ""),
        }
    };

    let mut c = RawCondition::default();
    let mut types: Vec<String> = Vec::new();
    let mut excluded_types: Vec<String> = Vec::new();
    let mut important = false;
    let mut document = false;
    let mut page_hiding_only = false;
    for option in options.split(',').map(str::trim).filter(|o| !o.is_empty()) {
        let (negated, name) = match option.strip_prefix('~') {
            Some(n) => (true, n),
            None => (false, option),
        };
        let (name, value) = match name.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (name, None),
        };
        if let Some(t) = resource_type(name) {
            if negated { excluded_types.push(t.into()) } else { types.push(t.into()) }
            continue;
        }
        match (name, value) {
            ("third-party" | "3p", None) => c.domain_type = Some(if negated { "firstParty" } else { "thirdParty" }.into()),
            ("first-party" | "1p", None) => c.domain_type = Some(if negated { "thirdParty" } else { "firstParty" }.into()),
            ("domain" | "from", Some(list)) => {
                let (mut yes, mut no) = (Vec::new(), Vec::new());
                for d in list.split('|').filter(|d| !d.is_empty()) {
                    match d.strip_prefix('~') {
                        Some(d) => no.push(d.to_ascii_lowercase()),
                        None => yes.push(d.to_ascii_lowercase()),
                    }
                }
                // "example.*" (any TLD) has no DNR equivalent.
                if yes.iter().chain(&no).any(|d| d.ends_with(".*")) {
                    return None;
                }
                if !yes.is_empty() {
                    c.initiator_domains = Some(yes);
                }
                if !no.is_empty() {
                    c.excluded_initiator_domains = Some(no);
                }
            }
            ("match-case", None) => c.is_url_filter_case_sensitive = Some(true),
            ("important", None) => important = true,
            ("document" | "doc", None) => document = true,
            ("all", None) => {}
            ("elemhide" | "ehide" | "generichide" | "ghide", None) if allow => page_hiding_only = true,
            _ => return None, // popup, csp, redirect, removeparam, rewrite, badfilter…
        }
    }

    // `@@||site^$elemhide`: no element hiding on that site (not a network rule).
    if page_hiding_only {
        if let Some(domain) = plain_domain(pattern) {
            cosmetic.add_page_exception(&domain, options.contains("generichide") || options.contains("ghide"));
            return None;
        }
        return None;
    }

    if pattern.starts_with('/') && pattern.ends_with('/') && pattern.len() > 2 {
        c.regex_filter = Some(pattern[1..pattern.len() - 1].to_string());
    } else if !pattern.is_empty() && pattern != "*" {
        c.url_filter = Some(pattern.to_string());
    } else if c.initiator_domains.is_none() {
        return None; // would match everything
    }

    let kind = if allow && document {
        types = vec!["main_frame".into(), "sub_frame".into()];
        "allowAllRequests"
    } else if allow {
        "allow"
    } else {
        "block"
    };
    if document && !allow {
        // Blocking whole pages ($document) is left to the user's judgement.
        return None;
    }
    if !types.is_empty() {
        c.resource_types = Some(types);
    } else if !excluded_types.is_empty() {
        c.excluded_resource_types = Some(excluded_types);
    }
    Some(RawRule {
        id: 0,
        priority: if important { 3 } else if allow { 2 } else { 1 },
        action: RawAction { kind: kind.into(), redirect: None },
        condition: c,
    })
}

/// ABP option names -> DNR resource types.
fn resource_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "script" => "script",
        "image" => "image",
        "stylesheet" | "css" => "stylesheet",
        "object" | "object-subrequest" => "object",
        "xmlhttprequest" | "xhr" => "xmlhttprequest",
        "subdocument" | "frame" => "sub_frame",
        "ping" | "beacon" => "ping",
        "media" => "media",
        "font" => "font",
        "websocket" => "websocket",
        "other" => "other",
        _ => return None,
    })
}

/// `||example.com^` -> "example.com".
fn plain_domain(pattern: &str) -> Option<String> {
    let rest = pattern.strip_prefix("||")?;
    let domain = rest.trim_end_matches('^').trim_end_matches('|');
    (domain.contains('.') && domain.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-'))
        .then(|| domain.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dnr::{Decision, Request, ResourceType};
    use url::Url;

    const LIST: &str = "[Adblock Plus 2.0]
! Title: test
||ads.example^
||tracker.net^$third-party
/banner/*$image,domain=news.pl|~ok.news.pl
@@||ads.example/allowed.js$script
||cdn.net/evil.js$script,important
@@||cdn.net^$script
@@||trusted.org^$document
||popup.com^$popup
##.ad-banner
news.pl##div[id^=\"sponsor\"]
ok.news.pl#@#.ad-banner
example.com#?#div:-abp-has(.x)
@@||quiet.org^$generichide
";

    fn decide(rules: &RuleSet, url: &str, kind: ResourceType, initiator: &str) -> Decision {
        let url = Url::parse(url).unwrap();
        rules.decide(&Request { url: &url, method: "GET", resource_type: kind, initiator: Some(initiator) })
    }

    #[test]
    fn network_and_cosmetic() {
        let mut rules = RuleSet::default();
        let mut cosmetic = Cosmetic::default();
        let stats = rules.add_abp(LIST, &mut cosmetic);
        assert_eq!(stats.network, 7, "{stats:?}");
        assert_eq!(stats.cosmetic, 3, "{stats:?}");

        use ResourceType::*;
        assert_eq!(decide(&rules, "https://ads.example/x.js", Script, "a.org"), Decision::Block);
        assert_eq!(decide(&rules, "https://ads.example/allowed.js", Script, "a.org"), Decision::Continue);
        assert_eq!(decide(&rules, "https://tracker.net/p", Image, "a.org"), Decision::Block);
        assert_eq!(decide(&rules, "https://tracker.net/p", Image, "tracker.net"), Decision::Continue);
        assert_eq!(decide(&rules, "https://img.pl/banner/1.png", Image, "news.pl"), Decision::Block);
        assert_eq!(decide(&rules, "https://img.pl/banner/1.png", Image, "ok.news.pl"), Decision::Continue);
        assert_eq!(decide(&rules, "https://img.pl/banner/1.png", Script, "news.pl"), Decision::Continue);
        assert_eq!(decide(&rules, "https://cdn.net/evil.js", Script, "a.org"), Decision::Block);
        assert_eq!(decide(&rules, "https://cdn.net/fine.js", Script, "a.org"), Decision::Continue);
        assert_eq!(decide(&rules, "https://trusted.org/", MainFrame, "trusted.org"), Decision::AllowAll);
        assert_eq!(decide(&rules, "https://popup.com/", Script, "a.org"), Decision::Continue);

        let css = cosmetic.css_for("news.pl");
        assert!(css.contains(".ad-banner") && css.contains("div[id^=\"sponsor\"]"), "{css}");
        assert!(!cosmetic.css_for("ok.news.pl").contains(".ad-banner"));
        assert!(!cosmetic.css_for("quiet.org").contains(".ad-banner"));
        assert!(cosmetic.css_for("other.org").contains(".ad-banner"));
    }
}
