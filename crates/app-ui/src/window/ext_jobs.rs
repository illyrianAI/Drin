//! Extension work started from a window: contributed commands, inspecting and installing packages, development
//! packages. Extension code and package reads always run on a worker; results come back bound to the tab and the
//! document revision they were computed for, and a stale result is dropped, never applied.

use super::{dialogs::Purpose, EditorWindow};
use crate::{actions::ExtAction, commands::Command, ext, panels::side::SideMode, shared::Shared};
use extensions::{manifest::InputKind as Input, CommandResult, InstallAction, PackageInfo};
use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
};

/// Bytes kept free in a command request for its header and meta.
const META_ALLOWANCE: usize = 1024;

/// Status label, cancellability, and optional determinate `(pct, 100)` progress for an extension job.
pub(super) type ExtJobStatus = (String, bool, Option<(usize, usize)>);

/// Builds bounded [`plugin_host::abi::DocumentMeta`] for the active tab.
pub(super) fn tab_document_meta(tab: &crate::tab::Tab) -> plugin_host::abi::DocumentMeta {
    let pos = tab.caret_pos();
    let sel_len = tab.caret.end.saturating_sub(tab.caret.start);
    plugin_host::abi::DocumentMeta {
        filename: tab.path().and_then(|p| p.file_name()).and_then(|s| s.to_str()).map(str::to_owned),
        extension: tab.path().and_then(|p| p.extension()).and_then(|s| s.to_str()).map(str::to_ascii_lowercase),
        language_id: Some(tab.format.id().to_owned()),
        caret_line: u32::try_from(pos.line).ok(),
        caret_col: u32::try_from(pos.col).ok(),
        selection_len: u32::try_from(sel_len).ok(),
    }
}

struct CommandJob {
    handle: u32,
    title: String,
    uid: u64,
    revision: u64,
    runtime_generation: (u64, u64),
    range: Range<usize>,
    cancel: Arc<AtomicBool>,
    receive: mpsc::Receiver<CommandResult>,
}

impl Drop for CommandJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

enum Done {
    Inspected(Result<Box<(PackageInfo, InstallAction)>, String>),
    Message(String),
    Outcome(Result<(), String>),
}

/// A package waiting for the user's decision in the install dialog.
pub(super) struct Consent {
    pub info: PackageInfo,
    pub action: InstallAction,
    pub trust_signer: bool,
    pub internet: Option<bool>,
    /// Permissions an update asks for that the installed version did not have.
    pub added_permissions: Vec<String>,
}

#[derive(Default)]
pub(super) struct ExtJobs {
    /// Runtime generation whose results and caches are currently valid.
    pub(super) runtime_generation: Option<(u64, u64)>,
    command: Option<CommandJob>,
    task: Option<mpsc::Receiver<Done>>,
    pub consent: Option<Consent>,
    pub completion: super::ext_complete::CompletionState,
    pub spell: super::ext_spell::SpellState,
    pub insight: super::ext_insight::InsightState,
    pub views: super::ext_views::ExtViewsState,
}

impl ExtJobs {
    pub(super) fn transfer_blocked(&self) -> bool {
        self.command.is_some() || self.task.is_some() || self.consent.is_some()
    }
}

impl EditorWindow {
    pub(super) fn sync_ext_lifecycle(&mut self) {
        let current = ext::current_key();
        let previous = std::mem::replace(&mut self.ext.runtime_generation, current);
        if previous == current || previous.is_none() {
            return;
        }
        self.cancel_ext_command();
        self.ext.completion.clear();
        self.ext.insight.invalidate();
        self.ext.spell.clear();
        self.ext.views.clear();
        for tab in &mut self.tabs {
            tab.clear_spell_marks();
        }
    }

    pub(super) fn ext_command(&mut self, cmd: Command, sh: &mut Shared) {
        let Some(runtime) = ext::runtime() else {
            self.toast("Extensions are not available.");
            return;
        };
        match cmd {
            Command::InstallExtension => self.pick_extension_file(Purpose::InstallExtension, sh),
            Command::ShowExtensions => self.show_extensions_panel(sh, None),
            Command::ShowExtensionLog => {
                let format = self.tab().format.id().to_owned();
                let owner = runtime.views().into_iter().find(|v| v.format_ids.contains(&format)).map(|v| v.id);
                self.ext_log.open = true;
                self.ext_log.filter_ext = owner;
            }
            Command::LoadDevExtension if !runtime.developer_mode_available() => {
                self.toast("Developer mode is not allowed on this computer.");
            }
            Command::LoadDevExtension if !sh.settings.developer_mode => {
                self.toast("Turn on Developer mode in the Extensions panel first.");
            }
            Command::LoadDevExtension => self.pick_extension_file(Purpose::DevExtension, sh),
            Command::ReloadDevExtensions => self.spawn_task(move || {
                let ids = runtime.reload_dev();
                Done::Message(if ids.is_empty() {
                    "No development extensions to reload".into()
                } else {
                    format!("Reloaded {}", ids.join(", "))
                })
            }),
            Command::Extension(_) | Command::Complete | Command::SpellSuggest
                if self.page_showing() || self.tab().native_doc.is_some() =>
            {
                self.toast("This command requires a text document.");
            }
            Command::Extension(handle) => self.start_ext_command(handle, sh),
            Command::Complete => self.start_completion(),
            Command::SpellSuggest => self.spell_suggestions(),
            _ => {}
        }
    }

    fn show_extensions_panel(&mut self, sh: &mut Shared, log_for: Option<String>) {
        sh.settings.show_sidebar = true;
        self.side.mode = SideMode::Extensions;
        if let Some(id) = log_for {
            self.side.ext.log_for = Some(id.clone());
            self.side.ext.expanded = Some(id.clone());
            self.ext_details = Some(id.clone());
            self.page = Some(super::Page::ExtDetails(id.clone()));
            self.ext_log.open = true;
            self.ext_log.filter_ext = Some(id);
        }
    }

    /// A package was chosen in a file dialog.
    pub(crate) fn ext_file_chosen(&mut self, development: bool, path: PathBuf) {
        let Some(runtime) = ext::runtime() else { return };
        if development {
            self.spawn_task(move || {
                Done::Message(match runtime.load_dev(&path) {
                    Ok(id) => format!("Loaded {id} for development; it reloads when the file changes"),
                    Err(e) => format!("Cannot load: {e}"),
                })
            });
        } else {
            self.spawn_task(move || {
                let inspected = runtime.inspect(&path).and_then(|i| runtime.plan(&i).map(|a| Box::new((i, a))));
                Done::Inspected(inspected.map_err(|e| e.to_string()))
            });
        }
    }

    pub(super) fn confirm_install(&mut self, consent: Consent) {
        let Some(runtime) = ext::runtime() else { return };
        self.spawn_task(move || {
            Done::Message(
                match runtime.install_with_internet(&consent.info, consent.trust_signer, consent.internet == Some(true))
                {
                    Ok(message) => message,
                    Err(e) => format!("Cannot install: {e}"),
                },
            )
        });
    }

    fn spawn_task(&mut self, work: impl FnOnce() -> Done + Send + 'static) {
        if self.ext.task.is_some() {
            self.toast("Another extension operation is running; try again when it finishes.");
            return;
        }
        let ctx = self.open_jobs.context.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new().name("drin-ext-task".into()).spawn(move || {
            let _ = send.send(work());
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
        match spawned {
            Ok(_) => self.ext.task = Some(receive),
            Err(e) => self.toast(format!("Could not start: {e}")),
        }
    }

    fn start_ext_command(&mut self, handle: u32, sh: &Shared) {
        let Some((runtime, runtime_generation)) = ext::bound_runtime() else {
            self.toast("This extension command is no longer available.");
            return;
        };
        let Some(command) = runtime.commands().iter().find(|c| c.handle == handle).cloned() else {
            self.toast("This extension command is no longer available.");
            return;
        };
        if self.ext.command.is_some() {
            self.toast("An extension command is already running.");
            return;
        }
        let ctx = self.open_jobs.context.clone();
        let tab = self.tab();
        let len = tab.doc.buffer().len();
        let selection = tab.caret.start.min(tab.caret.end).min(len)..tab.caret.start.max(tab.caret.end).min(len);
        let range = match command.input {
            Input::Selection if selection.is_empty() => {
                self.toast("Select some text first.");
                return;
            }
            Input::Selection => selection,
            Input::Document => 0..len,
            Input::SelectionOrDocument if selection.is_empty() => 0..len,
            Input::SelectionOrDocument => selection,
        };
        let limit = plugin_host::abi::Kind::Command.limits().max_input - META_ALLOWANCE;
        if range.len() > limit || range.len() > self.open_limit(sh).saturating_add(len) {
            self.toast(format!("Extension commands work on at most {} MB of text.", limit / (1024 * 1024)));
            return;
        }
        let buf = tab.doc.buffer().slice_buffer(range.clone());
        let doc_meta = tab_document_meta(tab);
        let title = command.title.clone();
        let (uid, revision, runtime_generation) = (tab.uid, tab.revision, runtime_generation);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new().name("drin-ext-cmd".into()).spawn(move || {
            let result = runtime.run_command_chunks_with_doc(
                handle,
                buf.len(),
                buf.chunks(),
                Some(&doc_meta),
                Some(&worker_cancel),
            );
            drop(buf);
            let _ = send.send(result);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
        match spawned {
            Ok(_) => {
                self.ext.command =
                    Some(CommandJob { handle, title, uid, revision, runtime_generation, range, cancel, receive })
            }
            Err(e) => self.toast(format!("Could not start the command: {e}")),
        }
    }

    /// Status label, cancellability, and optional determinate `(pct, 100)` progress for an active extension job.
    pub(super) fn ext_job_status(&self) -> Option<ExtJobStatus> {
        if let Some(job) = &self.ext.command {
            if let Some(prog) = ext::runtime().and_then(|r| r.command_progress(job.handle)) {
                let label = if prog.message.is_empty() {
                    format!("{} ({}%)", job.title, prog.pct)
                } else {
                    format!("{} ({}%)", prog.message, prog.pct)
                };
                return Some((label, true, Some((usize::from(prog.pct), 100))));
            }
            Some((crate::i18n::tr("status.running_ext", "Running extension…").into_owned(), true, None))
        } else if self.ext.task.is_some() {
            Some((crate::i18n::tr("status.ext_task", "Extension task…").into_owned(), false, None))
        } else {
            None
        }
    }

    /// Signals the active extension command worker to stop.
    pub(super) fn cancel_ext_command(&mut self) {
        if let Some(job) = &self.ext.command {
            job.cancel.store(true, Ordering::Release);
        }
    }

    /// Collects finished extension work; call every frame.
    pub(super) fn poll_ext_jobs(&mut self, ctx: &egui::Context, sh: &Shared) {
        if let Some(job) = &self.ext.command {
            let runtime_stale = !ext::is_current(job.runtime_generation);
            let doc_stale = self.page_showing()
                || !self.tabs.iter().any(|t| t.uid == job.uid && t.revision == job.revision && t.native_doc.is_none());
            if runtime_stale || doc_stale {
                job.cancel.store(true, Ordering::Release);
            }
            match job.receive.try_recv() {
                Ok(result) => {
                    if let Some(job) = self.ext.command.take() {
                        if !ext::is_current(job.runtime_generation) {
                            // Both successful and failed responses can contain arbitrary guest text.
                            self.toast("The extension's result was discarded because the extension runtime changed.");
                        } else {
                            self.finish_ext_command(job, result, sh);
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.ext.command = None;
                    self.toast("The extension command stopped unexpectedly.");
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
        }
        if let Some(task) = &self.ext.task {
            match task.try_recv() {
                Ok(Done::Inspected(Ok(found))) => {
                    let (info, action) = *found;
                    self.ext.task = None;
                    let added_permissions = added_permissions(&info, &action);
                    self.ext.consent =
                        Some(Consent { info, action, trust_signer: false, added_permissions, internet: None });
                }
                Ok(Done::Inspected(Err(e))) => {
                    self.ext.task = None;
                    self.toast(format!("Cannot install: {e}"));
                }
                Ok(Done::Message(m)) => {
                    self.ext.task = None;
                    self.toast(m);
                }
                Ok(Done::Outcome(res)) => {
                    self.ext.task = None;
                    if let Err(e) = res {
                        self.toast(e);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.ext.task = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn finish_ext_command(&mut self, job: CommandJob, result: CommandResult, sh: &Shared) {
        let target_tab =
            self.tabs.iter().position(|t| t.uid == job.uid && t.revision == job.revision && t.native_doc.is_none());
        if job.cancel.load(Ordering::Acquire) {
            self.toast(if target_tab.is_none() {
                "The extension's result was discarded because the document changed."
            } else {
                "Extension command cancelled."
            });
            return;
        }
        match result {
            CommandResult::Replace(text) => {
                let Some(i) = target_tab else {
                    self.toast("The extension's result was discarded because the document changed.");
                    return;
                };
                let limit = self.open_limit(sh);
                self.tabs[i].set_edit_budget(limit);
                if !self.tabs[i].apply_extension_edit(job.range.clone(), &text) {
                    self.toast("The extension's result does not fit the document memory budget; nothing changed.");
                }
            }
            CommandResult::Message(m) | CommandResult::Failed(m) => self.toast(m),
            CommandResult::Nothing => {}
        }
    }

    /// Requests from the Extensions panel (small state changes; nothing here runs extension code).
    pub(super) fn ext_action(&mut self, action: ExtAction, sh: &mut Shared) {
        let Some(runtime) = ext::runtime() else { return };
        match action {
            ExtAction::SetEnabled(id, on) => {
                self.spawn_task(move || Done::Outcome(runtime.set_enabled(&id, on).map_err(|e| e.to_string())));
            }
            ExtAction::Uninstall(id) => {
                self.spawn_task(move || {
                    Done::Message(match runtime.uninstall(&id) {
                        Ok(()) => format!("Uninstalled {id}"),
                        Err(e) => e.to_string(),
                    })
                });
            }
            ExtAction::Rollback(id) => {
                self.spawn_task(move || {
                    Done::Message(match runtime.rollback(&id) {
                        Ok(v) => format!("Rolled back {id} to {v}"),
                        Err(e) => e.to_string(),
                    })
                });
            }
            ExtAction::Reenable(id) => {
                runtime.reenable(&id);
            }
            ExtAction::SetSetting(id, key, value) => {
                self.spawn_task(move || {
                    Done::Outcome(runtime.set_setting(&id, &key, value).map_err(|e| e.to_string()))
                });
            }
            ExtAction::ClearStorage(id) => {
                self.spawn_task(move || {
                    Done::Message(match runtime.clear_storage(&id) {
                        Ok(()) => format!("Cleared storage for {id}"),
                        Err(e) => e.to_string(),
                    })
                });
            }
            ExtAction::AllowInternet(id, pin) => {
                self.spawn_task(move || {
                    Done::Message(match runtime.allow_internet(&id, &pin) {
                        Ok(()) => "Internet access enabled. Destinations require separate approval.".into(),
                        Err(e) => e.to_string(),
                    })
                });
            }
            ExtAction::RevokeInternet(id, destination) => {
                self.spawn_task(move || {
                    Done::Message(match runtime.revoke_internet(&id, destination.as_ref()) {
                        Ok(()) => "Internet permission revoked.".into(),
                        Err(e) => e.to_string(),
                    })
                });
            }
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            ExtAction::SetGitDestinationAccess(destination, allow) => {
                self.spawn_task(move || {
                    Done::Message(match runtime.set_git_destination_access(destination.clone(), allow) {
                        Ok(()) => destination.to_string(),
                        Err(e) => e.to_string(),
                    })
                });
            }
            ExtAction::SetDeveloperMode(on) => {
                sh.settings.developer_mode = on && runtime.developer_mode_available();
                runtime.set_developer_mode(sh.settings.developer_mode);
            }
            ExtAction::TrustKey(id) => {
                self.spawn_task(move || Done::Outcome(runtime.trust_publisher_key(&id).map_err(|e| e.to_string())));
            }
            ExtAction::RevokeKey(id) => {
                self.spawn_task(move || Done::Outcome(runtime.revoke_publisher_key(&id).map_err(|e| e.to_string())));
            }
        }
    }
}

#[cfg(test)]
#[path = "ext_jobs_tests.rs"]
mod tests;

/// For an update, the permissions the new manifest asks for on top of what is installed.
pub(super) fn added_permissions(info: &PackageInfo, action: &InstallAction) -> Vec<String> {
    if !matches!(action, InstallAction::Update { .. }) {
        return Vec::new();
    }
    let old = crate::ext::runtime().and_then(|r| r.installed_permissions(&info.manifest.id)).unwrap_or_default();
    info.manifest.permissions.iter().filter(|p| !old.contains(p)).cloned().collect()
}
