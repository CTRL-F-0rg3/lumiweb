//! Browser-wide settings under a name (the UI decides the names, see
//! ui/browser/prefs.xro): small integers, and a few texts (a custom search
//! address, font names). A missing setting reads as the default the caller gives.

use std::ffi::c_char;

use rusqlite::params;

use crate::{give_text, text, with_db};

#[no_mangle]
pub unsafe extern "C" fn ldb_setting_get(key: *const u8, key_len: usize, default: i64) -> i64 {
    let key = text(key, key_len);
    with_db(|db| {
        Ok(db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).unwrap_or(default))
    })
}

#[no_mangle]
pub unsafe extern "C" fn ldb_setting_set(key: *const u8, key_len: usize, value: i64) {
    let key = text(key, key_len);
    if key.is_empty() {
        return;
    }
    with_db(|db| {
        db.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )
        .map(|_| ())
    });
}

/// A text setting, or `default` when there is none. The string stays valid until
/// the next call that returns a string.
#[no_mangle]
pub unsafe extern "C" fn ldb_setting_text_get(key: *const u8, key_len: usize, default: *const u8, default_len: usize) -> *const c_char {
    let key = text(key, key_len);
    let default = text(default, default_len).to_string();
    let value = with_db(|db| {
        Ok(Some(
            db.query_row("SELECT value FROM text_settings WHERE key = ?1", [key], |r| r.get::<_, String>(0))
                .unwrap_or(default.clone()),
        ))
    })
    .unwrap_or(default);
    give_text(&value)
}

#[no_mangle]
pub unsafe extern "C" fn ldb_setting_text_set(key: *const u8, key_len: usize, value: *const u8, value_len: usize) {
    let key = text(key, key_len);
    let value = text(value, value_len);
    if key.is_empty() {
        return;
    }
    with_db(|db| {
        db.execute(
            "INSERT INTO text_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )
        .map(|_| ())
    });
}
