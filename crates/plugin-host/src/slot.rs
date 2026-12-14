//! One extension's lifetime: loaded on first use, unloaded when idle, revocable at once, never run on the UI thread.
//!
//! Two locks: `state` is held for the length of a call (calls to one extension are serialized); `status` is a small
//! summary the UI reads without ever waiting for a running call.

use crate::{CallStats, Plugin, PluginError};
use std::{
    cell::Cell,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};

/// Extensions unused for this long are unloaded (their engine and memory freed) until next needed.
pub const IDLE_UNLOAD: Duration = Duration::from_secs(5 * 60);

thread_local! {
    static CALLS_FORBIDDEN: Cell<bool> = const { Cell::new(false) };
}

/// Marks the current thread (the UI thread) as one that must never run extension code.
pub fn forbid_calls_on_this_thread() {
    CALLS_FORBIDDEN.with(|f| f.set(true));
}

pub fn calls_forbidden_here() -> bool {
    CALLS_FORBIDDEN.with(Cell::get)
}

/// Produces a fresh, activated instance (re-reading and re-verifying the package as needed).
pub trait Loader: Send + Sync {
    fn load(&self) -> Result<Plugin, PluginError>;
}

enum State {
    Unloaded,
    Loaded { plugin: Box<Plugin>, last_used: Instant },
    Failed,
}

/// What the UI shows about a slot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlotStatus {
    pub loaded: bool,
    pub revoked: bool,
    /// Why the extension was disabled for this session.
    pub failure: Option<String>,
    pub loads: u64,
    pub calls: u64,
    pub last: Option<CallStats>,
    pub peak_memory: usize,
}

/// Told when untrusted code starts and stops running in a slot (activation included), so a crash of the whole process
/// in the middle can be attributed to the extension. `end` always follows `begin`, also after a panic or a failure.
pub trait CallObserver: Send + Sync {
    fn begin(&self);
    fn end(&self);
}

struct Tracked<'a>(Option<&'a dyn CallObserver>);

impl<'a> Tracked<'a> {
    fn start(observer: Option<&'a dyn CallObserver>) -> Self {
        if let Some(o) = observer {
            o.begin();
        }
        Self(observer)
    }
}

impl Drop for Tracked<'_> {
    fn drop(&mut self) {
        if let Some(o) = self.0 {
            o.end();
        }
    }
}

pub struct ExtensionSlot {
    id: String,
    loader: Box<dyn Loader>,
    observer: Option<Arc<dyn CallObserver>>,
    state: Mutex<State>,
    status: Mutex<SlotStatus>,
    revoked: AtomicBool,
    loaded: AtomicBool,
    failed: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    let text =
        payload.downcast_ref::<&str>().map(|s| (*s).to_owned()).or_else(|| payload.downcast_ref::<String>().cloned());
    format!("host panic: {}", text.unwrap_or_else(|| "unknown".into()))
}

/// Errors that leave the extension usable: refused before it ever ran.
fn keeps_enabled(e: &PluginError) -> bool {
    matches!(e, PluginError::InputTooLarge(_) | PluginError::RefusedOnUiThread)
}

impl ExtensionSlot {
    pub fn new(id: impl Into<String>, loader: Box<dyn Loader>) -> Arc<Self> {
        Arc::new(Self::build(id.into(), loader, State::Unloaded))
    }

    /// Like [`ExtensionSlot::new`], with an observer told around every tracked call.
    pub fn observed(id: impl Into<String>, loader: Box<dyn Loader>, observer: Arc<dyn CallObserver>) -> Arc<Self> {
        let mut slot = Self::build(id.into(), loader, State::Unloaded);
        slot.observer = Some(observer);
        Arc::new(slot)
    }

    fn build(id: String, loader: Box<dyn Loader>, state: State) -> Self {
        Self {
            id,
            loader,
            observer: None,
            state: Mutex::new(state),
            status: Mutex::new(SlotStatus::default()),
            revoked: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Runs `f` with a loaded instance, loading it first if needed. The observer (if any) is told, so a crash in the
    /// middle is attributed to this extension.
    pub fn call<T>(&self, f: impl FnOnce(&mut Plugin) -> Result<T, PluginError>) -> Result<T, PluginError> {
        self.call_inner(true, f)
    }

    /// Like [`ExtensionSlot::call`] without telling the observer: for frequent, small, budgeted calls (providers),
    /// where recording each one would cost more than the attribution is worth.
    pub fn call_untracked<T>(&self, f: impl FnOnce(&mut Plugin) -> Result<T, PluginError>) -> Result<T, PluginError> {
        self.call_inner(false, f)
    }

    fn call_inner<T>(
        &self,
        tracked: bool,
        f: impl FnOnce(&mut Plugin) -> Result<T, PluginError>,
    ) -> Result<T, PluginError> {
        if calls_forbidden_here() {
            return Err(PluginError::RefusedOnUiThread);
        }
        if self.revoked.load(Ordering::Acquire) {
            return Err(PluginError::Disabled);
        }
        let mut state = lock(&self.state);
        // A queued call may have waited behind a running guest while revoke() ran.
        if self.is_revoked() || matches!(*state, State::Failed) {
            return Err(PluginError::Disabled);
        }
        let _tracked = Tracked::start(self.observer.as_deref().filter(|_| tracked));
        if matches!(*state, State::Unloaded) {
            let loaded = catch_unwind(AssertUnwindSafe(|| self.loader.load()))
                .unwrap_or_else(|p| Err(PluginError::Load(panic_message(&*p))));
            lock(&self.status).loads += 1;
            match loaded {
                Ok(_) if self.is_revoked() => return Err(PluginError::Disabled),
                Ok(plugin) => {
                    *state = State::Loaded { plugin: Box::new(plugin), last_used: Instant::now() };
                    self.loaded.store(true, Ordering::Release);
                }
                Err(e) => return Err(self.fail(&mut state, e)),
            }
        }
        let State::Loaded { plugin, last_used } = &mut *state else { return Err(PluginError::Disabled) };
        let result =
            catch_unwind(AssertUnwindSafe(|| f(plugin))).unwrap_or_else(|p| Err(PluginError::Load(panic_message(&*p))));
        *last_used = Instant::now();
        let stats = plugin.stats();
        let revoked = self.is_revoked();
        {
            let mut status = lock(&self.status);
            status.loaded = !revoked;
            status.calls += 1;
            status.last = Some(stats);
            status.peak_memory = status.peak_memory.max(stats.memory_bytes);
        }
        if revoked {
            *state = State::Unloaded;
            self.loaded.store(false, Ordering::Release);
        }
        match result {
            Err(e @ (PluginError::Cancelled | PluginError::TimedOut)) => {
                *state = State::Unloaded;
                self.loaded.store(false, Ordering::Release);
                lock(&self.status).loaded = false;
                Err(e)
            }
            Err(e) if !keeps_enabled(&e) => Err(self.fail(&mut state, e)),
            other => other,
        }
    }

    fn fail(&self, state: &mut State, error: PluginError) -> PluginError {
        *state = State::Failed;
        self.loaded.store(false, Ordering::Release);
        self.failed.store(true, Ordering::Release);
        let mut status = lock(&self.status);
        status.loaded = false;
        status.failure = Some(error.to_string());
        error
    }

    /// Stops the extension at once: running calls finish, every later call fails, and the instance is dropped.
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        lock(&self.status).revoked = true;
        if let Ok(mut state) = self.state.try_lock() {
            *state = State::Unloaded;
            self.loaded.store(false, Ordering::Release);
            lock(&self.status).loaded = false;
        }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }

    /// Lock-free check whether an instance is currently loaded.
    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::Acquire)
    }

    /// Lock-free check whether this slot failed and disabled itself for the session.
    pub fn has_failure(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    /// Clears a failure so the next call loads a fresh instance (the user pressed Re-enable). Never waits: a slot
    /// that is busy running a call has no failure to clear.
    pub fn reset(&self) {
        if let Ok(mut state) = self.state.try_lock() {
            if matches!(*state, State::Failed) {
                *state = State::Unloaded;
                self.loaded.store(false, Ordering::Release);
                self.failed.store(false, Ordering::Release);
                let mut status = lock(&self.status);
                status.failure = None;
                status.loaded = false;
            }
        }
    }

    /// Drops the instance if it has been idle for `idle`; never waits for a running call. True if unloaded.
    pub fn unload_if_idle(&self, idle: Duration) -> bool {
        let Ok(mut state) = self.state.try_lock() else { return false };
        let idle_enough = matches!(&*state, State::Loaded { last_used, .. } if last_used.elapsed() >= idle);
        if idle_enough {
            *state = State::Unloaded;
            self.loaded.store(false, Ordering::Release);
            lock(&self.status).loaded = false;
        }
        idle_enough
    }

    /// Drops the instance if its last recorded linear memory exceeds `max_bytes`; never waits for a running call.
    pub fn unload_if_memory_exceeds(&self, max_bytes: usize) -> bool {
        let Ok(mut state) = self.state.try_lock() else { return false };
        let heavy = matches!(&*state, State::Loaded { plugin, .. } if plugin.stats().memory_bytes > max_bytes);
        if heavy {
            *state = State::Unloaded;
            self.loaded.store(false, Ordering::Release);
            lock(&self.status).loaded = false;
        }
        heavy
    }

    pub fn status(&self) -> SlotStatus {
        let mut status = lock(&self.status).clone();
        status.revoked = self.is_revoked();
        status
    }
}

#[cfg(test)]
#[path = "slot_tests.rs"]
mod tests;
