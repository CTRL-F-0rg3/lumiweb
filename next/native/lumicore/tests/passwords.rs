//! The password store through its C ABI: saving, the primary password, locking.

use std::ffi::CStr;

use lumicore::passwords::*;
use lumicore::*;

fn cell(set: u32, row: u32, col: u32) -> String {
    unsafe { CStr::from_ptr(ldb_text(set, row, col)) }.to_string_lossy().into_owned()
}

fn password(id: i64) -> String {
    unsafe { CStr::from_ptr(ldb_pw_password(id)) }.to_string_lossy().into_owned()
}

unsafe fn save(url: &str, user: &str, pw: &str) -> i64 {
    ldb_pw_save(url.as_ptr(), url.len(), user.as_ptr(), user.len(), pw.as_ptr(), pw.len())
}

unsafe fn check(url: &str, user: &str, pw: &str) -> u32 {
    ldb_pw_check(url.as_ptr(), url.len(), user.as_ptr(), user.len(), pw.as_ptr(), pw.len())
}

#[test]
fn store_primary_password_and_lock() {
    let dir = std::env::temp_dir().join(format!("lumicore-passwords-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let p = dir.to_string_lossy().into_owned();
    unsafe {
        assert_eq!(ldb_open(p.as_ptr(), p.len(), 0), 1);
        assert_eq!(ldb_pw_state(), 0);

        // Without a primary password the store opens by itself.
        let url = "https://www.example.com/login?next=/";
        assert_eq!(check(url, "jan", "tajne1"), CHECK_NEW);
        let id = save(url, "jan", "tajne1");
        assert!(id > 0);
        assert_eq!(ldb_pw_state(), STATE_EXISTS | STATE_UNLOCKED);
        assert_eq!(check("https://www.example.com/", "jan", "tajne1"), CHECK_SAVED);
        assert_eq!(check(url, "jan", "inne"), CHECK_CHANGED);
        assert_eq!(check("https://example.com/", "jan", "tajne1"), CHECK_NEW, "another origin");
        assert_eq!(save(url, "jan", "tajne2"), id, "same user: updated");
        assert_eq!(password(id), "tajne2");
        save("https://other.test/", "ola", "x");
        assert_eq!(ldb_pw_count(url.as_ptr(), url.len()), 1);
        let q = "EXAMPLE";
        let set = ldb_pw_list(q.as_ptr(), q.len());
        assert_eq!(ldb_rows(set), 1);
        assert_eq!(cell(set, 0, 1), "https://www.example.com");
        assert_eq!(cell(set, 0, 2), "jan");
        ldb_free(set);

        // Nothing readable in the database itself.
        let raw = std::fs::read(dir.join("lumiweb.db")).unwrap();
        assert!(!raw.windows(6).any(|w| w == b"tajne2"));

        // A primary password: wrong ones are refused, locking hides the logins.
        let (old, new) = ("", "Kot w butach");
        assert_eq!(ldb_pw_set_primary(old.as_ptr(), 0, "x".as_ptr(), 1), 1);
        assert_eq!(ldb_pw_set_primary("zle".as_ptr(), 3, new.as_ptr(), new.len()), 0);
        assert_eq!(ldb_pw_set_primary("x".as_ptr(), 1, new.as_ptr(), new.len()), 1);
        ldb_pw_lock();
        assert_eq!(ldb_pw_state(), STATE_EXISTS | STATE_PRIMARY);
        assert_eq!(password(id), "");
        assert_eq!(ldb_pw_list(std::ptr::null(), 0), 0);
        assert_eq!(check(url, "jan", "tajne2"), CHECK_LOCKED);
        assert_eq!(ldb_pw_unlock("zle".as_ptr(), 3), 0);
        assert_eq!(ldb_pw_unlock(new.as_ptr(), new.len()), 1);
        assert_eq!(password(id), "tajne2");

        // Removing it again, then forgetting everything.
        assert_eq!(ldb_pw_set_primary(new.as_ptr(), new.len(), old.as_ptr(), 0), 1);
        ldb_pw_lock();
        assert_eq!(password(id), "tajne2", "opens by itself again");
        ldb_pw_reset();
        assert_eq!(ldb_pw_state(), 0);
        assert_eq!(ldb_pw_count(url.as_ptr(), url.len()), 0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
