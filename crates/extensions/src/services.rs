//! What one loaded extension instance may touch: its log and, with the `storage` permission, its storage.

use crate::log::{LineKind, LogRing};
use plugin_host::{HostServices, KvStore, LogLevel, Progress};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(crate) struct Services {
    pub _instance: Option<Arc<()>>,
    pub log: Arc<Mutex<LogRing>>,
    pub kv: Option<KvStore>,
    /// Where storage persists; `None` keeps it in memory (development extensions).
    pub storage_path: Option<PathBuf>,
    /// Latest progress reported during the current call (cleared at `end_call`).
    pub progress: Arc<Mutex<Option<Progress>>>,
}

pub(crate) fn push(log: &Mutex<LogRing>, kind: LineKind, text: impl Into<String>) {
    log.lock().unwrap_or_else(|p| p.into_inner()).push(kind, text);
}

impl HostServices for Services {
    fn log(&mut self, level: LogLevel, message: &str) {
        push(&self.log, LineKind::Log(level), message);
    }

    fn storage(&mut self) -> Option<&mut KvStore> {
        self.kv.as_mut()
    }

    fn progress(&mut self, pct: u8, message: &str) {
        *self.progress.lock().unwrap_or_else(|p| p.into_inner()) = Some(Progress { pct, message: message.to_owned() });
    }

    fn end_call(&mut self) {
        *self.progress.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let (Some(kv), Some(path)) = (self.kv.as_mut(), &self.storage_path) else { return };
        if let Err(e) = crate::storage::save_if_dirty(path, kv) {
            push(&self.log, LineKind::Host, format!("could not save storage: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_go_to_the_ring_and_storage_persists_once_per_call() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s").join("a.b.json");
        let log = Arc::new(Mutex::new(LogRing::default()));
        let progress = Arc::new(Mutex::new(None));
        let mut s = Services {
            _instance: None,
            log: log.clone(),
            kv: Some(KvStore::default()),
            storage_path: Some(path.clone()),
            progress: progress.clone(),
        };
        s.log(LogLevel::Warn, "careful");
        assert_eq!(log.lock().unwrap().lines().next().unwrap().kind, LineKind::Log(LogLevel::Warn));
        assert!(s.storage().unwrap().set("k", "v"));
        s.progress(42, "halfway");
        assert_eq!(progress.lock().unwrap().as_ref().map(|p| (p.pct, p.message.as_str())), Some((42, "halfway")));
        assert!(!path.exists(), "nothing is written mid-call");
        s.end_call();
        assert!(progress.lock().unwrap().is_none(), "progress cleared after call");
        assert_eq!(crate::storage::load(&path).get("k"), Some("v"));
        let mut none = Services { _instance: None, log, kv: None, storage_path: None, progress };
        assert!(none.storage().is_none());
        none.end_call();
    }
}
