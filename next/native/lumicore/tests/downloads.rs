//! Downloads against a tiny local HTTP server that understands Range.

use std::ffi::CStr;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use lumicore::downloads::*;
use lumicore::*;

fn serve(body: Vec<u8>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut start = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                    start = v.trim().trim_end_matches('-').parse().unwrap_or(0);
                }
            }
            let mut stream = stream;
            let part = &body[start..];
            let head = if start > 0 {
                format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{}\r\nConnection: close\r\n\r\n",
                    part.len(), body.len() - 1, body.len()
                )
            } else {
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", part.len())
            };
            let _ = stream.write_all(head.as_bytes());
            for chunk in part.chunks(16 * 1024) {
                if stream.write_all(chunk).is_err() {
                    break;
                }
            }
        }
    });
    port
}

fn state_of(id: i64) -> (i64, i64, String, String) {
    let set = ldb_downloads_list();
    let mut out = (-1, 0, String::new(), String::new());
    for row in 0..ldb_rows(set) {
        if ldb_int(set, row, 0) == id {
            let text = |c| unsafe { CStr::from_ptr(ldb_text(set, row, c)) }.to_string_lossy().into_owned();
            out = (ldb_int(set, row, 6), ldb_int(set, row, 5), text(8), text(2));
        }
    }
    ldb_free(set);
    out
}

fn wait_for(id: i64, want: i64) -> (i64, i64, String, String) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let s = state_of(id);
        if s.0 == want || Instant::now() > deadline {
            return s;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn download_pause_resume_checksum() {
    let body: Vec<u8> = (0..2_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let port = serve(body.clone());
    let profile = std::env::temp_dir().join(format!("lumicore-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile);
    let p = profile.to_string_lossy().into_owned();
    let out = profile.join("out").to_string_lossy().into_owned();
    unsafe {
        assert_eq!(ldb_open(p.as_ptr(), p.len(), 0), 1);
        // Slow it down enough to pause midway.
        ldb_downloads_set_limit(1_000_000);
        let url = format!("http://127.0.0.1:{port}/pliki/dane%20testowe.bin");
        let id = ldb_download_start(url.as_ptr(), url.len(), out.as_ptr(), out.len(), std::ptr::null(), 0);
        assert!(id > 0);
        std::thread::sleep(Duration::from_millis(500));
        ldb_download_pause(id);
        let (state, received, _, path) = wait_for(id, PAUSED as i64);
        assert_eq!(state, PAUSED as i64);
        assert!(received > 0 && received < body.len() as i64, "{received}");
        assert!(path.ends_with("dane testowe.bin"), "{path}");

        ldb_downloads_set_limit(0);
        ldb_download_resume(id);
        let (state, received, sha, path) = wait_for(id, DONE as i64);
        assert_eq!(state, DONE as i64);
        assert_eq!(received, body.len() as i64);
        assert_eq!(std::fs::read(&path).unwrap(), body);
        assert_eq!(sha.len(), 64);
        assert_eq!(ldb_download_verify(id, sha.to_uppercase().as_ptr(), 64), 1);
        assert_eq!(ldb_download_verify(id, "00".as_ptr(), 2), 0);
    }
    let _ = std::fs::remove_dir_all(&profile);
}
