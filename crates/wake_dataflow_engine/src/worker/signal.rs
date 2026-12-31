//! An epoch separates an empty search from sleeping. The waiter advertises
//! itself before rechecking the epoch. SeqCst forbids both sides missing
//! each other. No queue or task ownership is held while parked.
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

// Use typed futex arguments. Passing &AtomicU32 through a variadic
// syscall (atomic-wait 1.1) violates the Linux ABI checked by Miri.
#[cfg(any(target_os = "linux", target_os = "android"))]
mod platform {
    use super::*;

    fn futex(epoch: &AtomicU32, operation: libc::c_int, value: u32) {
        // SAFETY: The aligned atomic lives throughout the syscall. WAIT and
        // WAKE take a u32 pointer, never retain it, and need no second address.
        // A changed epoch or interrupted wait returns to the caller's check.
        unsafe {
            libc::syscall(
                libc::SYS_futex,
                epoch.as_ptr(),
                operation | libc::FUTEX_PRIVATE_FLAG,
                value,
                std::ptr::null::<libc::timespec>(),
            );
        }
    }
    pub fn wait(epoch: &AtomicU32, observed: u32) {
        futex(epoch, libc::FUTEX_WAIT, observed);
    }
    pub fn wake_one(epoch: &AtomicU32) {
        futex(epoch, libc::FUTEX_WAKE, 1);
    }
    pub fn wake_all(epoch: &AtomicU32) {
        futex(epoch, libc::FUTEX_WAKE, i32::MAX as u32);
    }
}

#[cfg(any(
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
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn sleepers(&self) -> usize {
        self.sleepers.load(std::sync::atomic::Ordering::Relaxed) as usize
    }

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
