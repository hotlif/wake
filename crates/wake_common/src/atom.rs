//! 字符串驻留：UTF-8 文本使用 [`Atom`]，ECMAScript 码元值使用独立的 [`JsAtom`]。
//!
//! 比较退化为 `u32 == u32`，跨线程无拷贝——parser 与 bundler 同构设计的第一块基石
//! （DESIGN §4.1）。分片锁 + `FxHashMap` 降低 Scan 阶段全线程高频写的竞争。
//!
//! **正确性纪律（DESIGN §10.3）**：两类句柄都仅在进程内有效，**禁止落盘**——
//! 持久化前必须还原为无损值。因此这里刻意不为句柄实现 `Serialize`/`rkyv`。

use std::borrow::Borrow;
use std::hash::{BuildHasher, BuildHasherDefault, Hash};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use rustc_hash::FxHashMap;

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

#[derive(Default)]
struct Shard<T> {
    map: FxHashMap<T, u32>,
    store: Vec<T>,
}

struct Table<T, const CAPACITY: usize = SHARD_CAPACITY> {
    shards: Box<[RwLock<Shard<T>>]>,
}

impl<T: Clone + Hash + Eq + Default, const CAPACITY: usize> Table<T, CAPACITY> {
    fn new() -> Self {
        assert!(CAPACITY > 0 && CAPACITY <= SHARD_CAPACITY);
        Self {
            shards: (0..SHARD_COUNT)
                .map(|_| RwLock::new(Shard::default()))
                .collect(),
        }
    }

    // 片内索引用尽时才探测下一片。表只追加，满片永不腾空，故查找遇到第一处
    // 未满的分片即可停止。每次只持有一把锁，溢出不会改变既有句柄的含义。
    #[inline]
    fn candidates<Q: Hash + ?Sized>(&self, value: &Q) -> impl Iterator<Item = usize> {
        let h = BuildHasherDefault::<rustc_hash::FxHasher>::default().hash_one(value);
        (0..SHARD_COUNT).map(move |i| (h as usize).wrapping_add(i) & (SHARD_COUNT - 1))
    }

    fn lookup<Q: Hash + Eq + ?Sized>(&self, value: &Q) -> Option<Atom>
    where
        T: Borrow<Q>,
    {
        for id in self.candidates(value) {
            let shard = self.shards[id].read().unwrap();
            if let Some(&index) = shard.map.get(value) {
                return Some(Atom::encode(id, index));
            }
            if shard.store.len() < CAPACITY {
                break;
            }
        }
        None
    }

    fn intern<Q: Hash + Eq + ?Sized>(&self, value: &Q, own: impl FnOnce(&Q) -> T) -> Atom
    where
        T: Borrow<Q>,
    {
        for id in self.candidates(value) {
            {
                let shard = self.shards[id].read().unwrap();
                if let Some(&index) = shard.map.get(value) {
                    return Atom::encode(id, index);
                }
                if shard.store.len() == CAPACITY {
                    continue;
                }
            }
            // 等待写锁期间可能已有线程插入该值，或用掉了片内最后一个序号。
            let mut shard = self.shards[id].write().unwrap();
            if let Some(&index) = shard.map.get(value) {
                return Atom::encode(id, index);
            }
            let index = shard.store.len();
            if index < CAPACITY {
                let owned = own(value);
                shard.store.push(owned.clone());
                shard.map.insert(owned, index as u32);
                return Atom::encode(id, index as u32);
            }
        }
        panic!("interner exhausted all 32-bit string IDs")
    }
}

/// 字符串驻留表。分片锁，`intern` 无需全局锁；`resolve` 只锁对应分片。
///
/// 通常整个进程共享一个 `Interner`（放进编译上下文里以 `&` 传递）。
pub struct Interner {
    identity: u64,
    utf8: Table<Arc<str>>,
    // Existing UTF-8-only users do not allocate a second table.
    js: OnceLock<Table<JsString>>,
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
            js: OnceLock::new(),
        }
    }

    /// Process-local identity used to prevent `Atom` values from being resolved by another table.
    /// It is deliberately not a persistent-cache key.
    pub const fn identity(&self) -> u64 {
        self.identity
    }

    /// 查找本表已有的 UTF-8 文本，不为未命中的合成名称分配句柄。
    pub fn lookup(&self, s: &str) -> Option<Atom> {
        self.utf8.lookup(s)
    }

    /// 驻留一个字符串，返回其 [`Atom`]。同一字符串多次调用返回相同 Atom。
    pub fn intern(&self, s: &str) -> Atom {
        self.utf8.intern(s, |text| Arc::from(text))
    }

    /// 还原 Atom 为字符串。返回拥有所有权的副本，避免持锁跨越调用边界。
    ///
    /// 热路径不应调用此函数（比较用 Atom 即可）；仅诊断 / codegen / 落盘前使用。
    pub fn resolve(&self, atom: Atom) -> String {
        let shard = self.utf8.shards[atom.shard()].read().unwrap();
        shard.store[atom.index() as usize].as_ref().to_owned()
    }

    /// 以闭包借用形式还原，避免分配（诊断渲染热路径用）。
    pub fn with_resolved<R>(&self, atom: Atom, f: impl FnOnce(&str) -> R) -> R {
        let shard = self.utf8.shards[atom.shard()].read().unwrap();
        f(shard.store[atom.index() as usize].as_ref())
    }

    /// Intern an exact ECMAScript value, including isolated UTF-16 surrogates.
    /// UTF-8 `Atom` identities are kept in a separate table and cannot be mixed with these IDs.
    pub fn intern_js(&self, value: impl Into<JsString>) -> JsAtom {
        let value = value.into();
        JsAtom(self.js.get_or_init(Table::new).intern(&value, Clone::clone))
    }

    /// Resolve a string value by sharing immutable storage; no code units are copied or lost.
    pub fn resolve_js(&self, atom: JsAtom) -> JsString {
        let shards = self.js.get().expect("JsAtom belongs to another interner");
        let shard = shards.shards[atom.0.shard()].read().unwrap();
        shard.store[atom.0.index() as usize].clone()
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
            .filter(|name| table.candidates(name.as_str()).next() == Some(SHARD_COUNT - 1))
            .take(3)
            .collect::<Vec<_>>();
        for (name, expected) in names.iter().zip([SHARD_COUNT - 1, 0, 1]) {
            assert_eq!(table.lookup(name.as_str()), None);
            let id = table.intern(name.as_str(), |s| Arc::from(s));
            assert_eq!(id.shard(), expected);
            assert_eq!(table.lookup(name.as_str()), Some(id));
            assert_eq!(table.intern(name.as_str(), |_| unreachable!()), id);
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
