//! One-shot jobs. Dropping a discovery job cancels its scan. Once a private
//! save is submitted it must finish, even if the originating panel goes away.
use agent::{generate_thread_id, now_unix_secs, SlashCommandDef, Thread, ThreadMeta, ThreadStore};
use egui::Context;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

pub(crate) struct Job<T> {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<T, String>>,
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl<T: Send + 'static> Job<T> {
    fn start(
        ctx: Context,
        run: impl FnOnce(&AtomicBool) -> Result<T, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let token = Arc::clone(&cancel);
        std::thread::Builder::new()
            .name("agent-history".into())
            .spawn(move || {
                if tx.send(run(&token)).is_ok() {
                    ctx.request_repaint();
                }
            })
            .map_err(|_| "Could not start the conversation worker. Try again.".to_owned())?;
        Ok(Self { cancel, rx })
    }

    pub fn poll(slot: &mut Option<Self>) -> Option<Result<T, String>> {
        let result = match slot.as_ref()?.rx.try_recv() {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("Conversation worker stopped. Try again.".into()),
        };
        *slot = None;
        Some(result)
    }
}

pub(crate) struct Discovery {
    pub commands: Vec<SlashCommandDef>,
    pub files: Vec<String>,
}

pub(crate) fn discover(ctx: Context, root: PathBuf) -> Result<Job<Discovery>, String> {
    Job::start(ctx, move |cancel| {
        let commands = agent::slash::discover_commands_cancellable(Some(&root), cancel);
        let files = workspace::list_files_recursive_cancellable(&root, false, 400, cancel)
            .into_iter()
            .filter_map(|p| p.strip_prefix(&root).ok().map(|r| r.to_string_lossy().replace('\\', "/")))
            .collect();
        Ok(Discovery { commands, files })
    })
}

pub(crate) enum Operation {
    Load,
    Archive,
    Save,
    New,
    Switch(String),
    Delete(String),
}
pub(crate) struct Update {
    pub archive: Option<PathBuf>,
    pub list: Vec<ThreadMeta>,
    pub thread: Option<Thread>,
}

pub(crate) fn submit(
    ctx: Context,
    root: Option<PathBuf>,
    snapshot: Option<Thread>,
    op: Operation,
) -> Result<Job<Update>, String> {
    Job::start(ctx, move |_| {
        let store = ThreadStore::open(None, root.as_deref()).map_err(|e| e.user_message())?;
        if matches!(op, Operation::Archive) {
            let thread = snapshot.as_ref().ok_or("No unsaved history.")?;
            let path = store.archive_thread(thread).map_err(|e| e.user_message())?;
            return Ok(Update { archive: Some(path), list: Vec::new(), thread: None });
        }
        let load = |id: &str| {
            store.load_thread(id).ok_or_else(|| "Could not read that conversation. Check the stored file.".to_owned())
        };
        let mut list = if let Some(thread) = snapshot {
            store.save_thread(&thread).map_err(|e| format!("Conversation not saved. {}", e.user_message()))?
        } else {
            store.list_meta().map_err(|e| e.user_message())?
        };
        let thread = match op {
            // Keep the full index available when the most recent file is
            // missing or corrupt. Explicitly switching to it still reports the error.
            Operation::Load => list.iter().find_map(|meta| store.load_thread(&meta.id)),
            Operation::New => Some(Thread::new(generate_thread_id(), now_unix_secs())),
            Operation::Switch(id) => Some(load(&id)?),
            Operation::Save | Operation::Archive => None,
            Operation::Delete(id) => {
                store.delete_thread(&id).map_err(|e| e.user_message())?;
                list.retain(|m| m.id != id);
                None
            }
        };
        Ok(Update { list, thread, archive: None })
    })
}
