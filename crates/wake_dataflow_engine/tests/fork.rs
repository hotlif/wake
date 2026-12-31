#![cfg(feature = "incremental")]
use wake_dataflow_engine::incremental::{Engine, Vc, task};

#[task]
fn double(value: Vc<i64>) -> i64 {
    *value.read() * 2
}

#[test]
fn fork_reuses_memos_and_isolates_inputs_and_revisions() {
    let mut accepted = Engine::new();
    let input = accepted.new_input(21_i64);
    let result = accepted.enter(|| double(input));
    assert_eq!(*accepted.enter(|| result.read()), 42);
    let executions = accepted.exec_count();
    let mut candidate = accepted.fork();
    assert_eq!(*candidate.enter(|| result.read()), 42);
    assert_eq!(candidate.exec_count(), 0);
    candidate.set_input(input, 7);
    assert_eq!(*candidate.enter(|| result.read()), 14);
    assert_eq!(*accepted.enter(|| result.read()), 42);
    assert_eq!(accepted.exec_count(), executions);
    let successor = candidate.fork();
    successor.set_input(input, 9);
    assert_eq!(*successor.enter(|| result.read()), 18);
    assert_eq!(*candidate.enter(|| result.read()), 14);
}

#[test]
fn untouched_input_pages_stay_shared_across_successive_forks() {
    use std::sync::Arc;
    let mut accepted = Engine::new();
    let a = accepted.new_input(1i64);
    for i in 0..256 {
        accepted.new_input(i as i64);
    }
    let b = accepted.new_input(2i64);
    let original = accepted.enter(|| b.read());
    let owners = Arc::strong_count(&original);
    let mut next = accepted.fork();
    next.set_input(a, 10);
    let candidate = next.fork();
    candidate.set_input(a, 20);
    assert_eq!(Arc::strong_count(&original), owners);
    let child = candidate.new_input(31i64);
    let sibling = accepted.new_input(32i64);
    candidate.set_input(b, 30);
    assert_eq!(
        accepted.enter(|| (*a.read(), *b.read(), *sibling.read())),
        (1, 2, 32)
    );
    assert_eq!(
        candidate.enter(|| (*a.read(), *b.read(), *child.read())),
        (20, 30, 31)
    );
    assert_eq!(next.enter(|| (*a.read(), *b.read())), (10, 2));
}
