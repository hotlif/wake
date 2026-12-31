//! Session indexes shared by candidate builds. Module IDs and scans use
//! dense snapshots. For sparse keys, detach only the affected hash shard.
//! The shard selector is independent of the inner map's bucket and tag bits.
//! A shard never determines identity or the order of emitted modules.
use std::{
    borrow::Borrow,
    collections::hash_map::Entry,
    hash::{BuildHasher, Hash},
    sync::Arc,
};
use wake_common::FxHashMap;

const SHARDS: usize = 256;
const SPLIT_AT: usize = 1024;

#[derive(Clone)]
pub(super) struct ForkMap<K, V> {
    pages: Vec<Arc<FxHashMap<K, V>>>,
    len: usize,
}
impl<K, V> Default for ForkMap<K, V> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }
}

impl<K: Hash + Eq + Clone, V: Clone> ForkMap<K, V> {
    pub(super) fn len(&self) -> usize {
        self.len
    }
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.pages.iter().map(|p| p.capacity()).sum()
    }

    fn shard<Q: Hash + ?Sized>(&self, key: &Q) -> usize {
        if self.pages.len() <= 1 {
            return 0;
        }
        ((self.pages[0].hasher().hash_one(key) >> 24) as usize) & (SHARDS - 1)
    }

    pub(super) fn reserve(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        if self.pages.len() <= 1 && self.len + count >= SPLIT_AT {
            let old = self.pages.pop();
            self.pages = (0..SHARDS)
                .map(|_| Arc::new(FxHashMap::default()))
                .collect();
            self.reserve(self.len + count);
            if let Some(old) = old {
                for (k, v) in Arc::unwrap_or_clone(old) {
                    let index = self.shard(&k);
                    Arc::make_mut(&mut self.pages[index]).insert(k, v);
                }
            }
        } else if self.pages.len() <= 1 {
            if self.pages.is_empty() {
                self.pages.push(Arc::new(FxHashMap::default()));
            }
            if let Some(page) = Arc::get_mut(&mut self.pages[0]) {
                page.reserve(count);
            }
        } else if count >= SHARDS {
            for page in &mut self.pages {
                if let Some(page) = Arc::get_mut(page) {
                    page.reserve(count.div_ceil(SHARDS));
                }
            }
        }
    }

    pub(super) fn get_key_value<Q: Hash + Eq + ?Sized>(&self, key: &Q) -> Option<(&K, &V)>
    where
        K: Borrow<Q>,
    {
        self.pages.get(self.shard(key))?.get_key_value(key)
    }
    pub(super) fn contains_key<Q: Hash + Eq + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.get(key).is_some()
    }
    pub(super) fn get<Q: Hash + Eq + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.get_key_value(key).map(|(_, v)| v)
    }
    pub(super) fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let index = self.shard(key);
        Arc::make_mut(self.pages.get_mut(index)?).get_mut(key)
    }
    pub(super) fn remove_entry<Q: Hash + Eq + ?Sized>(&mut self, key: &Q) -> Option<(K, V)>
    where
        K: Borrow<Q>,
    {
        let index = self.shard(key);
        let entry = Arc::make_mut(self.pages.get_mut(index)?).remove_entry(key)?;
        self.len -= 1;
        Some(entry)
    }
    pub(super) fn remove(&mut self, key: &K) -> Option<V> {
        self.remove_entry(key).map(|(_, v)| v)
    }

    fn page_for(&mut self, key: &K) -> &mut FxHashMap<K, V> {
        if self.pages.is_empty() || (self.pages.len() == 1 && self.len >= SPLIT_AT) {
            self.reserve(1);
        }
        let index = self.shard(key);
        Arc::make_mut(&mut self.pages[index])
    }

    pub(super) fn insert(&mut self, key: K, value: V) -> Option<V> {
        let old = self.page_for(&key).insert(key, value);
        self.len += usize::from(old.is_none());
        old
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&K, &mut V) -> bool) {
        for page in &mut self.pages {
            let before = page.len();
            Arc::make_mut(page).retain(&mut keep);
            self.len -= before - page.len();
        }
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.pages.iter().flat_map(|p| p.iter())
    }
    pub(super) fn keys(&self) -> impl Iterator<Item = &K> {
        self.iter().map(|(k, _)| k)
    }
    #[cfg(test)]
    pub(super) fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, v)| v)
    }
}

impl<K: Hash + Eq + Clone> ForkMap<K, usize> {
    pub(super) fn increment(&mut self, key: K) {
        match self.page_for(&key).entry(key) {
            Entry::Occupied(mut slot) => *slot.get_mut() += 1,
            Entry::Vacant(slot) => {
                slot.insert(1);
                self.len += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_forks_share_untouched_shards_and_do_not_cross_publish_changes() {
        let mut accepted = ForkMap::default();
        for i in 0..=SPLIT_AT {
            accepted.insert(i, i);
        }
        let mut candidate = accepted.clone();
        assert_eq!(candidate.insert(5, 7), Some(5));
        assert_eq!(
            candidate
                .pages
                .iter()
                .zip(&accepted.pages)
                .filter(|(a, b)| !Arc::ptr_eq(a, b))
                .count(),
            1
        );
        candidate.remove(&9);
        assert_eq!(accepted.get(&5), Some(&5));
        assert_eq!(accepted.get(&9), Some(&9));
        let mut branch = candidate.clone();
        branch.retain(|_, v| *v == 7);
        assert_eq!(branch.len(), 2);
        assert_eq!(candidate.len(), SPLIT_AT);
        assert_eq!(accepted.len(), SPLIT_AT + 1);
        assert_eq!(candidate.get(&9), None);
    }
}
