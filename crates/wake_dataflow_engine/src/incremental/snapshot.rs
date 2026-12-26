//! Dense revision snapshots. Cloning copies only the page directory.
//! A writer detaches each touched page once, including retained artifacts.
use std::{
    ops::{Index, IndexMut},
    sync::Arc,
};

const WIDTH: usize = 64;

#[derive(Clone)]
pub struct Snapshot<T> {
    pages: Vec<Arc<Vec<T>>>,
    len: usize,
}
impl<T> Default for Snapshot<T> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }
}
impl<T> Snapshot<T> {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn get(&self, index: usize) -> Option<&T> {
        self.pages.get(index / WIDTH)?.get(index % WIDTH)
    }
    pub fn clear(&mut self) {
        self.pages.clear();
        self.len = 0;
    }
    pub fn reserve(&mut self, additional: usize) {
        self.pages.reserve(
            (self.len + additional)
                .div_ceil(WIDTH)
                .saturating_sub(self.pages.len()),
        );
    }
}
impl<T: Clone> Snapshot<T> {
    pub fn push(&mut self, value: T) {
        if self.len.is_multiple_of(WIDTH) {
            let size = if self.len == 0 && self.pages.capacity() == 0 {
                4
            } else {
                WIDTH
            };
            self.pages.push(Arc::new(Vec::with_capacity(size)));
        }
        Arc::make_mut(self.pages.last_mut().unwrap()).push(value);
        self.len += 1;
    }
    /// Fill holes in an ID space that also reserves IDs for failed inputs.
    pub fn extend_to(&mut self, len: usize, value: T) {
        while self.len < len {
            self.push(value.clone());
        }
    }
}
impl<T> Index<usize> for Snapshot<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        &self.pages[i / WIDTH][i % WIDTH]
    }
}
impl<T: Clone> IndexMut<usize> for Snapshot<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut Arc::make_mut(&mut self.pages[i / WIDTH])[i % WIDTH]
    }
}

#[test]
fn forks_detach_only_written_pages_and_never_publish_partial_appends() {
    let mut stable = Snapshot::default();
    stable.extend_to(WIDTH * 2 + 1, 0);
    let mut next = stable.clone();
    next[WIDTH] = 1;
    next.push(2);
    assert!(Arc::ptr_eq(&next.pages[0], &stable.pages[0]));
    assert!(!Arc::ptr_eq(&next.pages[1], &stable.pages[1]));
    assert_eq!(stable[WIDTH], 0);
    assert_eq!(stable.get(WIDTH * 2 + 1), None);
    next.clear();
    assert!(next.is_empty());
    assert_eq!(stable.len(), WIDTH * 2 + 1);
}
