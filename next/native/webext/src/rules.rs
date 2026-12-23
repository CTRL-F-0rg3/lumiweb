//! Network rules extensions change while they run: `declarativeNetRequest`'s
//! dynamic rules (kept across restarts, in the extension's storage) and session
//! rules (until the browser closes). Static rules come from the manifest
//! (`Registry::rules`); `Host::decide` asks both sets.
//!
//! Every change rebuilds one indexed RuleSet of all extensions' changeable rules.
//! Extensions keep few of them (AdBlocker for YouTube: tens), so that is cheap.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::dnr::RuleSet;
use crate::{Extension, Registry};

/// The most rules one extension may keep, as in Firefox
/// (MAX_NUMBER_OF_DYNAMIC_RULES / MAX_NUMBER_OF_SESSION_RULES).
const MAX_RULES: usize = 30_000;

#[derive(Default)]
struct Rules {
    dynamic: Vec<Value>,
    session: Vec<Value>,
}

#[derive(Default)]
pub struct Changeable {
    /// By extension uuid.
    by_extension: HashMap<String, Rules>,
    compiled: Arc<RuleSet>,
}

/// Which rules a call is about.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dynamic,
    Session,
}

/// Where an extension's dynamic rules are kept (a storage area of its own).
fn area(extension: &Extension) -> String {
    format!("{}.dnr", extension.key)
}

impl Changeable {
    /// Reads the dynamic rules of the extensions in `registry` that are not known
    /// yet, forgets those of removed ones (their session rules too).
    pub fn sync(&mut self, registry: &Registry) {
        self.by_extension.retain(|uuid, _| registry.by_uuid(uuid).is_some());
        for extension in &registry.extensions {
            if self.by_extension.contains_key(&extension.uuid) {
                continue;
            }
            let saved = registry.storage.get(&area(extension), &json!("rules"));
            let dynamic = saved.get("rules").and_then(Value::as_array).cloned().unwrap_or_default();
            self.by_extension.insert(extension.uuid.clone(), Rules { dynamic, session: Vec::new() });
        }
        self.rebuild(registry);
    }

    pub fn compiled(&self) -> Arc<RuleSet> {
        self.compiled.clone()
    }

    pub fn get(&self, extension: &Extension, kind: Kind) -> Value {
        let Some(rules) = self.by_extension.get(&extension.uuid) else { return json!([]) };
        Value::Array(match kind {
            Kind::Dynamic => rules.dynamic.clone(),
            Kind::Session => rules.session.clone(),
        })
    }

    /// updateDynamicRules / updateSessionRules: `removeRuleIds` first, then
    /// `addRules`. Nothing changes if a new rule's id is taken or has none.
    pub fn update(&mut self, registry: &Registry, extension: &Extension, kind: Kind, args: &Value) -> Result<Value, String> {
        let rules = self.by_extension.entry(extension.uuid.clone()).or_default();
        let list = match kind {
            Kind::Dynamic => &mut rules.dynamic,
            Kind::Session => &mut rules.session,
        };
        let ids = |key: &str| -> Vec<i64> {
            args.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default()
        };
        let remove = ids("removeRuleIds");
        let mut next: Vec<Value> = list
            .iter()
            .filter(|r| !r.get("id").and_then(Value::as_i64).is_some_and(|id| remove.contains(&id)))
            .cloned()
            .collect();
        for rule in args.get("addRules").and_then(Value::as_array).cloned().unwrap_or_default() {
            let Some(id) = rule.get("id").and_then(Value::as_i64).filter(|id| *id >= 1) else {
                return Err("every rule needs an id of 1 or more".into());
            };
            if next.iter().any(|r| r.get("id").and_then(Value::as_i64) == Some(id)) {
                return Err(format!("rule id {id} is already in use"));
            }
            next.push(rule);
        }
        if next.len() > MAX_RULES {
            return Err(format!("more than {MAX_RULES} rules"));
        }
        *list = next;
        if kind == Kind::Dynamic {
            registry.storage.set(&area(extension), &json!({ "rules": list.clone() }));
        }
        self.rebuild(registry);
        Ok(Value::Null)
    }

    fn rebuild(&mut self, registry: &Registry) {
        let mut set = RuleSet::default();
        for extension in &registry.extensions {
            if let Some(rules) = self.by_extension.get(&extension.uuid) {
                set.add_values(&rules.dynamic, &extension.base_url());
                set.add_values(&rules.session, &extension.base_url());
            }
        }
        self.compiled = Arc::new(set);
    }
}

#[cfg(test)]
mod tests {
    use crate::dnr::{decide_among, Decision, Request, ResourceType, RuleSet};
    use serde_json::json;
    use url::Url;

    /// Rules as AdBlocker for YouTube sets them (updateDynamicRules).
    #[test]
    fn dynamic_rules_block() {
        let rules = vec![json!({
            "id": 2, "priority": 1, "action": {"type": "block"},
            "condition": {"isUrlFilterCaseSensitive": false, "initiatorDomains": ["youtube.com"],
                "regexFilter": "\\&adfmt\\=", "excludedResourceTypes": ["sub_frame", "main_frame"]}
        })];
        let mut set = RuleSet::default();
        assert_eq!(set.add_values(&rules, "moz-extension://x/"), 1);
        let empty = RuleSet::default();
        let ad = Url::parse("https://www.youtube.com/api/stats/ads?ver=2&adfmt=1").unwrap();
        let video = Url::parse("https://www.youtube.com/api/stats/watchtime?ver=2").unwrap();
        let ask = |url: &Url, kind| decide_among(&[&empty, &set],
            &Request { url, method: "get", resource_type: kind, initiator: Some("www.youtube.com") });
        assert_eq!(ask(&ad, ResourceType::XmlHttpRequest), Decision::Block);
        assert_eq!(ask(&video, ResourceType::XmlHttpRequest), Decision::Continue);
        assert_eq!(ask(&ad, ResourceType::MainFrame), Decision::Continue);
    }
}
