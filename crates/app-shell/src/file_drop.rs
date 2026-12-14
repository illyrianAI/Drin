//! Winit emits one path per event on desktop backends. Admit the whole native batch together.
use std::path::PathBuf;
#[derive(Default)]
pub(super) struct Batch {
    paths: Vec<PathBuf>,
    bytes: usize,
    rejected: bool,
}
impl Batch {
    pub fn push(&mut self, path: PathBuf) {
        if self.rejected {
            return;
        }
        self.bytes = self.bytes.saturating_add(path.as_os_str().len());
        if self.paths.len() >= native_dnd::MAX_FILES || self.bytes > native_dnd::MAX_BYTES {
            self.rejected = true;
            self.paths.clear();
        } else {
            self.paths.push(path);
        }
    }
    pub fn finish(self) -> Result<Vec<PathBuf>, &'static str> {
        if self.rejected {
            Err("File drop exceeds 128 files or 1 MiB")
        } else {
            Ok(self.paths)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_batch_is_all_or_nothing_and_bounded() {
        let mut batch = Batch::default();
        for _ in 0..native_dnd::MAX_FILES {
            batch.push(PathBuf::from("/a"));
        }
        assert_eq!(batch.finish().unwrap().len(), 128);
        let mut batch = Batch::default();
        for _ in 0..=native_dnd::MAX_FILES {
            batch.push(PathBuf::from("/a"));
        }
        assert!(batch.finish().is_err());
        let mut batch = Batch::default();
        batch.push(PathBuf::from("a".repeat(native_dnd::MAX_BYTES + 1)));
        assert!(batch.finish().is_err());
    }

    #[test]
    fn empty_batch_exact_byte_budget_and_post_rejection_stickiness() {
        // Empty batch succeeds with no paths.
        assert_eq!(Batch::default().finish(), Ok(Vec::new()));

        // Exact MAX_BYTES in a single path is accepted; +1 byte is rejected.
        let mut exact_single = Batch::default();
        exact_single.push(PathBuf::from("a".repeat(native_dnd::MAX_BYTES)));
        let accepted = exact_single.finish().expect("exact MAX_BYTES should be accepted");
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].as_os_str().len(), native_dnd::MAX_BYTES);

        // Exact MAX_BYTES split across two paths is accepted, and adding 1 more byte rejects the whole batch.
        let half = native_dnd::MAX_BYTES / 2;
        let mut exact_split = Batch::default();
        exact_split.push(PathBuf::from("a".repeat(half)));
        exact_split.push(PathBuf::from("b".repeat(native_dnd::MAX_BYTES - half)));
        assert_eq!(exact_split.finish().expect("exact split MAX_BYTES should be accepted").len(), 2);

        let mut over_split = Batch::default();
        over_split.push(PathBuf::from("a".repeat(half)));
        over_split.push(PathBuf::from("b".repeat(native_dnd::MAX_BYTES - half)));
        over_split.push(PathBuf::from("c"));
        // Post-rejection pushes stay rejected and do not re-populate cleared paths.
        over_split.push(PathBuf::from("/ok"));
        assert!(over_split.paths.is_empty());
        assert!(over_split.finish().is_err());

        // Count overflow also remains sticky on subsequent pushes.
        let mut over_count = Batch::default();
        for _ in 0..=native_dnd::MAX_FILES {
            over_count.push(PathBuf::from("/x"));
        }
        over_count.push(PathBuf::from("/y"));
        assert!(over_count.paths.is_empty());
        assert!(over_count.finish().is_err());
    }
}
