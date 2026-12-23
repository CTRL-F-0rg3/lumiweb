//! The database file and its schema. New versions add tables with
//! `CREATE … IF NOT EXISTS`; a change to an existing table needs a step in
//! `migrate` keyed on `PRAGMA user_version`.

use std::path::Path;

use rusqlite::Connection;

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "
        -- One row per address; `body` (page text) is only in the search index.
        -- `folded` repeats title and body with ł→l (which the tokenizer's
        -- diacritics folding leaves alone), only for texts that contain one.
        CREATE TABLE IF NOT EXISTS pages (
            id INTEGER PRIMARY KEY,
            url TEXT NOT NULL UNIQUE,
            title TEXT NOT NULL DEFAULT '',
            domain TEXT NOT NULL DEFAULT '',
            first_visit INTEGER NOT NULL,
            last_visit INTEGER NOT NULL,
            visits INTEGER NOT NULL DEFAULT 1
        );
        CREATE INDEX IF NOT EXISTS pages_last ON pages(last_visit);
        CREATE INDEX IF NOT EXISTS pages_domain ON pages(domain);
        CREATE VIRTUAL TABLE IF NOT EXISTS pages_fts USING fts5(title, url, body, folded, tokenize = 'unicode61 remove_diacritics 2');

        -- Per-domain settings: `key` names one (see sites.rs), value 0 = default.
        CREATE TABLE IF NOT EXISTS site_settings (
            domain TEXT NOT NULL,
            key TEXT NOT NULL,
            value INTEGER NOT NULL,
            PRIMARY KEY (domain, key)
        );

        CREATE TABLE IF NOT EXISTS notes (
            id INTEGER PRIMARY KEY,
            url TEXT NOT NULL,
            selector TEXT NOT NULL DEFAULT '',
            text TEXT NOT NULL,
            created INTEGER NOT NULL,
            updated INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS notes_url ON notes(url);

        CREATE TABLE IF NOT EXISTS downloads (
            id INTEGER PRIMARY KEY,
            url TEXT NOT NULL,
            path TEXT NOT NULL,
            size INTEGER NOT NULL DEFAULT -1,
            received INTEGER NOT NULL DEFAULT 0,
            state INTEGER NOT NULL DEFAULT 0,
            sha256 TEXT NOT NULL DEFAULT '',
            error TEXT NOT NULL DEFAULT '',
            created INTEGER NOT NULL
        );

        -- Browser-wide settings (settings.rs).
        CREATE TABLE IF NOT EXISTS settings (
            key TEXT PRIMARY KEY,
            value INTEGER NOT NULL
        );
        -- Browser-wide settings that are text: a search address, fonts (settings.rs).
        CREATE TABLE IF NOT EXISTS text_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        -- Session snapshots (sessions.rs). `digest` identifies the set of tabs.
        CREATE TABLE IF NOT EXISTS sessions (
            id INTEGER PRIMARY KEY,
            created INTEGER NOT NULL,
            label TEXT NOT NULL DEFAULT '',
            auto INTEGER NOT NULL DEFAULT 1,
            tabs INTEGER NOT NULL DEFAULT 0,
            digest TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS session_tabs (
            session INTEGER NOT NULL,
            pos INTEGER NOT NULL,
            id INTEGER NOT NULL,
            parent INTEGER NOT NULL DEFAULT 0,
            grp INTEGER NOT NULL DEFAULT 0,
            collapsed INTEGER NOT NULL DEFAULT 0,
            active INTEGER NOT NULL DEFAULT 0,
            scroll INTEGER NOT NULL DEFAULT 0,
            url TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (session, pos)
        );
        CREATE TABLE IF NOT EXISTS session_groups (
            session INTEGER NOT NULL,
            id INTEGER NOT NULL,
            name TEXT NOT NULL,
            color INTEGER NOT NULL DEFAULT 0,
            collapsed INTEGER NOT NULL DEFAULT 0
        );

        -- Saved logins (see passwords.rs): `user` and `password` are AES-256-GCM
        -- blobs under the store key; `login_key` holds that key, wrapped with the
        -- primary password (Argon2id), one row.
        CREATE TABLE IF NOT EXISTS login_key (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            salt BLOB NOT NULL,
            memory_kib INTEGER NOT NULL,
            passes INTEGER NOT NULL,
            wrapped BLOB NOT NULL,
            has_primary INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS logins (
            id INTEGER PRIMARY KEY,
            origin TEXT NOT NULL,
            user BLOB NOT NULL,
            password BLOB NOT NULL,
            created INTEGER NOT NULL,
            changed INTEGER NOT NULL,
            used INTEGER NOT NULL DEFAULT 0,
            uses INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS logins_origin ON logins(origin);
        ",
    )?;
    Ok(())
}
