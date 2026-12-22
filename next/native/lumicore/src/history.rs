//! Browsing history: one row per address, searchable by title, address and page text.

use rusqlite::params;

use crate::{domain_of, give_set, now, text, with_db, ResultSet};

/// Most page text kept per page for searching.
const MAX_BODY: usize = 50_000;

/// Records a visit to `url` (titles update the existing row).
#[no_mangle]
pub unsafe extern "C" fn ldb_history_add(url: *const u8, url_len: usize, title: *const u8, title_len: usize) {
    let url = text(url, url_len);
    let title = text(title, title_len);
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return;
    }
    let t = now();
    with_db(|db| {
        db.execute(
            "INSERT INTO pages (url, title, domain, first_visit, last_visit) VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(url) DO UPDATE SET
                 title = CASE WHEN ?2 = '' THEN title ELSE ?2 END,
                 last_visit = ?4,
                 visits = visits + (CASE WHEN ?4 - last_visit > 30 THEN 1 ELSE 0 END)",
            params![url, title, domain_of(url), t],
        )?;
        let (id, title): (i64, String) =
            db.query_row("SELECT id, title FROM pages WHERE url = ?1", [url], |r| Ok((r.get(0)?, r.get(1)?)))?;
        // Keep the index row's text when only the title changes.
        let body: String = db
            .query_row("SELECT body FROM pages_fts WHERE rowid = ?1", [id], |r| r.get(0))
            .unwrap_or_default();
        index(db, id, &title, url, &body)?;
        Ok(())
    });
}

/// Stores the visible text of a visited page for content search.
#[no_mangle]
pub unsafe extern "C" fn ldb_history_set_text(url: *const u8, url_len: usize, body: *const u8, body_len: usize) {
    let url = text(url, url_len);
    let mut body = text(body, body_len);
    if body.len() > MAX_BODY {
        let mut end = MAX_BODY;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body = &body[..end];
    }
    with_db(|db| {
        let Ok((id, title)) = db.query_row("SELECT id, title FROM pages WHERE url = ?1", [url], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        }) else {
            return Ok(());
        };
        index(db, id, &title, url, body)
    });
}

/// (Re)writes a page's row in the search index.
fn index(db: &rusqlite::Connection, id: i64, title: &str, url: &str, body: &str) -> rusqlite::Result<()> {
    let folded = if title.contains(['ł', 'Ł']) || body.contains(['ł', 'Ł']) {
        fold(&format!("{title} {body}"))
    } else {
        String::new()
    };
    db.execute("DELETE FROM pages_fts WHERE rowid = ?1", [id])?;
    db.execute(
        "INSERT INTO pages_fts (rowid, title, url, body, folded) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, title, url, body, folded],
    )?;
    Ok(())
}

/// Letters the tokenizer does not fold by itself.
fn fold(text: &str) -> String {
    text.replace('ł', "l").replace('Ł', "L")
}

/// Searches the history. `query` matches words in the title, address and page
/// text (prefixes too: "serw" finds "serwer"); empty = everything. `domain`
/// (empty = any) also matches its subdomains. `since`/`until` are Unix times
/// (0 = no limit). Newest first, or best match first when there is a query.
///
/// Columns: 0 id, 1 url, 2 title, 3 domain, 4 last visit, 5 visits, 6 snippet
/// (page text around the match, matches in [brackets]).
#[no_mangle]
pub unsafe extern "C" fn ldb_history_search(
    query: *const u8,
    query_len: usize,
    domain: *const u8,
    domain_len: usize,
    since: i64,
    until: i64,
    limit: u32,
) -> u32 {
    let query = fts_query(text(query, query_len));
    let domain = text(domain, domain_len).trim().to_ascii_lowercase();
    let domain = domain.strip_prefix("www.").unwrap_or(&domain).to_string();
    let until = if until <= 0 { i64::MAX } else { until };
    let limit = if limit == 0 { 200 } else { limit } as i64;
    let rows = with_db(|db| {
        let mut rows = Vec::new();
        let map = |r: &rusqlite::Row| -> rusqlite::Result<Vec<String>> {
            Ok(vec![
                r.get::<_, i64>(0)?.to_string(),
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, i64>(4)?.to_string(),
                r.get::<_, i64>(5)?.to_string(),
                r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            ])
        };
        let domain_like = format!("%.{domain}");
        if query.is_empty() {
            let mut stmt = db.prepare(
                "SELECT id, url, title, domain, last_visit, visits, '' FROM pages
                 WHERE last_visit >= ?1 AND last_visit <= ?2 AND (?3 = '' OR domain = ?3 OR domain LIKE ?4)
                 ORDER BY last_visit DESC LIMIT ?5",
            )?;
            for row in stmt.query_map(params![since, until, domain, domain_like, limit], map)? {
                rows.push(row?);
            }
        } else {
            let mut stmt = db.prepare(
                "SELECT p.id, p.url, p.title, p.domain, p.last_visit, p.visits,
                        snippet(pages_fts, 2, '[', ']', '…', 14)
                 FROM pages_fts JOIN pages p ON p.id = pages_fts.rowid
                 WHERE pages_fts MATCH ?1 AND p.last_visit >= ?2 AND p.last_visit <= ?3
                   AND (?4 = '' OR p.domain = ?4 OR p.domain LIKE ?5)
                 ORDER BY bm25(pages_fts, 8.0, 3.0, 1.0, 1.0) LIMIT ?6",
            )?;
            for row in stmt.query_map(params![query, since, until, domain, domain_like, limit], map)? {
                rows.push(row?);
            }
        }
        Ok(rows)
    });
    give_set(ResultSet::new(rows))
}

/// Domains in the history with their page counts, most visited first.
/// Columns: 0 domain, 1 pages, 2 last visit.
#[no_mangle]
pub extern "C" fn ldb_history_domains(limit: u32) -> u32 {
    let rows = with_db(|db| {
        let mut stmt = db.prepare(
            "SELECT domain, COUNT(*), MAX(last_visit) FROM pages GROUP BY domain ORDER BY SUM(visits) DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([if limit == 0 { 100 } else { limit }], |r| {
                Ok(vec![r.get::<_, String>(0)?, r.get::<_, i64>(1)?.to_string(), r.get::<_, i64>(2)?.to_string()])
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    });
    give_set(ResultSet::new(rows))
}

#[no_mangle]
pub extern "C" fn ldb_history_delete(id: i64) {
    with_db(|db| {
        db.execute("DELETE FROM pages WHERE id = ?1", [id])?;
        db.execute("DELETE FROM pages_fts WHERE rowid = ?1", [id])?;
        Ok(())
    });
}

/// Forgets every page of a domain (and its subdomains).
#[no_mangle]
pub unsafe extern "C" fn ldb_history_delete_domain(domain: *const u8, len: usize) {
    let domain = text(domain, len).to_string();
    with_db(|db| {
        let like = format!("%.{domain}");
        db.execute("DELETE FROM pages_fts WHERE rowid IN (SELECT id FROM pages WHERE domain = ?1 OR domain LIKE ?2)", params![domain, like])?;
        db.execute("DELETE FROM pages WHERE domain = ?1 OR domain LIKE ?2", params![domain, like])?;
        Ok(())
    });
}

/// Words the user typed -> an FTS5 query: every word must appear, as a prefix.
/// A word with ł also tries it folded, so "zolw" and "żółw" both find
/// "Żółwia" (and the original form still marks the match in snippets).
fn fts_query(input: &str) -> String {
    input
        .split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let folded = fold(&w);
            if folded == w { format!("\"{w}\"*") } else { format!("(\"{w}\"* OR \"{folded}\"*)") }
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_words() {
        assert_eq!(fts_query(" rust  \"servo\"-engine "), "\"rust\"* AND \"servoengine\"*");
        assert_eq!(fts_query("  "), "");
        assert_eq!(fts_query("łódź"), "(\"łódź\"* OR \"lódź\"*)");
    }
}

/// When `site` (a registrable domain such as "onet.pl") or any of its subdomains
/// was last visited; 0 if never. Used by the cookie cleanup rules.
#[no_mangle]
pub unsafe extern "C" fn ldb_history_last_visit(site: *const u8, len: usize) -> i64 {
    let site = text(site, len).to_ascii_lowercase();
    if site.is_empty() {
        return 0;
    }
    with_db(|db| {
        Ok(db
            .query_row(
                "SELECT max(last_visit) FROM pages WHERE domain = ?1 OR domain LIKE '%.' || ?1",
                [site],
                |r| r.get::<_, Option<i64>>(0),
            )?
            .unwrap_or(0))
    })
}
