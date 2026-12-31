//! Exclusive thread CPU and requested allocation volume per operation.
//! Use a separate process from latency measurements.
use rustix::time::{ClockId, clock_gettime};
use std::{
    cell::Cell,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

const STAGES: &[&str] = &[
    "scan",
    "read",
    "resolve",
    "parse",
    "link",
    "optimize",
    "ir-lower",
    "parser-semantic",
    "codegen",
    "emit",
    "cleanup",
    "bundle",
    "rebuild",
    "trusted-edits",
    "runtime-helpers",
    "decorators",
    "module-plan-trivial",
    "module-plan",
    "semantic-rebuild",
    "optimize-iteration",
    "refresh-inputs",
    "refresh-compute",
    "refresh-commit",
    "refresh-retire",
    "effect-install",
    "host-batch",
    "host-flow",
    "host-completion",
    "host-frontier",
    "host-ordered",
    "other",
];
#[derive(Default)]
struct Counts {
    jobs: AtomicU64,
    queue_ns: AtomicU64,
    run_ns: AtomicU64,
    max_queue_ns: AtomicU64,
    entries: AtomicU64,
    cpu: AtomicU64,
    wall: AtomicU64,
    bytes: AtomicU64,
    allocations: AtomicU64,
    released: AtomicU64,
}
static COUNTS: [Counts; STAGES.len()] = [const {
    Counts {
        jobs: AtomicU64::new(0),
        queue_ns: AtomicU64::new(0),
        run_ns: AtomicU64::new(0),
        max_queue_ns: AtomicU64::new(0),
        entries: AtomicU64::new(0),
        cpu: AtomicU64::new(0),
        wall: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        allocations: AtomicU64::new(0),
        released: AtomicU64::new(0),
    }
}; STAGES.len()];
// The progress observer must not allocate. Encode up to ten operation
// names in one word, retaining inherited contexts on worker threads.
const SLOTS: usize = 2048;
static PATHS: [(AtomicU64, AtomicU64); SLOTS] =
    [const { (AtomicU64::new(0), AtomicU64::new(0)) }; SLOTS];
static LOST: AtomicU64 = AtomicU64::new(0);
const _: () = assert!(STAGES.len() < 63);
thread_local! {
    static STACK: Cell<(u64,usize)> = const { Cell::new((0,0)) };
    static ACTIVE: Cell<Option<(usize,u64,u64)>> = const { Cell::new(None) };
}

fn account(next: Option<usize>, entering: bool, elapsed: u64) {
    let (path, depth) = STACK.get();
    if path != 0 && elapsed != 0 {
        let mut index = (path.wrapping_mul(0x9e3779b97f4a7c15) >> 53) as usize;
        let mut stored = false;
        for _ in 0..SLOTS {
            let (key, cpu) = &PATHS[index];
            if key.load(Relaxed) == path || key.compare_exchange(0, path, Relaxed, Relaxed).is_ok()
            {
                cpu.fetch_add(elapsed, Relaxed);
                stored = true;
                break;
            }
            index = (index + 1) % SLOTS;
        }
        if !stored {
            LOST.fetch_add(elapsed, Relaxed);
        }
    }
    STACK.set(if entering {
        let id = next.map_or(63, |i| i as u64 + 1);
        (if depth < 10 { (path << 6) | id } else { path }, depth + 1)
    } else {
        (
            if depth <= 10 { path >> 6 } else { path },
            depth.saturating_sub(1),
        )
    });
}

pub fn release(bytes: usize) {
    if let Some((i, _, _)) = ACTIVE.get() {
        COUNTS[i].released.fetch_add(bytes as u64, Relaxed);
    }
}

pub fn install() {
    wake_common::progress::profile::install_jobs(|stage, wait, run| {
        let index = STAGES
            .iter()
            .position(|&s| Some(s) == stage)
            .unwrap_or(STAGES.len() - 1);
        let counts = &COUNTS[index];
        counts.jobs.fetch_add(1, Relaxed);
        counts.queue_ns.fetch_add(wait.as_nanos() as u64, Relaxed);
        counts
            .max_queue_ns
            .fetch_max(wait.as_nanos() as u64, Relaxed);
        counts.run_ns.fetch_add(run.as_nanos() as u64, Relaxed);
    });
    wake_common::progress::profile::install(|name, entering| {
        let time = clock_gettime(ClockId::ThreadCPUTime);
        let now = time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64;
        // Sum exclusive elapsed time across threads. This is not build latency.
        let clock = clock_gettime(ClockId::Monotonic);
        let wall = clock.tv_sec as u64 * 1_000_000_000 + clock.tv_nsec as u64;
        let next = name.map(|name| {
            let i = STAGES
                .iter()
                .position(|s| *s == name)
                .unwrap_or(STAGES.len() - 1);
            if entering {
                COUNTS[i].entries.fetch_add(1, Relaxed);
            }
            (i, now, wall)
        });
        let elapsed = ACTIVE.replace(next).map_or(0, |(i, start, entered)| {
            COUNTS[i]
                .wall
                .fetch_add(wall.saturating_sub(entered), Relaxed);
            let cpu = now.saturating_sub(start);
            COUNTS[i].cpu.fetch_add(cpu, Relaxed);
            cpu
        });
        account(next.map(|x| x.0), entering, elapsed);
    });
}

pub fn allocation(bytes: usize) {
    if let Some((i, _, _)) = ACTIVE.get() {
        COUNTS[i].bytes.fetch_add(bytes as u64, Relaxed);
        COUNTS[i].allocations.fetch_add(1, Relaxed);
    }
}

pub fn report(case: &str, revision: usize) {
    for (key, cpu) in &PATHS {
        let ns = cpu.swap(0, Relaxed);
        if ns == 0 {
            continue;
        }
        let mut path = key.load(Relaxed);
        let mut stack = Vec::new();
        while path != 0 {
            let id = (path & 63) as usize;
            stack.push(STAGES.get(id - 1).copied().unwrap_or("worker"));
            path >>= 6;
        }
        stack.reverse();
        eprintln!("folded {case} {revision} {} {ns}", stack.join(";"));
    }
    let lost = LOST.swap(0, Relaxed);
    if lost != 0 {
        eprintln!("folded {case} {revision} overflow {lost}");
    }
    for (name, counts) in STAGES.iter().zip(&COUNTS) {
        let jobs = counts.jobs.swap(0, Relaxed);
        let queue_ns = counts.queue_ns.swap(0, Relaxed);
        let max_queue_ns = counts.max_queue_ns.swap(0, Relaxed);
        let run_ns = counts.run_ns.swap(0, Relaxed);
        if jobs != 0 {
            eprintln!(
                "jobs case={case} iteration={revision} stage={name} count={jobs} queue_ns={queue_ns} max_queue_ns={max_queue_ns} run_ns={run_ns}"
            );
        }
        let entries = counts.entries.swap(0, Relaxed);
        let wall = counts.wall.swap(0, Relaxed);
        let cpu = counts.cpu.swap(0, Relaxed);
        let bytes = counts.bytes.swap(0, Relaxed);
        let allocations = counts.allocations.swap(0, Relaxed);
        let released = counts.released.swap(0, Relaxed);
        if released != 0 || entries != 0 || cpu != 0 || allocations != 0 {
            eprintln!(
                "case={case} iteration={revision} stage={name} entries={entries} cpu_ns={cpu} requested_bytes={bytes} allocations={allocations} released_bytes={released} thread_wall_ns={wall}"
            );
        }
    }
}
