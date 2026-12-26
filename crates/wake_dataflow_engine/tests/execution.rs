#![cfg(feature = "parallel")]
#![cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use wake_dataflow_engine::*;

fn events<I: Send + 'static, O: Send + 'static>(
    rt: &Runtime,
    plan: &Plan<I, O>,
    input: I,
) -> Receiver<Event<O>> {
    let (tx, rx) = mpsc::channel();
    rt.submit(plan, input, move |e| {
        let _ = tx.send(e);
    });
    rx
}

fn next<O>(rx: &Receiver<Event<O>>) -> Event<O> {
    rx.recv_timeout(Duration::from_secs(5)).expect("lost event")
}

#[test]
fn nested_forks_progress_with_one_worker() {
    let a = Workshop::new("a").stage(Stage::new("add", |x: i32| x + 1));
    let b = Workshop::new("b").stage(Stage::new("len", |x: String| x.len()));
    let pair = Workshop::new("pair").parallel(a, b);
    let plan = Pipeline::new("build")
        .workshop(Workshop::new("outer").parallel(
            pair,
            Workshop::new("right").stage(Stage::new("flag", |x: bool| !x)),
        ))
        .stage(Stage::new("format", |((a, b), c)| format!("{a}/{b}/{c}")))
        .compile();
    let rt = Runtime::new(1);
    let rx = events(&rt, &plan, ((2, "abcd".into()), true));
    assert!(matches!(next(&rx),Event::Finished(Ok(x)) if x=="3/4/false"));
}

#[test]
fn independent_deadlines_report_each_path_once() {
    let warn = Budget::new(Duration::ZERO, Policy::Warn);
    let report = Budget::new(Duration::ZERO, Policy::Report);
    let leaf = Workshop::new("leaf")
        .budget(report)
        .stage(Stage::new("double", |x: usize| x * 2).budget(warn));
    let plan = Pipeline::new("root")
        .budget(Duration::from_secs(5))
        .workshop(Workshop::new("middle").budget(warn).workshop(leaf))
        .compile();
    let rx = events(&Runtime::new(1), &plan, 3);
    let mut exceeded = Vec::new();
    let mut measured = Vec::new();
    loop {
        match next(&rx) {
            Event::BudgetExceeded(m) => exceeded.push((m.path, m.budget.policy)),
            Event::Measured(m) => measured.push(m.path),
            Event::Finished(r) => {
                assert_eq!(r.unwrap(), 6);
                break;
            }
        }
    }
    assert_eq!(
        exceeded,
        [
            ("root/middle".into(), Policy::Warn),
            ("root/middle/leaf".into(), Policy::Report),
            ("root/middle/leaf/double".into(), Policy::Warn),
        ]
    );
    assert_eq!(
        measured,
        [
            "root/middle/leaf/double",
            "root/middle/leaf",
            "root/middle",
            "root"
        ]
    );
}

#[test]
fn timeout_is_delivered_while_the_only_worker_is_busy() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let (started, started_rx) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let downstream = Arc::new(AtomicBool::new(false));
    let called = downstream.clone();
    // The harness simulates a stalled user function. No runtime code waits on it.
    let plan = Pipeline::new("root")
        .workshop(
            Workshop::new("slow")
                .budget(Duration::from_millis(200))
                .stage(Stage::new("hold", move |gate: Receiver<()>| {
                    started.send(()).unwrap();
                    gate.recv_timeout(Duration::from_secs(4)).unwrap();
                })),
        )
        .stage(Stage::new("late", move |()| {
            called.store(true, Ordering::Release)
        }))
        .compile();
    let rt = Runtime::new(1);
    let rx = events(&rt, &plan, gate);
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(next(&rx),Event::BudgetExceeded(m) if m.path=="root/slow"));
    assert!(matches!(
        next(&rx),
        Event::Finished(Err(Failure::Timeout(_)))
    ));
    release.send(()).unwrap();
    let check = Pipeline::new("check")
        .stage(Stage::new("ok", |()| true))
        .compile();
    assert!(matches!(
        next(&events(&rt, &check, ())),
        Event::Finished(Ok(true))
    ));
    assert!(!downstream.load(Ordering::Acquire));
    assert!(rx.try_recv().is_err());
}

#[test]
fn branches_run_concurrently_and_keep_tuple_order() {
    let (tx, rx) = mpsc::channel();
    let (ready, started) = mpsc::channel();
    let left = Workshop::new("left").stage(Stage::new("first", move |r: Receiver<i32>| {
        ready.send(()).unwrap();
        let value = r.recv_timeout(Duration::from_secs(2)).unwrap();
        (value, std::thread::current().id())
    }));
    let right = Workshop::new("right").stage(Stage::new(
        "second",
        |(s, start): (mpsc::Sender<i32>, Receiver<()>)| {
            start.recv_timeout(Duration::from_secs(2)).unwrap();
            s.send(42).unwrap();
            std::thread::current().id()
        },
    ));
    let plan = Pipeline::new("root").parallel(left, right).compile();
    let rt = Runtime::new(2);
    assert!(
        matches!(next(&events(&rt,&plan,(rx,(tx,started)))),Event::Finished(Ok(((42,a),b))) if a!=b)
    );
}

#[test]
fn failed_branch_does_not_poison_other_runs() {
    let plan = Pipeline::new("root")
        .parallel(
            Workshop::new("left").stage(Stage::try_new("check", |v: i32| match v {
                0 => Err("bad".into()),
                1 => panic!("fault"),
                _ => Ok(v),
            })),
            Workshop::new("right").stage(Stage::new("id", |v: i32| v)),
        )
        .compile();
    let rt = Runtime::new(3);
    for i in 0..2 {
        let rx = events(&rt, &plan, (i, 5));
        match next(&rx) {
            Event::Finished(Err(Failure::Stage { path, message })) if i == 0 => {
                assert_eq!(path, "root/left/check");
                assert_eq!(message, "bad");
            }
            Event::Finished(Err(Failure::Panic { path })) if i == 1 => {
                assert_eq!(path, "root/left/check")
            }
            e => panic!("{e:?}"),
        }
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_err());
    }
    let submissions: Vec<_> = (2..1002).map(|n| events(&rt, &plan, (n, -n))).collect();
    drop(rt);
    for (i, rx) in (2..).zip(submissions) {
        assert!(matches!(next(&rx),Event::Finished(Ok((a,b))) if (a,b)==(i,-i)));
    }
}

#[test]
fn expired_root_never_dispatches() {
    let plan = Pipeline::new("root")
        .budget(Duration::ZERO)
        .stage(Stage::new("forbidden", |()| panic!("dispatched")))
        .compile();
    let rx = events(&Runtime::new(1), &plan, ());
    assert!(matches!(next(&rx),Event::BudgetExceeded(m) if m.path=="root"));
    assert!(matches!(
        next(&rx),
        Event::Finished(Err(Failure::Timeout(_)))
    ));
}

#[test]
fn deep_hierarchy_compiles_without_recursive_calls() {
    let mut plan = Workshop::new("leaf").stage(Stage::new("inc", |n: u32| n + 1));
    for _ in 0..10000 {
        plan = Workshop::new("inner").workshop(plan);
    }
    let rx = events(&Runtime::new(1), &plan.compile(), 10);
    assert!(matches!(next(&rx), Event::Finished(Ok(11))));
}

#[test]
fn queued_stage_expires_and_releases_input_before_capacity_returns() {
    use std::sync::Arc;
    let (started, rx) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let hold = Pipeline::new("hold")
        .stage(Stage::new("slow", move |r: Receiver<()>| {
            started.send(()).unwrap();
            let _ = r.recv_timeout(Duration::from_secs(4));
        }))
        .compile();
    let rt = Runtime::new(1);
    let held = events(&rt, &hold, gate);
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let queued = Pipeline::new("pending")
        .stage(
            Stage::new("expensive", |_: Arc<()>| panic!("expired work"))
                .budget(Duration::from_millis(20)),
        )
        .compile();
    let input = Arc::new(());
    let expired = events(&rt, &queued, input.clone());
    assert!(matches!(next(&expired),Event::BudgetExceeded(m) if m.path=="pending/expensive"));
    assert!(matches!(
        next(&expired),
        Event::Finished(Err(Failure::Timeout(_)))
    ));
    assert!(expired.recv_timeout(Duration::from_secs(1)).is_err());
    assert_eq!(Arc::strong_count(&input), 1);
    release.send(()).unwrap();
    assert!(matches!(next(&held), Event::Finished(Ok(()))));
}

#[test]
fn panic_in_observer_is_isolated_and_callback_can_submit_again() {
    use std::sync::Arc;
    let rt = Arc::new(Runtime::new(1));
    let handle = rt.clone();
    let plan = Pipeline::new("outer")
        .budget(Duration::from_secs(3))
        .stage(Stage::new("value", |()| 42))
        .compile();
    let (tx, rx) = mpsc::channel();
    rt.submit(&plan, (), move |event| match event {
        Event::Measured(_) => panic!("broken metrics sink"),
        Event::Finished(Ok(n)) => {
            let child = Pipeline::new("child")
                .stage(Stage::new("inc", |v: i32| v + 1))
                .compile();
            let tx = tx.clone();
            handle.submit(&child, n, move |e| tx.send(e).unwrap());
        }
        _ => {}
    });
    assert!(matches!(next(&rx), Event::Finished(Ok(43))));
}

#[test]
fn peer_failure_discards_in_flight_output_without_waiting() {
    let rt = Runtime::new(2);
    let (ready, started) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let left = Workshop::new("left").stage(Stage::new("hold", move |r: Receiver<()>| {
        ready.send(()).unwrap();
        r.recv_timeout(Duration::from_secs(4)).unwrap();
    }));
    let right = Workshop::new("right").stage(Stage::try_new(
        "reject",
        |r: Receiver<()>| -> Result<(), String> {
            r.recv_timeout(Duration::from_secs(2)).unwrap();
            Err("invalid".into())
        },
    ));
    let plan = Pipeline::new("run").parallel(left, right).compile();
    let rx = events(&rt, &plan, (gate, started));
    assert!(
        matches!(next(&rx),Event::Finished(Err(Failure::Stage{path,..})) if path=="run/right/reject")
    );
    release.send(()).unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
}
