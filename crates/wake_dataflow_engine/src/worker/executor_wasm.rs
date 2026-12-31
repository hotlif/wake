//! Sequential execution inside the owning browser Worker. Compiler tasks and their identities
//! remain unchanged; this backend creates no OS threads and requires no shared WebAssembly memory.
use std::sync::{Arc, OnceLock};

pub struct Executor;

pub fn global_executor() -> Arc<Executor> {
    static GLOBAL: OnceLock<Arc<Executor>> = OnceLock::new();
    Arc::clone(GLOBAL.get_or_init(|| Arc::new(Executor)))
}

impl Executor {
    pub fn dispatch(&self, job: impl FnOnce() + Send + 'static) {
        job();
    }
    /// Run a dynamically expanding graph. Each completion can immediately
    /// unlock more work, regardless of the submission order. The driver owns
    /// readiness and deduplication, and workers never wait for their children.
    pub fn drive_ready<S, F, T>(
        &self,
        state: &mut S,
        mut next: impl FnMut(&mut S) -> Option<F>,
        mut complete: impl FnMut(&mut S, T),
    ) where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        while let Some(job) = next(state) {
            let value = {
                let _scope = super::context::Scope::enter();
                job()
            };
            complete(state, value);
        }
    }

    pub fn new(_num_threads: usize) -> Self {
        Self
    }
    pub fn with_default_threads() -> Self {
        Self
    }
    pub fn num_threads(&self) -> usize {
        1
    }
    /// There are no background workers in the sequential backend.
    pub fn idle_threads(&self) -> usize {
        0
    }
    pub fn parallel_produced<T, F>(&self, produce: impl FnOnce(&mut dyn FnMut(F))) -> Vec<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let mut out = Vec::new();
        produce(&mut |job: F| out.push(job()));
        out
    }
    pub fn parallel<T, F>(&self, jobs: Vec<F>) -> Vec<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        jobs.into_iter().map(|job| job()).collect()
    }
}
