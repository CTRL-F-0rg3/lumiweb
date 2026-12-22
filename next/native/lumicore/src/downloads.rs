//! Download manager: every download runs on its own thread, writes to
//! `<name>.part` and renames it when complete; a paused or interrupted one
//! resumes with an HTTP Range request. A global speed limit is shared by the
//! running downloads; finished files get a SHA-256.
//!
//! The UI polls: `ldb_downloads_changes()` grows whenever something changed,
//! `ldb_downloads_list()` gives the current state. Workers call the wake callback
//! (at most ~4 times a second each) so the UI does not have to spin.
//!
//! Limitation: requests are made here, not by the engine, so they carry no page
//! cookies — downloads behind a login need the engine's network stack (Servo has
//! no download API yet).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use crate::{give_set, now, text, ResultSet};

pub const QUEUED: u8 = 0;
pub const RUNNING: u8 = 1;
pub const PAUSED: u8 = 2;
pub const DONE: u8 = 3;
pub const FAILED: u8 = 4;
pub const CANCELLED: u8 = 5;

/// What the UI asked a running worker to do.
const GO: u8 = 0;
const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

struct Job {
    id: i64,
    url: String,
    path: PathBuf,
    size: AtomicU64, // u64::MAX = unknown
    received: AtomicU64,
    state: AtomicU8,
    control: AtomicU8,
    speed: AtomicU64, // bytes per second, smoothed
    created: i64,
    sha256: Mutex<String>,
    error: Mutex<String>,
}

struct Manager {
    db_path: PathBuf,
    wake: Option<extern "C" fn()>,
    jobs: Mutex<Vec<Arc<Job>>>,
    changes: AtomicU32,
    /// Bytes per second for all downloads together, 0 = unlimited.
    limit: AtomicU64,
}

static MANAGER: OnceLock<Manager> = OnceLock::new();

impl Manager {
    fn changed(&self) {
        self.changes.fetch_add(1, Ordering::Relaxed);
        if let Some(wake) = self.wake {
            wake();
        }
    }

    fn running(&self) -> u64 {
        self.jobs.lock().unwrap().iter().filter(|j| j.state.load(Ordering::Relaxed) == RUNNING).count().max(1) as u64
    }

    fn job(&self, id: i64) -> Option<Arc<Job>> {
        self.jobs.lock().unwrap().iter().find(|j| j.id == id).cloned()
    }

    /// Writes a job's state to the database (from any thread: own connection).
    fn save(&self, job: &Job) {
        let Ok(db) = Connection::open(&self.db_path) else { return };
        let _ = db.busy_timeout(Duration::from_secs(2));
        let size = job.size.load(Ordering::Relaxed);
        let _ = db.execute(
            "UPDATE downloads SET path = ?1, size = ?2, received = ?3, state = ?4, sha256 = ?5, error = ?6 WHERE id = ?7",
            params![
                job.path.to_string_lossy(),
                if size == u64::MAX { -1 } else { size as i64 },
                job.received.load(Ordering::Relaxed) as i64,
                job.state.load(Ordering::Relaxed),
                job.sha256.lock().unwrap().clone(),
                job.error.lock().unwrap().clone(),
                job.id
            ],
        );
    }
}

/// Called by ldb_open: loads earlier downloads (interrupted ones become paused).
pub(crate) fn start(db_path: PathBuf, wake: usize) {
    let wake = if wake == 0 { None } else { Some(unsafe { std::mem::transmute::<usize, extern "C" fn()>(wake) }) };
    let mut jobs = Vec::new();
    if let Ok(db) = Connection::open(&db_path) {
        if let Ok(mut stmt) =
            db.prepare("SELECT id, url, path, size, received, state, sha256, error, created FROM downloads ORDER BY id")
        {
            let rows = stmt.query_map([], |r| {
                let state: u8 = r.get(5)?;
                let size: i64 = r.get(3)?;
                Ok(Arc::new(Job {
                    id: r.get(0)?,
                    url: r.get(1)?,
                    path: PathBuf::from(r.get::<_, String>(2)?),
                    size: AtomicU64::new(if size < 0 { u64::MAX } else { size as u64 }),
                    received: AtomicU64::new(r.get::<_, i64>(4)? as u64),
                    state: AtomicU8::new(if state == RUNNING || state == QUEUED { PAUSED } else { state }),
                    control: AtomicU8::new(GO),
                    speed: AtomicU64::new(0),
                    created: r.get(8)?,
                    sha256: Mutex::new(r.get(6)?),
                    error: Mutex::new(r.get(7)?),
                }))
            });
            if let Ok(rows) = rows {
                jobs.extend(rows.flatten());
            }
        }
    }
    let _ = MANAGER.set(Manager {
        db_path,
        wake,
        jobs: Mutex::new(jobs),
        changes: AtomicU32::new(1),
        limit: AtomicU64::new(0),
    });
}

pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    // XDG user dirs: XDG_DOWNLOAD_DIR="$HOME/Pobrane"
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    if let Ok(dirs) = std::fs::read_to_string(config.join("user-dirs.dirs")) {
        for line in dirs.lines() {
            if let Some(value) = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=") {
                let value = value.trim_matches('"').replace("$HOME", &home.to_string_lossy());
                return PathBuf::from(value);
            }
        }
    }
    home.join("Downloads")
}

/// A file name for a URL: its last path segment, cleaned.
fn name_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let path = path.split_once("://").map(|(_, r)| r).unwrap_or(path);
    let last = path.rsplit('/').next().filter(|s| !s.is_empty() && path.contains('/')).unwrap_or("pobrany-plik");
    clean_name(&percent_decode(last))
}

fn clean_name(name: &str) -> String {
    let name: String = name.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    let name = name.trim().trim_start_matches('.').to_string();
    if name.is_empty() { "pobrany-plik".into() } else { name }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `dir/name`, or `dir/name (2).ext` … if taken (by a file or another download).
fn unique_path(dir: &Path, name: &str, taken: &[PathBuf]) -> PathBuf {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let mut n = 1;
    loop {
        let candidate = if n == 1 { dir.join(name) } else { dir.join(format!("{stem} ({n}){ext}")) };
        let part = part_path(&candidate);
        if !candidate.exists() && !part.exists() && !taken.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

fn spawn(job: Arc<Job>) {
    job.control.store(GO, Ordering::Relaxed);
    job.state.store(RUNNING, Ordering::Relaxed);
    job.error.lock().unwrap().clear();
    std::thread::Builder::new()
        .name(format!("lumicore-download-{}", job.id))
        .spawn(move || {
            let m = MANAGER.get().expect("lumicore: downloads not started");
            m.save(&job);
            m.changed();
            let result = run(m, &job);
            job.speed.store(0, Ordering::Relaxed);
            match result {
                Ok(()) => job.state.store(DONE, Ordering::Relaxed),
                Err(Stop::Paused) => job.state.store(PAUSED, Ordering::Relaxed),
                Err(Stop::Cancelled) => {
                    let _ = std::fs::remove_file(part_path(&job.path));
                    job.received.store(0, Ordering::Relaxed);
                    job.state.store(CANCELLED, Ordering::Relaxed);
                }
                Err(Stop::Failed(e)) => {
                    eprintln!("lumicore: download {}: {e}", job.url);
                    *job.error.lock().unwrap() = e;
                    job.state.store(FAILED, Ordering::Relaxed);
                }
            }
            m.save(&job);
            m.changed();
        })
        .expect("lumicore: cannot start a download thread");
}

enum Stop {
    Paused,
    Cancelled,
    Failed(String),
}

fn run(m: &Manager, job: &Job) -> Result<(), Stop> {
    let part = part_path(&job.path);
    if let Some(dir) = job.path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Stop::Failed(e.to_string()))?;
    }
    let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(20)).timeout_read(Duration::from_secs(60)).build();
    let mut request = agent.get(&job.url).set("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) LumiWeb");
    if have > 0 {
        request = request.set("Range", &format!("bytes={have}-"));
    }
    let response = request.call().map_err(|e| Stop::Failed(e.to_string()))?;
    // 206 = the server continues where we stopped; anything else starts over.
    let resumed = have > 0 && response.status() == 206;
    let length: Option<u64> = response.header("Content-Length").and_then(|v| v.parse().ok());
    let total = match (resumed, length) {
        (true, Some(l)) => Some(have + l),
        (false, Some(l)) => Some(l),
        _ => response
            .header("Content-Range")
            .and_then(|v| v.rsplit('/').next())
            .and_then(|v| v.parse().ok()),
    };
    job.size.store(total.unwrap_or(u64::MAX), Ordering::Relaxed);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(&part)
        .map_err(|e| Stop::Failed(e.to_string()))?;
    let mut received = if resumed { have } else { 0 };
    job.received.store(received, Ordering::Relaxed);

    let mut body = response.into_reader();
    let mut buf = vec![0u8; 64 * 1024];
    let started = Instant::now();
    let mut window_start = Instant::now();
    let mut window_bytes = 0u64;
    let mut last_report = Instant::now();
    let mut last_saved = Instant::now();
    loop {
        match job.control.load(Ordering::Relaxed) {
            PAUSE => return Err(Stop::Paused),
            CANCEL => return Err(Stop::Cancelled),
            _ => {}
        }
        // Speed limit: read in smaller pieces and sleep off any lead over it.
        let limit = m.limit.load(Ordering::Relaxed) / m.running();
        let chunk = if limit > 0 { (limit as usize / 8).clamp(1024, buf.len()) } else { buf.len() };
        let n = body.read(&mut buf[..chunk]).map_err(|e| Stop::Failed(e.to_string()))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| Stop::Failed(e.to_string()))?;
        received += n as u64;
        window_bytes += n as u64;
        job.received.store(received, Ordering::Relaxed);
        if limit > 0 {
            let due = Duration::from_secs_f64(window_bytes as f64 / limit as f64);
            let spent = window_start.elapsed();
            if due > spent {
                std::thread::sleep(due - spent);
            }
        }
        let window = window_start.elapsed().as_secs_f64();
        if window >= 1.0 {
            let rate = (window_bytes as f64 / window) as u64;
            let old = job.speed.load(Ordering::Relaxed);
            job.speed.store(if old == 0 { rate } else { (old * 2 + rate) / 3 }, Ordering::Relaxed);
            window_start = Instant::now();
            window_bytes = 0;
        } else if job.speed.load(Ordering::Relaxed) == 0 && started.elapsed().as_secs_f64() > 0.3 {
            job.speed.store((window_bytes as f64 / window.max(0.001)) as u64, Ordering::Relaxed);
        }
        if last_report.elapsed() >= Duration::from_millis(250) {
            last_report = Instant::now();
            m.changed();
        }
        if last_saved.elapsed() >= Duration::from_secs(5) {
            last_saved = Instant::now();
            m.save(job);
        }
    }
    file.flush().map_err(|e| Stop::Failed(e.to_string()))?;
    drop(file);
    if let Some(total) = total {
        if received < total {
            return Err(Stop::Failed(format!("połączenie przerwane ({received} z {total} B)")));
        }
    }
    job.size.store(received, Ordering::Relaxed);
    std::fs::rename(&part, &job.path).map_err(|e| Stop::Failed(e.to_string()))?;
    *job.sha256.lock().unwrap() = sha256_file(&job.path).map_err(|e| Stop::Failed(e.to_string()))?;
    Ok(())
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

// --- C ABI ------------------------------------------------------------------------------

/// Starts downloading `url` into `dir` (empty = the user's download folder) under
/// `name` (empty = taken from the URL). Returns the download's id, 0 on failure.
#[no_mangle]
pub unsafe extern "C" fn ldb_download_start(
    url: *const u8,
    url_len: usize,
    dir: *const u8,
    dir_len: usize,
    name: *const u8,
    name_len: usize,
) -> i64 {
    let Some(m) = MANAGER.get() else { return 0 };
    let url = text(url, url_len).to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return 0;
    }
    let dir = match text(dir, dir_len) {
        "" => default_dir(),
        d => PathBuf::from(d),
    };
    let name = match text(name, name_len) {
        "" => name_from_url(&url),
        n => clean_name(n),
    };
    let taken: Vec<PathBuf> = m.jobs.lock().unwrap().iter().map(|j| j.path.clone()).collect();
    let path = unique_path(&dir, &name, &taken);
    let created = now();
    let id = crate::with_db(|db| {
        db.execute(
            "INSERT INTO downloads (url, path, created) VALUES (?1, ?2, ?3)",
            params![url, path.to_string_lossy(), created],
        )?;
        Ok(db.last_insert_rowid())
    });
    if id == 0 {
        return 0;
    }
    let job = Arc::new(Job {
        id,
        url,
        path,
        size: AtomicU64::new(u64::MAX),
        received: AtomicU64::new(0),
        state: AtomicU8::new(QUEUED),
        control: AtomicU8::new(GO),
        speed: AtomicU64::new(0),
        created,
        sha256: Mutex::new(String::new()),
        error: Mutex::new(String::new()),
    });
    m.jobs.lock().unwrap().push(job.clone());
    spawn(job);
    id
}

#[no_mangle]
pub extern "C" fn ldb_download_pause(id: i64) {
    if let Some(job) = MANAGER.get().and_then(|m| m.job(id)) {
        job.control.store(PAUSE, Ordering::Relaxed);
    }
}

/// Continues a paused or failed download (from where it stopped, if the server allows).
#[no_mangle]
pub extern "C" fn ldb_download_resume(id: i64) {
    if let Some(job) = MANAGER.get().and_then(|m| m.job(id)) {
        let state = job.state.load(Ordering::Relaxed);
        if state == PAUSED || state == FAILED || state == CANCELLED {
            spawn(job);
        }
    }
}

/// Stops a download and deletes its partial file.
#[no_mangle]
pub extern "C" fn ldb_download_cancel(id: i64) {
    let Some(m) = MANAGER.get() else { return };
    if let Some(job) = m.job(id) {
        if job.state.load(Ordering::Relaxed) == RUNNING {
            job.control.store(CANCEL, Ordering::Relaxed);
        } else if job.state.load(Ordering::Relaxed) != DONE {
            let _ = std::fs::remove_file(part_path(&job.path));
            job.received.store(0, Ordering::Relaxed);
            job.state.store(CANCELLED, Ordering::Relaxed);
            m.save(&job);
            m.changed();
        }
    }
}

/// Removes a download from the list (the downloaded file stays).
#[no_mangle]
pub extern "C" fn ldb_download_forget(id: i64) {
    let Some(m) = MANAGER.get() else { return };
    let Some(job) = m.job(id) else { return };
    if job.state.load(Ordering::Relaxed) == RUNNING {
        return;
    }
    if job.state.load(Ordering::Relaxed) != DONE {
        let _ = std::fs::remove_file(part_path(&job.path));
    }
    m.jobs.lock().unwrap().retain(|j| j.id != id);
    crate::with_db(|db| db.execute("DELETE FROM downloads WHERE id = ?1", [id]).map(|_| ()));
    m.changed();
}

/// Speed limit for all downloads together, in bytes per second (0 = none).
#[no_mangle]
pub extern "C" fn ldb_downloads_set_limit(bytes_per_second: u64) {
    if let Some(m) = MANAGER.get() {
        m.limit.store(bytes_per_second, Ordering::Relaxed);
    }
}

#[no_mangle]
pub extern "C" fn ldb_downloads_limit() -> u64 {
    MANAGER.get().map_or(0, |m| m.limit.load(Ordering::Relaxed))
}

/// Grows whenever a download changed; compare with the last value seen.
#[no_mangle]
pub extern "C" fn ldb_downloads_changes() -> u32 {
    MANAGER.get().map_or(0, |m| m.changes.load(Ordering::Relaxed))
}

/// Number of downloads running now.
#[no_mangle]
pub extern "C" fn ldb_downloads_active() -> u32 {
    MANAGER.get().map_or(0, |m| {
        m.jobs.lock().unwrap().iter().filter(|j| j.state.load(Ordering::Relaxed) == RUNNING).count() as u32
    })
}

/// Newest first. Columns: 0 id, 1 url, 2 path, 3 file name, 4 size (-1 unknown),
/// 5 received, 6 state (0 queued, 1 running, 2 paused, 3 done, 4 failed,
/// 5 cancelled), 7 speed B/s, 8 sha256, 9 error, 10 created.
#[no_mangle]
pub extern "C" fn ldb_downloads_list() -> u32 {
    let Some(m) = MANAGER.get() else { return give_set(ResultSet::new(Vec::new())) };
    let rows = m
        .jobs
        .lock()
        .unwrap()
        .iter()
        .rev()
        .map(|j| {
            let size = j.size.load(Ordering::Relaxed);
            vec![
                j.id.to_string(),
                j.url.clone(),
                j.path.to_string_lossy().into_owned(),
                j.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                if size == u64::MAX { "-1".into() } else { size.to_string() },
                j.received.load(Ordering::Relaxed).to_string(),
                j.state.load(Ordering::Relaxed).to_string(),
                j.speed.load(Ordering::Relaxed).to_string(),
                j.sha256.lock().unwrap().clone(),
                j.error.lock().unwrap().clone(),
                j.created.to_string(),
            ]
        })
        .collect();
    give_set(ResultSet::new(rows))
}

/// Checks a finished file against an expected SHA-256 (hex, any case):
/// 1 = matches, 0 = differs, 2 = not finished or unknown.
#[no_mangle]
pub unsafe extern "C" fn ldb_download_verify(id: i64, expected: *const u8, len: usize) -> u32 {
    let Some(job) = MANAGER.get().and_then(|m| m.job(id)) else { return 2 };
    let hash = job.sha256.lock().unwrap().clone();
    if hash.is_empty() {
        return 2;
    }
    (hash.eq_ignore_ascii_case(text(expected, len).trim())) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(name_from_url("https://a.org/files/Raport%20Q3.pdf?x=1"), "Raport Q3.pdf");
        assert_eq!(name_from_url("https://a.org/"), "pobrany-plik");
        assert_eq!(name_from_url("https://a.org"), "pobrany-plik");
        assert_eq!(clean_name("../../etc/passwd"), "_.._etc_passwd");
        let dir = std::env::temp_dir();
        let taken = vec![dir.join("lumicore-test.bin")];
        assert_eq!(unique_path(&dir, "lumicore-test.bin", &taken), dir.join("lumicore-test (2).bin"));
    }
}
