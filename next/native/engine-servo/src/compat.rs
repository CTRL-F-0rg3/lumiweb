//! JavaScript the engine adds to every page, to make up for what Servo lacks:
//!
//! - `compat.js`: standard web APIs Servo does not have yet, built on what it has,
//! - `interventions.js`: site-specific fixes (like Firefox's webcompat interventions).
//!
//! See the comments at the top of each file for their rules. Servo runs user
//! scripts once the page's <head> exists; page scripts that run earlier than that do
//! not see the shims yet.

use std::rc::Rc;

use servo::{UserContentManager, UserScript};

const COMPAT_JS: &str = include_str!("compat.js");
const INTERVENTIONS_JS: &str = include_str!("interventions.js");

pub fn install(content: &UserContentManager) {
    content.add_script(Rc::new(UserScript::new(COMPAT_JS.to_string(), None)));
    content.add_script(Rc::new(UserScript::new(INTERVENTIONS_JS.to_string(), None)));
}
