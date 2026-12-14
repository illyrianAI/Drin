//! Per-extension log: a byte-capped ring of the newest lines (extension log calls, call traces, failures).

use plugin_host::{CallStats, LogLevel};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

pub const MAX_LOG_BYTES: usize = 24 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Written by the extension through the `log` import.
    Log(LogLevel),
    /// A host trace of one call.
    Call,
    /// Something the host did or refused (load, failure, reload).
    Host,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Milliseconds since UTC midnight (0..86_400_000) for chronological display and interleaving.
    pub at_ms: u64,
    pub kind: LineKind,
    pub text: String,
}

/// Formats `at_ms` (milliseconds since UTC midnight) as `HH:MM:SS.mmm`.
pub fn format_time(at_ms: u64) -> String {
    let ms = at_ms % 1000;
    let total_s = (at_ms / 1000) % 86_400;
    let h = total_s / 3600;
    let m = (total_s % 3600) / 60;
    let s = total_s % 60;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| (d.as_millis() as u64) % 86_400_000)
}

#[derive(Debug, Default)]
pub struct LogRing {
    lines: VecDeque<LogLine>,
    bytes: usize,
    version: Option<Arc<AtomicU64>>,
}

impl LogRing {
    pub(crate) fn with_version(version: Arc<AtomicU64>) -> Self {
        Self { version: Some(version), ..Self::default() }
    }

    fn bump(&self) {
        if let Some(version) = &self.version {
            version.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn entry_cost(line: &LogLine) -> usize {
        std::mem::size_of::<LogLine>() + line.text.capacity()
    }

    pub fn push(&mut self, kind: LineKind, text: impl Into<String>) {
        let mut text: String = text.into();
        if text.len() > MAX_LOG_BYTES / 4 {
            let mut cut = MAX_LOG_BYTES / 4;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.shrink_to_fit();
        }
        let line = LogLine { at_ms: now_ms(), kind, text };
        self.bytes += Self::entry_cost(&line);
        self.lines.push_back(line);
        while self.bytes > MAX_LOG_BYTES {
            match self.lines.pop_front() {
                Some(old) => self.bytes = self.bytes.saturating_sub(Self::entry_cost(&old)),
                None => break,
            }
        }
        self.bump();
    }

    pub fn lines(&self) -> impl Iterator<Item = &LogLine> {
        self.lines.iter()
    }

    /// Returns at most the newest `max` lines in chronological order.
    pub fn tail(&self, max: usize) -> Vec<LogLine> {
        let start = self.lines.len().saturating_sub(max);
        self.lines.range(start..).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.lines.shrink_to_fit();
        self.bytes = 0;
        self.bump();
    }
}

/// `command encode: 5 B in -> 8 B out, fuel 18 204, memory 1.1 MiB, 0.21 ms`
pub fn trace(what: &str, s: &CallStats) -> String {
    format!(
        "{what}: {} B in -> {} B out, fuel {}, memory {:.1} MiB, {:.2} ms",
        s.input_bytes,
        s.output_bytes,
        s.fuel,
        s.memory_bytes as f64 / (1024.0 * 1024.0),
        s.elapsed.as_secs_f64() * 1000.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_lines_within_the_byte_cap() {
        let mut ring = LogRing::default();
        assert!(ring.is_empty());
        for i in 0..10_000 {
            ring.push(LineKind::Host, format!("line {i:05} {}", "x".repeat(20)));
        }
        assert!(ring.bytes() <= MAX_LOG_BYTES && ring.len() > 100);
        assert!(ring.lines().last().unwrap().text.starts_with("line 09999"));
        ring.push(LineKind::Call, "é".repeat(MAX_LOG_BYTES));
        assert!(ring.lines().last().unwrap().text.len() <= MAX_LOG_BYTES / 4);
        ring.clear();
        assert_eq!((ring.len(), ring.bytes()), (0, 0));
    }

    #[test]
    fn traces_are_readable() {
        let s = CallStats {
            fuel: 12,
            memory_bytes: 1024 * 1024,
            input_bytes: 5,
            output_bytes: 8,
            elapsed: std::time::Duration::from_micros(210),
        };
        assert_eq!(trace("command encode", &s), "command encode: 5 B in -> 8 B out, fuel 12, memory 1.0 MiB, 0.21 ms");
    }
}
