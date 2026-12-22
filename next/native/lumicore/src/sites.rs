//! Per-domain settings: small integers under a name. The UI decides what the names
//! and values mean (ui/browser/sites.xro); 0 always means "default", so a
//! missing row and a 0 are the same.

use rusqlite::params;

use crate::{give_set, text, with_db, ResultSet};

#[no_mangle]
pub unsafe extern "C" fn ldb_site_get(domain: *const u8, domain_len: usize, key: *const u8, key_len: usize) -> i64 {
    let (domain, key) = (text(domain, domain_len), text(key, key_len));
    with_db(|db| {
        Ok(db
            .query_row("SELECT value FROM site_settings WHERE domain = ?1 AND key = ?2", params![domain, key], |r| r.get(0))
            .unwrap_or(0))
    })
}

/// Sets a value; 0 removes the row.
#[no_mangle]
pub unsafe extern "C" fn ldb_site_set(domain: *const u8, domain_len: usize, key: *const u8, key_len: usize, value: i64) {
    let (domain, key) = (text(domain, domain_len), text(key, key_len));
    if domain.is_empty() || key.is_empty() {
        return;
    }
    with_db(|db| {
        if value == 0 {
            db.execute("DELETE FROM site_settings WHERE domain = ?1 AND key = ?2", params![domain, key])?;
        } else {
            db.execute(
                "INSERT INTO site_settings (domain, key, value) VALUES (?1, ?2, ?3)
                 ON CONFLICT(domain, key) DO UPDATE SET value = ?3",
                params![domain, key, value],
            )?;
        }
        Ok(())
    });
}

/// Every non-default setting. Columns: 0 domain, 1 key, 2 value. Sorted by domain.
#[no_mangle]
pub extern "C" fn ldb_site_list() -> u32 {
    let rows = with_db(|db| {
        let mut stmt = db.prepare("SELECT domain, key, value FROM site_settings ORDER BY domain, key")?;
        let rows = stmt
            .query_map([], |r| Ok(vec![r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?.to_string()]))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    });
    give_set(ResultSet::new(rows))
}

/// Forgets every setting of a domain.
#[no_mangle]
pub unsafe extern "C" fn ldb_site_reset(domain: *const u8, len: usize) {
    let domain = text(domain, len);
    with_db(|db| db.execute("DELETE FROM site_settings WHERE domain = ?1", [domain]).map(|_| ()));
}
