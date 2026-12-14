//! Per-profile single-instance lease and bounded, private, atomic file mailbox. No document bytes travel here.

#[cfg(test)]
mod tests;
mod wire;

use crate::{files, IoError};
use std::{
    fs::File,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use wire::{decode, encode, Message};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_MESSAGE: u64 = 1024 * 1024;
const MAX_PENDING: usize = 128;
/// Polling does not render frames or keep a background thread alive.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, thiserror::Error)]
pub enum InstanceError {
    #[error(transparent)]
    Io(#[from] IoError),
    #[error("{0}")]
    Protocol(String),
    #[error(
        "the running Drin did not acknowledge the request; it may be busy or closing (no second editor was started)"
    )]
    Timeout,
}

/// Command-line request. Paths are absolute and retain native, possibly non-Unicode names.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OpenRequest {
    pub files: Vec<PathBuf>,
    pub safe_mode: bool,
    pub development: bool,
}

pub enum Startup {
    Primary(Instance),
    Forwarded,
}

/// Only the primary owns this handle, from before session restore until after clean-exit persistence.
pub struct Instance {
    _lease: File,
    mailbox: PathBuf,
    /// Directory mtime (nanos since UNIX_EPOCH) from the last empty scan once aged past coarse-clock granularity.
    last_clean_mtime_ns: std::sync::atomic::AtomicU64,
}

pub struct Incoming {
    pub request: OpenRequest,
    path: PathBuf,
}

impl Incoming {
    /// Acknowledge only after the UI accepted the request, or report why it was refused.
    pub fn respond(self, mut result: Result<(), String>) -> Result<(), InstanceError> {
        // Even a parser error containing hostile control characters must fit the 4 KiB reply cap.
        if let Err(error) = &mut result {
            let mut end = error.len().min(512);
            while !error.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            error.truncate(end);
        }
        let reply = self.path.with_extension("ack");
        let bytes = serde_json::to_vec(&result).map_err(|e| InstanceError::Protocol(e.to_string()))?;
        files::write_private_no_replace_unsynced_with(&reply, |w| w.write_all(&bytes))?;
        let _ = std::fs::remove_file(&self.path);
        Ok(())
    }
}

impl Instance {
    pub fn start(root: &Path, request: &OpenRequest) -> Result<Startup, InstanceError> {
        let message = encode(request)?;
        files::ensure_private_dir(root)?;
        let lease = files::open_private_lock(&root.join("owner.lock"))?;
        let start = Instant::now();
        loop {
            if start.elapsed() >= TIMEOUT {
                return Err(InstanceError::Timeout);
            }
            let startup = files::open_private_lock(&root.join("startup.lock"))?;
            match startup.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(IoError::io(root, e).into()),
            }
            match lease.try_lock() {
                Ok(()) => {
                    if let Ok((bytes, _)) = files::read_limited(&root.join("endpoint"), 128) {
                        if let Ok(name) = std::str::from_utf8(&bytes) {
                            if valid_name(name, "run-") {
                                clean_mailbox(&root.join(name));
                            }
                        }
                    }
                    let mailbox = files::create_temp_dir(root, "run-").map_err(|e| IoError::io(root, e))?;
                    files::ensure_private_dir(&mailbox)?;
                    let name = mailbox
                        .file_name()
                        .and_then(|n| n.to_str())
                        .ok_or_else(|| InstanceError::Protocol("invalid mailbox name".into()))?;
                    files::write_private_unsynced_bytes(&root.join("endpoint"), name.as_bytes())?;
                    return Ok(Startup::Primary(Self {
                        _lease: lease,
                        mailbox,
                        last_clean_mtime_ns: std::sync::atomic::AtomicU64::new(0),
                    }));
                }
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => return Err(IoError::io(root, e).into()),
            }
            if start.elapsed() >= TIMEOUT {
                return Err(InstanceError::Timeout);
            }
            if let Ok((bytes, _)) = files::read_limited(&root.join("endpoint"), 128) {
                if let Ok(name) = std::str::from_utf8(&bytes) {
                    if valid_name(name, "run-") {
                        let mailbox = root.join(name);
                        if std::fs::symlink_metadata(&mailbox).is_ok_and(|m| m.is_dir()) {
                            return forward(&mailbox, &message, start, Some(startup)).map(|()| Startup::Forwarded);
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Drain a bounded batch and reap expired orphan `.ack` files in one directory pass. Malformed messages receive
    /// an error and cannot open files.
    pub fn receive(&self) -> Vec<Incoming> {
        use std::sync::atomic::Ordering;
        let dir_mtime = std::fs::metadata(&self.mailbox).ok().and_then(|m| m.modified().ok());
        let dir_mtime_ns = dir_mtime
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(0));
        if dir_mtime_ns != 0 && self.last_clean_mtime_ns.load(Ordering::Relaxed) == dir_mtime_ns {
            return Vec::new();
        }
        let mut result = Vec::new();
        let mut processed = 0;
        let mut stale_candidates = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.mailbox) else { return result };
        for entry in entries.take(MAX_PENDING * 3).flatten() {
            let name = entry.file_name();
            let Some(n) = name.to_str() else { continue };
            if !valid_name(n, "request-") || !entry.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            if n.ends_with(".ack") {
                stale_candidates.push(entry);
                continue;
            }
            if !n.ends_with(".req") || processed >= 16 {
                continue;
            }
            let path = entry.path();
            processed += 1;
            let request = files::read_limited(&path, MAX_MESSAGE)
                .map_err(InstanceError::from)
                .and_then(|(bytes, _)| decode(&bytes));
            match request {
                Ok(request) => result.push(Incoming { request, path }),
                Err(e) => {
                    let _ = Incoming { request: OpenRequest::default(), path }.respond(Err(e.to_string()));
                }
            }
        }
        if !stale_candidates.is_empty() {
            reap_ack_entries(&stale_candidates);
            self.last_clean_mtime_ns.store(0, Ordering::Relaxed);
        } else if processed == 0 {
            // Only cache the directory mtime once it is >50ms in the past so coarse-clock filesystems
            // cannot miss a request created in the same timestamp tick.
            let aged = dir_mtime
                .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age > Duration::from_millis(50));
            if aged && dir_mtime_ns != 0 {
                self.last_clean_mtime_ns.store(dir_mtime_ns, Ordering::Relaxed);
            }
        } else {
            self.last_clean_mtime_ns.store(0, Ordering::Relaxed);
        }
        result
    }
}

fn valid_name(name: &str, prefix: &str) -> bool {
    name.starts_with(prefix)
        && name.len() <= 100
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn count_mailbox(mailbox: &Path) -> Result<(usize, usize), InstanceError> {
    let mut total = 0usize;
    let mut pending = 0usize;
    for entry in std::fs::read_dir(mailbox).map_err(|e| IoError::io(mailbox, e))?.take(MAX_PENDING * 2) {
        total += 1;
        if entry.is_ok_and(|e| e.path().extension().is_some_and(|ext| ext == "req")) {
            pending += 1;
        }
    }
    Ok((total, pending))
}

/// Removes orphan `.ack` files whose `.req` is gone and whose age exceeds `TIMEOUT * 2`, so timed-out or killed
/// clients cannot permanently fill the mailbox admission cap.
fn reap_stale_acks(mailbox: &Path) {
    let Ok(entries) = std::fs::read_dir(mailbox) else { return };
    let candidates: Vec<_> = entries
        .take(MAX_PENDING * 3)
        .flatten()
        .filter(|entry| {
            entry.file_name().to_str().is_some_and(|n| n.ends_with(".ack") && valid_name(n, "request-"))
                && entry.file_type().is_ok_and(|t| t.is_file())
        })
        .collect();
    if !candidates.is_empty() {
        reap_ack_entries(&candidates);
    }
}

fn reap_ack_entries(entries: &[std::fs::DirEntry]) {
    let now = SystemTime::now();
    let max_age = TIMEOUT * 2;
    for entry in entries {
        let path = entry.path();
        if !path.with_extension("req").try_exists().is_ok_and(|exists| !exists) {
            continue;
        }
        let expired = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= max_age);
        if expired {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn forward(mailbox: &Path, message: &Message, start: Instant, admission: Option<File>) -> Result<(), InstanceError> {
    let (mut total, mut pending) = count_mailbox(mailbox)?;
    if total >= MAX_PENDING * 2 && pending < MAX_PENDING {
        reap_stale_acks(mailbox);
        (total, pending) = count_mailbox(mailbox)?;
    }
    if total >= MAX_PENDING * 2 || pending >= MAX_PENDING {
        return Err(InstanceError::Protocol("Drin's open-request queue is full; try again shortly".into()));
    }
    let bytes = serde_json::to_vec(message).map_err(|e| InstanceError::Protocol(e.to_string()))?;
    let path = {
        let mut created = None;
        for _ in 0..64 {
            let candidate = mailbox.join(format!("request-client-{}.req", files::unique_token()));
            match files::write_private_no_replace_unsynced_with(&candidate, |w| w.write_all(&bytes)) {
                Ok(_) => {
                    created = Some(candidate);
                    break;
                }
                Err(IoError::Io { source, .. }) if source.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        created.ok_or_else(|| {
            IoError::io(
                mailbox,
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not allocate unique request file"),
            )
        })?
    };
    let reply = path.with_extension("ack");
    // Admission shares the startup lock, so concurrent clients cannot exceed the cap.
    // Release it before waiting for the UI; independent callers can now enqueue.
    drop(admission);
    let result = loop {
        if let Ok((bytes, _)) = files::read_limited(&reply, 4096) {
            break serde_json::from_slice::<Result<(), String>>(&bytes)
                .map_err(|e| InstanceError::Protocol(e.to_string()))
                .and_then(|result| result.map_err(InstanceError::Protocol));
        }
        if start.elapsed() >= TIMEOUT {
            break Err(InstanceError::Timeout);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(reply);
    result
}

impl Drop for Instance {
    fn drop(&mut self) {
        clean_mailbox(&self.mailbox);
    }
}

fn clean_mailbox(mailbox: &Path) {
    if !std::fs::symlink_metadata(mailbox).is_ok_and(|m| m.is_dir()) {
        return;
    }
    // Never recursively remove an arbitrary directory: preserve anything not belonging to this protocol.
    if let Ok(entries) = std::fs::read_dir(mailbox) {
        for entry in entries.take(MAX_PENDING * 3).flatten() {
            if entry.file_type().is_ok_and(|t| t.is_file())
                && entry.file_name().to_str().is_some_and(|n| valid_name(n, "request-"))
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let _ = std::fs::remove_dir(mailbox);
}
