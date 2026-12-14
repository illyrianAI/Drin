//! Offscreen file checks can include slow network mounts. Never let a delayed
//! metadata answer reload a different document or cross a save/rename boundary.
use super::EditorWindow;
use app_io::{ExternalChange, FileStamp};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
};

struct Probe {
    uid: u64,
    path: PathBuf,
    stamp: Option<FileStamp>,
    change: ExternalChange,
}
pub(super) struct Sweep {
    results: Receiver<Vec<Probe>>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Sweep {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl EditorWindow {
    pub(super) fn poll_hidden_files(&mut self, ctx: &egui::Context, split: Option<usize>) {
        if self.disk_sweep.is_some() {
            return;
        }
        let mut work = Vec::new();
        for (i, t) in self.tabs.iter().enumerate() {
            if i == self.active
                || Some(i) == split
                || !Self::is_tab_pollable(t)
                || self.save_job.as_ref().is_some_and(|j| j.uid == t.uid)
            {
                continue;
            }
            if let Some(path) = t.path() {
                work.push(Probe {
                    uid: t.uid,
                    path: path.to_owned(),
                    stamp: t.stamp,
                    change: ExternalChange::Unchanged,
                });
            }
        }
        if work.is_empty() {
            return;
        }
        let (tx, results) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let token = cancel.clone();
        let ctx = ctx.clone();
        if std::thread::Builder::new()
            .name("drin-file-stamps".into())
            .spawn(move || {
                for probe in &mut work {
                    if token.load(Ordering::Acquire) {
                        return;
                    }
                    probe.change = FileStamp::check(&probe.path, probe.stamp);
                }
                work.retain(|p| p.change != ExternalChange::Unchanged);
                let wake = !work.is_empty();
                if tx.send(work).is_ok() && wake {
                    ctx.request_repaint();
                }
            })
            .is_ok()
        {
            self.disk_sweep = Some(Sweep { results, cancel });
        }
    }

    pub(super) fn finish_disk_sweep(&mut self) {
        let Some(job) = &self.disk_sweep else { return };
        let results = match job.results.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Vec::new(),
            Ok(rows) => rows,
        };
        self.disk_sweep = None;
        for p in results {
            if self.save_job.as_ref().is_some_and(|j| j.uid == p.uid) {
                continue;
            }
            if let Some((index, tab)) = self.tabs.iter_mut().enumerate().find(|(_, t)| t.uid == p.uid) {
                if tab.path() != Some(p.path.as_path()) || tab.stamp != p.stamp || !Self::is_tab_pollable(tab) {
                    continue;
                }
                tab.external = Some(p.change);
                if p.change == ExternalChange::Modified && !tab.is_dirty() {
                    self.queue_reload(index);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_background_poll_cannot_follow_a_rename() {
        let _serial = perfkit::serial();
        let mut w = EditorWindow::new(1, true, app_shell::WindowSpec::new("disk", "disk", [800., 600.]));
        let (tx, results) = mpsc::sync_channel(1);
        w.tabs[0].doc.path = Some("new".into());
        tx.send(vec![Probe { uid: w.tabs[0].uid, path: "old".into(), stamp: None, change: ExternalChange::Deleted }])
            .unwrap();
        w.disk_sweep = Some(Sweep { results, cancel: Arc::new(AtomicBool::new(false)) });
        w.finish_disk_sweep();
        assert!(w.tabs[0].external.is_none() && w.disk_sweep.is_none());
    }
}
