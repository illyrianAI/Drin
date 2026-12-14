//! Source Control sidebar. Repository work is dispatched to the Git companion from a worker.

mod changes;
mod commit;
mod consent;
pub(crate) mod decorations;
mod graph;
mod references;
mod remotes;
mod resolve;
mod stamp;
mod stashes;
mod toolbar;
mod worktrees;

use crate::{
    actions::{Action, Actions, WorktreeOutcome},
    i18n::tr,
};
use git_companion::{
    native, Commit, DiffKind, DiffSelection, IndexAction, LineBlame, Operation, References, RepositoryKey, Request,
    Response, Stashes, Status, Worktrees as GitWorktrees,
};

struct RuntimeGitProvider<'a>(&'a extensions::Runtime);

impl git_companion::native::GitProvider for RuntimeGitProvider<'_> {
    fn verify(&self) -> Result<(), String> {
        self.0.verify_git_provider().map_err(|e| e.to_string())
    }

    fn is_builtin(&self) -> bool {
        self.0.git_is_builtin()
    }

    fn is_active(&self) -> bool {
        self.0.has_git_provider()
    }
}
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

struct HeadWorker {
    path: PathBuf,
    generation: u64,
    runtime: (u64, u64),
    result: mpsc::Receiver<Result<Response, String>>,
}

struct BlameWorker {
    line: usize,
    runtime: (u64, u64),
    result: mpsc::Receiver<Result<Response, String>>,
}

#[derive(Default)]
pub struct State {
    root: Option<PathBuf>,
    status: Option<Status>,
    notice: Option<String>,
    history: Option<Vec<Commit>>,
    graph: graph::Graph,
    decorations: Option<std::sync::Arc<decorations::Decorations>>,
    file_history: Option<Vec<Commit>>,
    active_file: Option<PathBuf>,
    file_history_view: bool,
    view: View,
    refs: Option<References>,
    worktrees: Option<GitWorktrees>,
    stashes: Option<Stashes>,
    remotes: Option<remotes::Inventory>,
    stash_form: stashes::Form,
    refs_form: references::Form,
    commit: commit::Form,
    author_loaded: bool,
    head_message: Option<String>,
    pending_discard: Option<PendingDiscard>,
    consent: consent::Prompt,
    changes: changes::List,
    resolution: resolve::Pending,
    worker: Option<Worker>,
    head_worker: Option<HeadWorker>,
    blame_worker: Option<BlameWorker>,
    dirty_refresh: bool,
    was_focused: bool,
    last_stamp: Option<stamp::GitStamp>,
    head_generation: u64,
    compare_open: bool,
    pub(crate) pending_worktree_change: Option<PendingWorktreeChange>,
    pending_create_worktree: Option<Request>,
    last_empty_diff: Option<GitReview>,
}

struct PendingDiscard {
    path: Vec<u8>,
    label: String,
    untracked: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum View {
    #[default]
    Changes,
    History,
    References,
    Worktrees,
    Stashes,
    Remotes,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GitReview {
    pub root: PathBuf,
    pub repository: RepositoryKey,
    pub path: Vec<u8>,
    pub kind: DiffKind,
    pub generation: (u64, u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorktreeChange {
    SwitchBranch,
    CreateStash,
    ApplyStash,
    Merge,
    Remove,
}

pub(crate) struct PendingWorktreeChange {
    pub scope: PathBuf,
    pub detail: String,
    pub kind: WorktreeChange,
    pub armed: bool,
    request: Request,
    generation: (u64, u64),
}

struct Worker {
    root: PathBuf,
    generation: (u64, u64),
    label: Option<String>,
    single_file: bool,
    review: Option<GitReview>,
    partial: bool,
    file: Option<PathBuf>,
    status_request: bool,
    worktree_scope: Option<(PathBuf, WorktreeChange)>,
    result: mpsc::Receiver<Result<Response, String>>,
}

impl State {
    pub(crate) fn resolving_conflict(&self) -> bool {
        self.resolution.active()
    }

    pub(super) fn show_header_actions(&mut self, ui: &mut egui::Ui) {
        if self.root.is_none() {
            return;
        }
        let can_start = self.worker.is_none();
        if toolbar::show_header_actions(ui, can_start, !can_start) {
            if self.view == View::Changes {
                self.history = None;
            }
            self.notice = None;
            self.dirty_refresh = true;
            ui.ctx().request_repaint();
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, dirty_paths: &[PathBuf], actions: &mut Actions) {
        if !self.author_loaded {
            self.author_loaded = true;
            let settings = app_io::Settings::load();
            self.commit.load_identity(&settings);
        }
        let runtime = crate::ext::runtime();
        if let Some(runtime) = &runtime {
            self.consent.show(ui, runtime.clone());
        }
        if self.root.is_none() {
            let p = crate::theme::palette(ui);
            ui.add_space(28.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    egui::RichText::new(tr("scm.open_folder", "Open a folder to review Git changes.")).color(p.dim),
                );
                ui.add_space(10.0);
                if crate::panels::modal::primary(ui, tr("scm.open_folder_cta", "Open Folder").as_ref()) {
                    actions.push(Action::Run(crate::commands::Command::OpenFolder));
                }
            });
            return;
        }
        if self.worker.is_none() {
            if let Some(request) = self.pending_create_worktree.take() {
                if self.root.as_ref() == Some(&request.root) {
                    self.launch(ui.ctx(), request, None, None);
                }
            }
        }
        let can_start = self.worker.is_none();
        let focused = ui.input(|input| input.viewport().focused != Some(false));
        self.check_focus_stamp(focused);
        let has_view = match self.view {
            View::Changes => self.status.is_some(),
            View::History if self.file_history_view => self.file_history.is_some(),
            View::History => self.history.is_some(),
            View::References => self.refs.is_some(),
            View::Worktrees => self.worktrees.is_some(),
            View::Stashes => self.stashes.is_some(),
            View::Remotes => self.remotes.is_some(),
        };
        let mut refresh = focused
            && !self.compare_open
            && self.pending_worktree_change.is_none()
            && (self.dirty_refresh || (!has_view && self.notice.is_none()));
        let before = self.view;
        let dirty = self.status.as_ref().is_some_and(|status| !status.changes.is_empty());
        let (ahead, behind) = self.status.as_ref().map_or((0, 0), |status| (status.ahead, status.behind));
        toolbar::show(
            ui,
            &mut self.view,
            self.status.as_ref().map(|status| status.branch.as_str()),
            dirty,
            ahead,
            behind,
        );
        if self.view != before {
            self.resolution = resolve::Pending::default();
            self.pending_discard = None;
            self.dirty_refresh = true;
            refresh = true;
        }
        ui.add_space(4.0);
        if let Some(notice) = self.notice.clone() {
            let p = crate::theme::palette(ui);
            let mut dismiss = false;
            egui::Frame::new()
                .fill(p.danger().gamma_multiply(0.12))
                .stroke(egui::Stroke::new(1.0, p.danger()))
                .corner_radius(3)
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.with_layout(crate::i18n::opposite_horizontal(egui::Align::TOP), |ui| {
                        if ui.small_button("×").on_hover_text("Dismiss").clicked() {
                            dismiss = true;
                        }
                        ui.with_layout(crate::i18n::horizontal(egui::Align::TOP), |ui| {
                            ui.label(egui::RichText::new(&notice).small().color(p.danger()));
                        });
                    });
                });
            if dismiss {
                self.notice = None;
            }
            ui.add_space(4.0);
        }
        if self.view == View::Remotes {
            if let Some(remotes) = self.remotes.as_ref() {
                remotes.show(ui, runtime.as_ref(), actions);
            }
            if can_start && refresh {
                self.start(ui.ctx(), Operation::Remotes, None);
            }
        } else if self.view == View::Stashes {
            let request = self.stashes.as_ref().and_then(|stashes| self.stash_form.show(ui, stashes, can_start));
            if let Some((operation, label)) = request {
                self.start(ui.ctx(), operation, label);
            } else if can_start && refresh {
                self.start(ui.ctx(), Operation::Stashes, None);
            }
        } else if self.view == View::Worktrees {
            let operation =
                self.worktrees.as_ref().and_then(|inventory| worktrees::show(ui, &inventory.items, can_start));
            if let Some(operation) = operation {
                self.start(ui.ctx(), operation, None);
            } else if can_start && refresh {
                self.start(ui.ctx(), Operation::Worktrees, None);
            }
        } else if self.view == View::References {
            if let Some(event) = self.refs.as_ref().and_then(|refs| self.refs_form.show(ui, refs, can_start)) {
                match event {
                    references::Event::Operation(operation, label) => self.start(ui.ctx(), operation, label),
                    references::Event::PickWorktree { repository, branch, id } => {
                        if let Some(root) = self.root.clone() {
                            actions.push(Action::GitPickWorktreeFolder { root, repository, branch, id });
                        }
                    }
                }
            } else if can_start && refresh {
                self.start(ui.ctx(), Operation::References, None);
            }
        } else if self.view == View::History {
            self.show_history(ui, can_start, refresh);
        } else if let Some(status) = &self.status {
            let has_conflicts = status.changes.iter().any(|change| change.conflicted);
            let has_staged = status.changes.iter().any(|change| change.index != b'.');
            let has_unstaged = status.changes.iter().any(|change| !change.conflicted && change.worktree != b'.');
            let commit_out = self.commit.show(
                ui,
                can_start,
                has_staged,
                has_unstaged,
                has_conflicts,
                status.merge.as_deref(),
                status.head.is_some(),
                self.head_message.as_deref(),
            );
            if let Some((name, email)) = commit_out.persist_identity {
                actions.push(Action::SetBuiltinSetting(
                    "drin.git".into(),
                    "author_name".into(),
                    serde_json::Value::String(name),
                ));
                actions.push(Action::SetBuiltinSetting(
                    "drin.git".into(),
                    "author_email".into(),
                    serde_json::Value::String(email),
                ));
            }
            let commit = commit_out.operation.map(|op| (op, None));
            let resolving = self.resolution.show(ui, status, dirty_paths, can_start).map(|operation| (operation, None));
            let discard = show_pending_discard(ui, &mut self.pending_discard, can_start, &mut self.notice)
                .map(|operation| (operation, None));
            ui.add_space(6.0);
            let changes_height = self.graph.changes_height(ui.available_height(), !status.changes.is_empty());
            let change = match self.changes.show(ui, status, can_start, changes_height) {
                Some(changes::Click::Git(operation, label)) => Some((operation, label)),
                Some(changes::Click::OpenFile(path) | changes::Click::EditConflict(path)) => {
                    actions.push(Action::OpenPath(resolve::working_path(status, &path)));
                    None
                }
                Some(changes::Click::Resolve { path, expected }) => {
                    self.pending_discard = None;
                    self.resolution.set(path, expected);
                    ui.ctx().request_repaint();
                    None
                }
                Some(changes::Click::Discard { path, label, untracked }) => {
                    self.resolution = resolve::Pending::default();
                    self.pending_discard = Some(PendingDiscard { path, label, untracked });
                    ui.ctx().request_repaint();
                    None
                }
                None => None,
            };
            ui.add_space(2.0);
            let mut graph_refresh = false;
            let review = match self.graph.show(
                ui,
                self.history.as_deref(),
                status.head.as_deref(),
                Some(status.branch.as_str()),
                can_start,
            ) {
                Some(graph::GraphAction::LoadFiles(id)) => Some((Operation::CommitFiles { id }, None)),
                Some(graph::GraphAction::OpenFileDiff { id, short_id, path, label }) => {
                    Some((Operation::CommitFileDiff { id, path }, Some(format!("{label} @ {short_id}"))))
                }
                Some(graph::GraphAction::OpenFullPatch { id, summary }) => {
                    Some((Operation::ShowCommit { id }, Some(summary)))
                }
                Some(graph::GraphAction::Refresh) => {
                    graph_refresh = true;
                    None
                }
                None => None,
            };
            if graph_refresh {
                self.history = None;
                self.graph.clear_cached_files();
                if can_start {
                    self.start(ui.ctx(), Operation::History, None);
                }
            } else if let Some((operation, label)) = resolving.or(discard).or(commit).or(change).or(review) {
                self.start(ui.ctx(), operation, label);
            } else if can_start && commit_out.request_head_message {
                self.start(ui.ctx(), Operation::HeadMessage, None);
            } else if can_start && refresh {
                self.start(ui.ctx(), Operation::Status, None);
            } else if can_start && self.graph.expanded() && self.history.is_none() && self.notice.is_none() {
                self.start(ui.ctx(), Operation::History, None);
            }
        } else if can_start && refresh {
            self.start(ui.ctx(), Operation::Status, None);
        }
    }

    fn show_history(&mut self, ui: &mut egui::Ui, can_start: bool, mut refresh: bool) {
        let mut blame = false;
        ui.horizontal_wrapped(|ui| {
            refresh |=
                ui.selectable_value(&mut self.file_history_view, false, tr("scm.repo_history", "Repository")).changed();
            ui.add_enabled_ui(self.active_file.is_some(), |ui| {
                refresh |= ui
                    .selectable_value(&mut self.file_history_view, true, tr("scm.file_history", "Current file"))
                    .changed();
            });
            blame = ui
                .add_enabled(
                    can_start && self.active_file.is_some(),
                    egui::Button::new(tr("scm.blame", "Blame on disk")),
                )
                .clicked();
        });
        if blame {
            if let Some(file) = self.active_file.clone() {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let label = format!("{} · {name}", tr("scm.blame", "Blame on disk"));
                self.start(ui.ctx(), Operation::Blame { file }, Some(label));
            }
            return;
        }
        if self.file_history_view {
            let selected = self
                .file_history
                .as_deref()
                .and_then(|commits| show_history(ui, commits, can_start))
                .map(|c| (c.id.clone(), c.summary.clone()));
            if let Some((id, summary)) = selected {
                self.start(ui.ctx(), Operation::ShowCommit { id }, Some(summary));
            } else if can_start && refresh {
                if let Some(file) = self.active_file.clone() {
                    self.start(ui.ctx(), Operation::FileHistory { file }, None);
                }
            }
        } else {
            let head = self.status.as_ref().and_then(|s| s.head.as_deref());
            let branch = self.status.as_ref().map(|s| s.branch.as_str());
            match self.graph.show_full(ui, self.history.as_deref(), head, branch, can_start) {
                Some(graph::GraphAction::LoadFiles(id)) => self.start(ui.ctx(), Operation::CommitFiles { id }, None),
                Some(graph::GraphAction::OpenFileDiff { id, short_id, path, label }) => {
                    self.start(ui.ctx(), Operation::CommitFileDiff { id, path }, Some(format!("{label} @ {short_id}")));
                }
                Some(graph::GraphAction::OpenFullPatch { id, summary }) => {
                    self.start(ui.ctx(), Operation::ShowCommit { id }, Some(summary));
                }
                Some(graph::GraphAction::Refresh) => {
                    self.history = None;
                    self.graph.clear_cached_files();
                    if can_start {
                        self.start(ui.ctx(), Operation::History, None);
                    }
                }
                None if can_start && refresh => self.start(ui.ctx(), Operation::History, None),
                None => {}
            }
        }
    }

    fn start(&mut self, ctx: &egui::Context, operation: Operation, label: Option<String>) {
        let Some(root) = self.root.clone() else { return };
        let worktree_change = match &operation {
            Operation::SwitchBranch { branch, .. } => self.refs.as_ref().map(|refs| {
                (refs.worktree_root.clone(), refs.repository.clone(), branch.clone(), WorktreeChange::SwitchBranch)
            }),
            Operation::CreateStash { message } => self.stashes.as_ref().map(|stashes| {
                (
                    stashes.worktree_root.clone(),
                    stashes.repository.clone(),
                    message.clone(),
                    WorktreeChange::CreateStash,
                )
            }),
            Operation::ApplyStash { id } | Operation::ApplyStashWorkingTree { id } => {
                self.stashes.as_ref().and_then(|stashes| {
                    let item = stashes.items.iter().find(|stash| stash.id == *id)?;
                    Some((
                        stashes.worktree_root.clone(),
                        stashes.repository.clone(),
                        item.summary.clone(),
                        WorktreeChange::ApplyStash,
                    ))
                })
            }
            Operation::StartMerge { id } => self.refs.as_ref().map(|refs| {
                let detail = refs
                    .items
                    .iter()
                    .find(|reference| reference.id == *id)
                    .map_or_else(|| id.clone(), |reference| reference.name.clone());
                (
                    refs.worktree_root.clone(),
                    refs.repository.clone(),
                    label.clone().unwrap_or(detail),
                    WorktreeChange::Merge,
                )
            }),
            Operation::RemoveWorktree { location, .. } => self.worktrees.as_ref().and_then(|worktrees| {
                let item =
                    worktrees.items.iter().find(|item| item.lock_target.as_deref() == Some(location.as_path()))?;
                Some((location.clone(), worktrees.repository.clone(), item.location.clone(), WorktreeChange::Remove))
            }),
            _ => None,
        };
        if let Some((scope, repository, detail, kind)) = worktree_change {
            self.pending_worktree_change = Some(PendingWorktreeChange {
                scope,
                detail,
                kind,
                armed: false,
                request: Request { root, repository: Some(repository), operation },
                generation: crate::ext::runtime_key(),
            });
            ctx.request_repaint();
            return;
        }
        if matches!(
            operation,
            Operation::SwitchBranch { .. }
                | Operation::CreateStash { .. }
                | Operation::ApplyStash { .. }
                | Operation::ApplyStashWorkingTree { .. }
                | Operation::StartMerge { .. }
                | Operation::RemoveWorktree { .. }
        ) {
            return;
        }
        let repository = match operation {
            Operation::Status
            | Operation::References
            | Operation::Remotes
            | Operation::Stashes
            | Operation::Worktrees => None,
            Operation::SetWorktreeLock { .. } => self.worktrees.as_ref().map(|worktrees| worktrees.repository.clone()),
            Operation::ShowStash { .. } | Operation::DropStash { .. } => {
                self.stashes.as_ref().map(|stashes| stashes.repository.clone())
            }
            Operation::CreateReference { .. } | Operation::DeleteReference { .. } => {
                self.refs.as_ref().map(|refs| refs.repository.clone())
            }
            Operation::ShowCommit { .. } if self.view == View::References => {
                self.refs.as_ref().map(|refs| refs.repository.clone())
            }
            _ => self.status.as_ref().map(|status| status.repository.clone()),
        };
        self.launch(ctx, Request { root, repository, operation }, label, None);
    }

    pub(crate) fn create_worktree(
        &mut self,
        root: PathBuf,
        repository: RepositoryKey,
        location: PathBuf,
        branch: String,
        id: String,
    ) {
        if self.root.as_ref() != Some(&root)
            || self.worker.is_some()
            || self.refs.as_ref().is_none_or(|refs| refs.repository != repository)
        {
            self.notice =
                Some(tr("scm.selection_unavailable", "Wait for Git or reopen the current diff.").into_owned());
            return;
        }
        self.view = View::Worktrees;
        self.pending_create_worktree = Some(Request {
            root,
            repository: Some(repository),
            operation: Operation::CreateWorktree { location, branch, id },
        });
    }

    pub(crate) fn apply_partial(
        &mut self,
        ctx: &egui::Context,
        review: &GitReview,
        digest: String,
        selection: DiffSelection,
    ) -> bool {
        if self.worker.is_some()
            || self.root.as_ref() != Some(&review.root)
            || crate::ext::runtime_key() != review.generation
        {
            return false;
        }
        self.launch(
            ctx,
            Request {
                root: review.root.clone(),
                repository: Some(review.repository.clone()),
                operation: Operation::ApplyPartial { path: review.path.clone(), kind: review.kind, digest, selection },
            },
            None,
            None,
        );
        self.worker.is_some()
    }

    pub(crate) fn refresh_diff(&mut self, ctx: &egui::Context, review: &GitReview, label: String) -> bool {
        if self.worker.is_some()
            || self.root.as_ref() != Some(&review.root)
            || crate::ext::runtime_key() != review.generation
        {
            return false;
        }
        self.launch(
            ctx,
            Request {
                root: review.root.clone(),
                repository: Some(review.repository.clone()),
                operation: Operation::Diff { path: review.path.clone(), kind: review.kind },
            },
            Some(label),
            None,
        );
        self.worker.is_some()
    }

    pub(crate) fn take_empty_diff(&mut self, review: &GitReview) -> bool {
        if self.last_empty_diff.as_ref() == Some(review) {
            self.last_empty_diff = None;
            true
        } else {
            false
        }
    }

    fn launch(
        &mut self,
        ctx: &egui::Context,
        request: Request,
        label: Option<String>,
        worktree_scope: Option<(PathBuf, WorktreeChange)>,
    ) {
        let Some((runtime, generation)) = crate::ext::bound_runtime() else { return };
        let single_file = matches!(request.operation, Operation::Diff { .. } | Operation::CommitFileDiff { .. });
        let partial = matches!(request.operation, Operation::ApplyPartial { .. });
        let status_request = matches!(request.operation, Operation::Status);
        let file = match &request.operation {
            Operation::FileHistory { file } | Operation::Blame { file } => Some(file.clone()),
            _ => None,
        };
        let review = match (&request.repository, &request.operation) {
            (Some(repository), Operation::Diff { path, kind }) => Some(GitReview {
                root: request.root.clone(),
                repository: repository.clone(),
                path: path.clone(),
                kind: *kind,
                generation,
            }),
            _ => None,
        };
        let root = request.root.clone();
        let (sender, result) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        self.notice = None;
        self.dirty_refresh = false;
        self.last_stamp = self.root.as_deref().and_then(stamp::GitStamp::of);
        let work = std::thread::Builder::new().name("drin-git-review".into()).spawn(move || {
            let _ = sender.send(native::request(&RuntimeGitProvider(&runtime), &request));
            ctx.request_repaint();
        });
        match work {
            Ok(_) => {
                self.worker = Some(Worker {
                    root,
                    generation,
                    label,
                    single_file,
                    review,
                    partial,
                    file,
                    status_request,
                    worktree_scope,
                    result,
                })
            }
            Err(error) => self.notice = Some(error.to_string()),
        }
    }

    #[cfg(test)]
    pub(crate) fn seed_review(&mut self, status: Status, history: Vec<Commit>) {
        self.root = Some(status.worktree_root.clone());
        self.set_status(status);
        self.graph.update(&history);
        self.history = Some(history);
        self.dirty_refresh = false;
    }

    fn check_focus_stamp(&mut self, focused: bool) {
        let gained_focus = focused && !self.was_focused;
        self.was_focused = focused;
        if gained_focus && !self.dirty_refresh && self.root.as_deref().and_then(stamp::GitStamp::of) != self.last_stamp
        {
            self.dirty_refresh = true;
        }
    }

    pub(crate) fn has_status(&self) -> bool {
        self.status.is_some()
    }

    pub(crate) fn head_generation(&self) -> u64 {
        self.head_generation
    }

    /// Marks the cached Git status stale so the next active frame refreshes without periodic polling.
    pub(crate) fn request_refresh(&mut self) {
        if self.root.is_some() {
            self.dirty_refresh = true;
            self.head_generation = self.head_generation.wrapping_add(1);
        }
    }

    /// Launches a background `HeadBlob` request for `file` if no HEAD fetch is already in flight.
    pub(crate) fn ensure_head_blob(&mut self, ctx: &egui::Context, file: &Path) {
        let Some(root) = self.root.clone() else { return };
        if self.head_worker.is_some() || self.status.is_none() || self.last_stamp.is_none() {
            return;
        }
        let Some((runtime, runtime_gen)) = crate::ext::bound_runtime() else { return };
        let gen = self.head_generation;
        let repository = self.status.as_ref().map(|s| s.repository.clone());
        let file_buf = file.to_owned();
        let request = Request { root, repository, operation: Operation::HeadBlob { file: file_buf.clone() } };
        let (sender, receiver) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        if std::thread::Builder::new()
            .name("drin-git-head".into())
            .spawn(move || {
                let _ = sender.send(native::request(&RuntimeGitProvider(&runtime), &request));
                ctx.request_repaint();
            })
            .is_ok()
        {
            self.head_worker =
                Some(HeadWorker { path: file_buf, generation: gen, runtime: runtime_gen, result: receiver });
        }
    }

    /// Collects a finished background `HeadBlob` result as `(file, head_generation, blob)`.
    pub(crate) fn poll_head_blob(&mut self) -> Option<(PathBuf, u64, Option<String>)> {
        let worker = self.head_worker.as_ref()?;
        let res = match worker.result.try_recv() {
            Ok(res) => res,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.head_worker = None;
                return None;
            }
        };
        let worker = self.head_worker.take()?;
        if worker.runtime != crate::ext::runtime_key() {
            return None;
        }
        let blob = match res {
            Ok(Response::HeadBlob(blob)) => blob,
            _ => None,
        };
        Some((worker.path, worker.generation, blob))
    }

    /// Launches a background `BlameLine` lookup for `file` at 1-based `line`.
    pub(crate) fn request_blame_line(&mut self, ctx: &egui::Context, file: PathBuf, line: usize) -> Result<(), String> {
        let Some(root) = self.root.clone() else {
            return Err("Open a Git workspace folder first.".into());
        };
        if self.blame_worker.is_some() {
            return Err("A Git blame lookup is already running.".into());
        }
        let Some((runtime, runtime_gen)) = crate::ext::bound_runtime() else {
            return Err("Git source control is not enabled.".into());
        };
        let repository = self.status.as_ref().map(|s| s.repository.clone());
        let request = Request { root, repository, operation: Operation::BlameLine { file, line } };
        let (sender, receiver) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("drin-git-blame".into())
            .spawn(move || {
                let _ = sender.send(native::request(&RuntimeGitProvider(&runtime), &request));
                ctx.request_repaint();
            })
            .map_err(|e| format!("Could not start Git blame: {e}"))?;
        self.blame_worker = Some(BlameWorker { line, runtime: runtime_gen, result: receiver });
        Ok(())
    }

    /// Collects a finished background `BlameLine` result as `(line, Result<Option<LineBlame>, String>)`.
    pub(crate) fn poll_blame_line(&mut self) -> Option<(usize, Result<Option<LineBlame>, String>)> {
        let worker = self.blame_worker.as_ref()?;
        let res = match worker.result.try_recv() {
            Ok(res) => res,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("Git blame stopped unexpectedly.".into()),
        };
        let worker = self.blame_worker.take()?;
        if worker.runtime != crate::ext::runtime_key() {
            return None;
        }
        let mapped = match res {
            Ok(Response::BlameLine(blame)) => Ok(blame),
            Ok(Response::Error(err)) | Err(err) => Err(err),
            _ => Err("Unexpected response from Git blame.".into()),
        };
        Some((worker.line, mapped))
    }

    /// Stages or unstages `file` via `Operation::IndexFile`. Requires cached repository status.
    pub(crate) fn request_index_file(
        &mut self,
        ctx: &egui::Context,
        file: PathBuf,
        action: IndexAction,
    ) -> Result<(), String> {
        let Some(root) = self.root.clone() else {
            return Err("Open a Git workspace folder first.".into());
        };
        if self.worker.is_some() {
            return Err("Wait for the current Git operation to finish.".into());
        }
        let Some(status) = &self.status else {
            self.dirty_refresh = true;
            return Err("Git repository status is loading; try again in a moment.".into());
        };
        let repository = Some(status.repository.clone());
        self.launch(ctx, Request { root, repository, operation: Operation::IndexFile { file, action } }, None, None);
        Ok(())
    }

    fn set_status(&mut self, status: Status) {
        self.changes.update(&status);
        self.decorations = Some(std::sync::Arc::new(decorations::Decorations::new(&status)));
        self.status = Some(status);
    }

    pub(crate) fn explorer_decorations(&self) -> Option<std::sync::Arc<decorations::Decorations>> {
        self.status.as_ref()?;
        self.decorations.clone()
    }

    pub(crate) fn refresh_explorer(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|input| input.viewport().focused != Some(false));
        self.check_focus_stamp(focused);
        if self.root.is_some()
            && self.worker.is_none()
            && self.pending_worktree_change.is_none()
            && focused
            && (self.dirty_refresh || (self.status.is_none() && self.notice.is_none()))
        {
            self.start(ctx, Operation::Status, None);
        }
    }

    pub(crate) fn change_count(&self) -> usize {
        self.status.as_ref().map_or(0, |status| status.changes.len())
    }

    pub(crate) fn branch(&self) -> Option<(&str, bool)> {
        self.status.as_ref().map(|status| (status.branch.as_str(), !status.changes.is_empty()))
    }

    pub(crate) fn worktree_scope(&self) -> Option<&Path> {
        self.worker.as_ref()?.worktree_scope.as_ref().map(|(root, _)| root.as_path())
    }

    pub(crate) fn worktree_available(&self) -> bool {
        self.worker.is_none()
    }

    pub(crate) fn confirm_worktree_change(&mut self, ctx: &egui::Context) {
        let Some(checkout) = self.pending_worktree_change.take() else { return };
        if self.worker.is_some()
            || self.root.as_ref() != Some(&checkout.request.root)
            || checkout.generation != crate::ext::runtime_key()
        {
            self.notice =
                Some(tr("scm.selection_unavailable", "Wait for Git or reopen the current diff.").into_owned());
            return;
        }
        self.launch(ctx, checkout.request, None, Some((checkout.scope, checkout.kind)));
    }

    pub(crate) fn poll(
        &mut self,
        folder: Option<&Path>,
        file: Option<&Path>,
        compare_open: bool,
        actions: &mut Actions,
    ) {
        self.compare_open = compare_open;
        if self.active_file.as_deref() != file {
            self.active_file = file.map(Path::to_owned);
            self.file_history = None;
            self.file_history_view &= file.is_some();
            if self.view == View::History && self.file_history_view {
                self.notice = None;
                self.dirty_refresh = true;
            }
        }
        if self.root.as_deref() != folder {
            self.root = folder.map(Path::to_owned);
            self.pending_create_worktree = None;
            self.status = None;
            self.history = None;
            self.graph.clear_cached_files();
            self.head_message = None;
            self.pending_discard = None;
            self.file_history = None;
            self.refs = None;
            self.worktrees = None;
            self.stashes = None;
            self.remotes = None;
            self.stash_form = stashes::Form::default();
            self.refs_form = references::Form::default();
            self.commit.reset_for_folder();
            self.head_message = None;
            self.pending_discard = None;
            self.changes = changes::List::default();
            self.resolution = resolve::Pending::default();
            self.pending_worktree_change = None;
            self.last_empty_diff = None;
            self.notice = None;
            self.dirty_refresh = true;
            self.last_stamp = None;
            self.head_generation = self.head_generation.wrapping_add(1);
            self.head_worker = None;
            self.blame_worker = None;
        }
        let Some(worker) = &self.worker else { return };
        let result = match worker.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("The Git review worker stopped.".into()),
        };
        let Some(worker) = self.worker.take() else { return };
        if let Some((scope, kind)) = worker.worktree_scope {
            let mut updated_worktrees = None;
            let result = match (kind, result) {
                (WorktreeChange::SwitchBranch, Ok(Response::BranchSwitched)) => {
                    self.head_generation = self.head_generation.wrapping_add(1);
                    Ok(WorktreeOutcome::BranchSwitched)
                }
                (WorktreeChange::CreateStash, Ok(Response::StashCreated)) => {
                    self.stash_form.created();
                    Ok(WorktreeOutcome::StashCreated)
                }
                (WorktreeChange::ApplyStash, Ok(Response::StashApplied { conflicted })) => {
                    if conflicted && Some(&worker.root) == self.root.as_ref() {
                        self.view = View::Changes;
                    }
                    Ok(WorktreeOutcome::StashApplied { conflicted })
                }
                (WorktreeChange::Merge, Ok(Response::MergeStarted(outcome))) => {
                    if Some(&worker.root) == self.root.as_ref() {
                        self.view = View::Changes;
                    }
                    self.head_generation = self.head_generation.wrapping_add(1);
                    Ok(WorktreeOutcome::Merge { outcome })
                }
                (WorktreeChange::Remove, Ok(Response::WorktreeRemoved { inventory, archive })) => {
                    if Some(&worker.root) == self.root.as_ref() && worker.generation == crate::ext::runtime_key() {
                        updated_worktrees = Some(inventory);
                    }
                    Ok(WorktreeOutcome::WorktreeRemoved { archive })
                }
                (_, Ok(Response::Error(error)) | Err(error)) => Err(error),
                _ => Err("Unexpected response from the Git worktree worker".into()),
            };
            actions.push(Action::GitWorktreeFinished { scope, result });
            self.status = None;
            self.history = None;
            self.graph.clear_cached_files();
            self.head_message = None;
            self.pending_discard = None;
            self.file_history = None;
            self.refs = None;
            self.worktrees = updated_worktrees;
            self.stashes = None;
            self.dirty_refresh = self.worktrees.is_none();
            return;
        }
        if Some(&worker.root) != self.root.as_ref()
            || worker.generation != crate::ext::runtime_key()
            || worker.file.is_some() && worker.file != self.active_file
        {
            self.dirty_refresh = true;
            return;
        }
        self.last_stamp = self.root.as_deref().and_then(stamp::GitStamp::of);
        match result {
            Ok(Response::Status(status)) => {
                self.notice = None;
                if self.status.as_ref().is_some_and(|previous| previous.head != status.head) {
                    self.history = None;
                    self.head_message = None;
                    self.head_generation = self.head_generation.wrapping_add(1);
                }
                if let Some(pending) = &self.pending_discard {
                    if !status.changes.iter().any(|c| c.path == pending.path) {
                        self.pending_discard = None;
                    }
                }
                self.set_status(status);
            }
            Ok(Response::HeadMessage(message)) => {
                self.head_message = message.clone();
                if let Some(msg) = message {
                    self.commit.set_amend_message(&msg);
                }
            }
            Ok(Response::History(history)) => {
                self.graph.update(&history);
                self.history = Some(history);
            }
            Ok(Response::CommitFiles { id, files }) => {
                self.graph.set_commit_files(id, files);
            }
            Ok(Response::FileHistory(history)) => self.file_history = Some(history),
            Ok(Response::References(refs)) => self.refs = Some(refs),
            Ok(Response::Worktrees(worktrees)) => self.worktrees = Some(worktrees),
            Ok(Response::Stashes(stashes)) => self.stashes = Some(stashes),
            Ok(Response::StashDropped) => {
                self.stashes = None;
                self.dirty_refresh = true;
            }
            Ok(Response::Remotes(remotes)) => self.remotes = Some(remotes::Inventory::new(remotes)),
            Ok(
                Response::BranchSwitched
                | Response::StashCreated
                | Response::StashApplied { .. }
                | Response::MergeStarted(_)
                | Response::WorktreeRemoved { .. }
                | Response::HeadBlob(_)
                | Response::BlameLine(_),
            ) => {}
            Ok(Response::ReferenceCreated) => {
                self.refs_form.created();
                self.refs = None;
                self.history = None;
                self.dirty_refresh = true;
                actions.push(Action::GitReferenceCreated);
            }
            Ok(Response::ReferenceDeleted) => {
                self.refs = None;
                self.history = None;
                self.dirty_refresh = true;
                actions.push(Action::GitReferenceDeleted);
            }
            Ok(Response::IndexUpdated) => {
                if worker.partial {
                    actions.push(Action::GitSelectionFinished(Ok(())));
                }
                self.dirty_refresh = true;
            }
            Ok(Response::Committed) => {
                self.commit.reset_message();
                self.file_history = None;
                self.refs = None;
                self.worktrees = None;
                self.status = None;
                self.history = None;
                self.head_message = None;
                self.pending_discard = None;
                self.dirty_refresh = true;
                self.head_generation = self.head_generation.wrapping_add(1);
                actions.push(Action::GitCommitted);
            }
            Ok(Response::Diff(diff)) if diff.is_empty() => {
                if let Some(review) = worker.review {
                    self.last_empty_diff = Some(review);
                } else {
                    self.notice = Some(tr("scm.no_diff", "No Git diff for this file.").into_owned());
                }
            }
            Ok(Response::Diff(diff)) => {
                let label = worker.label.unwrap_or_default();
                actions.push(Action::GitReviewReport {
                    label,
                    patch: diff,
                    single_file: worker.single_file,
                    review: worker.review,
                    generation: worker.generation,
                });
            }
            Ok(Response::Error(error)) | Err(error) => {
                if worker.partial {
                    actions.push(Action::GitSelectionFinished(Err(error.clone())));
                }
                if worker.status_request {
                    self.status = None;
                }
                self.notice = Some(error);
            }
        }
    }
}

fn show_pending_discard(
    ui: &mut egui::Ui,
    pending: &mut Option<PendingDiscard>,
    enabled: bool,
    notice: &mut Option<String>,
) -> Option<Operation> {
    let target = pending.as_ref()?;
    let p = crate::theme::palette(ui);
    let (confirm, cancel) = egui::Frame::new()
        .fill(p.danger().gamma_multiply(0.10))
        .stroke(egui::Stroke::new(1.0, p.danger()))
        .corner_radius(egui::CornerRadius::same(3))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(&target.label).monospace().strong().small().color(p.fg));
            ui.add_space(2.0);
            let prompt = if target.untracked {
                tr("scm.discard_untracked_prompt", "Permanently delete this untracked file from disk?")
            } else {
                tr("scm.discard_tracked_prompt", "Discard unstaged changes and restore from index?")
            };
            ui.label(egui::RichText::new(prompt).small().color(p.dim));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let action_label = if target.untracked {
                    tr("scm.delete_confirm", "Delete")
                } else {
                    tr("scm.discard_confirm", "Discard")
                };
                let confirm = if enabled {
                    crate::panels::modal::destructive(ui, action_label.as_ref())
                } else {
                    ui.add_enabled(false, egui::Button::new(action_label.as_ref())).clicked()
                };
                let cancel = crate::panels::modal::plain(ui, tr("scm.delete_cancel", "Cancel").as_ref());
                (confirm, cancel)
            })
            .inner
        })
        .inner;
    if cancel {
        *pending = None;
        return None;
    }
    if confirm {
        let target = pending.take()?;
        match String::from_utf8(target.path) {
            Ok(path) => return Some(Operation::DiscardFile(path)),
            Err(_) => {
                *notice = Some(tr("scm.invalid_path", "Cannot discard a file with a non-UTF-8 path.").into_owned());
            }
        }
    }
    None
}

fn show_history<'a>(ui: &mut egui::Ui, commits: &'a [Commit], enabled: bool) -> Option<&'a Commit> {
    let p = crate::theme::palette(ui);
    if commits.is_empty() {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(tr("scm.no_commits", "No commits.")).color(p.dim));
        });
        return None;
    }
    let mut selected = None;
    let height = 24.0;
    egui::ScrollArea::vertical().id_salt("scm-history").auto_shrink(false).show_rows(
        ui,
        height,
        commits.len(),
        |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for commit in &commits[range] {
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), height),
                    if enabled { egui::Sense::click() } else { egui::Sense::hover() },
                );
                let painter = ui.painter_at(rect);
                if response.hovered() {
                    painter.rect_filled(rect, 3.0, p.row);
                }
                let short_hash = commit.id.get(..7).unwrap_or(&commit.id);
                let hash_galley =
                    painter.layout_no_wrap(short_hash.to_owned(), egui::FontId::monospace(10.5), p.accent_text);
                let pill_w = hash_galley.size().x + 8.0;
                let pill = egui::Rect::from_center_size(
                    egui::pos2(rect.left() + 4.0 + pill_w * 0.5, rect.center().y),
                    egui::vec2(pill_w, 16.0),
                );
                painter.rect_filled(pill, egui::CornerRadius::same(3), p.surface);
                painter.rect_stroke(
                    pill,
                    egui::CornerRadius::same(3),
                    egui::Stroke::new(1.0, p.line),
                    egui::StrokeKind::Inside,
                );
                painter.galley(pill.center() - hash_galley.size() * 0.5, hash_galley, p.accent_text);

                let text_left = pill.right() + 6.0;
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = (rect.right() - text_left - 6.0).max(0.0);
                job.wrap.max_rows = 1;
                job.append(&commit.summary, 0.0, egui::TextFormat::simple(egui::FontId::proportional(12.0), p.fg));
                job.append(&commit.author, 7.0, egui::TextFormat::simple(egui::FontId::proportional(11.0), p.dim));
                let galley = painter.layout_job(job);
                painter.galley(egui::pos2(text_left, rect.center().y - galley.size().y * 0.5), galley, p.fg);

                let detail = format!("{}\n{} · {}\n{}", commit.summary, commit.author, commit.date, commit.id);
                if response.on_hover_text(detail).clicked() {
                    selected = Some(commit);
                }
            }
        },
    );
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_worktree_never_launches_without_matching_worktree_inventory() {
        let mut state = State { root: Some("/repo".into()), ..State::default() };
        state.start(
            &egui::Context::default(),
            Operation::RemoveWorktree { location: "/repo-wt".into(), expected: "a".repeat(40) },
            None,
        );
        assert!(state.worker.is_none());
        assert!(state.pending_worktree_change.is_none());
    }

    #[test]
    fn request_refresh_marks_dirty_even_when_notice_is_present() {
        let mut state = State { root: Some("/repo".into()), notice: Some("Stale error".into()), ..State::default() };
        state.request_refresh();
        assert!(state.dirty_refresh);
        assert_eq!(state.head_generation, 1);
    }
}
