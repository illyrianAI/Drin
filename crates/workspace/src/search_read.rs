//! Bounded workspace reads; no links or special files.
use super::search::SearchOptions;
use crate::ignore::looks_binary;
use app_io::{files, FileStamp};
use std::{
    io::{self, Read},
    path::Path,
    sync::{Mutex, MutexGuard},
};

pub(super) const BINARY_SNIFF: usize = 8192;
/// Files larger than this are serialised across worker threads to keep peak RAM bounded.
pub(super) const LARGE_SERIAL_BYTES: u64 = 256 * 1024;

/// A bounded workspace file read whose `large_lock` guard (when present) outlives the byte buffer.
///
/// Field declaration order ensures `bytes` is dropped before `_large_guard` releases the mutex.
pub(super) struct GuardedRead<'a> {
    bytes: Vec<u8>,
    stamp: FileStamp,
    _large_guard: Option<MutexGuard<'a, ()>>,
}

impl GuardedRead<'_> {
    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(super) fn stamp(&self) -> FileStamp {
        self.stamp
    }
}

/// Reads a text file's bytes; `None` for binary, oversized, non-regular or unreadable files.
/// Delegates symlink, FIFO, socket, device, size-limit, and mid-read substitution checks to
/// `app_io::files::read_nofollow_with`. The binary check inspects the first 8 KiB only, so a
/// huge binary file is rejected without being read or taking `large_lock`.
pub(super) fn read_text_bytes(path: &Path, opts: &SearchOptions) -> Option<(Vec<u8>, FileStamp)> {
    let read = read_checked(path, opts, None, || {})?;
    Some((read.bytes, read.stamp))
}

/// Like [`read_text_bytes`], acquiring `large_lock` before allocating the full buffer whenever
/// the opened regular file exceeds [`LARGE_SERIAL_BYTES`]. Keep the returned [`GuardedRead`]
/// alive until decoding and processing finish so peak RAM stays ~1× the largest file.
pub(super) fn read_text_bytes_guarded<'a>(
    path: &Path,
    opts: &SearchOptions,
    large_lock: Option<&'a Mutex<()>>,
) -> Option<GuardedRead<'a>> {
    read_checked(path, opts, large_lock, || {})
}

fn read_checked<'a>(
    path: &Path,
    opts: &SearchOptions,
    large_lock: Option<&'a Mutex<()>>,
    after_open: impl FnOnce(),
) -> Option<GuardedRead<'a>> {
    let ((bytes, guard), stamp) = files::read_nofollow_with(path, opts.max_file_bytes, |reader, len| {
        after_open();
        let mut head = [0u8; BINARY_SNIFF];
        let n = read_up_to(reader, &mut head)?;
        if looks_binary(&head[..n]) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "binary workspace file"));
        }
        if n < head.len() {
            return Ok((head[..n].to_vec(), None));
        }
        let guard = if len > LARGE_SERIAL_BYTES {
            large_lock.map(|lock| lock.lock().unwrap_or_else(|p| p.into_inner()))
        } else {
            None
        };
        // Reserve one extra byte so `read_to_end`'s final EOF probe never doubles capacity.
        let mut bytes = Vec::with_capacity(usize::try_from(len.saturating_add(1)).unwrap_or(0));
        bytes.extend_from_slice(&head[..n]);
        reader.read_to_end(&mut bytes)?;
        Ok((bytes, guard))
    })
    .ok()?;
    Some(GuardedRead { bytes, stamp, _large_guard: guard })
}

pub(super) fn read_up_to(file: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_file_after_metadata_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        std::fs::write(&path, b"original").unwrap();
        let result = read_checked(&path, &SearchOptions::default(), None, || {
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, b"replacement").unwrap();
        });
        assert!(result.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn substituted_symlink_to_original_file_is_still_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        let target = dir.path().join("original.txt");
        std::fs::write(&path, b"original").unwrap();
        let result = read_checked(&path, &SearchOptions::default(), None, || {
            std::fs::rename(&path, &target).unwrap();
            std::os::unix::fs::symlink(&target, &path).unwrap();
        });
        assert!(result.is_none());
        assert!(read_text_bytes(&path, &SearchOptions::default()).is_none(), "direct symlink open is refused");
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
    }

    #[cfg(unix)]
    #[test]
    fn substituted_fifo_after_metadata_never_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        std::fs::write(&path, b"regular").unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let substituted = read_checked(&path, &SearchOptions::default(), None, || {
                std::fs::remove_file(&path).unwrap();
                assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
            });
            let direct = read_text_bytes(&path, &SearchOptions::default());
            let _ = send.send((substituted.is_none(), direct.is_none(), dir));
        });
        let (substituted_none, direct_none, _dir) =
            receive.recv_timeout(std::time::Duration::from_secs(5)).expect("substituted FIFO blocked workspace read");
        assert!(substituted_none);
        assert!(direct_none);
    }

    #[test]
    fn large_lock_is_held_only_for_large_text_files_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.txt");
        let large = dir.path().join("large.txt");
        let large_bin = dir.path().join("large.bin");
        std::fs::write(&small, b"hello world").unwrap();
        std::fs::write(&large, vec![b'a'; LARGE_SERIAL_BYTES as usize + 1]).unwrap();
        let mut bin = vec![b'b'; LARGE_SERIAL_BYTES as usize + 1];
        bin[10] = 0;
        std::fs::write(&large_bin, &bin).unwrap();

        let opts = SearchOptions::default();
        let lock = Mutex::new(());

        let small_read = read_text_bytes_guarded(&small, &opts, Some(&lock)).unwrap();
        assert!(lock.try_lock().is_ok(), "small file must not hold large_lock");
        drop(small_read);

        let large_read = read_text_bytes_guarded(&large, &opts, Some(&lock)).unwrap();
        assert!(lock.try_lock().is_err(), "large text file must hold large_lock while GuardedRead is alive");
        assert_eq!(large_read.bytes().len(), LARGE_SERIAL_BYTES as usize + 1);
        drop(large_read);
        assert!(lock.try_lock().is_ok(), "large_lock must be released once GuardedRead drops");

        // Binary sniff happens before taking large_lock, so rejecting a large binary file never contends on it.
        let _held = lock.lock().unwrap();
        assert!(read_text_bytes_guarded(&large_bin, &opts, Some(&lock)).is_none());
    }
}
