//! Element hiding ("cosmetic") filters: CSS selectors of ads to hide, for every
//! site (`##.ad`) or for some (`news.pl##.sponsor`), with exceptions
//! (`ok.news.pl#@#.ad`) and sites where hiding is off (`@@||site^$elemhide`,
//! `$generichide` = only the site-specific ones apply).
//!
//! The engine serves `css_for(host)` as a style sheet to each page.

use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct Cosmetic {
    /// Selectors for every site.
    generic: Vec<String>,
    /// Selectors listed as generic but with excluded domains (`~a.com##.x`).
    generic_except: HashMap<String, Vec<String>>,
    /// Domain -> selectors only for it (and its subdomains).
    specific: HashMap<String, Vec<String>>,
    /// Domain -> selectors that must not be hidden there.
    exceptions: HashMap<String, HashSet<String>>,
    /// Domains with no element hiding at all.
    no_hiding: HashSet<String>,
    /// Domains with only their specific filters.
    no_generic: HashSet<String>,
    /// The generic part as CSS, built once (it is large and the same everywhere).
    generic_css: std::sync::OnceLock<String>,
}

impl Cosmetic {
    pub fn len(&self) -> usize {
        self.generic.len() + self.specific.values().map(Vec::len).sum::<usize>()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `domains` empty = generic. A domain starting with '~' excludes it.
    pub fn add_hide(&mut self, domains: &[&str], selector: &str) {
        if !valid_selector(selector) {
            return;
        }
        let (yes, no) = split_domains(domains);
        if yes.is_empty() {
            if no.is_empty() {
                self.generic.push(selector.to_string());
            } else {
                for d in no {
                    self.generic_except.entry(d).or_default().push(selector.to_string());
                }
                self.generic.push(selector.to_string());
            }
        } else {
            for d in yes {
                self.specific.entry(d).or_default().push(selector.to_string());
            }
            for d in no {
                self.exceptions.entry(d).or_default().insert(selector.to_string());
            }
        }
        self.generic_css = Default::default();
    }

    pub fn add_exception(&mut self, domains: &[&str], selector: &str) {
        let (yes, _) = split_domains(domains);
        for d in if yes.is_empty() { vec![String::new()] } else { yes } {
            self.exceptions.entry(d).or_default().insert(selector.to_string());
        }
    }

    /// `generic_only`: only generic filters are off for the domain ($generichide).
    pub fn add_page_exception(&mut self, domain: &str, generic_only: bool) {
        if generic_only {
            self.no_generic.insert(domain.to_string());
        } else {
            self.no_hiding.insert(domain.to_string());
        }
    }

    /// The style sheet for a page on `host`.
    pub fn css_for(&self, host: &str) -> String {
        let host = host.to_ascii_lowercase();
        let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
        let domains = parents(&host);
        if domains.iter().any(|d| self.no_hiding.contains(*d)) {
            return String::new();
        }
        let excepted: HashSet<&str> = domains
            .iter()
            .chain(std::iter::once(&""))
            .filter_map(|d| self.exceptions.get(*d))
            .flatten()
            .map(String::as_str)
            .collect();
        let generic_excluded: HashSet<&str> =
            domains.iter().filter_map(|d| self.generic_except.get(*d)).flatten().map(String::as_str).collect();

        let mut css = String::new();
        let with_generic = !domains.iter().any(|d| self.no_generic.contains(*d));
        if with_generic {
            if excepted.is_empty() && generic_excluded.is_empty() {
                css.push_str(self.generic_css());
            } else {
                for s in &self.generic {
                    if !excepted.contains(s.as_str()) && !generic_excluded.contains(s.as_str()) {
                        push_rule(&mut css, s);
                    }
                }
            }
        }
        for d in &domains {
            for s in self.specific.get(*d).into_iter().flatten() {
                if !excepted.contains(s.as_str()) {
                    push_rule(&mut css, s);
                }
            }
        }
        css
    }

    fn generic_css(&self) -> &str {
        self.generic_css.get_or_init(|| {
            let mut css = String::with_capacity(self.generic.len() * 40);
            for s in &self.generic {
                push_rule(&mut css, s);
            }
            css
        })
    }
}

/// One rule per selector: an invalid selector then only drops its own rule.
fn push_rule(css: &mut String, selector: &str) {
    css.push_str(selector);
    css.push_str("{display:none!important}\n");
}

/// Selectors that would break out of their rule are not taken.
fn valid_selector(selector: &str) -> bool {
    !selector.contains(['{', '}']) && !selector.contains("</") && !selector.contains(":style(")
}

fn split_domains(domains: &[&str]) -> (Vec<String>, Vec<String>) {
    let mut yes = Vec::new();
    let mut no = Vec::new();
    for d in domains {
        let d = d.to_ascii_lowercase();
        match d.strip_prefix('~') {
            Some(rest) => no.push(rest.to_string()),
            None => yes.push(d),
        }
    }
    (yes, no)
}

/// "a.b.c" -> ["a.b.c", "b.c", "c"].
fn parents(host: &str) -> Vec<&str> {
    let mut out = vec![host];
    let mut rest = host;
    while let Some(dot) = rest.find('.') {
        rest = &rest[dot + 1..];
        out.push(rest);
    }
    out
}
