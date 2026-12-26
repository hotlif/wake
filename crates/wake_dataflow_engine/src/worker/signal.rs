//! An epoch separates an empty search from sleeping. The waiter advertises
//! itself before rechecking the epoch. SeqCst forbids both sides missing
//! each other. No queue or task ownership is held while parked.
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "watchos",
    target_os = "freebsd",
    windows
))]
use atomic_wait as platform;

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    target_os = "watchos",
    target_os = "freebsd",
    windows
)))]
mod platform {
    use super::*;
    pub fn wait(_: &AtomicU32, _: u32) {
        std::thread::yield_now();
    }
    pub fn wake_one(_: &AtomicU32) {}
    pub fn wake_all(_: &AtomicU32) {}
}

#[derive(Default)]
pub struct Signal {
    epoch: AtomicU32,
    sleepers: AtomicU32,
}

impl Signal {
    pub fn observe(&self) -> u32 {
        self.epoch.load(SeqCst)
    }
    pub fn wait(&self, observed: u32) {
        super::context::assert_host();
        self.sleepers.fetch_add(1, SeqCst);
        if self.observe() == observed {
            platform::wait(&self.epoch, observed);
        }
        self.sleepers.fetch_sub(1, SeqCst);
    }
    pub fn notify(&self, all: bool) {
        self.epoch.fetch_add(1, SeqCst);
        if self.sleepers.load(SeqCst) != 0 {
            if all {
                platform::wake_all(&self.epoch)
            } else {
                platform::wake_one(&self.epoch)
            }
        }
    }
}
