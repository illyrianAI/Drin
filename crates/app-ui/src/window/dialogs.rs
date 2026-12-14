//! File dialogs of a window: unified non-blocking in-house dialog across all platforms.

use super::EditorWindow;
use crate::{
    dialog::{self, FileDialog, Mode, Outcome},
    i18n::tr,
    panels::side::SideMode,
    shared::Shared,
};
use std::path::{Path, PathBuf};

/// What the open dialog was asked for, so its answer goes to the right place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    Open,
    ReadOnly,
    /// Indexes shift when tabs close. Reload can replace the text without changing the UID.
    SaveTab {
        uid: u64,
        revision: u64,
    },
    ExportHtml,
    /// Explicit non-destructive conversion/export of tab `uid` to a target extension (`"pdf"`, `"docx"`, `"md"`).
    ExportConverted {
        uid: u64,
        revision: u64,
        target_ext: &'static str,
    },
    /// The insertion position belongs to the exact document revision that opened the picker.
    InsertDocImage {
        uid: u64,
        revision: u64,
        insert_at: usize,
    },
    Folder,
    #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
    GitWorktree {
        root: PathBuf,
        repository: git_companion::RepositoryKey,
        branch: String,
        id: String,
    },
    /// A package to install, or (Developer mode) to load for development.
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    InstallExtension,
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    DevExtension,
}

#[derive(Clone, Copy)]
pub(super) enum SaveContinuation {
    CloseTab,
    SaveAll { close_window: bool },
}

pub struct ActiveDialog {
    purpose: Purpose,
    dialog: FileDialog,
}

impl EditorWindow {
    pub fn has_dialog(&self) -> bool {
        #[cfg(target_os = "android")]
        if self.android_document.is_some() {
            return true;
        }
        self.dialog.is_some() || matches!(self.prompt, Some(super::Prompt::LossySave { .. }))
    }

    fn save_picker_uid(&self) -> Option<u64> {
        #[cfg(target_os = "android")]
        if let Some((Purpose::SaveTab { uid, .. }, _)) = &self.android_document {
            return Some(*uid);
        }
        match &self.dialog.as_ref()?.purpose {
            Purpose::SaveTab { uid, .. } => Some(*uid),
            _ => None,
        }
    }

    pub(crate) fn save_picker_pending(&self) -> bool {
        self.save_picker_uid().is_some()
    }

    pub(super) fn awaiting_save_answer(&self, uid: u64) -> bool {
        self.save_picker_uid() == Some(uid)
            || matches!(&self.prompt, Some(super::Prompt::LossySave { uid: target, .. }) if *target == uid)
    }

    pub(super) fn document_dialog_pending(&self) -> bool {
        let document = |p: &Purpose| {
            matches!(
                p,
                Purpose::SaveTab { .. }
                    | Purpose::ExportHtml
                    | Purpose::ExportConverted { .. }
                    | Purpose::InsertDocImage { .. }
            )
        };
        #[cfg(target_os = "android")]
        if self.android_document.as_ref().is_some_and(|(p, _)| document(p)) {
            return true;
        }
        self.dialog.as_ref().is_some_and(|active| document(&active.purpose))
    }

    fn start_dir(&self, sh: &Shared) -> Option<PathBuf> {
        let from_tab = self.tabs.get(self.active).and_then(|t| t.path()).and_then(Path::parent).map(Path::to_owned);
        from_tab.or_else(|| sh.settings.workspace_root.clone())
    }

    pub(super) fn start_dialog(&mut self, purpose: Purpose, mode: Mode, title: &str, dir: Option<&Path>, name: &str) {
        if !matches!(purpose, Purpose::ExportHtml) {
            self.pending_export = None;
            self.clear_export_preview();
        }
        let dialog = match purpose {
            Purpose::ReadOnly | Purpose::InsertDocImage { .. } => {
                FileDialog::new(mode, title, dir, name).with_single_select()
            }
            Purpose::InstallExtension => FileDialog::new(mode, title, dir, name)
                .with_single_select()
                .with_extension_filter("dpx")
                .with_confirm_label(tr("dialog.install", "Install")),
            Purpose::DevExtension => FileDialog::new(mode, title, dir, name)
                .with_single_select()
                .with_extension_filter("dpx")
                .with_confirm_label(tr("dialog.load", "Load")),
            _ => FileDialog::new(mode, title, dir, name),
        };
        self.dialog = Some(ActiveDialog { purpose, dialog });
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(super) fn dialog_mut_for_test(&mut self) -> &mut FileDialog {
        &mut self.dialog.as_mut().expect("a dialog is open").dialog
    }

    pub fn open_dialog(&mut self, sh: &mut Shared) {
        let dir = self.start_dir(sh);
        let title = tr("dialog.title.open_files", "Open files");
        self.start_dialog(Purpose::Open, Mode::OpenFiles, &title, dir.as_deref(), "");
    }

    pub(super) fn open_viewer_dialog(&mut self, sh: &Shared) {
        if self.viewer.is_some() {
            self.toast(tr("viewer.close_first", "Close the current read-only viewer first."));
            return;
        }
        let dir = self.start_dir(sh);
        let title = tr("dialog.title.open_read_only_one", "Open read-only (select one file)");
        self.start_dialog(Purpose::ReadOnly, Mode::OpenFiles, &title, dir.as_deref(), "");
    }

    /// Asks for an extension package (`.dpx`).
    #[cfg_attr(not(feature = "plugins"), allow(dead_code))]
    pub(super) fn pick_extension_file(&mut self, purpose: Purpose, sh: &Shared) {
        let dir = self.start_dir(sh);
        let title = if purpose == Purpose::DevExtension {
            tr("dialog.title.dev_extension", "Load extension for development")
        } else {
            tr("dialog.title.install_extension", "Install extension")
        };
        self.start_dialog(purpose, Mode::OpenFiles, &title, dir.as_deref(), "");
    }

    pub fn open_folder_dialog(&mut self, sh: &mut Shared) {
        let dir = self.start_dir(sh);
        let title = tr("dialog.title.open_folder", "Open folder");
        self.start_dialog(Purpose::Folder, Mode::Folder, &title, dir.as_deref(), "");
    }

    /// The dialog reports the chosen path through finish_dialog.
    pub(super) fn ask_save_path(&mut self, index: usize, sh: &Shared) {
        let Some(tab) = self.tabs.get(index) else { return };
        let (mut name, uid) = (tab.title(), tab.uid);
        if tab.path().is_none() && tab.native_doc.is_some() {
            if let Some(origin) = &tab.codec {
                name.push('.');
                name.push_str(&origin.codec_id);
            }
        }
        let dir = tab.path().and_then(Path::parent).map(Path::to_owned).or_else(|| sh.settings.workspace_root.clone());
        let title = tr("dialog.title.save_as", "Save as");
        self.start_dialog(
            Purpose::SaveTab { uid, revision: tab.revision },
            Mode::SaveFile,
            &title,
            dir.as_deref(),
            &name,
        );
    }

    pub(super) fn set_workspace(&mut self, dir: PathBuf, sh: &mut Shared) {
        self.open_workspace_dir(dir, sh.settings);
    }

    pub(crate) fn open_workspace_dir(&mut self, dir: PathBuf, settings: &mut app_io::Settings) {
        let dir = app_io::files::canonicalize_or_clean(&dir);
        self.side.tree.set_root(dir.clone());
        settings.workspace_root = Some(dir);
        settings.show_sidebar = true;
        self.side.mode = SideMode::Files;
        self.primary_override = None;
    }

    /// Draws the in-house dialog (if open) and carries out its answer.
    pub(super) fn show_dialog(&mut self, ctx: &egui::Context, sh: &mut Shared) {
        #[cfg(target_os = "android")]
        self.poll_android_document(sh);
        let Some(active) = &mut self.dialog else { return };
        let purpose = active.purpose.clone();
        match dialog::show(ctx, &mut active.dialog) {
            Outcome::Pending => {}
            #[cfg(target_os = "android")]
            Outcome::BrowseDevice => {
                if self.android_document.is_some() {
                    self.toast(crate::i18n::tr("android.files.busy", "Another device file is still opening."));
                } else {
                    match dialog::android::start(ctx.clone()) {
                        Ok(result) => {
                            self.dialog = None;
                            self.android_document = Some((purpose, result));
                        }
                        Err(error) => self.android_document_error(&error),
                    }
                }
            }
            Outcome::Cancelled => {
                self.dialog = None;
                self.cancel_dialog(purpose);
            }
            Outcome::Chosen(paths) => {
                let expected = active.dialog.overwrite.as_ref().and_then(|(_, stamp)| *stamp);
                self.dialog = None;
                self.finish_dialog(purpose, paths, expected, sh);
            }
        }
    }

    fn cancel_dialog(&mut self, purpose: Purpose) {
        match purpose {
            Purpose::ExportHtml => {
                self.pending_export = None;
                self.clear_export_preview();
            }
            Purpose::SaveTab { .. } => self.cancel_save_flow(),
            _ => {}
        }
    }

    #[cfg(target_os = "android")]
    fn poll_android_document(&mut self, sh: &mut Shared) {
        use std::sync::mpsc::TryRecvError;
        let Some((purpose, result)) = &self.android_document else { return };
        let (purpose, result) = match result.try_recv() {
            Ok(result) => (purpose.clone(), result),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => (purpose.clone(), Err("file worker stopped".into())),
        };
        self.android_document = None;
        match result {
            Ok(Some(path)) => self.finish_dialog(purpose, vec![path], None, sh),
            Ok(None) => self.cancel_dialog(purpose),
            Err(error) => {
                self.cancel_dialog(purpose);
                self.android_document_error(&error);
            }
        }
    }

    #[cfg(target_os = "android")]
    fn android_document_error(&mut self, error: &str) {
        eprintln!("drin: device document: {error}");
        self.toast(crate::i18n::tr("android.files.error", "Could not open the device file."));
    }

    fn finish_dialog(
        &mut self,
        purpose: Purpose,
        paths: Vec<PathBuf>,
        expected: Option<app_io::FileStamp>,
        sh: &mut Shared,
    ) {
        match purpose {
            Purpose::Open => paths.iter().for_each(|p| self.open_path(p, sh)),
            Purpose::ReadOnly => {
                if let Some(path) = paths.into_iter().next() {
                    self.open_viewer(path);
                }
            }
            Purpose::Folder => {
                if let Some(dir) = paths.into_iter().next() {
                    self.set_workspace(dir, sh);
                }
            }
            #[cfg(all(any(target_os = "linux", target_os = "windows", target_os = "macos"), feature = "plugins"))]
            Purpose::GitWorktree { root, repository, branch, id } => {
                if let Some(location) = paths.into_iter().next() {
                    self.side.git.create_worktree(root, repository, location, branch, id);
                }
            }
            Purpose::InstallExtension | Purpose::DevExtension => {
                if let Some(path) = paths.into_iter().next() {
                    self.ext_file_chosen(purpose == Purpose::DevExtension, path);
                }
            }
            Purpose::SaveTab { uid, revision } => {
                let Some(path) = paths.into_iter().next() else {
                    self.cancel_save_flow();
                    return;
                };
                let Some(index) = self.tabs.iter().position(|t| t.uid == uid && t.revision == revision) else {
                    self.cancel_save_flow();
                    self.toast(tr("save.source_changed", "Save cancelled because the document changed or closed."));
                    return;
                };
                let continuation = self.save_continuation.take();
                let saved = self.start_save_path(index, Some((path, expected)), sh);
                self.advance_save(index, saved, continuation, sh);
            }
            Purpose::ExportHtml => self.finish_export(paths, expected),
            // Reload keeps the tab UID. Reject a stale picker before any destination
            // checks, image reads, snapshot creation, or worker dispatch.
            Purpose::ExportConverted { uid, revision, .. } | Purpose::InsertDocImage { uid, revision, .. }
                if !paths.is_empty() && !self.tabs.iter().any(|tab| tab.uid == uid && tab.revision == revision) =>
            {
                self.toast("Operation cancelled because the document changed or closed.");
            }
            Purpose::ExportConverted { uid, target_ext, .. } => {
                self.finish_export_converted(uid, target_ext, paths, expected)
            }
            Purpose::InsertDocImage { uid, insert_at, .. } => {
                self.finish_insert_doc_image(uid, insert_at, paths, sh.other_document_bytes)
            }
        }
    }
}

#[cfg(test)]
mod tests;
