//! Browser-wide settings, numbers and texts, on a throwaway profile.

use std::ffi::CStr;

use lumicore::settings::*;
use lumicore::*;

fn text_setting(key: &str, default: &str) -> String {
    unsafe {
        CStr::from_ptr(ldb_setting_text_get(key.as_ptr(), key.len(), default.as_ptr(), default.len()))
            .to_string_lossy()
            .into_owned()
    }
}

#[test]
fn numbers_and_texts() {
    let dir = std::env::temp_dir().join(format!("lumicore-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let p = dir.to_string_lossy().into_owned();
    unsafe {
        assert_eq!(ldb_open(p.as_ptr(), p.len(), 0), 1);

        let key = "ui_scale";
        assert_eq!(ldb_setting_get(key.as_ptr(), key.len(), 100), 100);
        ldb_setting_set(key.as_ptr(), key.len(), 125);
        assert_eq!(ldb_setting_get(key.as_ptr(), key.len(), 100), 125);

        assert_eq!(text_setting("search_custom", ""), "");
        let (k, v) = ("search_custom", "https://szukaj.example/?q=%s&język=pl");
        ldb_setting_text_set(k.as_ptr(), k.len(), v.as_ptr(), v.len());
        assert_eq!(text_setting("search_custom", ""), v);
        let empty = "";
        ldb_setting_text_set(k.as_ptr(), k.len(), empty.as_ptr(), 0);
        assert_eq!(text_setting("search_custom", "x"), "");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
