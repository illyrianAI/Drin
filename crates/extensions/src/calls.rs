//! Running extension code on behalf of the user: commands (on a worker thread) and the idle housekeeping tick.

use crate::{
    log::{self, LineKind},
    runtime::Runtime,
    services::push,
};
use plugin_host::{
    abi::{self, CommandOutcome, Kind},
    slot::IDLE_UNLOAD,
    PluginError,
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// How often development packages are checked for changes.
const DEV_POLL: Duration = Duration::from_secs(1);
const IDLE_POLL: Duration = Duration::from_secs(60);
/// Codec instances holding more linear memory than this are unloaded right after decode/encode.
const HEAVY_CODEC_UNLOAD_BYTES: usize = 16 * 1024 * 1024;

// A running slot may finish after removal. Its bytes and any guest-provided messages
// must not escape into a document operation after the registration was revoked.
fn finish_codec(slot: &plugin_host::ExtensionSlot) -> Result<(), String> {
    let unloaded_heavy = slot.unload_if_memory_exceeds(HEAVY_CODEC_UNLOAD_BYTES);
    memtrim::after_work(if unloaded_heavy { HEAVY_CODEC_UNLOAD_BYTES } else { 1024 * 1024 });
    if slot.is_revoked() {
        return Err("The document codec was disabled or replaced. Retry the operation.".into());
    }
    Ok(())
}

/// Skip even lazy instantiation if the request was already dropped in the queue.
fn call_guest<T>(
    slot: &plugin_host::ExtensionSlot,
    cancel: Option<&AtomicBool>,
    run: impl FnOnce(&mut plugin_host::Plugin) -> Result<T, PluginError>,
) -> Result<T, PluginError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(PluginError::Cancelled);
    }
    slot.call(run)
}

/// The result of running a command, ready for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandResult {
    Replace(String),
    Message(String),
    Nothing,
    /// The extension reported an error, or it failed (then it is now disabled).
    Failed(String),
}

impl Runtime {
    /// Runs command `handle` on `input`. Call from a worker thread: the extension may run for a while.
    pub fn run_command(&self, handle: u32, input: &str) -> CommandResult {
        self.run_command_chunks(handle, input.len(), [input], None)
    }

    /// Runs command `handle`, streaming `chunks` (totalling `payload_len` UTF-8 bytes) directly into WASM memory.
    pub fn run_command_chunks<'a>(
        &self,
        handle: u32,
        payload_len: usize,
        chunks: impl IntoIterator<Item = &'a str>,
        cancel: Option<&AtomicBool>,
    ) -> CommandResult {
        self.run_command_chunks_with_doc(handle, payload_len, chunks, None, cancel)
    }

    /// Runs command `handle` with optional [`abi::DocumentMeta`], streaming `chunks` into WASM memory.
    pub fn run_command_chunks_with_doc<'a>(
        &self,
        handle: u32,
        payload_len: usize,
        chunks: impl IntoIterator<Item = &'a str>,
        doc: Option<&abi::DocumentMeta>,
        cancel: Option<&AtomicBool>,
    ) -> CommandResult {
        let found = {
            let inner = self.inner();
            inner.commands.iter().find(|c| c.handle == handle).cloned().and_then(|c| {
                inner
                    .entries
                    .iter()
                    .find(|e| e.id == c.extension)
                    .and_then(|e| e.slot.clone().map(|slot| (c, slot, e.log.clone())))
            })
        };
        let Some((cmd, slot, log)) = found else {
            return CommandResult::Failed("this command is no longer available".into());
        };
        let meta = abi::command_meta_with_doc(&cmd.id, doc);
        let result = call_guest(&slot, cancel, |p| {
            let response = p.request_chunks(Kind::Command, &meta, payload_len, chunks, cancel)?;
            let stats = p.stats();
            // Decoding inside the slot: a malformed response disables the extension like a trap.
            let outcome = match abi::reported(response)? {
                Ok(r) => Ok(abi::decode_command(r)?),
                Err(reported) => Err(reported),
            };
            Ok((outcome, stats))
        });
        match result {
            Ok((outcome, stats)) => {
                push(&log, LineKind::Call, log::trace(&format!("command {}", cmd.id), &stats));
                match outcome {
                    Ok(CommandOutcome::Replace(text)) => CommandResult::Replace(text),
                    Ok(CommandOutcome::Message(text)) => {
                        CommandResult::Message(format!("{}: {text}", cmd.extension_name))
                    }
                    Ok(CommandOutcome::Nothing) => CommandResult::Nothing,
                    Err(reported) => CommandResult::Failed(format!("{}: {}", cmd.extension_name, reported.message)),
                }
            }
            Err(PluginError::Cancelled) => {
                push(&log, LineKind::Host, format!("command {} cancelled", cmd.id));
                CommandResult::Message(format!("{}: cancelled", cmd.extension_name))
            }
            Err(e) => {
                push(&log, LineKind::Host, format!("command {} failed: {e}", cmd.id));
                if slot.has_failure() {
                    memtrim::after_work(1024 * 1024);
                }
                self.inner().generation += 1;
                CommandResult::Failed(format!("{}: {e}", cmd.extension_name))
            }
        }
    }

    /// Decodes binary document bytes via codec `handle`. Call from a worker thread.
    pub fn decode_document(
        &self,
        handle: u32,
        filename: Option<&str>,
        bytes: &[u8],
        cancel: Option<&AtomicBool>,
    ) -> Result<abi::CodecDecodeOutcome, String> {
        let found = {
            let inner = self.inner();
            inner.tables.codecs.iter().find(|c| c.handle == handle && c.decode).cloned().and_then(|c| {
                inner
                    .entries
                    .iter()
                    .find(|e| e.id == c.extension)
                    .and_then(|e| e.slot.clone().map(|slot| (c, slot, e.log.clone())))
            })
        };
        let Some((codec, slot, log)) = found else {
            return Err("this document codec is no longer available".into());
        };
        let meta = abi::codec_meta(&codec.id, filename);
        let result = call_guest(&slot, cancel, |p| {
            let response = p.request_decode(&meta, bytes, cancel)?;
            let stats = p.stats();
            let outcome = match abi::reported(response)? {
                Ok(r) => Ok(abi::decode_codec_decode(r)?),
                Err(reported) => Err(reported),
            };
            Ok((outcome, stats))
        });
        finish_codec(&slot)?;
        match result {
            Ok((Ok(decoded), stats)) => {
                push(&log, LineKind::Call, log::trace(&format!("decode {}", codec.id), &stats));
                Ok(decoded)
            }
            Ok((Err(reported), stats)) => {
                push(&log, LineKind::Call, log::trace(&format!("decode {} error", codec.id), &stats));
                Err(format!("{}: {}", codec.extension_name, reported.message))
            }
            Err(PluginError::Cancelled) => {
                push(&log, LineKind::Host, format!("decode {} cancelled", codec.id));
                Err(format!("{}: cancelled", codec.extension_name))
            }
            Err(e) => {
                push(&log, LineKind::Host, format!("decode {} failed: {e}", codec.id));
                self.inner().generation += 1;
                Err(format!("{}: {e}", codec.extension_name))
            }
        }
    }

    /// Encodes UTF-8 document text into binary bytes via codec `handle`. Call from a worker thread.
    pub fn encode_document(
        &self,
        handle: u32,
        filename: Option<&str>,
        text: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<u8>, String> {
        let found = {
            let inner = self.inner();
            inner.tables.codecs.iter().find(|c| c.handle == handle && c.encode).cloned().and_then(|c| {
                inner
                    .entries
                    .iter()
                    .find(|e| e.id == c.extension)
                    .and_then(|e| e.slot.clone().map(|slot| (c, slot, e.log.clone())))
            })
        };
        let Some((codec, slot, log)) = found else {
            return Err("this document codec is no longer available".into());
        };
        let meta = abi::codec_meta(&codec.id, filename);
        let result = call_guest(&slot, cancel, |p| {
            let response = p.request_encode(&meta, text, cancel)?;
            let stats = p.stats();
            let outcome = match abi::reported_binary(response)? {
                Ok(r) => Ok(r.payload),
                Err(reported) => Err(reported),
            };
            Ok((outcome, stats))
        });
        finish_codec(&slot)?;
        match result {
            Ok((Ok(encoded), stats)) => {
                push(&log, LineKind::Call, log::trace(&format!("encode {}", codec.id), &stats));
                Ok(encoded)
            }
            Ok((Err(reported), stats)) => {
                push(&log, LineKind::Call, log::trace(&format!("encode {} error", codec.id), &stats));
                Err(format!("{}: {}", codec.extension_name, reported.message))
            }
            Err(PluginError::Cancelled) => {
                push(&log, LineKind::Host, format!("encode {} cancelled", codec.id));
                Err(format!("{}: cancelled", codec.extension_name))
            }
            Err(e) => {
                push(&log, LineKind::Host, format!("encode {} failed: {e}", codec.id));
                self.inner().generation += 1;
                Err(format!("{}: {e}", codec.extension_name))
            }
        }
    }

    /// Renders a contributed extension view (`handle`) into a bounded [`abi::ViewModel`]. Call from a worker thread.
    pub fn render_view(
        &self,
        handle: u32,
        input: &str,
        doc: Option<&abi::DocumentMeta>,
        cancel: Option<&AtomicBool>,
    ) -> Result<abi::ViewModel, String> {
        let found = {
            let inner = self.inner();
            inner.tables.views.iter().find(|v| v.handle == handle).cloned().and_then(|v| {
                inner
                    .entries
                    .iter()
                    .find(|e| e.id == v.ext_id)
                    .and_then(|e| e.slot.clone().map(|slot| (v, slot, e.log.clone())))
            })
        };
        let Some((view, slot, log)) = found else {
            return Err("this extension view is no longer available".into());
        };
        let meta = abi::view_render_meta(&view.view_id, doc);
        let result = call_guest(&slot, cancel, |p| {
            let response = p.request_view_render(&meta, input, cancel)?;
            let stats = p.stats();
            let outcome = match abi::reported(response)? {
                Ok(r) => Ok(abi::decode_view_model(r)?),
                Err(reported) => Err(reported),
            };
            Ok((outcome, stats))
        });
        match result {
            Ok((Ok(model), stats)) => {
                push(&log, LineKind::Call, log::trace(&format!("view_render {}", view.view_id), &stats));
                Ok(model)
            }
            Ok((Err(reported), stats)) => {
                push(&log, LineKind::Call, log::trace(&format!("view_render {} error", view.view_id), &stats));
                Err(format!("{}: {}", view.ext_name, reported.message))
            }
            Err(PluginError::Cancelled) => {
                push(&log, LineKind::Host, format!("view_render {} cancelled", view.view_id));
                Err(format!("{}: cancelled", view.ext_name))
            }
            Err(e) => {
                push(&log, LineKind::Host, format!("view_render {} failed: {e}", view.view_id));
                if slot.has_failure() {
                    memtrim::after_work(1024 * 1024);
                }
                self.inner().generation += 1;
                Err(format!("{}: {e}", view.ext_name))
            }
        }
    }

    /// Invokes a user action triggered inside a contributed extension view (`handle`). Call from a worker thread.
    pub fn invoke_view_action(
        &self,
        handle: u32,
        action_id: &str,
        item_id: Option<&str>,
        input: &str,
        doc: Option<&abi::DocumentMeta>,
        cancel: Option<&AtomicBool>,
    ) -> CommandResult {
        let found = {
            let inner = self.inner();
            inner.tables.views.iter().find(|v| v.handle == handle).cloned().and_then(|v| {
                inner
                    .entries
                    .iter()
                    .find(|e| e.id == v.ext_id)
                    .and_then(|e| e.slot.clone().map(|slot| (v, slot, e.log.clone())))
            })
        };
        let Some((view, slot, log)) = found else {
            return CommandResult::Failed("this extension view is no longer available".into());
        };
        let meta = abi::view_action_meta(&view.view_id, action_id, item_id, doc);
        let result = call_guest(&slot, cancel, |p| {
            let response = p.request_view_action(&meta, input, cancel)?;
            let stats = p.stats();
            let outcome = match abi::reported(response)? {
                Ok(r) => Ok(abi::decode_command(r)?),
                Err(reported) => Err(reported),
            };
            Ok((outcome, stats))
        });
        match result {
            Ok((outcome, stats)) => {
                push(&log, LineKind::Call, log::trace(&format!("view_action {}:{}", view.view_id, action_id), &stats));
                match outcome {
                    Ok(CommandOutcome::Replace(text)) => CommandResult::Replace(text),
                    Ok(CommandOutcome::Message(text)) => CommandResult::Message(format!("{}: {text}", view.ext_name)),
                    Ok(CommandOutcome::Nothing) => CommandResult::Nothing,
                    Err(reported) => CommandResult::Failed(format!("{}: {}", view.ext_name, reported.message)),
                }
            }
            Err(PluginError::Cancelled) => {
                push(&log, LineKind::Host, format!("view_action {}:{} cancelled", view.view_id, action_id));
                CommandResult::Message(format!("{}: cancelled", view.ext_name))
            }
            Err(e) => {
                push(&log, LineKind::Host, format!("view_action {}:{} failed: {e}", view.view_id, action_id));
                if slot.has_failure() {
                    memtrim::after_work(1024 * 1024);
                }
                self.inner().generation += 1;
                CommandResult::Failed(format!("{}: {e}", view.ext_name))
            }
        }
    }

    /// Unloads every instance idle for at least `idle` (the tick uses five minutes); returns how many.
    pub fn unload_idle(&self, idle: Duration) -> usize {
        let slots: Vec<_> =
            self.inner().entries.iter().filter_map(|e| e.slot.as_ref().filter(|s| s.is_loaded()).cloned()).collect();
        if slots.is_empty() {
            return 0;
        }
        let unloaded = slots.iter().filter(|s| s.unload_if_idle(idle)).count();
        if unloaded > 0 {
            memtrim::after_work(1024 * 1024);
            let mut inner = self.inner();
            inner.generation = inner.generation.wrapping_add(1);
            inner.idle_generation = inner.idle_generation.wrapping_add(1);
        }
        unloaded
    }

    /// Immediately unloads every idle guest instance (used on mobile suspend and memory warnings).
    pub fn unload_all_idle(&self) -> usize {
        self.unload_idle(Duration::ZERO)
    }

    /// Housekeeping, cheap enough for every frame: unloads idle instances and reloads changed development
    /// packages. Returns when it next has something to do.
    pub fn tick(&self) -> Option<Duration> {
        let now = Instant::now();
        let (check_idle, mut wait, dev_wait) = {
            let mut inner = self.inner();
            // The count is a scheduling hint only. Slot ownership and all unload decisions
            // remain under the existing nonblocking, per-slot checks.
            let active = std::sync::Arc::strong_count(&inner.live_guests) > 1;
            let due = active && inner.next_idle_check.is_none_or(|t| t <= now);
            if !active {
                inner.next_idle_check = None;
            } else if due {
                inner.next_idle_check = Some(now + IDLE_POLL);
            }
            let idle = inner.next_idle_check.map(|t| t.saturating_duration_since(now));
            let dev = (inner.has_dev && inner.developer_mode)
                .then(|| inner.last_dev_poll.map_or(Duration::ZERO, |t| (t + DEV_POLL).saturating_duration_since(now)));
            (due && idle.is_some(), idle, dev)
        };
        if check_idle {
            self.unload_idle(IDLE_UNLOAD);
            if std::sync::Arc::strong_count(&self.inner().live_guests) == 1 {
                wait = None;
            }
        }
        let dev_wait = dev_wait.map(|delay| {
            if delay.is_zero() {
                self.poll_dev();
                DEV_POLL
            } else {
                delay
            }
        });
        wait.into_iter().chain(dev_wait).min()
    }
}
