use super::{Block, Message, Transcript};
use std::{
    ops::{Index, Range},
    sync::{Arc, Weak},
};

#[derive(Clone, Debug, Default)]
pub struct Blocks {
    history: Arc<Vec<Arc<Block>>>,
    source: Weak<Vec<Message>>,
    pub(super) tail: Vec<Arc<Block>>,
}

impl From<Vec<Arc<Block>>> for Transcript {
    fn from(blocks: Vec<Arc<Block>>) -> Self {
        Self(Arc::new(Blocks {
            history: Arc::new(blocks),
            ..Default::default()
        }))
    }
}

impl PartialEq for Blocks {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Index<usize> for Blocks {
    type Output = Arc<Block>;

    fn index(&self, index: usize) -> &Self::Output {
        self.get(index).expect("transcript index out of bounds")
    }
}

impl Blocks {
    pub fn len(&self) -> usize {
        self.history.len() + self.tail.len()
    }

    pub fn is_empty(&self) -> bool {
        self.history.is_empty() && self.tail.is_empty()
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Arc<Block>> {
        self.history.iter().chain(&self.tail)
    }

    pub fn get(&self, index: usize) -> Option<&Arc<Block>> {
        if index < self.history.len() {
            self.history.get(index)
        } else {
            self.tail.get(index - self.history.len())
        }
    }

    pub fn last(&self) -> Option<&Arc<Block>> {
        self.tail.last().or_else(|| self.history.last())
    }

    pub fn last_mut(&mut self) -> Option<&mut Arc<Block>> {
        self.get_mut(self.len().checked_sub(1)?)
    }

    pub(super) fn get_mut(&mut self, index: usize) -> Option<&mut Arc<Block>> {
        self.edit_from(index);
        self.tail.get_mut(index - self.history.len())
    }

    fn edit_from(&mut self, index: usize) {
        if index < self.history.len() {
            self.source = Weak::new();
            let mut edited = Arc::make_mut(&mut self.history).split_off(index);
            edited.append(&mut self.tail);
            self.tail = edited;
        }
    }

    pub fn push(&mut self, block: Arc<Block>) {
        self.tail.push(block);
    }

    pub(crate) fn drain(&mut self, range: Range<usize>) {
        self.edit_from(range.start);
        let offset = self.history.len();
        self.tail.drain(range.start - offset..range.end - offset);
    }

    fn commit(&mut self) {
        self.source = Weak::new();
        let history = Arc::make_mut(&mut self.history);
        if history.is_empty() {
            *history = std::mem::take(&mut self.tail);
        } else {
            history.append(&mut self.tail);
        }
    }
}

impl Transcript {
    pub(crate) fn committed(&mut self) -> &[Arc<Block>] {
        if !self.0.tail.is_empty() {
            Arc::make_mut(&mut self.0).commit();
        }
        &self.0.history
    }

    pub(super) fn live_history(previous: Option<&Self>, messages: &Arc<Vec<Message>>) -> Self {
        if let Some(old) = previous
            && old.0.source.as_ptr() == Arc::as_ptr(messages)
        {
            return Self(Arc::new(Blocks {
                history: old.0.history.clone(),
                source: old.0.source.clone(),
                tail: Vec::new(),
            }));
        }
        let mut log = Self::history(messages);
        Arc::make_mut(&mut log.0).source = Arc::downgrade(messages);
        log
    }

    pub(super) fn same_blocks(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0.history, &other.0.history) && self.0.tail == other.0.tail
    }
}
