//! Ordered publication with bounded worker inputs. Only the driver touches
//! the producer state. No worker depends on a later job or waits for a commit.
use crate::Executor;
use std::collections::VecDeque;

impl Executor {
    /// Prepare at most `limit` uncommitted jobs. The caller can borrow mutable
    /// state during both preparation and commit. Only owned work enters the pool.
    pub fn ordered_window<I, S, F, T>(
        &self,
        items: impl IntoIterator<Item = I>,
        limit: usize,
        state: &mut S,
        mut prepare: impl FnMut(&mut S, &I) -> F,
        mut commit: impl FnMut(&mut S, I, T),
    ) where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        super::context::assert_host();
        assert!(limit > 0);
        let mut items = items.into_iter();
        if self.num_threads() <= 1 {
            for item in items {
                let job = prepare(state, &item);
                let result = {
                    let _scope = super::context::Scope::enter();
                    job()
                };
                commit(state, item, result);
            }
            return;
        }
        self.fan_out(|submit| {
            let mut pending = VecDeque::new();
            loop {
                while pending.len() < limit {
                    let Some(item) = items.next() else { break };
                    let job = prepare(state, &item);
                    let (send, receive) = crate::mailbox::bounded(1);
                    pending.push_back((item, receive));
                    submit(move || {
                        let _ = send.send(job());
                    });
                }
                let Some((item, receive)) = pending.pop_front() else {
                    break;
                };
                let value = {
                    #[cfg(feature = "stage-profile")]
                    let _wait = wake_common::progress::step("host-ordered", String::new);
                    receive
                        .recv()
                        .expect("worker stopped before publishing result")
                };
                commit(state, item, value);
            }
        });
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    #[test]
    fn expansion_handles_empty_graphs_and_panics_without_losing_a_worker() {
        let exec = Executor::new(2);
        let mut jobs = vec![3u32];
        exec.drive_ready(
            &mut jobs,
            |jobs| jobs.pop().map(|i| move || i),
            |jobs, i| {
                if i > 0 {
                    jobs.push(i - 1)
                }
            },
        );
        assert!(jobs.is_empty());
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exec.drive_ready(
                &mut Some(1),
                |state| state.take().map(|_| || panic!("worker")),
                |_, _: ()| unreachable!(),
            );
        }));
        assert!(panic.is_err());
        assert_eq!(exec.parallel(vec![|| 42]), [42]);
    }

    #[test]
    fn bounded_in_flight_and_ordered_even_when_second_finishes_first() {
        let (send, recv) = std::sync::mpsc::channel();
        let mut wait = Some(recv);
        let mut state = (0, Vec::new());
        Executor::new(2).ordered_window(
            0..33,
            2,
            &mut state,
            |(count, _), &i| {
                *count += 1;
                assert!(*count <= 2);
                let gate = wait.take();
                let send = send.clone();
                move || {
                    if let Some(rx) = gate {
                        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                    } else if i == 1 {
                        send.send(()).unwrap();
                    }
                    i * 2
                }
            },
            |(count, output), i, result| {
                *count -= 1;
                assert_eq!(i, output.len());
                output.push(result);
            },
        );
        assert_eq!(state, (0, (0..33).map(|i| i * 2).collect()));
    }
}
