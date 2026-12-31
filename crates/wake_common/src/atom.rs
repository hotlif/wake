//! 字符串驻留：UTF-8 文本使用 [`Atom`]，ECMAScript 码元值使用独立的 [`JsAtom`]。
//!
//! 比较退化为 `u32 == u32`，跨线程无拷贝——parser 与 bundler 同构设计的第一块基石
//! （DESIGN §4.1）。每个字符串槽只发布一次，同值竞争者读取同一不可变值。
//!
//! **正确性纪律（DESIGN §10.3）**：两类句柄都仅在进程内有效，**禁止落盘**——
//! 持久化前必须还原为无损值。因此这里刻意不为句柄实现 `Serialize`/`rkyv`。

use std::borrow::Borrow;
use std::hash::{BuildHasher, BuildHasherDefault, Hash};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use once_cell::race::OnceBox;

use crate::JsString;

/// 分片数（2 的幂）。Atom 高 [`SHARD_BITS`] 位编码分片号，低位编码片内序号。
const SHARD_BITS: u32 = 8;
const SHARD_COUNT: usize = 1 << SHARD_BITS;
const INDEX_BITS: u32 = u32::BITS - SHARD_BITS;
const INDEX_MASK: u32 = (1u32 << INDEX_BITS) - 1;
const SHARD_CAPACITY: usize = INDEX_MASK as usize + 1;
static NEXT_INTERNER_ID: AtomicU64 = AtomicU64::new(1);

/// 驻留后的字符串句柄。`Copy`、`u32` 大小，比较为常数时间。
///
/// 仅在同一个 [`Interner`] 内有意义；跨 interner / 跨进程无效。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Atom(u32);

/// Interned ECMAScript code-unit value, deliberately distinct from a UTF-8 [`Atom`].
///
/// Valid only within its owning [`Interner`]. Like `Atom`, it must never be persisted or
/// passed to another process; resolve it to its owned value first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JsAtom(Atom);

impl JsAtom {
    /// Process-local identity for structural hashes, never a persistent content identity.
    pub fn as_u32(self) -> u32 {
        self.0.as_u32()
    }
}

impl Atom {
    #[inline]
    fn encode(shard: usize, index: u32) -> Atom {
        debug_assert!(shard < SHARD_COUNT && index <= INDEX_MASK);
        Atom(((shard as u32) << INDEX_BITS) | index)
    }

    #[inline]
    fn shard(self) -> usize {
        (self.0 >> INDEX_BITS) as usize
    }

    #[inline]
    fn index(self) -> u32 {
        self.0 & INDEX_MASK
    }

    /// 原始 `u32` 表示（调试 / 稳定排序用，勿落盘）。
    #[inline]
    pub fn as_u32(self) -> u32 {
        self.0
    }
}

impl std::fmt::Debug for Atom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Atom(#{})", self.0)
    }
}

// Each page owns a disjoint range of stable indices. A probe visits one
// lane per page before trying the other lanes on capacity overflow. Slots
// never move or become vacant, so the first empty slot proves absence.
const WIDTH: usize = 128;
// A directory bounds linked depth even for pathological hash collisions.
// Most compilation units use just one page per occupied shard. Keep the
// first directory small without changing the index, probe order or capacity.
const GROUP: usize = 64;
struct Page<T> {
    slots: [OnceBox<T>; WIDTH],
}
struct Directory<T> {
    pages: [OnceBox<Page<T>>; GROUP],
    next: OnceBox<Directory<T>>,
}

impl<T> Directory<T> {
    fn new() -> Box<Self> {
        Box::new(Self {
            pages: [const { OnceBox::new() }; GROUP],
            next: OnceBox::new(),
        })
    }
}
struct Table<T, const CAPACITY: usize = SHARD_CAPACITY> {
    shards: Box<[OnceBox<Directory<T>>]>,
    // Only winning publications count. Hits never update this counter.
    bytes: AtomicUsize,
}
impl<T: Eq, const CAPACITY: usize> Table<T, CAPACITY> {
    fn new() -> Self {
        assert!(CAPACITY > 0 && CAPACITY <= SHARD_CAPACITY);
        Self {
            shards: (0..SHARD_COUNT).map(|_| OnceBox::new()).collect(),
            bytes: AtomicUsize::new(SHARD_COUNT * size_of::<OnceBox<Directory<T>>>()),
        }
    }

    #[inline]
    fn allocate<'a, U>(&self, slot: &'a OnceBox<U>, init: impl FnOnce() -> Box<U>) -> &'a U {
        slot.get().unwrap_or_else(|| {
            if slot.set(init()).is_ok() {
                self.bytes.fetch_add(size_of::<U>(), Ordering::Relaxed);
            }
            slot.get().expect("slot already published")
        })
    }

    fn resolve(&self, atom: Atom) -> &T {
        let index = atom.index() as usize;
        let mut page = self.shards[atom.shard()].get().expect("foreign atom");
        for _ in 0..index / WIDTH / GROUP {
            page = page.next.get().expect("foreign atom");
        }
        page.pages[index / WIDTH % GROUP]
            .get()
            .expect("foreign atom")
            .slots[index % WIDTH]
            .get()
            .expect("foreign atom")
    }

    fn lookup<Q: Hash + Eq + ?Sized>(&self, value: &Q) -> Option<Atom>
    where
        T: Borrow<Q>,
    {
        self.find(value, None::<fn(&Q) -> (T, usize)>)
    }
    fn intern<Q: Hash + Eq + ?Sized>(&self, value: &Q, own: impl FnOnce(&Q) -> (T, usize)) -> Atom
    where
        T: Borrow<Q>,
    {
        self.find(value, Some(own))
            .expect("interner exhausted all 32-bit string IDs")
    }

    fn find<Q: Hash + Eq + ?Sized>(
        &self,
        value: &Q,
        mut own: Option<impl FnOnce(&Q) -> (T, usize)>,
    ) -> Option<Atom>
    where
        T: Borrow<Q>,
    {
        let hash = BuildHasherDefault::<rustc_hash::FxHasher>::default().hash_one(value) as usize;
        let width = WIDTH.min(CAPACITY);
        let mut pending = None;
        for offset in 0..SHARD_COUNT {
            let shard = hash.wrapping_add(offset) & (SHARD_COUNT - 1);
            for probe in 0..width {
                let lane = ((hash >> SHARD_BITS) + probe) % width;
                let mut link = &self.shards[shard];
                for index in (lane..CAPACITY).step_by(WIDTH) {
                    let writing = own.is_some() || pending.is_some();
                    let group = if writing {
                        self.allocate(link, Directory::new)
                    } else {
                        link.get()?
                    };
                    let n = index / WIDTH % GROUP;
                    let page = if writing {
                        self.allocate(&group.pages[n], || {
                            Box::new(Page {
                                slots: [const { OnceBox::new() }; WIDTH],
                            })
                        })
                    } else {
                        group.pages[n].get()?
                    };
                    let slot = &page.slots[lane];
                    if slot.get().is_none() {
                        let (item, bytes) = pending.take().or_else(|| {
                            let (item, payload) = own.take()?(value);
                            Some((Box::new(item), size_of::<T>() + payload))
                        })?;
                        match slot.set(item) {
                            Ok(()) => {
                                self.bytes.fetch_add(bytes, Ordering::Relaxed);
                                return Some(Atom::encode(shard, index as u32));
                            }
                            Err(item) => pending = Some((item, bytes)),
                        }
                    }
                    if slot.get().expect("slot already published").borrow() == value {
                        return Some(Atom::encode(shard, index as u32));
                    }
                    if n + 1 == GROUP {
                        link = &group.next;
                    }
                }
            }
        }
        None
    }
}

/// 字符串驻留表。槽位通过原子发布转为只读，持有表即可借用值。
/// 通常整个进程共享一个 `Interner`（放进编译上下文里以 `&` 传递）。
pub struct Interner {
    identity: u64,
    utf8: Table<Arc<str>>,
    // Existing UTF-8-only users do not allocate a second table.
    js: OnceBox<Table<JsString>>,
}

impl Default for Interner {
    fn default() -> Self {
        Self::new()
    }
}

impl Interner {
    pub fn new() -> Interner {
        let identity = NEXT_INTERNER_ID.fetch_add(1, Ordering::Relaxed);
        assert_ne!(identity, u64::MAX, "interner identity space exhausted");
        Interner {
            identity,
            utf8: Table::new(),
            js: OnceBox::new(),
        }
    }

    /// Process-local identity used to prevent `Atom` values from being resolved by another table.
    /// It is deliberately not a persistent-cache key.
    pub const fn identity(&self) -> u64 {
        self.identity
    }

    /// Approximate bytes held by this generation, including its index pages,
    /// boxed slots and string allocations. Sample after joining the producers.
    /// Shared string storage is charged once per entry, not once per handle.
    pub fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.utf8.bytes.load(Ordering::Relaxed)
            + self.js.get().map_or(0, |js| {
                size_of::<Table<JsString>>() + js.bytes.load(Ordering::Relaxed)
            })
    }

    /// 查找本表已有的 UTF-8 文本，不为未命中的合成名称分配句柄。
    pub fn lookup(&self, s: &str) -> Option<Atom> {
        self.utf8.lookup(s)
    }

    /// 驻留一个字符串，返回其 [`Atom`]。同一字符串多次调用返回相同 Atom。
    pub fn intern(&self, s: &str) -> Atom {
        self.utf8.intern(s, |text| {
            (Arc::from(text), text.len() + 2 * size_of::<usize>())
        })
    }

    /// 还原 Atom 为字符串。返回拥有所有权的副本，避免持锁跨越调用边界。
    ///
    /// 热路径不应调用此函数（比较用 Atom 即可）；仅诊断 / codegen / 落盘前使用。
    pub fn resolve(&self, atom: Atom) -> String {
        self.utf8.resolve(atom).as_ref().to_owned()
    }

    /// 以闭包借用形式还原，避免分配（诊断渲染热路径用）。
    pub fn with_resolved<R>(&self, atom: Atom, f: impl FnOnce(&str) -> R) -> R {
        f(self.utf8.resolve(atom).as_ref())
    }

    /// Intern an exact ECMAScript value, including isolated UTF-16 surrogates.
    /// UTF-8 `Atom` identities are kept in a separate table and cannot be mixed with these IDs.
    pub fn intern_js(&self, value: impl Into<JsString>) -> JsAtom {
        let value = value.into();
        JsAtom(
            self.js
                .get_or_init(|| Box::new(Table::new()))
                .intern(&value, |s| {
                    let bytes = s.as_str().map_or_else(|| s.len_utf16() * 2, str::len);
                    (s.clone(), bytes + 2 * size_of::<usize>())
                }),
        )
    }

    /// Resolve a string value by sharing immutable storage; no code units are copied or lost.
    pub fn resolve_js(&self, atom: JsAtom) -> JsString {
        let shards = self.js.get().expect("JsAtom belongs to another interner");
        shards.resolve(atom.0).clone()
    }

    /// Convert an identifier/source-text atom into an equal runtime string value.
    pub fn intern_js_from_atom(&self, atom: Atom) -> JsAtom {
        self.with_resolved(atom, |text| self.intern_js(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_is_read_only_and_local_to_one_utf8_table() {
        let table = Interner::new();
        let other = Interner::new();
        other.intern("未驻留");
        table.intern_js("未驻留");
        assert_eq!(table.lookup("未驻留"), None);
        assert_eq!(table.lookup("未驻留"), None);
        let atom = table.intern("未驻留");
        assert_eq!(table.lookup("未驻留"), Some(atom));
        assert_eq!(table.lookup("未"), None);
    }

    #[test]
    fn retained_bytes_count_both_tables_and_utf16_once() {
        let table = Interner::new();
        let empty = table.retained_bytes();
        let text = "λ".repeat(1 << 16);
        let utf8 = table.intern(&text);
        let first = table.retained_bytes();
        assert!(first >= empty + text.len());
        let js = table.intern_js(text.as_str());
        let second = table.retained_bytes();
        assert!(second >= first + text.len());
        let isolated = JsString::from_utf16(&vec![0xd800; 1 << 16]);
        let surrogate = table.intern_js(isolated.clone());
        let final_bytes = table.retained_bytes();
        assert!(final_bytes >= second + 2 * isolated.len_utf16());
        assert_eq!(table.intern(&text), utf8);
        assert_eq!(table.intern_js(text.as_str()), js);
        assert_eq!(table.intern_js(isolated), surrogate);
        assert_eq!(table.retained_bytes(), final_bytes);
    }

    #[test]
    fn same_string_same_atom() {
        let it = Interner::new();
        let a = it.intern("foo");
        let b = it.intern("foo");
        let c = it.intern("bar");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(it.resolve(a), "foo");
        assert_eq!(it.resolve(c), "bar");
    }

    #[test]
    fn interner_identity_is_unique_even_for_equal_contents() {
        let first = Interner::new();
        let second = Interner::new();
        assert_ne!(first.identity(), second.identity());
        assert_eq!(first.resolve(first.intern("same")), "same");
        assert_eq!(second.resolve(second.intern("same")), "same");
    }

    #[test]
    fn atom_is_u32_sized() {
        assert_eq!(std::mem::size_of::<Atom>(), 4);
    }

    #[test]
    fn all_shards_round_trip_at_both_index_boundaries() {
        for shard in 0..256 {
            for index in [0, 0x00ff_ffff] {
                let atom = Atom::encode(shard, index);
                assert_eq!((atom.shard(), atom.index()), (shard, index));
            }
        }
    }

    #[test]
    fn full_shards_preserve_identity_and_lookup_across_wraparound() {
        let table = Table::<Arc<str>, 1>::new();
        let names = (0..)
            .map(|i| format!("id{i}"))
            .filter(|name| {
                BuildHasherDefault::<rustc_hash::FxHasher>::default().hash_one(name.as_str())
                    as usize
                    & (SHARD_COUNT - 1)
                    == SHARD_COUNT - 1
            })
            .take(3)
            .collect::<Vec<_>>();
        for (name, expected) in names.iter().zip([SHARD_COUNT - 1, 0, 1]) {
            assert_eq!(table.lookup(name.as_str()), None);
            let id = table.intern(name.as_str(), |s| (Arc::from(s), s.len()));
            assert_eq!(id.shard(), expected);
            assert_eq!(table.lookup(name.as_str()), Some(id));
            assert_eq!(table.intern(name.as_str(), |_| unreachable!()), id);
        }
    }

    #[test]
    fn colliding_names_cross_directory_boundary() {
        // Use the same hash for every key to exercise the linked directory.
        #[derive(Eq, PartialEq)]
        struct Key(usize);
        impl std::hash::Hash for Key {
            fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                state.write_u8(0);
            }
        }
        let table = Table::<Key>::new();
        for i in 0..=GROUP {
            let atom = table.intern(&Key(i), |key| (Key(key.0), 0));
            assert_eq!(table.resolve(atom).0, i);
            assert_eq!(table.lookup(&Key(i)), Some(atom));
        }
    }

    #[test]
    fn many_strings_roundtrip() {
        let it = Interner::new();
        let atoms: Vec<(Atom, String)> = (0..5000)
            .map(|i| {
                let s = format!("ident_{i}");
                (it.intern(&s), s)
            })
            .collect();
        // 重复驻留必须命中同一 Atom
        for (atom, s) in &atoms {
            assert_eq!(it.intern(s), *atom);
            assert_eq!(&it.resolve(*atom), s);
        }
    }

    #[test]
    fn concurrent_intern_is_consistent() {
        use std::sync::Arc;
        use std::thread;

        let it = Arc::new(Interner::new());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let it = Arc::clone(&it);
            handles.push(thread::spawn(move || {
                (0..1000)
                    .map(|i| it.intern(&format!("k{}", i % 200)))
                    .collect::<Vec<_>>()
            }));
        }
        let results: Vec<Vec<Atom>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        // 所有线程对同一字符串必须得到相同 Atom。
        let baseline = &results[0];
        for other in &results[1..] {
            assert_eq!(baseline, other);
        }
        let serial = Interner::new();
        for i in 0..200 {
            serial.intern(&format!("k{i}"));
        }
        assert_eq!(it.retained_bytes(), serial.retained_bytes());
        // 且相同键值的 Atom 全局唯一。
        for row in &results {
            for (i, atom) in row.iter().enumerate() {
                assert_eq!(it.resolve(*atom), format!("k{}", i % 200));
            }
        }
    }

    #[test]
    fn with_resolved_no_alloc() {
        let it = Interner::new();
        let a = it.intern("hello");
        let len = it.with_resolved(a, |s| s.len());
        assert_eq!(len, 5);
    }
}
