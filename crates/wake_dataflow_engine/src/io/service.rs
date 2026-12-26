//! Portable syscall backend. Only these OS threads may block in std::fs.
//! Submission is a message send. There is no work stealing between I/O and CPU.
use crate::Signal;
use crossbeam_queue::SegQueue;
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
type Request = Box<dyn FnOnce() + Send>;
#[derive(Default)]
struct Inbox {
    requests: SegQueue<Request>,
    closed: AtomicBool,
    signal: Signal,
}
pub(crate) struct Service {
    inbox: Arc<Inbox>,
    pub capacity: usize,
}
impl Service {
    pub fn open(name: &str, capacity: usize) -> io::Result<Self> {
        if capacity == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "I/O capacity must be positive",
            ));
        }
        let service = Self {
            inbox: Arc::default(),
            capacity,
        };
        for index in 0..capacity {
            let inbox = service.inbox.clone();
            thread::Builder::new()
                .name(format!("{name}-{index}"))
                .spawn(move || {
                    loop {
                        let observed = inbox.signal.observe();
                        if let Some(call) = inbox.requests.pop() {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(call));
                        } else if inbox.closed.load(Ordering::Acquire) {
                            break;
                        } else {
                            inbox.signal.wait(observed);
                        }
                    }
                })?;
        }
        Ok(service)
    }
    pub fn submit(&self, request: Request) {
        self.inbox.requests.push(request);
        self.inbox.signal.notify(false);
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        // Owners release the shared service only after draining all replies.
        self.inbox.closed.store(true, Ordering::Release);
        self.inbox.signal.notify(true);
    }
}
