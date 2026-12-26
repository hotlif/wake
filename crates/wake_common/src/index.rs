//! Stable, generation-local append-only index. Entries are never removed
//! or repurposed. Only the winning CAS publishes a new link. This lets a
//! reader borrow a value for the lifetime of the index, without a guard.
use once_cell::race::OnceBox;
use std::borrow::Borrow;
use std::hash::{BuildHasher, BuildHasherDefault, Hash};
use std::sync::atomic::{AtomicUsize, Ordering::*};

struct Entry<K, V> {
    key: K,
    value: V,
    next: AtomicUsize,
}

const WIDTH: usize = 256;
type Heads = [AtomicUsize; WIDTH];

pub struct AppendIndex<K, V, const PAGES: usize = 256> {
    pages: Box<[OnceBox<Heads>]>,
    entries: boxcar::Vec<Entry<K, V>>,
}

impl<K, V, const PAGES: usize> Default for AppendIndex<K, V, PAGES> {
    fn default() -> Self {
        assert!(PAGES.is_power_of_two());
        Self {
            pages: (0..PAGES).map(|_| OnceBox::new()).collect(),
            entries: boxcar::Vec::new(),
        }
    }
}
impl<K: Hash + Eq, V, const PAGES: usize> AppendIndex<K, V, PAGES> {
    fn bucket<Q: Hash + ?Sized>(&self, key: &Q) -> (&OnceBox<Heads>, usize) {
        let hash = BuildHasherDefault::<rustc_hash::FxHasher>::default().hash_one(key) as usize;
        (
            &self.pages[(hash / WIDTH) & (PAGES - 1)],
            hash & (WIDTH - 1),
        )
    }
    fn find<Q: Eq + ?Sized>(&self, mut index: usize, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        while index != 0 {
            let entry = &self.entries[index - 1];
            if entry.key.borrow() == key {
                return Some(&entry.value);
            }
            index = entry.next.load(Relaxed);
        }
        None
    }
    pub fn get<Q: Hash + Eq + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        let (page, bucket) = self.bucket(key);
        self.find(page.get()?[bucket].load(Acquire), key)
    }

    /// The value must be safe to discard on a racing insertion. A losing
    /// reservation is unreachable and is reclaimed with this generation.
    pub fn insert(&self, key: K, value: V) -> (&V, bool) {
        let (page, bucket) = self.bucket(&key);
        let head = &page.get_or_init(|| Box::new([const { AtomicUsize::new(0) }; WIDTH]))[bucket];
        let mut first = head.load(Acquire);
        if let Some(value) = self.find(first, &key) {
            return (value, false);
        }
        let i = self.entries.push(Entry {
            key,
            value,
            next: AtomicUsize::new(first),
        });
        let entry = &self.entries[i];
        loop {
            match head.compare_exchange(first, i + 1, Release, Acquire) {
                Ok(_) => return (&entry.value, true),
                Err(actual) => {
                    if let Some(value) = self.find(actual, &entry.key) {
                        return (value, false);
                    }
                    first = actual;
                    entry.next.store(first, Relaxed);
                }
            }
        }
    }
    /// Includes only published entries. Concurrent insertions can be
    /// observed in their respective buckets, never as partial keys.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.pages
            .iter()
            .filter_map(OnceBox::get)
            .flatten()
            .flat_map(move |head| {
                let mut i = head.load(Acquire);
                std::iter::from_fn(move || {
                    if i == 0 {
                        return None;
                    }
                    let entry = &self.entries[i - 1];
                    i = entry.next.load(Relaxed);
                    Some((&entry.key, &entry.value))
                })
            })
    }
}

/// One immutable cache version. Readers retain their exact version across
/// invalidation. Conditional publication keeps late results from overwriting
/// a newer snapshot.
#[derive(Debug, Default)]
pub struct Snapshot<T>(arc_swap::ArcSwap<T>);

impl<T> Snapshot<T> {
    pub fn load(&self) -> std::sync::Arc<T> {
        self.0.load_full()
    }
    pub fn store(&self, next: T) {
        self.0.store(std::sync::Arc::new(next));
    }
    pub fn publish(&self, current: &std::sync::Arc<T>, next: T) -> bool {
        std::sync::Arc::ptr_eq(
            current,
            &self.0.compare_and_swap(current, std::sync::Arc::new(next)),
        )
    }
}
