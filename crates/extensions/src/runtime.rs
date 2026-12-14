//! The extension runtime the app talks to: what is registered, the command table, running commands, and the idle
//! tick (unloading idle instances, reloading development packages). One per process; cheap to clone.
//!
//! The inner lock is only ever held briefly: extension code runs with no runtime lock held, so the UI can always
//! read views and the command table without waiting for a running call.

use crate::{
    loader::PackageLoader,
    log::{LineKind, LogLine, LogRing},
    manifest::{InputKind, Manifest, MenuKind},
    policy::PolicyState,
    services::push,
    shortcut::Shortcut,
    state::{self, State},
};
use plugin_host::{ExtensionSlot, FormatSpec, PluginFormat};
use serde_json::{Map, Value};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Instant,
};

#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    /// `<config>/extensions`; `None` when there is no config directory (nothing installed can load).
    pub root: Option<PathBuf>,
    pub policy: Option<PolicyState>,
    pub safe_mode: bool,
    /// Ship the native Git provider in the application executable.
    pub builtin_git: bool,
    /// The user's Developer mode setting.
    pub developer_mode: bool,
    /// `--extension-dev` packages.
    pub dev_paths: Vec<PathBuf>,
    /// The administrator's read-only extensions folder.
    pub system_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Builtin,
    Installed,
    /// Provisioned read-only by an administrator: always on, cannot be removed or disabled by the user.
    System,
    Development,
}

/// One command contributed by an extension; `handle` is stable for the life of the registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEntry {
    pub handle: u32,
    pub extension: String,
    pub extension_name: String,
    pub id: String,
    pub title: String,
    pub menu: MenuKind,
    pub shortcut: Option<Shortcut>,
    pub input: InputKind,
    pub toolbar: Option<crate::manifest::ToolbarSpec>,
}

pub(crate) struct Entry {
    pub id: String,
    pub origin: Origin,
    pub manifest: Option<Arc<Manifest>>,
    pub signer: Option<String>,
    /// `None` for declarative data-only packs (themes, locales, languages, snippets, keybindings).
    pub slot: Option<Arc<ExtensionSlot>>,
    pub formats: Vec<String>,
    pub package_path: Option<PathBuf>,
    pub log: Arc<Mutex<LogRing>>,
    pub progress: Arc<Mutex<Option<plugin_host::Progress>>>,
    pub settings: Arc<Mutex<Map<String, Value>>>,
    pub notes: Vec<String>,
    /// Rolling CPU budget shared by this extension's provider calls.
    pub budget: Option<Arc<Mutex<crate::providers::Budget>>>,
    /// Development package path and last checked stamp, including failed automatic reloads.
    pub dev: Option<(PathBuf, Option<app_io::FileStamp>)>,
}

pub(crate) struct Inner {
    pub root: Option<PathBuf>,
    pub policy: PolicyState,
    pub safe_mode: bool,
    pub builtin_git: bool,
    pub developer_mode: bool,
    pub state: State,
    pub entries: Vec<Entry>,
    pub commands: Arc<Vec<CommandEntry>>,
    pub tables: crate::tables::Tables,
    pub providers: Arc<Vec<crate::providers::ProviderEntry>>,
    /// Records which extensions' code is running, for crash attribution (needs a config directory).
    pub inflight: Option<Arc<crate::inflight::Inflight>>,
    pub next_handle: u32,
    pub messages: Vec<String>,
    pub generation: u64,
    /// View-only changes caused by unloading unchanged guest instances.
    pub idle_generation: u64,
    pub catalog: Option<(u64, Arc<Vec<crate::ExtensionView>>)>,
    /// One strong reference here and one per live guest's Services. Loaders keep only
    /// weak references. This covers format adapters that activate outside Runtime calls.
    pub live_guests: Arc<()>,
    pub next_idle_check: Option<Instant>,
    pub has_dev: bool,
    pub last_dev_poll: Option<Instant>,
    /// A development reload is running on a worker.
    pub dev_reloading: bool,
    /// Logs of disabled extensions and a bounded history of recent removals.
    pub parked_logs: Vec<(String, Arc<Mutex<LogRing>>)>,
    pub log_version: Arc<AtomicU64>,
}

#[derive(Clone)]
pub struct Runtime {
    pub(crate) inner: Arc<Mutex<Inner>>,
    /// Serializes installs, whose package writes happen without holding `inner` (so the UI never waits for them).
    pub(crate) installs: Arc<Mutex<()>>,
    pub(crate) log_version: Arc<AtomicU64>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Inner {
    pub(crate) fn extensions_enabled(&self) -> bool {
        self.policy.extensions_allowed() && !self.safe_mode
    }

    pub(crate) fn changed(&mut self) {
        self.generation += 1;
        self.catalog = None;
        self.has_dev = self.entries.iter().any(|e| e.origin == Origin::Development);
        self.rebuild_commands();
        self.tables = crate::tables::build(&self.entries, &self.tables, &mut self.next_handle);
        self.providers = Arc::new(crate::providers::build(&self.entries, &self.providers, &mut self.next_handle));
    }

    fn rebuild_commands(&mut self) {
        let mut commands = Vec::new();
        for e in &self.entries {
            let Some(m) = &e.manifest else { continue };
            for c in &m.contributes.commands {
                let handle = self.commands.iter().find(|x| x.extension == e.id && x.id == c.id).map_or_else(
                    || {
                        self.next_handle += 1;
                        self.next_handle
                    },
                    |x| x.handle,
                );
                commands.push(CommandEntry {
                    handle,
                    extension: e.id.clone(),
                    extension_name: m.name.clone(),
                    id: c.id.clone(),
                    title: c.title.clone(),
                    menu: c.menu,
                    shortcut: c.key.as_deref().and_then(|k| Shortcut::parse(k).ok()),
                    input: c.input,
                    toolbar: c.toolbar.clone(),
                });
            }
        }
        self.commands = Arc::new(commands);
    }

    /// Creates the slot for `manifest` and registers its formats. Replaces an entry with the same id.
    pub(crate) fn register(
        &mut self,
        manifest: Arc<Manifest>,
        path: PathBuf,
        sha256: String,
        signer: Option<String>,
        origin: Origin,
        settings: Map<String, Value>,
    ) {
        self.register_without_rebuild(manifest, path, sha256, signer, origin, settings);
        self.changed();
    }

    /// Registers an entry without rebuilding derived tables (call [`Self::changed`] once after batching).
    pub(crate) fn register_without_rebuild(
        &mut self,
        manifest: Arc<Manifest>,
        path: PathBuf,
        sha256: String,
        signer: Option<String>,
        origin: Origin,
        settings: Map<String, Value>,
    ) {
        // The old registration goes first so the new version can take over its format ids (and its log).
        self.remove_entry(&manifest.id);
        let log = self.take_log(&manifest.id);
        let progress: Arc<Mutex<Option<plugin_host::Progress>>> = Arc::default();
        let settings = Arc::new(Mutex::new(settings));
        let is_declarative = manifest.contributes.is_declarative();
        let slot = if is_declarative {
            None
        } else {
            let storage_path = match (origin, &self.root) {
                (Origin::Installed, Some(root)) => Some(state::storage_path(root, &manifest.id)),
                _ => None,
            };
            let loader = PackageLoader {
                path: path.clone(),
                sha256,
                manifest: manifest.clone(),
                settings: settings.clone(),
                log: log.clone(),
                live_guests: Arc::downgrade(&self.live_guests),
                storage_path,
                progress: progress.clone(),
            };
            Some(match &self.inflight {
                Some(inflight) => {
                    ExtensionSlot::observed(manifest.id.clone(), Box::new(loader), inflight.observer(&manifest.id))
                }
                None => ExtensionSlot::new(manifest.id.clone(), Box::new(loader)),
            })
        };
        let mut entry = Entry {
            id: manifest.id.clone(),
            origin,
            manifest: None,
            signer,
            slot: slot.clone(),
            formats: Vec::new(),
            package_path: Some(path.clone()),
            log,
            progress,
            settings,
            notes: Vec::new(),
            budget: (!manifest.contributes.providers.is_empty()).then(Arc::default),
            dev: None, // load_dev attaches the stamp of the verified read before releasing this lock.
        };
        if let Some(slot) = slot {
            for f in &manifest.contributes.formats {
                let spec = FormatSpec {
                    id: f.id.clone(),
                    name: f.name.clone(),
                    extensions: f.extensions.clone(),
                    format: f.format,
                    minify: f.minify,
                    validate: f.validate,
                    preview: f.preview != crate::manifest::PreviewKind::None,
                };
                match formats_core::registry::register(Arc::new(PluginFormat::new(slot.clone(), spec))) {
                    Ok(()) => entry.formats.push(f.id.clone()),
                    Err(e) => entry.notes.push(format!("format `{}` not registered: {e}", f.id)),
                }
            }
        }
        entry.notes.extend(crate::tables::register_languages(&entry.id, &manifest));
        entry.manifest = Some(manifest);
        self.entries.push(entry);
    }

    /// Revokes the slot and removes formats and commands of `id`; its log is kept for the panel.
    pub(crate) fn unregister(&mut self, id: &str) {
        if self.remove_entry(id) {
            self.changed();
        } else {
            self.generation += 1; // Inactive packages are still present in the catalog.
        }
    }

    /// Like `unregister` without rebuilding the command table, so a re-registration keeps command handles.
    pub(crate) fn remove_entry(&mut self, id: &str) -> bool {
        let Some(index) = self.entries.iter().position(|e| e.id == id) else { return false };
        let entry = self.entries.remove(index);
        if let Some(slot) = &entry.slot {
            slot.revoke();
        }
        // A replacement package can reuse its extension and codec IDs. Retire its codec handles
        // before rebuilding the tables so a queued open/save cannot cross registrations.
        if self.tables.codecs.iter().any(|c| c.extension == id) {
            Arc::make_mut(&mut self.tables.codecs).retain(|c| c.extension != id);
        }
        for f in &entry.formats {
            formats_core::registry::unregister(f);
        }
        crate::tables::unregister_languages(&entry.id);
        push(&entry.log, LineKind::Host, "stopped");
        self.parked_logs.retain(|(i, _)| i != id);
        self.parked_logs.push((entry.id, entry.log));
        memtrim::after_work(1024 * 1024);
        true
    }

    /// Keep the final "stopped" diagnostic available after uninstall without
    /// retaining a log ring for every package ever installed in this session.
    pub(crate) fn trim_uninstalled_logs(&mut self) {
        const KEEP: usize = 16;
        if self.parked_logs.len() <= KEEP {
            return;
        }
        let mut remaining = self.parked_logs.iter().filter(|(id, _)| self.state.get(id).is_none()).count();
        self.parked_logs.retain(|(id, _)| {
            if remaining > KEEP && self.state.get(id).is_none() {
                remaining -= 1;
                return false;
            }
            true
        });
    }

    pub(crate) fn take_log(&mut self, id: &str) -> Arc<Mutex<LogRing>> {
        if let Some(e) = self.entries.iter().find(|e| e.id == id) {
            return e.log.clone();
        }
        match self.parked_logs.iter().position(|(i, _)| i == id) {
            Some(i) => self.parked_logs.remove(i).1,
            None => Arc::new(Mutex::new(LogRing::with_version(self.log_version.clone()))),
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        for e in &self.entries {
            if let Some(slot) = &e.slot {
                slot.revoke();
            }
            for f in &e.formats {
                formats_core::registry::unregister(f);
            }
            crate::tables::unregister_languages(&e.id);
        }
    }
}

impl Runtime {
    pub(crate) fn inner(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    /// Changes whenever the set of extensions, their commands or their states change (for UI caches).
    pub fn generation(&self) -> u64 {
        self.inner().generation
    }

    /// Changes when pending results can become stale. Idle unloading leaves the
    /// registration and settings intact, so it must not invalidate cached results.
    pub fn result_generation(&self) -> u64 {
        let inner = self.inner();
        inner.generation.wrapping_sub(inner.idle_generation)
    }

    pub fn commands(&self) -> Arc<Vec<CommandEntry>> {
        self.inner().commands.clone()
    }

    /// Context-menu commands for `slot`, joined with their live command handle: `(handle, title, ext_name)`.
    pub fn context_menu_entries(&self, slot: crate::manifest::ContextMenuSlot) -> Vec<(u32, String, String)> {
        let inner = self.inner();
        inner
            .tables
            .context_menu_commands
            .iter()
            .filter(|c| c.slot == slot)
            .filter_map(|c| {
                let cmd = inner.commands.iter().find(|cmd| cmd.extension == c.ext_id && cmd.id == c.command_id)?;
                Some((cmd.handle, c.title.clone(), c.ext_name.clone()))
            })
            .collect()
    }

    /// Latest live progress reported by the extension owning command `handle`, if any.
    pub fn command_progress(&self, handle: u32) -> Option<plugin_host::Progress> {
        let progress = {
            let inner = self.inner();
            let cmd = inner.commands.iter().find(|c| c.handle == handle)?;
            inner.entries.iter().find(|e| e.id == cmd.extension)?.progress.clone()
        };
        let guard = lock(&progress);
        guard.clone()
    }

    /// Notices collected since the last call (startup problems, reloads); for a toast.
    pub fn take_messages(&self) -> Vec<String> {
        std::mem::take(&mut self.inner().messages)
    }

    /// Why extensions are off, if they are.
    pub fn disabled_reason(&self) -> Option<String> {
        let inner = self.inner();
        if inner.safe_mode {
            return Some("Safe mode: extensions are not loaded in this session.".into());
        }
        (!inner.policy.extensions_allowed()).then(|| inner.policy.summary().unwrap_or_default())
    }

    pub fn policy_summary(&self) -> Option<String> {
        self.inner().policy.summary()
    }

    fn find_log(&self, id: &str) -> Option<Arc<Mutex<LogRing>>> {
        let inner = self.inner();
        inner
            .entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.log.clone())
            .or_else(|| inner.parked_logs.iter().find(|(i, _)| i == id).map(|(_, l)| l.clone()))
    }

    /// Monotonically increases on every log append to any extension ring and on `clear_log`.
    pub fn log_version(&self) -> u64 {
        self.log_version.load(Ordering::Acquire)
    }

    pub fn log(&self, id: &str) -> Vec<LogLine> {
        self.find_log(id).map(|r| lock(&r).lines().cloned().collect()).unwrap_or_default()
    }

    /// Visit without cloning every line. The callback runs under one ring lock and must not
    /// re-enter the runtime, perform I/O, or invoke extension code.
    pub fn visit_log(&self, id: &str, mut visit: impl FnMut(&LogLine)) {
        if let Some(ring) = self.find_log(id) {
            for line in lock(&ring).lines() {
                visit(line);
            }
        }
    }

    /// Returns at most the newest `max` log lines for `id` in chronological order.
    pub fn log_tail(&self, id: &str, max: usize) -> Vec<LogLine> {
        self.find_log(id).map(|r| lock(&r).tail(max)).unwrap_or_default()
    }

    /// Clears the log ring for one extension, or for every extension when `id` is `None`.
    pub fn clear_log(&self, id: Option<&str>) {
        let inner = self.inner();
        let rings: Vec<_> = match id {
            Some(target) => inner
                .entries
                .iter()
                .filter(|e| e.id == target)
                .map(|e| e.log.clone())
                .chain(inner.parked_logs.iter().filter(|(i, _)| i == target).map(|(_, l)| l.clone()))
                .collect(),
            None => inner
                .entries
                .iter()
                .map(|e| e.log.clone())
                .chain(inner.parked_logs.iter().map(|(_, l)| l.clone()))
                .collect(),
        };
        drop(inner);
        if rings.is_empty() {
            self.log_version.fetch_add(1, Ordering::AcqRel);
            return;
        }
        for ring in rings {
            lock(&ring).clear();
        }
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
pub(crate) mod tests;
