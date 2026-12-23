//! lumicore — LumiWeb's own data, with a flat C ABI made to be called from xore
//! (whose standard library can read files but not write them).
//!
//! - `history`: visited pages, searchable by title, address and page text (FTS5),
//!   filterable by domain and time,
//! - `sites`: per-domain settings (permissions, blocker on/off…), small integers,
//! - `notes`: notes pinned to a URL, optionally to an element (CSS selector),
//! - `downloads`: a download manager (threads, resume, speed limit, SHA-256),
//! - `sessions`: versioned snapshots of the open tabs,
//! - `settings`: browser-wide settings (small integers),
//! - `passwords`: saved logins, encrypted (store key wrapped by a primary password),
//! - `files`: writing exported files.
//!
//! Everything lives in `<profile>/lumiweb.db`. Lists go to the UI as result sets:
//! a handle whose cells are read with `ldb_text`/`ldb_int` and released with
//! `ldb_free`; strings stay valid until then. All functions are for the UI thread
//! (downloads run on their own threads and only wake the UI).
//!
//! Times are Unix seconds.

pub mod addons;
pub mod db;
pub mod downloads;
pub mod history;
pub mod notes;
pub mod passwords;
pub mod sessions;
pub mod settings;
pub mod sites;

use std::cell::RefCell;
use std::ffi::{c_char, CString};

use rusqlite::Connection;

/// Rows of text cells handed to the UI.
pub struct ResultSet {
    rows: Vec<Vec<CString>>,
}

impl ResultSet {
    pub fn new(rows: Vec<Vec<String>>) -> ResultSet {
        let rows = rows
            .into_iter()
            .map(|r| r.into_iter().map(|c| CString::new(c.replace('\0', "")).unwrap_or_default()).collect())
            .collect();
        ResultSet { rows }
    }
}

struct Core {
    db: Option<Connection>,
    sets: Vec<Option<ResultSet>>,
    last_error: CString,
    /// Keeps the last single string handed out alive until the next call.
    text: CString,
    empty: CString,
    /// A file being written piece by piece (ldb_write_begin … ldb_write_end).
    writing: Option<(std::path::PathBuf, Vec<u8>)>,
}

thread_local! {
    static CORE: RefCell<Core> = RefCell::new(Core {
        db: None, sets: Vec::new(), last_error: CString::default(), text: CString::default(), empty: CString::default(),
        writing: None,
    });
}

pub(crate) fn with_db<R: Default>(f: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> R {
    CORE.with(|c| {
        let mut core = c.borrow_mut();
        let Some(db) = core.db.as_ref() else { return R::default() };
        match f(db) {
            Ok(r) => r,
            Err(e) => {
                core.last_error = CString::new(e.to_string()).unwrap_or_default();
                eprintln!("lumicore: {e}");
                R::default()
            }
        }
    })
}

pub(crate) fn give_set(set: ResultSet) -> u32 {
    CORE.with(|c| {
        let mut core = c.borrow_mut();
        if let Some(i) = core.sets.iter().position(Option::is_none) {
            core.sets[i] = Some(set);
            return i as u32 + 1;
        }
        core.sets.push(Some(set));
        core.sets.len() as u32
    })
}

pub(crate) fn give_text(text: &str) -> *const c_char {
    CORE.with(|c| {
        let mut core = c.borrow_mut();
        core.text = CString::new(text.replace('\0', "")).unwrap_or_default();
        core.text.as_ptr()
    })
}

/// (ptr, len) from xore -> &str ("" if invalid).
pub(crate) unsafe fn text<'a>(ptr: *const u8, len: usize) -> &'a str {
    if ptr.is_null() || len == 0 {
        return "";
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).unwrap_or("")
}

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The domain a URL belongs to for settings and filters: its host without "www.".
pub fn domain_of(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    host.strip_prefix("www.").map(String::from).unwrap_or(host)
}

// --- C ABI: setup and result sets -----------------------------------------------------

/// Opens (creating if needed) `<profile>/lumiweb.db`; `wake` (lumigfx's wake
/// callback address, 0 = none) is called when downloads progress. Returns 1 on
/// success, 0 on failure (see ldb_last_error).
#[no_mangle]
pub unsafe extern "C" fn ldb_open(profile: *const u8, len: usize, wake: usize) -> u32 {
    let dir = std::path::PathBuf::from(text(profile, len));
    let opened = std::fs::create_dir_all(&dir)
        .map_err(|e| e.to_string())
        .and_then(|_| db::open(&dir.join("lumiweb.db")).map_err(|e| e.to_string()));
    match opened {
        Ok(conn) => {
            CORE.with(|c| c.borrow_mut().db = Some(conn));
            downloads::start(dir.join("lumiweb.db"), wake);
            addons::start(&dir, wake);
            1
        }
        Err(e) => {
            CORE.with(|c| c.borrow_mut().last_error = CString::new(e).unwrap_or_default());
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn ldb_last_error() -> *const c_char {
    CORE.with(|c| c.borrow().last_error.as_ptr())
}

#[no_mangle]
pub extern "C" fn ldb_rows(set: u32) -> u32 {
    CORE.with(|c| {
        c.borrow().sets.get((set as usize).wrapping_sub(1)).and_then(|s| s.as_ref()).map_or(0, |s| s.rows.len() as u32)
    })
}

/// Cell text; valid until `ldb_free(set)`. "" for cells that do not exist.
#[no_mangle]
pub extern "C" fn ldb_text(set: u32, row: u32, col: u32) -> *const c_char {
    CORE.with(|c| {
        let core = c.borrow();
        core.sets
            .get((set as usize).wrapping_sub(1))
            .and_then(|s| s.as_ref())
            .and_then(|s| s.rows.get(row as usize))
            .and_then(|r| r.get(col as usize))
            .map_or(core.empty.as_ptr(), |cell| cell.as_ptr())
    })
}

/// Cell as a number (0 if it is not one).
#[no_mangle]
pub extern "C" fn ldb_int(set: u32, row: u32, col: u32) -> i64 {
    CORE.with(|c| {
        let core = c.borrow();
        core.sets
            .get((set as usize).wrapping_sub(1))
            .and_then(|s| s.as_ref())
            .and_then(|s| s.rows.get(row as usize))
            .and_then(|r| r.get(col as usize))
            .and_then(|cell| cell.to_str().ok()?.parse().ok())
            .unwrap_or(0)
    })
}

#[no_mangle]
pub extern "C" fn ldb_free(set: u32) {
    CORE.with(|c| {
        if let Some(slot) = c.borrow_mut().sets.get_mut((set as usize).wrapping_sub(1)) {
            *slot = None;
        }
    })
}

// --- C ABI: small helpers the UI lacks ------------------------------------------------

/// `ldb_domain("https://www.a.b/c")` = "a.b".
#[no_mangle]
pub unsafe extern "C" fn ldb_domain(url: *const u8, len: usize) -> *const c_char {
    give_text(&domain_of(text(url, len)))
}

/// Current Unix time in seconds.
#[no_mangle]
pub extern "C" fn ldb_now() -> i64 {
    now()
}

/// "2026-12-22 18:05" for a Unix time, in local time.
#[no_mangle]
pub extern "C" fn ldb_format_time(time: i64) -> *const c_char {
    give_text(&format_time(time))
}

/// Writes a text file (creating folders); returns 1 on success.
#[no_mangle]
pub unsafe extern "C" fn ldb_write_file(path: *const u8, path_len: usize, data: *const u8, data_len: usize) -> u32 {
    let path = std::path::PathBuf::from(text(path, path_len));
    let data = if data.is_null() { &[][..] } else { std::slice::from_raw_parts(data, data_len) };
    let result = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&path, data));
    match result {
        Ok(()) => 1,
        Err(e) => {
            CORE.with(|c| c.borrow_mut().last_error = CString::new(format!("{}: {e}", path.display())).unwrap_or_default());
            0
        }
    }
}

/// Starts writing a file in pieces (for texts too big to build in one string):
/// `ldb_write_append` adds to it, `ldb_write_end` saves it. One file at a time.
#[no_mangle]
pub unsafe extern "C" fn ldb_write_begin(path: *const u8, path_len: usize) {
    let path = std::path::PathBuf::from(text(path, path_len));
    CORE.with(|c| c.borrow_mut().writing = Some((path, Vec::new())));
}

#[no_mangle]
pub unsafe extern "C" fn ldb_write_append(data: *const u8, data_len: usize) {
    if data.is_null() || data_len == 0 {
        return;
    }
    let piece = std::slice::from_raw_parts(data, data_len);
    CORE.with(|c| {
        if let Some((_, buffer)) = c.borrow_mut().writing.as_mut() {
            buffer.extend_from_slice(piece);
        }
    });
}

/// Saves the file begun with ldb_write_begin; 1 on success.
#[no_mangle]
pub extern "C" fn ldb_write_end() -> u32 {
    let Some((path, data)) = CORE.with(|c| c.borrow_mut().writing.take()) else { return 0 };
    let result = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&path, data));
    match result {
        Ok(()) => 1,
        Err(e) => {
            CORE.with(|c| c.borrow_mut().last_error = CString::new(format!("{}: {e}", path.display())).unwrap_or_default());
            0
        }
    }
}

/// The user's download folder (XDG), e.g. ~/Pobrane.
#[no_mangle]
pub extern "C" fn ldb_downloads_dir() -> *const c_char {
    give_text(&downloads::default_dir().to_string_lossy())
}

pub(crate) fn format_time(time: i64) -> String {
    // Local offset from the C library; good enough without a time-zone crate.
    let offset = local_offset(time);
    let t = time + offset;
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", secs / 3600, secs % 3600 / 60)
}

fn local_offset(time: i64) -> i64 {
    #[repr(C)]
    struct Tm {
        sec: i32, min: i32, hour: i32, mday: i32, mon: i32, year: i32, wday: i32, yday: i32, isdst: i32,
        gmtoff: i64, zone: *const c_char,
    }
    extern "C" {
        fn localtime_r(time: *const i64, tm: *mut Tm) -> *mut Tm;
    }
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    unsafe {
        if localtime_r(&time, &mut tm).is_null() {
            return 0;
        }
    }
    tm.gmtoff
}

/// Days since 1970-01-01 -> (year, month, day). (Howard Hinnant's algorithm.)
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_and_dates() {
        assert_eq!(domain_of("https://www.Example.com:8080/a?b"), "example.com");
        assert_eq!(domain_of("http://user@sub.a.org/"), "sub.a.org");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20444), (2025, 12, 22));
    }
}
