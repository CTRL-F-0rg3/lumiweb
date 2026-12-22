//! Session snapshots, settings and the "last visit to a site" query.

use std::ffi::CStr;

use lumicore::history::*;
use lumicore::sessions::*;
use lumicore::settings::*;
use lumicore::*;

fn cell(set: u32, row: u32, col: u32) -> String {
    unsafe { CStr::from_ptr(ldb_text(set, row, col)) }.to_string_lossy().into_owned()
}

unsafe fn snapshot(label: &str, auto: bool, urls: &[&str], title: &str) -> i64 {
    ldb_session_begin(label.as_ptr(), label.len(), auto as u32);
    for (i, url) in urls.iter().enumerate() {
        let id = i as i64 + 1;
        let parent = if i == 1 { 1 } else { 0 };
        ldb_session_tab(id, parent, 7, 0, (i == 0) as u32, 120, url.as_ptr(), url.len(), title.as_ptr(), title.len());
    }
    let name = "Praca";
    ldb_session_group(7, name.as_ptr(), name.len(), 3, 0);
    ldb_session_end()
}

#[test]
fn snapshots_settings_last_visit() {
    let dir = std::env::temp_dir().join(format!("lumicore-sessions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let p = dir.to_string_lossy().into_owned();
    unsafe {
        assert_eq!(ldb_open(p.as_ptr(), p.len(), 0), 1);

        // Settings: default until set.
        let key = "low_power";
        assert_eq!(ldb_setting_get(key.as_ptr(), key.len(), 5), 5);
        ldb_setting_set(key.as_ptr(), key.len(), 1);
        assert_eq!(ldb_setting_get(key.as_ptr(), key.len(), 5), 1);

        // Snapshots: an automatic one equal to the newest is not stored twice.
        let a = snapshot("", true, &["https://a.pl/", "https://b.pl/"], "A");
        assert!(a > 0);
        assert_eq!(snapshot("", true, &["https://a.pl/", "https://b.pl/"], "Nowy tytuł"), 0);
        let b = snapshot("Przed zmianą", false, &["https://a.pl/", "https://b.pl/"], "A");
        assert!(b > a, "a named snapshot is always stored");
        let c = snapshot("", true, &["https://c.pl/"], "C");
        assert!(c > b);
        assert_eq!(ldb_session_latest(), c);

        let list = ldb_sessions_list();
        assert_eq!(ldb_rows(list), 3);
        assert_eq!(cell(list, 0, 0), c.to_string());
        assert_eq!(cell(list, 1, 2), "Przed zmianą");
        assert_eq!(cell(list, 2, 4), "2");
        // The equal snapshot refreshed the titles of the first one.
        assert_eq!(cell(list, 2, 5), "Nowy tytuł · Nowy tytuł");
        ldb_free(list);

        let tabs = ldb_session_tabs(a);
        assert_eq!(ldb_rows(tabs), 2);
        assert_eq!(cell(tabs, 1, 1), "1");        // parent
        assert_eq!(cell(tabs, 0, 4), "1");        // active
        assert_eq!(cell(tabs, 0, 5), "120");      // scroll
        assert_eq!(cell(tabs, 1, 6), "https://b.pl/");
        ldb_free(tabs);
        let groups = ldb_session_groups(a);
        assert_eq!(ldb_rows(groups), 1);
        assert_eq!(cell(groups, 0, 1), "Praca");
        ldb_free(groups);

        let label = "Wersja 1";
        ldb_session_rename(a, label.as_ptr(), label.len());
        ldb_session_delete(c);
        let list = ldb_sessions_list();
        assert_eq!(ldb_rows(list), 2);
        assert_eq!(cell(list, 1, 2), "Wersja 1");
        assert_eq!(cell(list, 1, 3), "0");
        ldb_free(list);

        // Last visit of a site counts its subdomains.
        let site = "onet.pl";
        assert_eq!(ldb_history_last_visit(site.as_ptr(), site.len()), 0);
        let (u, t) = ("https://wiadomosci.onet.pl/kraj", "Kraj");
        ldb_history_add(u.as_ptr(), u.len(), t.as_ptr(), t.len());
        assert!(ldb_history_last_visit(site.as_ptr(), site.len()) > 0);
        let other = "net.pl";
        assert_eq!(ldb_history_last_visit(other.as_ptr(), other.len()), 0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
