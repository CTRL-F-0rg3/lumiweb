//! lumiupdate — runs LumiWeb's updater in the background, with a flat C ABI made to
//! be called from xore (which cannot start processes itself).
//!
//! All the real work (dependencies, git, building, switching versions) is done by
//! `next/update.sh`; see the comment at its top. This library only starts it, reads
//! the "@" lines it prints (its protocol) on a thread, and keeps the latest state for
//! the UI to poll. Like lumigfx and lumimedia it never calls into xore: the reader
//! thread only calls the wake callback given to `lu_init`.
//!
//! One run at a time; all functions are meant for the UI thread.

use std::ffi::{c_char, CString};
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt; // process_group
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// What the updater is doing / found out. Same numbers as ui/browser/update.xro.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
enum State {
    /// Nothing asked yet.
    Idle = 0,
    Checking = 1,
    /// A newer version is on GitHub (not installed yet).
    Available = 2,
    UpToDate = 3,
    Installing = 4,
    /// A new version is installed; it runs after a restart.
    Installed = 5,
    Failed = 6,
}

struct Status {
    state: State,
    /// Latest human-readable text (Polish): progress, or what went wrong.
    message: String,
    /// The commit of the newest version (Available / UpToDate / Installed).
    commit: String,
    /// Bumped on every change, so the UI re-reads only when something happened.
    changes: u32,
}

struct Updater {
    status: Arc<Mutex<Status>>,
    wake: Option<extern "C" fn()>,
    /// Keeps the last string handed to the UI alive until the next call.
    text: CString,
}

thread_local! {
    static UPDATER: std::cell::RefCell<Updater> = std::cell::RefCell::new(Updater {
        status: Arc::new(Mutex::new(Status { state: State::Idle, message: String::new(), commit: String::new(), changes: 0 })),
        wake: None,
        text: CString::default(),
    });
}

/// `wake` is the address of a `void (*)(void)` that wakes the UI loop (0 = none).
#[no_mangle]
pub extern "C" fn lu_init(wake: usize) {
    UPDATER.with(|u| {
        u.borrow_mut().wake = if wake == 0 {
            None
        } else {
            Some(unsafe { std::mem::transmute::<usize, extern "C" fn()>(wake) })
        };
    })
}

/// Asks GitHub whether a newer version exists. Ignored while a run is going on.
#[no_mangle]
pub extern "C" fn lu_check() {
    start("check", State::Checking);
}

/// Fetches, builds and installs the newest version. Ignored while a run is going on.
#[no_mangle]
pub extern "C" fn lu_install() {
    start("install", State::Installing);
}

/// The current state (see `State`).
#[no_mangle]
pub extern "C" fn lu_state() -> u32 {
    UPDATER.with(|u| u.borrow().status.lock().map(|s| s.state as u32).unwrap_or(State::Failed as u32))
}

/// Grows whenever the state or the message changes.
#[no_mangle]
pub extern "C" fn lu_changes() -> u32 {
    UPDATER.with(|u| u.borrow().status.lock().map(|s| s.changes).unwrap_or(0))
}

/// The latest message; copy it at once.
#[no_mangle]
pub extern "C" fn lu_message() -> *const c_char {
    UPDATER.with(|u| {
        let mut u = u.borrow_mut();
        let message = u.status.lock().map(|s| s.message.clone()).unwrap_or_default();
        u.text = CString::new(message.replace('\0', "")).unwrap_or_default();
        u.text.as_ptr()
    })
}

/// Starts the installed version, opening `url` (may be empty), as a process of its
/// own. Returns 1 when it started: the caller then quits normally (so the engine
/// saves its profile); 0 if it could not be started (see `lu_message`).
#[no_mangle]
pub unsafe extern "C" fn lu_restart(url: *const u8, len: usize) -> u32 {
    let url = if url.is_null() { "" } else { std::str::from_utf8(std::slice::from_raw_parts(url, len)).unwrap_or("") };
    let program = installed_binary();
    let mut command = Command::new(&program);
    if !url.is_empty() {
        command.arg(url);
    }
    // Its own session: it must outlive this process.
    command.process_group(0).stdin(Stdio::null());
    match command.spawn() {
        Ok(_) => 1,
        Err(error) => {
            set_failed(format!("Nie udało się uruchomić {}: {error}", program.display()));
            0
        }
    }
}

// --- internals ---------------------------------------------------------------------

/// Where update.sh is: `LUMIWEB_UPDATER`, else next to the binary (an installed
/// version), else in the source tree when running from `next/ui/build/`.
fn script() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("LUMIWEB_UPDATER") {
        return Some(PathBuf::from(path));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join("update.sh"), dir.join("../../update.sh")].into_iter().find(|p| p.is_file())
}

/// `current/lumiweb` in the updater's home (same rules as update.sh).
fn installed_binary() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let root = std::env::var_os("LUMIWEB_HOME").map(PathBuf::from).unwrap_or_else(|| data.join("lumiweb"));
    root.join("current/lumiweb")
}

fn set_failed(message: String) {
    UPDATER.with(|u| {
        if let Ok(mut s) = u.borrow().status.lock() {
            s.state = State::Failed;
            s.message = message;
            s.changes = s.changes.wrapping_add(1);
        }
    })
}

fn start(command: &str, running: State) {
    UPDATER.with(|u| {
        let u = u.borrow();
        {
            let Ok(mut s) = u.status.lock() else { return };
            if matches!(s.state, State::Checking | State::Installing) {
                return;
            }
            s.state = running;
            s.message.clear();
            s.changes = s.changes.wrapping_add(1);
        }
        let Some(script) = script() else {
            drop(u);
            set_failed("Nie znaleziono update.sh".into());
            return;
        };
        let child = Command::new("bash")
            .arg(&script)
            .arg(command)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()) // update.sh logs to update.log itself
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                drop(u);
                set_failed(format!("Nie udało się uruchomić update.sh: {error}"));
                return;
            }
        };
        let stdout = child.stdout.take().expect("piped stdout");
        let status = Arc::clone(&u.status);
        let wake = u.wake;
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(mut s) = status.lock() {
                    apply(&mut s, &line);
                    s.changes = s.changes.wrapping_add(1);
                }
                if let Some(wake) = wake {
                    wake();
                }
            }
            let exit = child.wait();
            if let Ok(mut s) = status.lock() {
                // The script ended without saying how it went: it crashed.
                if s.state == running {
                    s.state = if exit.map(|e| e.success()).unwrap_or(false) { State::Idle } else { State::Failed };
                    if s.state == State::Failed && s.message.is_empty() {
                        s.message = "update.sh przerwał pracę (szczegóły w update.log)".into();
                    }
                    s.changes = s.changes.wrapping_add(1);
                }
            }
            if let Some(wake) = wake {
                wake();
            }
        });
    })
}

/// Applies one line of update.sh's protocol.
fn apply(status: &mut Status, line: &str) {
    let Some(rest) = line.strip_prefix('@') else { return };
    let (kind, text) = rest.split_once(' ').unwrap_or((rest, ""));
    let (first, others) = text.split_once(' ').unwrap_or((text, ""));
    match kind {
        "status" => status.message = text.to_string(),
        "available" => {
            status.state = State::Available;
            status.commit = first.to_string();
            status.message = format!("Dostępna nowa wersja: {others}");
        }
        "uptodate" => {
            status.state = State::UpToDate;
            status.commit = first.to_string();
            status.message = "Masz najnowszą wersję".into();
        }
        "installed" => {
            status.state = State::Installed;
            status.commit = first.to_string();
            status.message = "Nowa wersja zainstalowana: uruchom ponownie".into();
        }
        "error" => {
            status.state = State::Failed;
            status.message = text.to_string();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_lines() {
        let mut s = Status { state: State::Checking, message: String::new(), commit: String::new(), changes: 0 };
        apply(&mut s, "@status Sprawdzam");
        assert_eq!((s.state, s.message.as_str()), (State::Checking, "Sprawdzam"));
        apply(&mut s, "@available abc123 nowa wersja");
        assert_eq!((s.state, s.commit.as_str()), (State::Available, "abc123"));
        apply(&mut s, "zwykły log");
        assert_eq!(s.state, State::Available);
        apply(&mut s, "@error Brak sieci");
        assert_eq!((s.state, s.message.as_str()), (State::Failed, "Brak sieci"));
    }
}
