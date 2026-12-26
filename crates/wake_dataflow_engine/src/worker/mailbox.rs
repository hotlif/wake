//! Bounded, single-producer/single-consumer handoff. Only the owner and
//! publisher can park. A cancelled peer always wakes the other endpoint.
use crate::Signal;
use crossbeam_queue::ArrayQueue;
use std::sync::{
    Arc,
    atomic::{
        AtomicBool,
        Ordering::{Acquire, Release},
    },
};

struct Channel<T> {
    messages: ArrayQueue<T>,
    readable: Signal,
    writable: Signal,
    closed: AtomicBool,
}
pub struct Sender<T>(Arc<Channel<T>>);
pub struct Receiver<T>(Arc<Channel<T>>);

pub fn bounded<T>(capacity: usize) -> (Sender<T>, Receiver<T>) {
    let queue = Arc::new(Channel {
        messages: ArrayQueue::new(capacity),
        readable: Signal::default(),
        writable: Signal::default(),
        closed: AtomicBool::new(false),
    });
    (Sender(queue.clone()), Receiver(queue))
}
impl<T> Sender<T> {
    pub fn send(&self, mut value: T) -> Result<(), T> {
        loop {
            let epoch = self.0.writable.observe();
            if self.0.closed.load(Acquire) {
                return Err(value);
            }
            match self.0.messages.push(value) {
                Ok(()) => {
                    self.0.readable.notify(false);
                    return Ok(());
                }
                Err(v) => value = v,
            }
            self.0.writable.wait(epoch);
        }
    }
}
impl<T> Receiver<T> {
    pub fn recv(&self) -> Option<T> {
        loop {
            let epoch = self.0.readable.observe();
            let closed = self.0.closed.load(Acquire);
            if let Some(v) = self.0.messages.pop() {
                self.0.writable.notify(false);
                return Some(v);
            }
            if closed {
                return None;
            }
            self.0.readable.wait(epoch);
        }
    }
}
impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        self.0.closed.store(true, Release);
        self.0.readable.notify(true);
    }
}
impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.0.closed.store(true, Release);
        self.0.writable.notify(true);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnect_keeps_final_batch_and_releases_full_producer() {
        let (s, r) = bounded(1);
        s.send(1).unwrap();
        drop(s);
        assert_eq!(r.recv(), Some(1));
        assert_eq!(r.recv(), None);
        let (s, r) = bounded(1);
        s.send(1).unwrap();
        std::thread::scope(|scope| {
            let result = scope.spawn(move || s.send(2));
            drop(r);
            assert_eq!(result.join().unwrap(), Err(2));
        });
    }
}
