//! Validate stash reflog records without interpreting their author or message.

use crate::{valid_id, StashDropKey};

pub(super) const TRANSITION: &str = "Drin stash drop ";

pub(super) struct Reflog<'a> {
    source: &'a [u8],
    records: Vec<Record<'a>>,
    digest: String,
}

struct Record<'a> {
    old: &'a [u8],
    new: &'a [u8],
    line: &'a [u8],
    details: &'a [u8],
    end: usize,
}

impl<'a> Reflog<'a> {
    pub(super) fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let mut records = Vec::new();
        let mut end = 0;
        for line in bytes.split_inclusive(|&byte| byte == b'\n') {
            let bad = || "Invalid Git stash reflog record.".to_owned();
            if !line.ends_with(b"\n") || line.contains(&0) {
                return Err(bad());
            }
            let mut fields = line.splitn(3, |&byte| byte == b' ');
            let old = fields.next().filter(|id| oid(id)).ok_or_else(bad)?;
            let new = fields.next().filter(|id| oid(id)).ok_or_else(bad)?;
            let details = fields.next().filter(|data| data.contains(&b'\t')).ok_or_else(bad)?;
            if old.len() != new.len() || new.iter().all(|&byte| byte == b'0') || details.len() < 2 {
                return Err(bad());
            }
            end += line.len();
            records.push(Record { old, new, line, details, end });
        }
        Ok(Self { source: bytes, records, digest: crate::sha256::hex(bytes) })
    }

    pub(super) fn matches(&self, ids: impl ExactSizeIterator<Item = impl AsRef<str>>) -> bool {
        // Git can skip a reflog record with a missing object. Never offer deletion from a mismatched list.
        self.records.len().min(100) == ids.len()
            && self.records.iter().rev().zip(ids).all(|(record, id)| record.new == id.as_ref().as_bytes())
    }

    pub(super) fn key(&self, newest_index: usize) -> Option<StashDropKey> {
        (newest_index < self.records.len()).then(|| StashDropKey { digest: self.digest.clone(), newest_index })
    }

    pub(super) fn is_transition(&self, newest_index: usize) -> bool {
        self.records.len().checked_sub(newest_index + 2).is_some_and(|previous| self.has_transition(previous))
    }

    pub(super) fn without_entry(&self, id: &str, selection: &StashDropKey) -> Result<Vec<u8>, String> {
        let index = self.index(id, selection)?;
        if selection.newest_index == 0 {
            return Err(stale());
        }
        let selected = self.records.get(index).ok_or_else(stale)?;
        let next = index + if self.has_transition(index) { 2 } else { 1 };
        let mut rewritten = Vec::with_capacity(self.source.len() - selected.line.len());
        for (i, record) in self.records.iter().enumerate() {
            if (index..next).contains(&i) {
                continue;
            }
            if i == next && record.old == selected.new {
                rewritten.extend_from_slice(selected.old);
                rewritten.extend_from_slice(record.line.get(record.old.len()..).ok_or_else(stale)?);
            } else {
                rewritten.extend_from_slice(record.line);
            }
        }
        Ok(rewritten)
    }

    pub(super) fn tip(&self) -> Option<&[u8]> {
        self.records.last().map(|record| record.new)
    }

    pub(super) fn previous_tip(&self, id: &str, selection: &StashDropKey) -> Result<Option<&str>, String> {
        self.index(id, selection)?;
        if selection.newest_index != 0 {
            return Err(stale());
        }
        let [.., previous, tip] = self.records.as_slice() else { return Ok(None) };
        if tip.old != previous.new || tip.old == tip.new {
            return Err("The newest Git stash entry has an inconsistent predecessor.".into());
        }
        std::str::from_utf8(previous.new).map(Some).map_err(|_| stale())
    }

    pub(super) fn selection_after_transition(&self, id: &str, reviewed_bytes: usize) -> Result<StashDropKey, String> {
        let index = self.records.iter().position(|record| record.end == reviewed_bytes).ok_or_else(stale)?;
        if !self.has_transition(index) || !self.records.get(index).is_some_and(|entry| entry.new == id.as_bytes()) {
            return Err(stale());
        }
        self.key(self.records.len() - index - 1).ok_or_else(stale)
    }

    pub(super) fn before_uncommitted_transition(
        &self,
        id: &str,
        selection: &StashDropKey,
        current_tip: &[u8],
    ) -> Option<&[u8]> {
        let index = self.index(id, selection).ok()?;
        let record = self.records.get(index)?;
        (selection.newest_index == 1 && current_tip == record.new && self.has_transition(index))
            .then(|| &self.source[..record.end])
    }

    fn index(&self, id: &str, selection: &StashDropKey) -> Result<usize, String> {
        if selection.digest != self.digest {
            return Err(stale());
        }
        let index =
            self.records.len().checked_sub(selection.newest_index).and_then(|i| i.checked_sub(1)).ok_or_else(stale)?;
        self.records.get(index).filter(|record| record.new == id.as_bytes()).map(|_| index).ok_or_else(stale)
    }

    fn has_transition(&self, selected_index: usize) -> bool {
        let Some(previous) = selected_index.checked_sub(1).and_then(|index| self.records.get(index)) else {
            return false;
        };
        let Some(selected) = self.records.get(selected_index) else { return false };
        let Some(transition) = self.records.get(selected_index + 1) else { return false };
        if selected.old != previous.new || transition.old != selected.new || transition.new != previous.new {
            return false;
        }
        let Some(digest) = transition
            .details
            .strip_prefix(b"Drin <drin@localhost> ")
            .and_then(|details| details.iter().position(|&byte| byte == b'\t').and_then(|i| details.get(i + 1..)))
            .and_then(|message| message.strip_prefix(TRANSITION.as_bytes())?.strip_suffix(b"\n"))
        else {
            return false;
        };
        digest.len() == 64 && digest == crate::sha256::hex(&self.source[..selected.end]).as_bytes()
    }
}

pub(super) fn stale() -> String {
    "The Git stash list changed. Refresh it before dropping a stash.".to_owned()
}

fn oid(raw: &[u8]) -> bool {
    std::str::from_utf8(raw).is_ok_and(valid_id) && !raw.iter().any(u8::is_ascii_uppercase)
}
