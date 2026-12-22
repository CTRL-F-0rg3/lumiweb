//! `storage.local` (and `storage.sync`, which is kept locally too): one JSON object
//! per extension, saved to a file after every change.
//!
//! Called from the engine's network threads (content scripts reach it through
//! `moz-extension://…/__lumiweb/api`), hence the lock.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};

pub struct Storage {
    dir: PathBuf,
    /// Extension key -> its stored object; loaded on first use.
    areas: Mutex<HashMap<String, Map<String, Value>>>,
}

impl Storage {
    pub fn new(dir: &Path) -> Storage {
        Storage { dir: dir.to_path_buf(), areas: Mutex::new(HashMap::new()) }
    }

    /// `storage.local.get(keys)`: `keys` is null (everything), a key, a list of
    /// keys, or an object of keys with default values.
    pub fn get(&self, extension: &str, keys: &Value) -> Value {
        self.with(extension, |area| {
            let mut out = Map::new();
            match keys {
                Value::Null => out = area.clone(),
                Value::String(key) => {
                    if let Some(v) = area.get(key) {
                        out.insert(key.clone(), v.clone());
                    }
                }
                Value::Array(list) => {
                    for key in list.iter().filter_map(Value::as_str) {
                        if let Some(v) = area.get(key) {
                            out.insert(key.to_string(), v.clone());
                        }
                    }
                }
                Value::Object(defaults) => {
                    for (key, default) in defaults {
                        out.insert(key.clone(), area.get(key).unwrap_or(default).clone());
                    }
                }
                _ => {}
            }
            (Value::Object(out), false)
        })
    }

    /// `storage.local.set(items)`; returns the changes as `{key: {oldValue, newValue}}`.
    pub fn set(&self, extension: &str, items: &Value) -> Value {
        self.with(extension, |area| {
            let mut changes = Map::new();
            if let Value::Object(items) = items {
                for (key, value) in items {
                    let mut change = Map::new();
                    if let Some(old) = area.insert(key.clone(), value.clone()) {
                        change.insert("oldValue".into(), old);
                    }
                    change.insert("newValue".into(), value.clone());
                    changes.insert(key.clone(), Value::Object(change));
                }
            }
            (Value::Object(changes), true)
        })
    }

    /// `storage.local.remove(keys)`: a key or a list of keys; returns the changes.
    pub fn remove(&self, extension: &str, keys: &Value) -> Value {
        self.with(extension, |area| {
            let keys: Vec<String> = match keys {
                Value::String(key) => vec![key.clone()],
                Value::Array(list) => list.iter().filter_map(Value::as_str).map(String::from).collect(),
                _ => Vec::new(),
            };
            let mut changes = Map::new();
            for key in keys {
                if let Some(old) = area.remove(&key) {
                    changes.insert(key, serde_json::json!({ "oldValue": old }));
                }
            }
            (Value::Object(changes), true)
        })
    }

    /// `storage.local.clear()`; returns the changes.
    pub fn clear(&self, extension: &str) -> Value {
        self.with(extension, |area| {
            let changes: Map<String, Value> =
                area.iter().map(|(k, v)| (k.clone(), serde_json::json!({ "oldValue": v }))).collect();
            area.clear();
            (Value::Object(changes), true)
        })
    }

    fn file(&self, extension: &str) -> PathBuf {
        self.dir.join(format!("{extension}.json"))
    }

    /// Runs `f` on the extension's area; saves it when `f` says it changed it.
    fn with(&self, extension: &str, f: impl FnOnce(&mut Map<String, Value>) -> (Value, bool)) -> Value {
        let mut areas = match self.areas.lock() {
            Ok(areas) => areas,
            Err(poisoned) => poisoned.into_inner(),
        };
        let area = areas.entry(extension.to_string()).or_insert_with(|| {
            std::fs::read_to_string(self.file(extension))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default()
        });
        let (result, changed) = f(area);
        if changed {
            let text = Value::Object(area.clone()).to_string();
            let path = self.file(extension);
            let saved = std::fs::create_dir_all(&self.dir)
                .and_then(|_| std::fs::write(path.with_extension("json.tmp"), text))
                .and_then(|_| std::fs::rename(path.with_extension("json.tmp"), &path));
            if let Err(e) = saved {
                eprintln!("lumiweb: cannot save extension storage {}: {e}", path.display());
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn get_set_remove_persist() {
        let dir = std::env::temp_dir().join(format!("lumi-webext-test-{}", std::process::id()));
        let s = Storage::new(&dir);
        s.set("e", &json!({"a": 1, "b": [2]}));
        assert_eq!(s.get("e", &json!("a")), json!({"a": 1}));
        assert_eq!(s.get("e", &json!({"a": 0, "z": 9})), json!({"a": 1, "z": 9}));
        s.remove("e", &json!(["a"]));
        // A fresh instance reads the file back.
        assert_eq!(Storage::new(&dir).get("e", &Value::Null), json!({"b": [2]}));
        std::fs::remove_dir_all(dir).ok();
    }
}
