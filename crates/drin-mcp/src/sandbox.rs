//! Root-confined read-only filesystem sandbox for `drin-mcp`.
//! Blocks `../` path traversal, symlinks escaping `--root`, FIFOs, device nodes, sockets, and oversized reads.

use app_io::files;
use editor_core::{decode_text, DecodedText};
use std::path::{Path, PathBuf};

/// Confines every path access inside a canonicalized root directory.
#[derive(Debug, Clone)]
pub struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    /// Creates a sandbox rooted at `root`, canonicalizing it and verifying it is a directory.
    pub fn new(root: &Path) -> Result<Self, String> {
        let canon = std::fs::canonicalize(root).map_err(|e| format!("cannot access root {}: {e}", root.display()))?;
        if !canon.is_dir() {
            return Err(format!("root {} is not a directory", canon.display()));
        }
        Ok(Self { root: canon })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves `raw` (relative to root or absolute) and verifies its canonical path stays inside `root`.
    pub fn resolve(&self, raw: &str) -> Result<PathBuf, String> {
        if raw.is_empty() {
            return Err("path must not be empty".into());
        }
        if raw.contains('\0') {
            return Err("path contains invalid NUL byte".into());
        }
        let candidate = Path::new(raw);
        let joined = if candidate.is_absolute() { candidate.to_path_buf() } else { self.root.join(candidate) };
        let canon = std::fs::canonicalize(&joined).map_err(|e| format!("cannot resolve `{raw}`: {e}"))?;
        if !canon.starts_with(&self.root) {
            return Err(format!("access denied: `{raw}` escapes the configured --root directory"));
        }
        Ok(canon)
    }

    /// Reads raw bytes from a regular file inside the sandbox up to `max_bytes`.
    pub fn read_bytes(&self, raw: &str, max_bytes: u64) -> Result<(PathBuf, Vec<u8>), String> {
        let path = self.resolve(raw)?;
        let (bytes, _) = files::read_limited(&path, max_bytes).map_err(|e| format!("{raw}: {e}"))?;
        Ok((path, bytes))
    }

    /// Reads and decodes a regular text file inside the sandbox up to `max_bytes`.
    pub fn read_text(&self, raw: &str, max_bytes: u64) -> Result<(PathBuf, DecodedText<'static>), String> {
        let (path, bytes) = self.read_bytes(raw, max_bytes)?;
        let d = decode_text(&bytes);
        Ok((
            path,
            DecodedText {
                text: std::borrow::Cow::Owned(d.text.into_owned()),
                encoding: d.encoding,
                line_ending: d.line_ending,
                lossy: d.lossy,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_inside_root_and_blocks_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hello.txt");
        std::fs::write(&file, "hi").unwrap();
        let sb = Sandbox::new(dir.path()).unwrap();
        assert_eq!(sb.resolve("hello.txt").unwrap(), file.canonicalize().unwrap());
        assert!(sb.resolve("").is_err());
        assert!(sb.resolve("bad\0path").is_err());
        assert!(sb.resolve("../outside.txt").is_err());
        assert!(sb.resolve("/etc/passwd").is_err());

        #[cfg(unix)]
        {
            let link = dir.path().join("escape_link");
            std::os::unix::fs::symlink("/etc/passwd", &link).unwrap();
            assert!(sb.resolve("escape_link").is_err(), "symlink escaping root must be refused");
        }
    }
}
