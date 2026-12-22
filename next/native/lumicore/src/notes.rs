//! Notes pinned to a page: to its URL (without the #fragment), and optionally to
//! one element of it (a CSS selector, chosen with the element picker).

use rusqlite::params;

use crate::{give_set, now, text, with_db, ResultSet};

fn page_key(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// Returns the new note's id (0 on failure).
#[no_mangle]
pub unsafe extern "C" fn ldb_note_add(
    url: *const u8,
    url_len: usize,
    selector: *const u8,
    selector_len: usize,
    body: *const u8,
    body_len: usize,
) -> i64 {
    let (url, selector, body) = (page_key(text(url, url_len)), text(selector, selector_len), text(body, body_len));
    let t = now();
    with_db(|db| {
        db.execute(
            "INSERT INTO notes (url, selector, text, created, updated) VALUES (?1, ?2, ?3, ?4, ?4)",
            params![url, selector, body, t],
        )?;
        Ok(db.last_insert_rowid())
    })
}

#[no_mangle]
pub unsafe extern "C" fn ldb_note_update(id: i64, body: *const u8, body_len: usize) {
    let body = text(body, body_len);
    let t = now();
    with_db(|db| db.execute("UPDATE notes SET text = ?1, updated = ?2 WHERE id = ?3", params![body, t, id]).map(|_| ()));
}

#[no_mangle]
pub extern "C" fn ldb_note_delete(id: i64) {
    with_db(|db| db.execute("DELETE FROM notes WHERE id = ?1", [id]).map(|_| ()));
}

/// Notes of one page, oldest first. Columns: 0 id, 1 selector, 2 text, 3 created, 4 updated.
#[no_mangle]
pub unsafe extern "C" fn ldb_notes_for(url: *const u8, url_len: usize) -> u32 {
    let url = page_key(text(url, url_len)).to_string();
    let rows = with_db(|db| {
        let mut stmt = db.prepare("SELECT id, selector, text, created, updated FROM notes WHERE url = ?1 ORDER BY created")?;
        let rows = stmt
            .query_map([url], |r| {
                Ok(vec![
                    r.get::<_, i64>(0)?.to_string(),
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, i64>(3)?.to_string(),
                    r.get::<_, i64>(4)?.to_string(),
                ])
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    });
    give_set(ResultSet::new(rows))
}

/// All notes containing `query` (empty = all), newest first.
/// Columns: 0 id, 1 url, 2 selector, 3 text, 4 updated.
#[no_mangle]
pub unsafe extern "C" fn ldb_notes_search(query: *const u8, query_len: usize) -> u32 {
    let like = format!("%{}%", text(query, query_len));
    let rows = with_db(|db| {
        let mut stmt = db.prepare(
            "SELECT id, url, selector, text, updated FROM notes WHERE text LIKE ?1 OR url LIKE ?1 ORDER BY updated DESC",
        )?;
        let rows = stmt
            .query_map([like], |r| {
                Ok(vec![r.get::<_, i64>(0)?.to_string(), r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, i64>(4)?.to_string()])
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    });
    give_set(ResultSet::new(rows))
}
