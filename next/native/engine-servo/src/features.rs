//! Which web platform features Servo exposes to pages.
//!
//! Servo ships many implemented APIs switched off ("experimental" preferences, see
//! servo-config's prefs.rs and https://book.servo.org/design-documentation/experimental-features.html).
//! Real sites expect them: YouTube, for one, throws and renders no video lists
//! without IntersectionObserver, and sizes its thumbnails with CSS `aspect-ratio`.
//!
//! Everything turned on here is implemented in Servo 0.9, just not finished
//! everywhere. If a site breaks because of one of them, switch that one off here
//! and note why.
//! Deliberately left off: service workers, notifications, WebRTC, WebGPU, WebXR,
//! Bluetooth, geolocation (permission UI missing), and test-only switches.

use servo::Preferences;

pub fn preferences() -> Preferences {
    let mut p = Preferences::default();

    // --- DOM APIs ---
    p.dom_intersection_observer_enabled = true;   // lazy lists, infinite scroll (YouTube)
    p.dom_web_animations_enabled = true;          // element.animate()
    p.dom_indexeddb_enabled = true;               // storage of big web apps
    p.dom_fontface_enabled = true;                // FontFace / document.fonts
    p.dom_adoptedstylesheet_enabled = true;       // constructable stylesheets (web components)
    p.dom_offscreen_canvas_enabled = true;
    p.dom_permissions_enabled = true;             // navigator.permissions.query
    p.dom_cookiestore_enabled = true;
    p.dom_storage_manager_api_enabled = true;     // navigator.storage
    p.dom_visual_viewport_enabled = true;
    p.dom_exec_command_enabled = true;            // rich text editors
    p.dom_composition_event_enabled = true;       // input methods
    p.dom_crypto_subtle_enabled = true;           // WebCrypto (also needs the cargo feature)
    p.dom_webgl2_enabled = true;

    // --- CSS ---
    p.layout_css_aspect_ratio_enabled = true;
    p.layout_css_container_queries_enabled = true;
    p.layout_css_columns_enabled = true;
    p.layout_css_backdrop_filter_enabled = true;
    p.layout_css_font_variations_enabled = true;
    p.layout_css_webkit_text_fill_color_enabled = true;
    p.layout_css_writing_mode_enabled = true;

    p
}
