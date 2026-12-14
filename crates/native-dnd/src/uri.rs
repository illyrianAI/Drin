//! Bounded local `text/uri-list` decoding. No URL fetching, lossy paths or recursion.
#[cfg(any(target_os = "linux", test))]
use std::path::PathBuf;

pub const MAX_FILES: usize = 128;
pub const MAX_BYTES: usize = 1024 * 1024;

#[cfg(any(target_os = "linux", test))]
pub fn decode(bytes: &[u8]) -> Result<Vec<PathBuf>, &'static str> {
    if bytes.len() > MAX_BYTES {
        return Err("Dropped file list exceeds 1 MiB");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "Invalid UTF-8 in dropped URI list")?;
    let mut paths = Vec::new();
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty() && !s.starts_with('#')) {
        if paths.len() == MAX_FILES {
            return Err("Drop is limited to 128 files");
        }
        let rest = line.strip_prefix("file://").ok_or("Only local file URIs are accepted")?;
        let path = if let Some(p) = rest.strip_prefix("localhost/") {
            format!("/{p}")
        } else if rest.starts_with('/') {
            rest.to_owned()
        } else {
            return Err("Remote file hosts are not accepted");
        };
        let mut decoded = Vec::with_capacity(path.len());
        let mut iter = path.bytes();
        while let Some(b) = iter.next() {
            let b = if b == b'%' {
                let hi = iter.next().and_then(hex).ok_or("Invalid URI escape")?;
                let lo = iter.next().and_then(hex).ok_or("Invalid URI escape")?;
                (hi << 4) | lo
            } else if matches!(b, b'?' | b'#') {
                return Err("URI queries and fragments are not accepted");
            } else {
                b
            };
            if b == 0 {
                return Err("NUL in dropped path");
            }
            decoded.push(b);
        }
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStringExt;
            PathBuf::from(std::ffi::OsString::from_vec(decoded))
        };
        #[cfg(not(unix))]
        let path = PathBuf::from(String::from_utf8(decoded).map_err(|_| "Invalid path encoding")?);
        #[cfg(unix)]
        let is_abs = path.is_absolute();
        #[cfg(not(unix))]
        let is_abs = path.is_absolute() || path.has_root();
        if !is_abs {
            return Err("Dropped path must be absolute");
        }
        paths.push(path);
    }
    Ok(paths)
}
#[cfg(any(target_os = "linux", test))]
fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_unicode_and_comments() {
        assert_eq!(
            decode(b"#files\r\nfile:///tmp/a%20b\r\nfile://localhost/tmp/%C3%AB.txt\n").unwrap(),
            vec![PathBuf::from("/tmp/a b"), PathBuf::from("/tmp/ë.txt")]
        );
    }

    #[test]
    fn hostile_uris_and_limits() {
        for bad in [
            "https://x/a",
            "file://remote/a",
            "file://localhost",
            "file:///tmp/%",
            "file:///tmp/%2",
            "file:///tmp/%xz",
            "file:///tmp/%00",
            "file:///tmp/a?x",
            "file:///tmp/a#frag",
            "file:///tmp/a#",
            "file:relative",
        ] {
            assert!(decode(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(decode(&vec![b' '; MAX_BYTES + 1]).is_err());
        assert_eq!(decode("file:///tmp/a\n".repeat(MAX_FILES).as_bytes()).unwrap().len(), MAX_FILES);
        assert!(decode("file:///tmp/a\n".repeat(MAX_FILES + 1).as_bytes()).is_err());
        assert!(decode(b"\xff").is_err());
    }

    #[test]
    fn empty_comments_only_and_exact_max_bytes_payloads() {
        assert_eq!(decode(b"").unwrap(), Vec::<PathBuf>::new());
        assert_eq!(decode(b"# comment\r\n   \t \n# second\n").unwrap(), Vec::<PathBuf>::new());

        // Exact MAX_BYTES payload is accepted while MAX_BYTES + 1 is rejected.
        let mut exact = b"file:///tmp/exact.txt\n#".to_vec();
        exact.resize(MAX_BYTES, b'x');
        assert_eq!(decode(&exact).unwrap(), vec![PathBuf::from("/tmp/exact.txt")]);

        exact.push(b'x');
        assert!(decode(&exact).is_err());
    }

    #[test]
    fn hex_case_parity_duplicates_trailing_whitespace_and_dotdot_literal_decoding() {
        // Uppercase and lowercase percent escapes decode identically.
        assert_eq!(
            decode(b"file:///tmp/%c3%ab%2f%41\nfile:///tmp/%C3%AB%2F%41\n").unwrap(),
            vec![PathBuf::from("/tmp/ë/A"), PathBuf::from("/tmp/ë/A")]
        );

        // Duplicate entries and surrounding spaces/tabs/CRLF are preserved after trimming.
        assert_eq!(
            decode(b"  file:///tmp/dup.txt  \r\n\tfile:///tmp/dup.txt\t\n").unwrap(),
            vec![PathBuf::from("/tmp/dup.txt"), PathBuf::from("/tmp/dup.txt")]
        );

        // `..` segments are decoded verbatim without touching the filesystem or canonicalizing.
        assert_eq!(decode(b"file:///tmp/../etc/passwd\n").unwrap(), vec![PathBuf::from("/tmp/../etc/passwd")]);
    }

    #[test]
    fn non_utf8_percent_escaped_bytes_follow_platform_path_encoding() {
        let raw = b"file:///tmp/%FF%FE.bin\n";
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let expected = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/\xff\xfe.bin".to_vec()));
            assert_eq!(decode(raw).unwrap(), vec![expected]);
        }
        #[cfg(not(unix))]
        {
            assert!(decode(raw).is_err());
        }
    }
}
