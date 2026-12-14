//! Provider calls (completion, spelling, status text, outline): small, frequent and user-facing, so on top of the
//! per-call limits every extension shares a rolling CPU budget for them. Over budget, calls are refused (not run)
//! until the window moves on; the extension stays enabled.

use crate::{
    log::{self, LineKind},
    manifest::ProviderKind,
    runtime::{lock, Runtime},
    services::push,
};
use plugin_host::{
    abi::{self, Completion, Kind, Misspelling, OutlineItem, StatusResponse},
    PluginError,
};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

/// Fuel all provider calls of one extension may use per window (roughly instructions).
pub const BUDGET_FUEL: u64 = 300_000_000;
pub const BUDGET_WINDOW: Duration = Duration::from_secs(10);
/// Most words sent in one spelling call.
pub const SPELL_BATCH: usize = 256;

#[derive(Debug)]
pub(crate) struct Budget {
    start: Instant,
    used: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self { start: Instant::now(), used: 0 }
    }
}

impl Budget {
    fn allows(&mut self, now: Instant) -> bool {
        if now.duration_since(self.start) >= BUDGET_WINDOW {
            *self = Self { start: now, used: 0 };
        }
        self.used < BUDGET_FUEL
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEntry {
    pub handle: u32,
    pub extension: String,
    pub extension_name: String,
    pub id: String,
    pub kind: ProviderKind,
    pub title: String,
    pub extensions: Vec<String>,
}

impl ProviderEntry {
    pub fn applies_to(&self, ext: Option<&str>) -> bool {
        self.extensions.is_empty() || ext.is_some_and(|e| self.extensions.iter().any(|x| x.eq_ignore_ascii_case(e)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderAnswer {
    Completions(Vec<Completion>),
    Spelling(Vec<Misspelling>),
    Status(Option<StatusResponse>),
    Outline(Vec<OutlineItem>),
}

impl Runtime {
    /// Zero-allocation check whether any enabled extension contributes a provider of `kind`.
    pub fn has_provider(&self, kind: ProviderKind) -> bool {
        self.inner().providers.iter().any(|p| p.kind == kind)
    }

    /// Every provider of every registered extension.
    pub fn providers(&self) -> std::sync::Arc<Vec<ProviderEntry>> {
        self.inner().providers.clone()
    }

    /// Runs provider `handle`. `input` is the line up to the caret (completion), words one per line (spelling, at
    /// most `SPELL_BATCH`) or the document (status, outline); `prefix` is the word being completed. Call from a
    /// worker thread.
    pub fn call_provider(&self, handle: u32, prefix: &str, input: &str) -> Result<ProviderAnswer, String> {
        self.call_provider_chunks(handle, prefix, input.len(), [input], None)
    }

    /// Runs provider `handle`, streaming `chunks` (totalling `payload_len` UTF-8 bytes) directly into WASM memory.
    pub fn call_provider_chunks<'a>(
        &self,
        handle: u32,
        prefix: &str,
        payload_len: usize,
        chunks: impl IntoIterator<Item = &'a str>,
        cancel: Option<&AtomicBool>,
    ) -> Result<ProviderAnswer, String> {
        self.call_provider_chunks_with_doc(handle, prefix, payload_len, chunks, None, cancel)
    }

    /// Runs provider `handle` with optional [`abi::DocumentMeta`], streaming `chunks` directly into WASM memory.
    pub fn call_provider_chunks_with_doc<'a>(
        &self,
        handle: u32,
        prefix: &str,
        payload_len: usize,
        chunks: impl IntoIterator<Item = &'a str>,
        doc: Option<&abi::DocumentMeta>,
        cancel: Option<&AtomicBool>,
    ) -> Result<ProviderAnswer, String> {
        let found = {
            let inner = self.inner();
            inner.providers.iter().find(|p| p.handle == handle).cloned().and_then(|p| {
                inner
                    .entries
                    .iter()
                    .find(|e| e.id == p.extension)
                    .and_then(|e| Some((p, e.slot.clone()?, e.log.clone(), e.budget.clone()?)))
            })
        };
        let Some((provider, slot, log, budget)) = found else {
            return Err("this provider is no longer available".into());
        };
        // Hold the budget lock through the slot call. Extension calls are serialized by the slot,
        // but admission must be serialized with charging too; otherwise concurrent workers can all
        // observe the same remaining budget and collectively exceed the per-extension cap.
        let mut budget_state = lock(&budget);
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
            return Err("Provider call cancelled.".into());
        }
        if !budget_state.allows(Instant::now()) {
            return Err(format!("{} is over its CPU budget; try again in a few seconds", provider.extension_name));
        }
        let kind = match provider.kind {
            ProviderKind::Completion => Kind::Complete,
            ProviderKind::Spelling => Kind::Spell,
            ProviderKind::Status => Kind::Status,
            ProviderKind::Outline => Kind::Outline,
        };
        let meta = match provider.kind {
            ProviderKind::Completion => abi::complete_meta_with_doc(&provider.id, prefix, doc),
            _ => abi::provider_meta_with_doc(&provider.id, doc),
        };
        let result = slot.call_untracked(|p| {
            let response = p.request_chunks(kind, &meta, payload_len, chunks, cancel)?;
            let stats = p.stats();
            // Decoding inside the slot: a malformed answer disables the extension like a trap.
            let answer = match abi::reported(response)? {
                Err(reported) => Err(reported.message),
                Ok(r) => Ok(match provider.kind {
                    ProviderKind::Completion => ProviderAnswer::Completions(abi::decode_completions(&r)?),
                    ProviderKind::Spelling => ProviderAnswer::Spelling(abi::decode_spelling(&r)?),
                    ProviderKind::Status => ProviderAnswer::Status(abi::decode_status_rich(&r)?),
                    ProviderKind::Outline => ProviderAnswer::Outline(abi::decode_outline(&r)?),
                }),
            };
            Ok((answer, stats))
        });
        match result {
            Ok((answer, stats)) => {
                budget_state.used += stats.fuel;
                push(&log, LineKind::Call, log::trace(&format!("{} {}", kind.label(), provider.id), &stats));
                answer.map_err(|m| format!("{}: {m}", provider.extension_name))
            }
            Err(PluginError::Cancelled) => {
                push(&log, LineKind::Host, format!("{} {} cancelled", kind.label(), provider.id));
                Err("cancelled".into())
            }
            Err(e) => {
                push(&log, LineKind::Host, format!("{} {} failed: {e}", kind.label(), provider.id));
                if slot.has_failure() {
                    memtrim::after_work(1024 * 1024);
                }
                self.inner().generation += 1;
                Err(format!("{}: {e}", provider.extension_name))
            }
        }
    }
}

/// Rebuilds the provider table, keeping handles of providers that still exist.
pub(crate) fn build(
    entries: &[crate::runtime::Entry],
    previous: &[ProviderEntry],
    next_handle: &mut u32,
) -> Vec<ProviderEntry> {
    let mut out = Vec::new();
    for e in entries {
        let Some(m) = &e.manifest else { continue };
        for p in &m.contributes.providers {
            let handle = previous.iter().find(|x| x.extension == e.id && x.id == p.id).map_or_else(
                || {
                    *next_handle += 1;
                    *next_handle
                },
                |x| x.handle,
            );
            out.push(ProviderEntry {
                handle,
                extension: e.id.clone(),
                extension_name: m.name.clone(),
                id: p.id.clone(),
                kind: p.kind,
                title: p.title.clone(),
                extensions: p.extensions.clone(),
            });
        }
    }
    out
}

#[cfg(test)]
#[path = "providers_tests.rs"]
mod tests;
