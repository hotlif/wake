//! Optional benchmark hooks. Only the fixed operation name crosses a task
//! boundary. Accounting and platform clocks belong to the benchmark driver.
use std::{cell::Cell, sync::OnceLock};

type Observer = fn(Option<&'static str>, bool);
static OBSERVER: OnceLock<Observer> = OnceLock::new();
thread_local! {
    static ACTIVE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Receive the currently executing operation on entry and restoration.
/// Callbacks must not unwind, allocate, or invoke progress instrumentation.
pub fn install(observer: Observer) {
    OBSERVER
        .set(observer)
        .expect("profile observer already installed");
}

pub(super) fn current() -> Option<&'static str> {
    ACTIVE.get()
}

pub(super) struct Scope(Option<&'static str>);

impl Scope {
    pub(super) fn enter(next: Option<&'static str>) -> Self {
        let previous = ACTIVE.replace(next);
        if let Some(observe) = OBSERVER.get() {
            observe(next, true);
        }
        Self(previous)
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.set(self.0);
        if let Some(observe) = OBSERVER.get() {
            observe(self.0, false);
        }
    }
}
