//! Dense BFS IDs, with holes for failed reads. Snapshots share immutable
//! pages. Editing a module copies at most one page per generation.
use super::ModuleRec;
use std::{ops::Index, sync::Arc};

const WIDTH: usize = 64;
type Page<T> = Arc<Vec<Option<(u32, T)>>>;

#[derive(Clone)]
pub(super) struct ModuleTable<T = ModuleRec> {
    pages: Vec<Page<T>>,
    len: usize,
}

impl<T> Default for ModuleTable<T> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }
}

impl<T> ModuleTable<T> {
    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn id_bound(&self) -> usize {
        self.pages.len() * WIDTH
    }

    pub(super) fn reserve(&mut self, additional: usize) {
        self.pages.reserve(
            (self.len + additional)
                .div_ceil(WIDTH)
                .saturating_sub(self.pages.len()),
        );
    }

    pub(super) fn get(&self, &id: &u32) -> Option<&T> {
        let i = id as usize;
        let slot = self.pages.get(i / WIDTH)?.get(i % WIDTH)?;
        slot.as_ref().map(|(_, value)| value)
    }

    pub(super) fn contains_key(&self, id: &u32) -> bool {
        self.get(id).is_some()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&u32, &T)> {
        self.pages
            .iter()
            .flat_map(|page| page.iter().flatten())
            .map(|(id, v)| (id, v))
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &T> {
        self.iter().map(|(_, v)| v)
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &u32> {
        self.iter().map(|(id, _)| id)
    }

    pub(super) fn into_pages(self) -> impl ExactSizeIterator<Item = Page<T>> {
        self.pages.into_iter()
    }
}

impl<T: Clone> ModuleTable<T> {
    pub(super) fn insert(&mut self, id: u32, value: T) {
        let i = id as usize;
        while self.pages.len() <= i / WIDTH {
            let capacity = if self.pages.is_empty() { 4 } else { WIDTH };
            self.pages.push(Arc::new(Vec::with_capacity(capacity)));
        }
        let page = Arc::make_mut(&mut self.pages[i / WIDTH]);
        let offset = i % WIDTH;
        if page.len() <= offset {
            page.resize_with(offset + 1, || None);
        }
        if page[offset].replace((id, value)).is_none() {
            self.len += 1;
        }
    }

    pub(super) fn get_mut(&mut self, &id: &u32) -> Option<&mut T> {
        let i = id as usize;
        let page = self.pages.get_mut(i / WIDTH)?;
        let slot = Arc::make_mut(page).get_mut(i % WIDTH)?;
        slot.as_mut().map(|(_, v)| v)
    }
}

impl<T> Index<&u32> for ModuleTable<T> {
    type Output = T;
    fn index(&self, id: &u32) -> &T {
        self.get(id).expect("known module ID")
    }
}

// Dirty IDs are sorted. A batch may extend to a page boundary but never
// takes the intervening clean pages of a sparse edit.
pub(super) fn same_page(a: u32, b: u32) -> bool {
    a as usize / WIDTH == b as usize / WIDTH
}

pub(super) struct Detached<T> {
    pages: Vec<(usize, Page<T>)>,
}

impl<T> ModuleTable<T> {
    // Only the disposable candidate may have detached pages. A rejected
    // refresh drops the candidate without ever publishing a partial table.
    pub(super) fn detach(&mut self, ids: impl IntoIterator<Item = u32>) -> Detached<T> {
        let mut pages = Vec::new();
        let empty = Page::default();
        for id in ids {
            let index = id as usize / WIDTH;
            if pages.last().is_some_and(|(last, _)| *last == index) {
                continue;
            }
            debug_assert!(pages.last().is_none_or(|(last, _)| *last < index));
            let page = std::mem::replace(&mut self.pages[index], empty.clone());
            debug_assert!(!page.is_empty());
            pages.push((index, page));
        }
        Detached { pages }
    }

    pub(super) fn restore(&mut self, batch: Detached<T>) {
        for (index, page) in batch.pages {
            debug_assert!(self.pages[index].is_empty());
            self.pages[index] = page;
        }
    }
}

impl<T: Clone> Detached<T> {
    pub(super) fn get_mut(&mut self, id: u32) -> &mut T {
        let i = id as usize;
        let slot = self
            .pages
            .binary_search_by_key(&(i / WIDTH), |(page, _)| *page)
            .expect("module belongs to this batch");
        &mut Arc::make_mut(&mut self.pages[slot].1)[i % WIDTH]
            .as_mut()
            .expect("dirty module")
            .1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_snapshot_copies_only_the_changed_page() {
        let mut accepted = ModuleTable::default();
        for i in [0, 63, 64, 128, 256] {
            accepted.insert(i, i);
        }
        let mut candidate = accepted.clone();
        *candidate.get_mut(&64).unwrap() = 5;
        candidate.insert(65, 17);
        candidate.insert(65, 19);
        assert_eq!(candidate.len(), 6);
        assert_eq!(accepted[&64], 64);
        assert_eq!(candidate[&64], 5);
        assert!(!accepted.contains_key(&65));
        assert_eq!(candidate[&65], 19);
        assert_eq!(
            accepted.keys().copied().collect::<Vec<_>>(),
            [0, 63, 64, 128, 256]
        );
        for (i, (a, b)) in accepted.pages.iter().zip(&candidate.pages).enumerate() {
            assert_eq!(Arc::ptr_eq(a, b), i != 1);
        }
    }
}

#[test]
fn detached_pages_publish_only_to_the_candidate() {
    let mut accepted = ModuleTable::default();
    for i in [0, 63, 64, 128, 512] {
        accepted.insert(i, i);
    }
    let mut candidate = accepted.clone();
    let mut first = candidate.detach([0, 63, 128]);
    let mut second = candidate.detach([512]);
    *first.get_mut(63) = 7;
    *second.get_mut(512) = 11;
    candidate.restore(second);
    candidate.restore(first);
    assert_eq!(candidate[&63], 7);
    assert_eq!(candidate[&512], 11);
    assert_eq!(accepted[&63], 63);
    assert_eq!(accepted[&512], 512);
    assert_eq!(candidate.len(), accepted.len());
    assert!(Arc::ptr_eq(&accepted.pages[1], &candidate.pages[1]));
    assert!(!candidate.contains_key(&511));
}
