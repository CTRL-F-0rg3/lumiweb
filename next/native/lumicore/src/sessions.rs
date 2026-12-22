//! Session snapshots: the open tabs (tree, groups, scroll positions) saved as
//! numbered versions. The UI saves one automatically every minute and on quit
//! (`auto` = 1) and when the user asks (with a label). An automatic snapshot equal
//! to the newest one is not stored again, and only the newest `KEEP_AUTO`
//! automatic ones are kept; named ones stay until deleted.
//!
//! Writing goes in pieces, because a list of tabs cannot cross the C ABI at once:
//! `ldb_session_begin`, then `ldb_session_tab` / `ldb_session_group` for each,
//! then `ldb_session_end`.

use std::cell::RefCell;

use rusqlite::params;
use sha2::{Digest, Sha256};

use crate::{give_set, now, text, with_db, ResultSet};

const KEEP_AUTO: i64 = 30;

#[derive(Default)]
struct Tab {
    id: i64,
    parent: i64,
    group: i64,
    collapsed: bool,
    active: bool,
    scroll: i64,
    url: String,
    title: String,
}

#[derive(Default)]
struct Group {
    id: i64,
    name: String,
    color: i64,
    collapsed: bool,
}

#[derive(Default)]
struct Draft {
    label: String,
    auto: bool,
    tabs: Vec<Tab>,
    groups: Vec<Group>,
}

thread_local! {
    static DRAFT: RefCell<Option<Draft>> = const { RefCell::new(None) };
}

#[no_mangle]
pub unsafe extern "C" fn ldb_session_begin(label: *const u8, label_len: usize, auto: u32) {
    let draft = Draft { label: text(label, label_len).to_string(), auto: auto != 0, ..Draft::default() };
    DRAFT.with(|d| *d.borrow_mut() = Some(draft));
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn ldb_session_tab(
    id: i64,
    parent: i64,
    group: i64,
    collapsed: u32,
    active: u32,
    scroll: i64,
    url: *const u8,
    url_len: usize,
    title: *const u8,
    title_len: usize,
) {
    let tab = Tab {
        id,
        parent,
        group,
        collapsed: collapsed != 0,
        active: active != 0,
        scroll,
        url: text(url, url_len).to_string(),
        title: text(title, title_len).to_string(),
    };
    DRAFT.with(|d| {
        if let Some(draft) = d.borrow_mut().as_mut() {
            draft.tabs.push(tab);
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn ldb_session_group(id: i64, name: *const u8, name_len: usize, color: i64, collapsed: u32) {
    let group = Group { id, name: text(name, name_len).to_string(), color, collapsed: collapsed != 0 };
    DRAFT.with(|d| {
        if let Some(draft) = d.borrow_mut().as_mut() {
            draft.groups.push(group);
        }
    });
}

/// What makes two snapshots "the same": the addresses and the tree, not titles or
/// scroll positions (which change all the time).
fn digest(draft: &Draft) -> String {
    let mut h = Sha256::new();
    for t in &draft.tabs {
        h.update(format!("{}|{}|{}|{}|{}\n", t.id, t.parent, t.group, t.collapsed, t.url));
    }
    for g in &draft.groups {
        h.update(format!("g{}|{}|{}\n", g.id, g.name, g.color));
    }
    format!("{:x}", h.finalize())
}

/// Stores the snapshot begun with ldb_session_begin. Returns its id, 0 if
/// nothing was stored (no tabs, or an automatic one equal to the newest).
#[no_mangle]
pub extern "C" fn ldb_session_end() -> i64 {
    let Some(draft) = DRAFT.with(|d| d.borrow_mut().take()) else { return 0 };
    if draft.tabs.is_empty() {
        return 0;
    }
    let digest = digest(&draft);
    with_db(|db| {
        if draft.auto {
            let newest: Option<String> =
                db.query_row("SELECT digest FROM sessions ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).ok();
            if newest.as_deref() == Some(digest.as_str()) {
                // Same tabs: only refresh titles and scroll positions of that snapshot.
                let id: i64 = db.query_row("SELECT id FROM sessions ORDER BY id DESC LIMIT 1", [], |r| r.get(0))?;
                for (pos, t) in draft.tabs.iter().enumerate() {
                    db.execute(
                        "UPDATE session_tabs SET title = ?3, scroll = ?4, active = ?5 WHERE session = ?1 AND pos = ?2",
                        params![id, pos as i64, t.title, t.scroll, t.active],
                    )?;
                }
                return Ok(0);
            }
        }
        let tx = db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO sessions (created, label, auto, tabs, digest) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![now(), draft.label, draft.auto, draft.tabs.len() as i64, digest],
        )?;
        let id = tx.last_insert_rowid();
        for (pos, t) in draft.tabs.iter().enumerate() {
            tx.execute(
                "INSERT INTO session_tabs (session, pos, id, parent, grp, collapsed, active, scroll, url, title)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![id, pos as i64, t.id, t.parent, t.group, t.collapsed, t.active, t.scroll, t.url, t.title],
            )?;
        }
        for g in &draft.groups {
            tx.execute(
                "INSERT INTO session_groups (session, id, name, color, collapsed) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, g.id, g.name, g.color, g.collapsed],
            )?;
        }
        if draft.auto {
            let old = "SELECT id FROM sessions WHERE auto = 1 ORDER BY id DESC LIMIT -1 OFFSET ?1";
            tx.execute(&format!("DELETE FROM session_tabs WHERE session IN ({old})"), [KEEP_AUTO])?;
            tx.execute(&format!("DELETE FROM session_groups WHERE session IN ({old})"), [KEEP_AUTO])?;
            tx.execute(&format!("DELETE FROM sessions WHERE id IN ({old})"), [KEEP_AUTO])?;
        }
        tx.commit()?;
        Ok(id)
    })
}

/// Snapshots, newest first. Columns: 0 id, 1 created, 2 label, 3 auto (0/1),
/// 4 number of tabs, 5 the first titles joined with " · ".
#[no_mangle]
pub extern "C" fn ldb_sessions_list() -> u32 {
    let rows = with_db(|db| {
        let mut stmt = db.prepare(
            "SELECT s.id, s.created, s.label, s.auto, s.tabs,
                    (SELECT group_concat(CASE WHEN title = '' THEN url ELSE title END, ' · ')
                       FROM (SELECT title, url FROM session_tabs WHERE session = s.id ORDER BY pos LIMIT 4))
               FROM sessions s ORDER BY s.id DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(vec![
                    r.get::<_, i64>(0)?.to_string(),
                    r.get::<_, i64>(1)?.to_string(),
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?.to_string(),
                    r.get::<_, i64>(4)?.to_string(),
                    r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                ])
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    });
    give_set(ResultSet::new(rows))
}

/// The newest snapshot's id, 0 if there is none.
#[no_mangle]
pub extern "C" fn ldb_session_latest() -> i64 {
    with_db(|db| Ok(db.query_row("SELECT id FROM sessions ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap_or(0)))
}

/// Tabs of a snapshot in tree order. Columns: 0 id, 1 parent, 2 group,
/// 3 collapsed, 4 active, 5 scroll, 6 url, 7 title.
#[no_mangle]
pub extern "C" fn ldb_session_tabs(session: i64) -> u32 {
    let rows = with_db(|db| {
        let mut stmt = db.prepare(
            "SELECT id, parent, grp, collapsed, active, scroll, url, title FROM session_tabs WHERE session = ?1 ORDER BY pos",
        )?;
        let rows = stmt
            .query_map([session], |r| {
                let mut row = Vec::with_capacity(8);
                for c in 0..6 {
                    row.push(r.get::<_, i64>(c)?.to_string());
                }
                row.push(r.get::<_, String>(6)?);
                row.push(r.get::<_, String>(7)?);
                Ok(row)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    });
    give_set(ResultSet::new(rows))
}

/// Groups of a snapshot. Columns: 0 id, 1 name, 2 color, 3 collapsed.
#[no_mangle]
pub extern "C" fn ldb_session_groups(session: i64) -> u32 {
    let rows = with_db(|db| {
        let mut stmt = db.prepare("SELECT id, name, color, collapsed FROM session_groups WHERE session = ?1 ORDER BY rowid")?;
        let rows = stmt
            .query_map([session], |r| {
                Ok(vec![
                    r.get::<_, i64>(0)?.to_string(),
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?.to_string(),
                    r.get::<_, i64>(3)?.to_string(),
                ])
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    });
    give_set(ResultSet::new(rows))
}

/// Gives a snapshot a name; a named snapshot is no longer removed automatically.
#[no_mangle]
pub unsafe extern "C" fn ldb_session_rename(session: i64, label: *const u8, label_len: usize) {
    let label = text(label, label_len);
    with_db(|db| {
        db.execute("UPDATE sessions SET label = ?2, auto = 0 WHERE id = ?1", params![session, label]).map(|_| ())
    });
}

#[no_mangle]
pub extern "C" fn ldb_session_delete(session: i64) {
    with_db(|db| {
        db.execute("DELETE FROM session_tabs WHERE session = ?1", [session])?;
        db.execute("DELETE FROM session_groups WHERE session = ?1", [session])?;
        db.execute("DELETE FROM sessions WHERE id = ?1", [session]).map(|_| ())
    });
}
