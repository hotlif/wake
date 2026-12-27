//! Legacy synchronous callers may still collect a batch. Dataflow kernels
//! and event observers must return to their owner without collecting work.
use std::cell::Cell;
thread_local! {static ACTIVE:Cell<bool>=const {Cell::new(false)};}
pub(crate) struct Scope(bool);
impl Scope {
    pub(crate) fn enter() -> Self {
        Self(ACTIVE.replace(true))
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.set(self.0);
    }
}
pub(crate) fn assert_host() {
    assert!(
        !ACTIVE.get(),
        "blocking operation in Dataflow task: use an input edge or reply port"
    );
}

pub(crate) fn active() -> bool {
    ACTIVE.get()
}
