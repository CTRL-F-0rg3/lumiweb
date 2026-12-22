//! The C ABI end to end, on a throwaway profile.

use std::ffi::CStr;

use lumicore::history::*;
use lumicore::notes::*;
use lumicore::sites::*;
use lumicore::*;

fn s(v: &str) -> (*const u8, usize) {
    (v.as_ptr(), v.len())
}

fn cell(set: u32, row: u32, col: u32) -> String {
    unsafe { CStr::from_ptr(ldb_text(set, row, col)) }.to_string_lossy().into_owned()
}

#[test]
fn history_sites_notes() {
    let dir = std::env::temp_dir().join(format!("lumicore-abi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let p = dir.to_string_lossy().into_owned();
    unsafe {
        assert_eq!(ldb_open(p.as_ptr(), p.len(), 0), 1);

        let (u, ul) = s("https://www.example.com/serwery");
        let (t, tl) = s("Przewodnik");
        ldb_history_add(u, ul, t, tl);
        let (b, bl) = s("Jak skonfigurować serwer Żółwia w trzy minuty");
        ldb_history_set_text(u, ul, b, bl);
        let (u2, ul2) = s("https://rust-lang.org/");
        let (t2, tl2) = s("Rust");
        ldb_history_add(u2, ul2, t2, tl2);

        // Content search, prefix and diacritics-insensitive.
        let (q, ql) = s("zolw");
        let set = ldb_history_search(q, ql, std::ptr::null(), 0, 0, 0, 0);
        assert_eq!(ldb_rows(set), 1);
        assert_eq!(cell(set, 0, 3), "example.com");
        assert!(cell(set, 0, 6).contains("Żółwia"), "{}", cell(set, 0, 6));
        ldb_free(set);
        // With the Polish letters typed, the snippet marks the match.
        let (q2, ql2) = s("żółw serw");
        let set = ldb_history_search(q2, ql2, std::ptr::null(), 0, 0, 0, 0);
        assert_eq!(ldb_rows(set), 1);
        assert!(cell(set, 0, 6).contains("[Żółwia]"), "{}", cell(set, 0, 6));
        ldb_free(set);

        // Domain filter, no query.
        let (d, dl) = s("rust-lang.org");
        let set = ldb_history_search(std::ptr::null(), 0, d, dl, 0, 0, 0);
        assert_eq!(ldb_rows(set), 1);
        assert_eq!(cell(set, 0, 2), "Rust");
        ldb_free(set);

        // Retitling keeps the stored page text searchable.
        let (t3, tl3) = s("Nowy tytuł");
        ldb_history_add(u, ul, t3, tl3);
        let set = ldb_history_search(q, ql, std::ptr::null(), 0, 0, 0, 0);
        assert_eq!(ldb_rows(set), 1);
        assert_eq!(cell(set, 0, 2), "Nowy tytuł");
        ldb_free(set);

        let (dom, doml) = s("example.com");
        let (k, kl) = s("js");
        ldb_site_set(dom, doml, k, kl, 2);
        assert_eq!(ldb_site_get(dom, doml, k, kl), 2);
        ldb_site_set(dom, doml, k, kl, 0);
        assert_eq!(ldb_site_get(dom, doml, k, kl), 0);

        let (sel, sell) = s("#main > p");
        let (nt, ntl) = s("ważne");
        let id = ldb_note_add(u, ul, sel, sell, nt, ntl);
        assert!(id > 0);
        let (uf, ufl) = s("https://www.example.com/serwery#sekcja");
        let set = ldb_notes_for(uf, ufl);
        assert_eq!(ldb_rows(set), 1);
        assert_eq!(cell(set, 0, 1), "#main > p");
        assert_eq!(ldb_int(set, 0, 0), id);
        ldb_free(set);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
