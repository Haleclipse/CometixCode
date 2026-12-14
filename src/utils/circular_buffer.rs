//! Maps to: CC `utils/CircularBuffer.ts`.

use std::collections::VecDeque;

/// A fixed-size buffer that evicts its oldest item when full.
///
/// Maps to: CC `CircularBuffer<T>` (`utils/CircularBuffer.ts:5-84`). CC keeps
/// a head index over a fixed array; the order it reads back is the same as a
/// deque that drops from the front.
#[derive(Clone, Debug)]
pub struct CircularBuffer<T> {
    capacity: usize,
    items: VecDeque<T>,
}

impl<T: Clone> CircularBuffer<T> {
    /// Maps to: CC `constructor(capacity)` (`:10-12`). Grows as items come,
    /// as CC's sparse `new Array(capacity)` does.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            items: VecDeque::new(),
        }
    }

    /// Maps to: CC `add(item)` (`:18-24`): the oldest item goes once full.
    pub fn add(&mut self, item: T) {
        if self.capacity == 0 {
            return;
        }
        if self.items.len() == self.capacity {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    /// Maps to: CC `addAll(items)` (`:29-33`).
    pub fn add_all(&mut self, items: impl IntoIterator<Item = T>) {
        for item in items {
            self.add(item);
        }
    }

    /// Maps to: CC `getRecent(count)` (`:39-50`): the newest `count` items,
    /// oldest first; fewer when the buffer holds fewer.
    pub fn get_recent(&self, count: usize) -> Vec<T> {
        let available = count.min(self.items.len());
        self.items
            .iter()
            .skip(self.items.len() - available)
            .cloned()
            .collect()
    }

    /// Maps to: CC `toArray()` (`:55-67`): every item, oldest first.
    pub fn to_array(&self) -> Vec<T> {
        self.items.iter().cloned().collect()
    }

    /// Maps to: CC `clear()` (`:72-76`).
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Maps to: CC `length()` (`:81-83`).
    pub fn length(&self) -> usize {
        self.items.len()
    }
}
