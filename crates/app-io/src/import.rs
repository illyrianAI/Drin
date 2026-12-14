//! Publish a provider stream as a new app-private document.

use crate::{files, IoError, IoResult};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};

pub fn document(dir: &Path, display_name: Option<&str>, reader: impl Read) -> IoResult<PathBuf> {
    copy_into(dir, display_name, reader, files::MAX_READ_BYTES)
}

fn copy_into(dir: &Path, display_name: Option<&str>, reader: impl Read, limit: u64) -> IoResult<PathBuf> {
    let name = display_name
        .map(str::trim)
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 200
                && !name.starts_with('.')
                && !name.chars().any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
        })
        .unwrap_or("document.txt");
    let (stem, extension) = name.rsplit_once('.').map_or((name, ""), |(stem, _)| (stem, &name[stem.len()..]));
    let mut reader = Some(reader);
    for suffix in 1..=1000 {
        let target = if suffix == 1 { dir.join(name) } else { dir.join(format!("{stem} ({suffix}){extension}")) };
        if target.try_exists().map_err(|error| IoError::io(&target, error))? {
            continue;
        }
        let Some(mut src) = reader.take() else { break };
        match files::write_private_no_replace_with(&target, |out| {
            let mut buf = [0u8; 64 * 1024];
            let mut total = 0u64;
            loop {
                let n = src.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                total = total.saturating_add(n as u64);
                if total > limit {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "Document exceeds the import limit"));
                }
                out.write_all(&buf[..n])?;
            }
            Ok(())
        }) {
            Ok(_) => return Ok(target),
            Err(err) => return Err(err),
        }
    }
    Err(IoError::io(dir, io::Error::new(io::ErrorKind::AlreadyExists, "Too many copies of this document")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_exact_bytes_and_never_replaces_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let payload = b"\xff\r\nx";
        let first = document(dir.path(), Some("demo.json"), &payload[..]).unwrap();
        let second = document(dir.path(), Some("demo.json"), &b"{}"[..]).unwrap();
        assert_eq!(second.file_name().unwrap(), "demo (2).json");
        assert_eq!(std::fs::read(first).unwrap(), payload);
        assert_eq!(std::fs::read(second).unwrap(), b"{}");
    }

    #[test]
    fn rejects_traversal_and_discards_an_over_budget_stream() {
        let dir = tempfile::tempdir().unwrap();
        assert!(copy_into(dir.path(), Some("../escape"), &b"four"[..], 3).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        let path = copy_into(dir.path(), Some("nested\\escape"), &b"yes"[..], 3).unwrap();
        assert_eq!(path, dir.path().join("document.txt"));
    }

    #[test]
    fn sanitizes_hidden_control_oversized_and_whitespace_display_names() {
        let dir = tempfile::tempdir().unwrap();
        let long_over = "a".repeat(201);
        let cases: &[Option<&str>] = &[
            None,
            Some(""),
            Some("   \t\r\n  "),
            Some(".hidden"),
            Some(".."),
            Some("bad\0name.txt"),
            Some("bad\nname.txt"),
            Some("bad\x1fname.txt"),
            Some(&long_over),
        ];
        for (idx, name) in cases.iter().enumerate() {
            let path = document(dir.path(), *name, b"ok".as_slice()).unwrap();
            let expected = if idx == 0 { "document.txt".to_owned() } else { format!("document ({}).txt", idx + 1) };
            assert_eq!(path.file_name().unwrap(), expected.as_str(), "case {idx}: {name:?}");
        }

        // Exact 200-byte name is accepted verbatim.
        let exact_200 = format!("{}.txt", "b".repeat(196));
        assert_eq!(exact_200.len(), 200);
        let accepted = document(dir.path(), Some(&exact_200), b"exact".as_slice()).unwrap();
        assert_eq!(accepted.file_name().unwrap(), exact_200.as_str());
        assert_eq!(std::fs::read(accepted).unwrap(), b"exact");
    }

    #[test]
    fn exact_size_limit_succeeds_and_limit_plus_one_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let ok = copy_into(dir.path(), Some("at_limit.bin"), b"123456".as_slice(), 6).unwrap();
        assert_eq!(std::fs::read(&ok).unwrap(), b"123456");

        let err = copy_into(dir.path(), Some("over_limit.bin"), b"1234567".as_slice(), 6);
        assert!(err.is_err());
        assert!(!dir.path().join("over_limit.bin").exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temp or partial file left behind");
    }

    #[test]
    fn windows_reserved_names_are_handled_safely_without_hanging() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["CON", "NUL", "AUX", "PRN", "COM1", "con.txt"] {
            match document(dir.path(), Some(name), b"payload".as_slice()) {
                Ok(path) => {
                    assert!(path.starts_with(dir.path()), "must stay inside target dir for {name}");
                    assert_eq!(std::fs::read(&path).unwrap(), b"payload", "exact bytes for {name}");
                }
                Err(_) => {
                    // Refusing a reserved device name cleanly is also acceptable; no temp files may remain.
                    let leftover_tmp = std::fs::read_dir(dir.path())
                        .unwrap()
                        .flatten()
                        .any(|e| e.file_name().to_string_lossy().starts_with(".drin-tmp-"));
                    assert!(!leftover_tmp, "temp file leaked for {name}");
                }
            }
        }
    }
}
