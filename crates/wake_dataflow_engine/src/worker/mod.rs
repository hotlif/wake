//! Single-owner drivers and a shared pool for owned, independent jobs.
pub(crate) mod context;
#[cfg_attr(target_arch = "wasm32", path = "executor_wasm.rs")]
pub mod executor;
pub mod flow;
pub mod frontier;
mod ordered;
mod signal;
pub use executor::{Executor, global_executor};
pub use signal::Signal;

#[cfg(not(target_arch = "wasm32"))]
use crossbeam_queue::SegQueue;

/// A driver owns its actor exclusively. Workers receive only owned jobs,
/// and reply with values. A reply can make new work ready immediately.
pub trait Actor {
    type Message: Send + 'static;
    type Job: FnOnce() -> Self::Message + Send + 'static;
    fn next_job(&mut self) -> Option<Self::Job>;
    fn receive(&mut self, message: Self::Message);
}

impl Executor {
    pub fn drive_actor<A: Actor>(&self, actor: &mut A) {
        self.drive_ready(actor, A::next_job, A::receive)
    }
}

/// Internal completion mailbox. The driver tracks the exact number of
/// outstanding messages and drains them on unwind.
#[cfg(not(target_arch = "wasm32"))]
struct Mailbox<T> {
    messages: SegQueue<T>,
    signal: Signal,
}

#[cfg(not(target_arch = "wasm32"))]
impl<T> Mailbox<T> {
    fn new() -> Self {
        Self {
            messages: SegQueue::new(),
            signal: Signal::default(),
        }
    }
    fn send(&self, msg: T) {
        self.messages.push(msg);
        self.signal.notify(false);
    }
    fn receive(&self) -> T {
        loop {
            let epoch = self.signal.observe();
            if let Some(message) = self.messages.pop() {
                return message;
            }
            #[cfg(feature = "stage-profile")]
            let _wait = wake_common::progress::step("host-batch", String::new);
            self.signal.wait(epoch);
        }
    }
}
pub mod mailbox;
