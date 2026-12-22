//! Which navigations are downloads.
//!
//! Servo 0.9 has no download API: a link to a zip file just fails to display. The
//! delegate therefore looks at the address of every navigation and hands files to
//! the UI (LW_EVENT_DOWNLOAD_REQUESTED), whose download manager saves them.
//! Without the response (Content-Disposition, Content-Type) only the file
//! extension can tell; links that hide it can still be saved from the UI's menu.

use url::Url;

/// Extensions of files a browser saves rather than shows.
const EXTENSIONS: &[&str] = &[
    // archives and disk images
    "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "lz", "iso", "img", "dmg",
    // installers and packages
    "exe", "msi", "deb", "rpm", "apk", "appimage", "flatpak", "pkg", "jar", "xpi", "crx", "snap",
    // documents Servo cannot display
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "epub", "mobi", "rtf",
    // other
    "torrent", "bin", "csv", "ics", "vcf", "psd", "ai", "sketch", "blend", "stl",
];

pub fn is_download(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(name) = url.path_segments().and_then(|mut s| s.next_back()) else { return false };
    let Some((_, extension)) = name.rsplit_once('.') else { return false };
    let extension = extension.to_ascii_lowercase();
    EXTENSIONS.contains(&extension.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_extension() {
        let yes = |u: &str| is_download(&Url::parse(u).unwrap());
        assert!(yes("https://github.com/a/b/archive/refs/heads/main.ZIP"));
        assert!(yes("https://x.org/f/setup.exe?v=2"));
        assert!(!yes("https://x.org/page.html"));
        assert!(!yes("https://x.org/zip/"));
        assert!(!yes("file:///tmp/a.zip"));
    }
}
