#![cfg(feature = "parallel")]
#![cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc;
use std::time::Duration;
use wake_dataflow_engine::{Dataflow, Engine, Event, Task};
struct Double;
impl Task for Double {
    type Input = u64;
    type Output = u64;
    type Error = &'static str;
    fn execute(&self, n: u64) -> Result<u64, Self::Error> {
        n.checked_mul(2).ok_or("overflow")
    }
}
#[test]
fn typed_submission() {
    let plan = Dataflow::new("math").task(Double).compile();
    let engine = Engine::builder().workers(1).build().unwrap();
    let (tx, rx) = mpsc::channel();
    engine.submit(&plan, 21, move |e| tx.send(e).unwrap());
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        Event::Finished(Ok(42))
    ));
}

#[test]
fn correlation_survives_error_and_success() {
    use wake_dataflow_engine::{Failure, Message};
    let flow = Dataflow::new("math").task(Double).compile();
    let engine = Engine::new(2);
    let (tx, rx) = mpsc::channel();
    for (key, input) in [(17, 4), (23, u64::MAX)] {
        let tx = tx.clone();
        engine.submit_message(&flow, Message::new(key, input), move |reply| {
            tx.send(reply).unwrap()
        });
    }
    let mut keys = vec![];
    for _ in 0..2 {
        let message = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        keys.push(message.correlation());
        match (message.correlation(), message.into_payload()) {
            (17, Event::Finished(Ok(8))) => {}
            (23, Event::Finished(Err(Failure::Stage { message, .. }))) => {
                assert_eq!(message, "overflow")
            }
            other => panic!("{other:?}"),
        }
    }
    keys.sort_unstable();
    assert_eq!(keys, [17, 23]);
}

#[cfg(feature = "incremental")]
#[test]
fn explicit_incremental_session_reuses_until_input_changes() {
    use wake_dataflow_engine::incremental::{Vc, task};
    #[task]
    fn plus_one(input: Vc<u32>) -> u32 {
        *input.read() + 1
    }
    let engine = Engine::builder()
        .workers(1)
        .incremental(true)
        .build()
        .unwrap();
    let graph = engine.incremental().unwrap();
    let input = graph.new_input(2u32);
    let value = graph.enter(|| plus_one(input));
    for _ in 0..2 {
        assert_eq!(*graph.enter(|| value.read()), 3);
    }
    assert_eq!(graph.exec_count(), 1);
    graph.set_input(input, 7);
    assert_eq!(*graph.enter(|| value.read()), 8);
    assert_eq!(graph.exec_count(), 2);
    assert!(Engine::new(1).incremental().is_none());
}
