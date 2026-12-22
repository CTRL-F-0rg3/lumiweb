//! Colour scheme of web pages (`lw_engine_set_color_scheme`).
//!
//! Two mechanisms, layered:
//! - `DARK` tells pages the user prefers dark (`prefers-color-scheme: dark`); sites with
//!   their own dark theme (YouTube, GitHub, MDN, …) switch to it.
//! - `FORCE_DARK` additionally runs a small user script on every page: once the page has
//!   styled itself, it measures the page's own background and, while it is light, marks
//!   the root element (re-checked a few times, as sites may switch themes from JS); a user stylesheet then inverts the page and re-inverts media, so
//!   photos and videos keep their real colours.

use std::rc::Rc;

use lumi_engine_common::color_scheme;
use servo::user_contents::UserStyleSheet;
use servo::{Servo, Theme, UserContentManager, UserScript, WebView};

/// Attribute the script sets on <html> of pages it darkens.
const MARK: &str = "data-lumiweb-dark";

const FORCE_DARK_SCRIPT: &str = r#"(() => {
  const MARK = "data-lumiweb-dark";
  // Relative luminance of a computed CSS colour; null when (nearly) transparent.
  const luminance = (css) => {
    const m = css.match(/[\d.]+/g);
    if (!m || (m.length > 3 && parseFloat(m[3]) < 0.5)) return null;
    const [r, g, b] = m.slice(0, 3).map((v) => {
      const c = parseFloat(v) / 255;
      return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  // The page's own background, without our darkening applied.
  const ownLuminance = (root) => {
    const marked = root.hasAttribute(MARK);
    if (marked) root.removeAttribute(MARK);
    let lum = null;
    for (const el of [root, document.body]) {
      if (el) lum = luminance(getComputedStyle(el).backgroundColor);
      if (lum !== null) break;
    }
    if (marked) root.setAttribute(MARK, "");
    // No background at all means the default white canvas.
    return lum === null ? 1 : lum;
  };
  // Two-way: sites that switch to their own dark theme later (via JS) get unmarked.
  const check = () => {
    const root = document.documentElement;
    if (!root || !document.body) return;
    root.toggleAttribute(MARK, ownLuminance(root) > 0.4);
  };
  // Servo injects user scripts late, sometimes after `load` has fired.
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", check);
  else check();
  window.addEventListener("load", check);
  for (const ms of [1000, 3000]) setTimeout(check, ms);
})();"#;

/// Inverts marked pages; media and embedded content are inverted back.
///
/// The filter sits on <body>, not <html>: Servo ignores filters on the root element.
/// <html> gets the dark canvas colour the inverted white page would have had.
/// `color-scheme: light` keeps the browser's default colours (black text) under the
/// inversion; with the dark theme they would already be light and invert to dark.
fn force_dark_css() -> String {
    format!(
        r#"html[{MARK}] {{ color-scheme: light !important; background-color: #121212 !important; }}
html[{MARK}] > body {{ filter: invert(1) hue-rotate(180deg) !important; background-color: #ededed !important; }}
html[{MARK}] > body :is(img, picture, video, canvas, iframe, embed, object, svg image) {{
  filter: invert(1) hue-rotate(180deg) !important;
}}"#
    )
}

pub struct ColorScheme {
    scheme: u32,
    /// Shared by every view, so changing the scheme reaches all of them.
    content: Rc<UserContentManager>,
    force_dark: Option<(Rc<UserScript>, Rc<UserStyleSheet>)>,
}

impl ColorScheme {
    pub fn new(servo: &Servo) -> Self {
        Self { scheme: color_scheme::SITE, content: Rc::new(UserContentManager::new(servo)), force_dark: None }
    }

    pub fn content_manager(&self) -> Rc<UserContentManager> {
        self.content.clone()
    }

    /// Switches the scheme. Pages already open get the new theme at once; forced dark
    /// applies to the next page each view loads.
    pub fn set(&mut self, scheme: u32, views: impl Iterator<Item = WebView>) {
        self.scheme = scheme;
        let want_force = scheme == color_scheme::FORCE_DARK;
        match (&self.force_dark, want_force) {
            (None, true) => {
                let script = Rc::new(UserScript::new(FORCE_DARK_SCRIPT.to_string(), None));
                let style = Rc::new(UserStyleSheet::new(
                    force_dark_css(),
                    url::Url::parse("lumiweb://force-dark.css").expect("static URL"),
                ));
                self.content.add_script(script.clone());
                self.content.add_stylesheet(style.clone());
                self.force_dark = Some((script, style));
            }
            (Some(_), false) => {
                if let Some((script, style)) = self.force_dark.take() {
                    self.content.remove_script(script);
                    self.content.remove_stylesheet(style);
                }
            }
            _ => {}
        }
        for webview in views {
            self.apply(&webview);
        }
    }

    /// Gives a (new) view the current theme.
    pub fn apply(&self, webview: &WebView) {
        let theme = if self.scheme == color_scheme::SITE { Theme::Light } else { Theme::Dark };
        webview.notify_theme_change(theme);
    }
}
