#![cfg_attr(
    any(not(feature = "parallel"), target_arch = "wasm32"),
    allow(dead_code)
)]
//! Exact, typed value identity. A hash collision must never merge computations.
use crate::plan::Value;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::atomic::{AtomicUsize, Ordering},
};
type Equal = fn(&Value, &Value) -> bool;
pub(crate) type CopyValue = fn(&Value) -> Value;
#[derive(Clone)]
pub(crate) struct Pure {
    pub id: usize,
    pub key: fn(usize, &Value) -> Key,
    pub duplicate: CopyValue,
}
static NEXT: AtomicUsize = AtomicUsize::new(1);
impl Pure {
    pub(crate) fn distinct(&self) -> Self {
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            ..self.clone()
        }
    }
    pub fn new<I: crate::Frozen + Eq + Hash + Clone, O: crate::Frozen + Clone>() -> Self {
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            key: |stage, v| {
                let input = v.downcast_ref::<I>().unwrap();
                let mut hash = DefaultHasher::new();
                input.hash(&mut hash);
                Key(std::rc::Rc::new(Identity {
                    stage,
                    digest: hash.finish(),
                    value: Value::new(input.clone()),
                    equal: |a, b| a.downcast_ref::<I>() == b.downcast_ref::<I>(),
                }))
            },
            duplicate: |v| Value::new(v.downcast_ref::<O>().unwrap().clone()),
        }
    }
}
struct Identity {
    stage: usize,
    digest: u64,
    value: Value,
    equal: Equal,
}
#[derive(Clone)]
pub(crate) struct Key(std::rc::Rc<Identity>);
impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.stage.hash(state);
        self.0.digest.hash(state)
    }
}
impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.0.stage == other.0.stage
            && self.0.digest == other.0.digest
            && (self.0.equal)(&self.0.value, &other.0.value)
    }
}
impl Eq for Key {}
