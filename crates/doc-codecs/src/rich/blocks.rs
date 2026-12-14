//! Snapshot a document by sharing its block index. On the next mutation,
//! copy the index and only the one block whose contents are being edited.
use super::{RichBlock, RichRun};
use std::{
    collections::HashSet,
    ops::{Index, IndexMut},
    sync::Arc,
};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RichBlocks(Arc<Vec<Arc<RichBlock>>>);

impl From<Vec<RichBlock>> for RichBlocks {
    fn from(blocks: Vec<RichBlock>) -> Self {
        blocks.into_iter().collect()
    }
}

impl FromIterator<RichBlock> for RichBlocks {
    fn from_iter<I: IntoIterator<Item = RichBlock>>(iter: I) -> Self {
        Self(Arc::new(iter.into_iter().map(Arc::new).collect()))
    }
}

impl Index<usize> for RichBlocks {
    type Output = RichBlock;
    fn index(&self, index: usize) -> &Self::Output {
        &self.0[index]
    }
}

impl IndexMut<usize> for RichBlocks {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        Arc::make_mut(&mut Arc::make_mut(&mut self.0)[index])
    }
}

impl RichBlocks {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&RichBlock> {
        self.0.get(index).map(AsRef::as_ref)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut RichBlock> {
        self.0.get(index)?;
        Some(Arc::make_mut(&mut Arc::make_mut(&mut self.0)[index]))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &RichBlock> + DoubleEndedIterator {
        self.0.iter().map(AsRef::as_ref)
    }

    pub fn push(&mut self, block: RichBlock) {
        Arc::make_mut(&mut self.0).push(Arc::new(block));
    }

    pub fn insert(&mut self, index: usize, block: RichBlock) {
        Arc::make_mut(&mut self.0).insert(index, Arc::new(block));
    }

    pub fn remove(&mut self, index: usize) {
        Arc::make_mut(&mut self.0).remove(index);
    }

    pub fn swap(&mut self, a: usize, b: usize) {
        Arc::make_mut(&mut self.0).swap(a, b);
    }

    pub(super) fn memory_bytes_with(&self, seen: &mut HashSet<usize>) -> usize {
        if !seen.insert(Arc::as_ptr(&self.0) as usize) {
            return 0;
        }
        let mut bytes = self.0.capacity() * size_of::<Arc<RichBlock>>();
        for block in self.0.iter().filter(|b| seen.insert(Arc::as_ptr(b) as usize)) {
            bytes = bytes.saturating_add(size_of::<RichBlock>() + block_heap(block));
        }
        bytes
    }
}

fn runs_heap(runs: &[RichRun]) -> usize {
    std::mem::size_of_val(runs)
        + runs.iter().map(|r| r.text.capacity() + r.link.as_ref().map_or(0, String::capacity)).sum::<usize>()
}

fn block_heap(block: &RichBlock) -> usize {
    match block {
        RichBlock::Paragraph { runs, .. } | RichBlock::Heading { runs, .. } | RichBlock::Quote { runs } => {
            runs_heap(runs)
        }
        RichBlock::BulletList(items) | RichBlock::OrderedList(items) => {
            std::mem::size_of_val(items.as_slice()) + items.iter().map(|i| runs_heap(&i.runs)).sum::<usize>()
        }
        RichBlock::Code { lang, code } => lang.capacity() + code.capacity(),
        RichBlock::Table { rows } => {
            std::mem::size_of_val(rows.as_slice())
                + rows
                    .iter()
                    .map(|row| {
                        std::mem::size_of_val(row.as_slice())
                            + row.iter().map(|cell| runs_heap(&cell.runs)).sum::<usize>()
                    })
                    .sum::<usize>()
        }
        RichBlock::Image(i) => i.media_id.capacity() + i.alt.capacity(),
        RichBlock::Rule | RichBlock::PageBreak => 0,
    }
}
