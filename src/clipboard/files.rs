use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io;
use std::iter::once;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, percent_encode};
use rustix::fs::{Access, AtFlags, CWD, accessat};

pub const URI_LIST: &str = "text/uri-list";
pub const GNOME_FILES: &str = "x-special/gnome-copied-files";
pub const MIMES: [&str; 2] = [GNOME_FILES, URI_LIST];
const URI_PATH: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub fn gnome_operation(text: &str) -> Option<(bool, &str)> {
    let (operation, paths) = text.split_once('\n')?;
    let copy = match operation.trim_end_matches('\r') {
        "copy" => true,
        "cut" => false,
        _ => return None,
    };
    Some((copy, paths))
}

fn uri_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

pub fn web_links(text: &str) -> bool {
    uri_lines(text)
        .try_fold(false, |_, uri| {
            (uri.starts_with("https://") || uri.starts_with("http://")).then_some(true)
        })
        .unwrap_or(false)
}

pub fn decode(text: &str) -> Option<Vec<PathBuf>> {
    let paths = uri_lines(text)
        .map(decode_uri)
        .collect::<Option<Vec<_>>>()?;
    (!paths.is_empty()).then_some(paths)
}

fn decode_uri(uri: &str) -> Option<PathBuf> {
    let (scheme, mut path) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    if let Some(authority) = path.strip_prefix("//") {
        let separator = authority.find('/')?;
        let host = &authority[..separator];
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            return None;
        }
        path = &authority[separator..];
    }
    if !path.starts_with('/') || path.contains(['#', '?']) {
        return None;
    }
    if path.split('%').skip(1).any(|escape| {
        !matches!(escape.as_bytes(), [a, b, ..] if a.is_ascii_hexdigit() && b.is_ascii_hexdigit())
    }) {
        return None;
    }
    let bytes = percent_decode_str(path).collect::<Vec<_>>();
    if bytes.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(&bytes)))
}

pub fn encode(paths: &[PathBuf], newline: &str) -> String {
    paths
        .iter()
        .flat_map(|path| {
            let encoded_path = percent_encode(path.as_os_str().as_bytes(), URI_PATH);
            once("file://").chain(encoded_path).chain(once(newline))
        })
        .collect()
}

pub fn check_access(paths: &[PathBuf]) -> io::Result<()> {
    paths
        .iter()
        .try_for_each(|path| accessible_metadata(path).map(drop))
}

pub fn accessible_metadata(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::metadata(path)?;
    let access = if metadata.is_dir() {
        Access::READ_OK | Access::EXEC_OK
    } else if metadata.is_file() {
        Access::READ_OK
    } else {
        return Err(io::Error::other("Path is neither a file nor a directory"));
    };
    accessat(CWD, path, access, AtFlags::EACCESS)?;
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_links_require_at_least_one_uri_and_reject_mixed_lists() {
        assert!(web_links(
            "# comment\r\nhttps://example.test/a\r\nhttp://example.test/b\n"
        ));
        assert!(!web_links("# comment\n\n"));
        assert!(!web_links("https://example.test/a\nfile:///tmp/b\n"));
    }

    #[test]
    fn file_uris_round_trip_order_and_raw_filename_bytes() {
        let paths = [
            PathBuf::from("/tmp/файл #?.png"),
            PathBuf::from(OsStr::from_bytes(b"/tmp/dir/\xff%\n")),
        ];
        let text = encode(&paths, "\r\n");
        assert_eq!(
            text,
            "file:///tmp/%D1%84%D0%B0%D0%B9%D0%BB%20%23%3F.png\r\nfile:///tmp/dir/%FF%25%0A\r\n"
        );
        assert_eq!(decode(&text).unwrap(), paths);
        assert_eq!(
            decode("# comment\r\nfile://LOCALHOST/tmp/a\r\nfile:/tmp/b\n").unwrap(),
            [Path::new("/tmp/a"), Path::new("/tmp/b")]
        );
    }

    #[test]
    fn malformed_or_nonlocal_members_reject_the_whole_group() {
        for uri in [
            "file://remote/tmp/a",
            "file:relative",
            "file:///tmp/%00",
            "file:///tmp/%fg",
            "file:///tmp/%",
            "file:///tmp/filename#fragment",
            "https://example.test/a",
        ] {
            assert!(decode(&format!("file:///tmp/a\n{uri}")).is_none());
        }
        assert!(decode("# empty\n").is_none());
    }
}
