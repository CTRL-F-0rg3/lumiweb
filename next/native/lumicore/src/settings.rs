//! Browser-wide settings: small integers under a name (the UI decides the names,
//! see ui/browser/prefs.xro). A missing setting reads as the default the caller gives.

use rusqlite::params;

use crate::{text, with_db};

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
