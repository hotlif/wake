#![cfg(all(feature = "io", not(target_arch = "wasm32")))]
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};
use wake_dataflow_engine::{Dataflow, Engine, Event, Failure, Plan, Resource, Stage, Task, io::*};

fn submit<I: Send + 'static, O: Send + 'static>(
    engine: &Engine,
    plan: &Plan<I, O>,
    input: I,
) -> Receiver<Event<O>> {
    let (tx, rx) = mpsc::channel();
    engine.submit(plan, input, move |event| tx.send(event).unwrap());
    rx
}
fn finish<O>(rx: Receiver<Event<O>>) -> Result<O, Failure> {
    match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
        Event::Finished(r) => r,
        _ => panic!("unexpected budget"),
    }
}

#[test]
fn read_compute_write_and_no_clobber() {
    let engine = Engine::builder()
        .workers(1)
        .read_concurrency(1)
        .write_concurrency(2)
        .build()
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("child");
    let input = root.path().join("input");
    let output = dir.join("output");
    std::fs::write(&input, b"abc").unwrap();
    let mkdir = Dataflow::new("mkdir").task(CreateDirectory).compile();
    assert_eq!(finish(submit(&engine, &mkdir, dir.clone())).unwrap(), dir);
    let dest = output.clone();
    let plan = Dataflow::new("copy")
        .task(ReadFile)
        .stage(Stage::new("uppercase", move |bytes: Vec<u8>| {
            assert!(
                std::thread::current()
                    .name()
                    .unwrap()
                    .starts_with("wake-compute-")
            );
            WriteRequest {
                path: dest.clone(),
                bytes: bytes.to_ascii_uppercase(),
            }
        }))
        .task(WriteFile)
        .compile();
    assert_eq!(
        finish(submit(&engine, &plan, input.clone())).unwrap(),
        output
    );
    std::fs::write(&input, b"different").unwrap();
    assert!(
        matches!(finish(submit(&engine,&plan,input)),Err(Failure::Stage{path,..}) if path.ends_with("WriteFile"))
    );
    assert_eq!(std::fs::read(&output).unwrap(), b"ABC");
    let list = Dataflow::new("list").task(ReadDirectory).compile();
    assert_eq!(
        finish(submit(&engine, &list, dir)).unwrap(),
        vec![output.clone()]
    );
    let stat = Dataflow::new("stat").task(ReadMetadata).compile();
    assert_eq!(finish(submit(&engine, &stat, output)).unwrap().len(), 3);
    assert!(
        matches!(finish(submit(&engine,&plan,PathBuf::from(root.path()).join("missing"))),Err(Failure::Stage{path,..}) if path.ends_with("ReadFile"))
    );
}

struct HeldReader;
impl Task for HeldReader {
    const RESOURCE: Resource = Resource::Read;
    type Input = (Sender<()>, Receiver<()>);
    type Output = ();
    type Error = &'static str;
    fn execute(&self, (ready, release): Self::Input) -> Result<(), Self::Error> {
        assert!(
            std::thread::current()
                .name()
                .unwrap()
                .starts_with("wake-read-")
        );
        ready.send(()).unwrap();
        release
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| "timeout")
    }
}

#[test]
fn saturated_reads_cannot_starve_compute_or_writes() {
    let engine = Engine::builder()
        .workers(1)
        .read_concurrency(1)
        .write_concurrency(1)
        .build()
        .unwrap();
    let plan = Dataflow::new("block").task(HeldReader).compile();
    let (tx, rx) = mpsc::channel();
    let (go, gate) = mpsc::channel();
    let held = submit(&engine, &plan, (tx, gate));
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("target");
    let queued = submit(
        &engine,
        &Dataflow::new("queued").task(ReadFile).compile(),
        path.clone(),
    );
    let plan = Dataflow::new("active")
        .stage(Stage::new("make", |path| WriteRequest {
            path,
            bytes: vec![1],
        }))
        .task(WriteFile)
        .compile();
    assert_eq!(finish(submit(&engine, &plan, path.clone())).unwrap(), path);
    assert!(matches!(queued.try_recv(), Err(mpsc::TryRecvError::Empty)));
    go.send(()).unwrap();
    finish(held).unwrap();
    assert_eq!(finish(queued).unwrap(), vec![1]);
}

#[test]
fn reject_zero_capacity() {
    assert!(
        Engine::builder()
            .workers(1)
            .write_concurrency(0)
            .build()
            .is_err()
    );
    assert!(
        Engine::builder()
            .workers(1)
            .read_concurrency(0)
            .build()
            .is_err()
    );
    assert!(Engine::builder().workers(0).build().is_err());
}

#[test]
fn racing_writes_publish_one_complete_payload_and_drain_on_close() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("artifact");
    let engine = Engine::builder()
        .workers(1)
        .write_concurrency(4)
        .build()
        .unwrap();
    let plan = Dataflow::new("publish").task(WriteFile).compile();
    let submissions: Vec<_> = (0u8..16)
        .map(|id| {
            let request = WriteRequest {
                path: path.clone(),
                bytes: vec![id; 65536],
            };
            (id, submit(&engine, &plan, request))
        })
        .collect();
    drop(engine);
    let mut winners = vec![];
    for (id, rx) in submissions {
        match finish(rx) {
            Ok(dest) => {
                assert_eq!(dest, path);
                winners.push(id);
            }
            Err(Failure::Stage { path, .. }) => assert!(path.ends_with("WriteFile")),
            Err(other) => panic!("{other:?}"),
        }
    }
    assert_eq!(winners.len(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), vec![winners[0]; 65536]);
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn typed_file_graph_shares_a_snapshot_and_refuses_effect_replay() {
    use wake_dataflow_engine::{Graph, Rejection};
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("input");
    std::fs::write(&input, b"abc").unwrap();
    let mut graph = Graph::<PathBuf>::new("files");
    let bytes = graph.task(graph.input(), ReadFile);
    let size = graph.stage(bytes, Stage::pure("size", |v| v.len()));
    let result = graph.join(bytes, size);
    let plan = graph.compile(result);
    let engine = Engine::builder()
        .workers(1)
        .cache_entries(2)
        .build()
        .unwrap();
    assert_eq!(
        engine
            .replay(&plan, input.clone(), |_| panic!())
            .unwrap_err()
            .reason,
        Rejection::NotPure
    );
    for data in [b"abc", b"xyz"] {
        std::fs::write(&input, data).unwrap();
        assert_eq!(
            finish(submit(&engine, &plan, input.clone())).unwrap(),
            (data.to_vec(), 3)
        );
    }
    assert_eq!(engine.metrics().executed, 4);
}
