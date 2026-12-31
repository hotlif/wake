//! Process-wide counters for an isolated stage-profile run (including worker threads).
//! Use one foreground session per process. Normal builds contain no counter updates.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

macro_rules! counters {
    ($($field:ident),* $(,)?)=>{
        #[derive(Default,Debug,Clone,Copy)]
        pub struct WorkSample {$(pub $field:u64,)*}
        $(pub(crate) fn $field(n:usize){ $field::VALUE.fetch_add(n as u64,Relaxed); }
         mod $field {pub(super) static VALUE:super::AtomicU64=super::AtomicU64::new(0);})*
        /// Drain after a completed request and before submitting the next one.
        pub fn take()->WorkSample{ WorkSample{$($field:$field::VALUE.swap(0,Relaxed),)*} }
    }
}
counters!(
    read_bytes,
    parsed,
    parsed_edges,
    link_lookups,
    factory_bytes,
    assembled_bytes,
    copied_bytes,
    compile_ns,
    publish_ns
);

use std::{cell::RefCell, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckAction {
    Evaluated,
    Reused,
    /// The parser already provided a leaf summary, or checking is disabled.
    NoLinkedCheck,
}

#[derive(Debug)]
pub struct TypeStep {
    pub path: PathBuf,
    pub dependencies: Vec<PathBuf>,
    pub cyclic: bool,
    pub action: CheckAction,
}

thread_local! {
    static TRACE: RefCell<Option<Vec<TypeStep>>>=const{RefCell::new(None)};
}

/// Capture dependency order, repeated SCC visits, and stopping points on
/// the driver thread. Scope is restored even if the build panics.
pub fn trace_types<T>(run: impl FnOnce() -> T) -> (T, Vec<TypeStep>) {
    struct Restore(Option<Vec<TypeStep>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TRACE.set(self.0.take());
        }
    }
    let _previous = Restore(TRACE.replace(Some(Vec::new())));
    (run(), TRACE.take().unwrap())
}

pub(crate) fn type_step(step: impl FnOnce() -> TypeStep) {
    TRACE.with_borrow_mut(|steps| {
        if let Some(steps) = steps {
            steps.push(step());
        }
    });
}
