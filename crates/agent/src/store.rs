//! Owner-only credential persistence (`agent-credentials.json` + env fallback) and
//! lazy-loaded per-workspace conversation thread storage via `app_io::files`.

use crate::{
    error::AgentError,
    types::{Thread, ThreadMeta},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const CREDENTIALS_FILE: &str = "agent-credentials.json";
const THREADS_DIR: &str = "agent-threads";
const INDEX_FILE: &str = "index.json";
const MAX_THREADS_PER_WORKSPACE: usize = 64;
const MAX_STORE_BYTES: u64 = 4 * 1024 * 1024;
// Windows share one process. Do not let concurrent read/modify/write operations
// replace one another's index entries.
static INDEX_UPDATE: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct LimitedJson(Vec<u8>);

impl Write for LimitedJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > (MAX_STORE_BYTES as usize).saturating_sub(self.0.len()) {
            return Err(io::Error::other("History exceeds 4 MiB. Compact the conversation and retry."));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn bounded_json(value: &impl Serialize) -> Result<Vec<u8>, AgentError> {
    let mut out = LimitedJson::default();
    serde_json::to_writer(&mut out, value).map_err(|e| AgentError::Storage(e.to_string()))?;
    Ok(out.0)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct CredentialsFile {
    gemini_api_key: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct ThreadIndex {
    threads: Vec<ThreadMeta>,
}

/// Source from which the effective API key was resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeySource {
    PrivateFile,
    EnvGemini,
    EnvGoogle,
    None,
}

impl ApiKeySource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::PrivateFile => "Saved in Drin private config",
            Self::EnvGemini => "From GEMINI_API_KEY env",
            Self::EnvGoogle => "From GOOGLE_API_KEY env",
            Self::None => "Not configured",
        }
    }
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn generate_thread_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("t-{nanos:x}-{sequence:x}")
}

/// Resolves the Gemini API key: private file first, then `GEMINI_API_KEY`, then `GOOGLE_API_KEY`.
pub fn load_api_key(config_dir: Option<&Path>) -> (Option<String>, ApiKeySource) {
    if let Some(key) = load_saved_api_key(config_dir) {
        return (Some(key), ApiKeySource::PrivateFile);
    }
    if let Ok(key) = std::env::var("GEMINI_API_KEY") {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return (Some(trimmed.to_owned()), ApiKeySource::EnvGemini);
        }
    }
    if let Ok(key) = std::env::var("GOOGLE_API_KEY") {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return (Some(trimmed.to_owned()), ApiKeySource::EnvGoogle);
        }
    }
    (None, ApiKeySource::None)
}

pub fn load_saved_api_key(config_dir: Option<&Path>) -> Option<String> {
    let dir = resolve_config_dir(config_dir).ok()?;
    let path = dir.join(CREDENTIALS_FILE);
    let (bytes, _) = app_io::files::read_limited(&path, 64 * 1024).ok()?;
    let file: CredentialsFile = serde_json::from_slice(&bytes).ok()?;
    let trimmed = file.gemini_api_key.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Saves (or clears when empty) the Gemini API key in Drin's owner-only private config directory.
pub fn save_api_key(config_dir: Option<&Path>, key: &str) -> Result<(), AgentError> {
    let dir = resolve_config_dir(config_dir)?;
    app_io::files::ensure_private_dir(&dir).map_err(|e| AgentError::Storage(e.to_string()))?;
    let path = dir.join(CREDENTIALS_FILE);
    let payload = CredentialsFile { gemini_api_key: key.trim().to_owned() };
    let bytes = serde_json::to_vec_pretty(&payload).map_err(|e| AgentError::Storage(e.to_string()))?;
    app_io::files::write_private_bytes(&path, &bytes).map_err(|e| AgentError::Storage(e.to_string()))?;
    Ok(())
}

/// Lazy per-workspace thread store backed by Drin's private config directory.
#[derive(Debug, Clone)]
pub struct ThreadStore {
    bucket_dir: PathBuf,
}

impl ThreadStore {
    pub fn open(config_dir: Option<&Path>, workspace_root: Option<&Path>) -> Result<Self, AgentError> {
        let base = resolve_config_dir(config_dir)?;
        let bucket = workspace_bucket(workspace_root);
        Ok(Self { bucket_dir: base.join(THREADS_DIR).join(bucket) })
    }

    pub fn list_meta(&self) -> Result<Vec<ThreadMeta>, AgentError> {
        let path = self.bucket_dir.join(INDEX_FILE);
        let (bytes, _) = match app_io::files::read_limited(&path, MAX_STORE_BYTES) {
            Ok(data) => data,
            Err(app_io::IoError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                return Ok(Vec::new())
            }
            Err(e) => return Err(AgentError::Storage(e.to_string())),
        };
        let mut idx: ThreadIndex = serde_json::from_slice(&bytes).map_err(|_| {
            AgentError::Storage("Conversation index is damaged. Restore the index before saving.".into())
        })?;
        idx.threads.sort_by_key(|a| std::cmp::Reverse(a.updated_unix_secs));
        let mut ids = std::collections::HashSet::new();
        idx.threads.retain(|m| valid_thread_id(&m.id) && ids.insert(m.id.clone()));
        idx.threads.truncate(MAX_THREADS_PER_WORKSPACE);
        Ok(idx.threads)
    }

    /// A user-requested private export, outside the loadable history index.
    /// Stream directly to a fresh file so an oversized conversation can be
    /// recovered without another in-memory JSON copy.
    pub fn archive_thread(&self, thread: &Thread) -> Result<PathBuf, AgentError> {
        let dir = self.bucket_dir.join("archives");
        app_io::files::ensure_private_dir(&dir).map_err(|e| AgentError::Storage(e.to_string()))?;
        let path = dir.join(format!("{}.json", generate_thread_id()));
        app_io::files::write_private_no_replace_with(&path, |writer| {
            serde_json::to_writer(writer, thread).map_err(io::Error::other)
        })
        .map_err(|e| AgentError::Storage(e.to_string()))?;
        Ok(path)
    }

    pub fn load_thread(&self, thread_id: &str) -> Option<Thread> {
        if !valid_thread_id(thread_id) {
            return None;
        }
        let path = self.bucket_dir.join(format!("{thread_id}.json"));
        let (bytes, _) = app_io::files::read_limited(&path, MAX_STORE_BYTES).ok()?;
        serde_json::from_slice::<Thread>(&bytes).ok().filter(|t| t.id == thread_id)
    }

    /// Return the committed index so the caller needs no second disk read.
    pub fn save_thread(&self, thread: &Thread) -> Result<Vec<ThreadMeta>, AgentError> {
        if !valid_thread_id(&thread.id) {
            return Err(AgentError::Storage("invalid thread id".into()));
        }
        // Refuse oversized escaped JSON before replacing any readable version.
        let bytes = bounded_json(thread)?;
        let _lock = INDEX_UPDATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut list = self.list_meta()?;
        list.retain(|m| m.id != thread.id);
        list.insert(0, thread.meta());
        let dropped = (list.len() > MAX_THREADS_PER_WORKSPACE).then(|| list.pop()).flatten();
        let index = ThreadIndex { threads: list };
        let index_bytes = bounded_json(&index)?;
        app_io::files::ensure_private_dir(&self.bucket_dir).map_err(|e| AgentError::Storage(e.to_string()))?;
        let thread_path = self.bucket_dir.join(format!("{}.json", thread.id));
        app_io::files::write_private_bytes(&thread_path, &bytes).map_err(|e| AgentError::Storage(e.to_string()))?;
        self.write_index(&index_bytes)?;
        if let Some(m) = dropped {
            let _ = std::fs::remove_file(self.bucket_dir.join(format!("{}.json", m.id)));
        }
        Ok(index.threads)
    }

    pub fn delete_thread(&self, thread_id: &str) -> Result<(), AgentError> {
        if !valid_thread_id(thread_id) {
            return Ok(());
        }
        let _lock = INDEX_UPDATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut list = self.list_meta()?;
        let previous_len = list.len();
        list.retain(|m| m.id != thread_id);
        if previous_len != list.len() {
            self.write_index(&bounded_json(&ThreadIndex { threads: list })?)?;
        }
        if let Err(e) = std::fs::remove_file(self.bucket_dir.join(format!("{thread_id}.json"))) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(AgentError::Storage(e.to_string()));
            }
        }
        Ok(())
    }

    fn write_index(&self, bytes: &[u8]) -> Result<(), AgentError> {
        let path = self.bucket_dir.join(INDEX_FILE);
        app_io::files::write_private_bytes(&path, bytes).map_err(|e| AgentError::Storage(e.to_string()))?;
        Ok(())
    }
}

fn resolve_config_dir(override_dir: Option<&Path>) -> Result<PathBuf, AgentError> {
    match override_dir {
        Some(dir) => Ok(dir.to_path_buf()),
        None => app_io::paths::config_dir().map_err(|e| AgentError::Storage(e.to_string())),
    }
}

fn workspace_bucket(workspace_root: Option<&Path>) -> String {
    let Some(root) = workspace_root else {
        return "global".into();
    };
    let canonical = app_io::files::canonicalize_or_clean(root);
    let mut h = DefaultHasher::new();
    match canonical.to_str() {
        Some(path) => path.hash(&mut h),
        None => canonical.hash(&mut h),
    }
    format!("ws-{:016x}", h.finish())
}

fn valid_thread_id(id: &str) -> bool {
    !id.eq_ignore_ascii_case("index")
        && !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ChatMessage;

    #[test]
    fn saves_and_loads_api_key_privately() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_saved_api_key(Some(dir.path())), None);
        save_api_key(Some(dir.path()), "  AIza-test-key  ").unwrap();
        assert_eq!(load_saved_api_key(Some(dir.path())).as_deref(), Some("AIza-test-key"));
        save_api_key(Some(dir.path()), "").unwrap();
        assert_eq!(load_saved_api_key(Some(dir.path())), None);
    }

    #[test]
    fn persists_and_lists_threads_per_workspace() {
        let cfg = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let store = ThreadStore::open(Some(cfg.path()), Some(ws.path())).unwrap();
        assert!(store.list_meta().unwrap().is_empty());

        let mut thread = Thread::new("t-1".into(), 100);
        thread.derive_title_from("Summarize quarterly report");
        let id = thread.alloc_id();
        thread.messages.push(ChatMessage::user(id, "Summarize quarterly report".into(), Vec::new()));
        store.save_thread(&thread).unwrap();

        let metas = store.list_meta().unwrap();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].title, "Summarize quarterly report");
        let loaded = store.load_thread("t-1").unwrap();
        assert_eq!(loaded, thread);

        store.delete_thread("t-1").unwrap();
        assert!(store.list_meta().unwrap().is_empty());
        assert!(store.load_thread("t-1").is_none());
    }

    #[test]
    fn oversized_history_preserves_last_readable_copy_and_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = ThreadStore::open(Some(dir.path()), None).unwrap();
        let mut thread = Thread::new("test".into(), 10);
        thread.messages.push(ChatMessage::user(1, String::new(), Vec::new()));
        let room = MAX_STORE_BYTES as usize - serde_json::to_vec(&thread).unwrap().len();
        thread.messages[0].text = "x".repeat(room);
        let index = store.save_thread(&thread).unwrap();
        thread.messages[0].text.push('"');
        assert!(store.save_thread(&thread).is_err());
        assert_eq!(store.list_meta().unwrap(), index);
        assert_eq!(store.load_thread("test").unwrap().messages[0].text.len(), room);
        let archive = store.archive_thread(&thread).unwrap();
        let saved: Thread =
            serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(archive).unwrap())).unwrap();
        assert_eq!(saved, thread);
        thread.id = "index".into();
        assert!(store.save_thread(&thread).is_err());
        assert_eq!(store.list_meta().unwrap(), index);
    }

    #[test]
    fn rapid_thread_ids_are_unique_and_absent_deletion_is_idempotent() {
        let ids: std::collections::HashSet<_> = (0..1000).map(|_| generate_thread_id()).collect();
        assert_eq!(ids.len(), 1000);
        assert!(ids.iter().all(|id| valid_thread_id(id)));
        let dir = tempfile::tempdir().unwrap();
        let store = ThreadStore::open(Some(dir.path()), None).unwrap();
        store.delete_thread("absent").unwrap();
        assert!(!store.bucket_dir.exists());
    }

    #[test]
    fn concurrent_history_saves_keep_both_threads() {
        let dir = tempfile::tempdir().unwrap();
        let store = ThreadStore::open(Some(dir.path()), None).unwrap();
        std::thread::scope(|scope| {
            for id in ["left", "right"] {
                let st = &store;
                scope.spawn(move || st.save_thread(&Thread::new(id.into(), 10)).unwrap());
            }
        });
        assert_eq!(store.list_meta().unwrap().len(), 2);
    }

    #[test]
    fn rejects_hostile_thread_ids_handles_corrupt_json_and_evicts_over_64_threads() {
        let cfg = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let store = ThreadStore::open(Some(cfg.path()), Some(ws.path())).unwrap();

        // Hostile / traversal / oversized thread IDs are rejected without touching external files.
        let victim = cfg.path().join("victim.json");
        std::fs::write(&victim, "untouched").unwrap();
        let too_long = "a".repeat(65);
        for bad in ["", "../evil", "../../victim", "a/b", r"a\b", "bad.id", "bad\0id", &too_long] {
            let t = Thread::new(bad.into(), 10);
            assert!(store.save_thread(&t).is_err(), "save_thread must reject {bad:?}");
            assert!(store.load_thread(bad).is_none(), "load_thread must reject {bad:?}");
            store.delete_thread(bad).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");

        // Corrupt JSON in credentials, index, and thread files degrades gracefully without panicking.
        std::fs::write(cfg.path().join(CREDENTIALS_FILE), b"{not-json").unwrap();
        assert_eq!(load_saved_api_key(Some(cfg.path())), None);

        std::fs::create_dir_all(&store.bucket_dir).unwrap();
        std::fs::write(store.bucket_dir.join(INDEX_FILE), b"<<<corrupt>>>").unwrap();
        assert!(store.list_meta().is_err());
        assert!(store.save_thread(&Thread::new("new".into(), 1)).is_err());
        assert_eq!(std::fs::read(store.bucket_dir.join(INDEX_FILE)).unwrap(), b"<<<corrupt>>>");
        std::fs::remove_file(store.bucket_dir.join(INDEX_FILE)).unwrap();
        std::fs::write(store.bucket_dir.join("corrupt_t.json"), b"{bad").unwrap();
        assert!(store.load_thread("corrupt_t").is_none());

        // Eviction beyond MAX_THREADS_PER_WORKSPACE (64) removes the oldest thread files from disk.
        for i in 1..=68u64 {
            let t = Thread::new(format!("th-{i:03}"), 1_000 + i);
            store.save_thread(&t).unwrap();
        }
        let metas = store.list_meta().unwrap();
        assert_eq!(metas.len(), MAX_THREADS_PER_WORKSPACE);
        assert!(store.load_thread("th-068").is_some());
        for evicted in 1..=4 {
            let id = format!("th-{evicted:03}");
            assert!(!store.bucket_dir.join(format!("{id}.json")).exists(), "{id}.json should be evicted");
            assert!(store.load_thread(&id).is_none());
        }
    }
}
