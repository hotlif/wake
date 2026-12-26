//! Each shard exclusively owns dependency matching, credit allocation,
//! completion subscriptions and deadlines. Only ready work leaves the shard.
use super::*;
mod balance;
mod blocks;
mod slot;
pub(super) use blocks::Runner;
pub(super) fn run(capacity: usize, pools: Arc<Pools>, address: Address, balance: bool) {
    Driver {
        balance,
        capacity,
        ..Default::default()
    }
    .run(pools, address);
}
struct Scope {
    start: Instant,
    deadline: Option<Instant>,
    budget: Budget,
    path: String,
}
impl Scope {
    fn measure(&self, now: Instant) -> Measurement {
        Measurement {
            path: self.path.clone(),
            budget: self.budget,
            elapsed: now.duration_since(self.start),
        }
    }
}
const MAX_BATCH: usize = 8;
const BATCH_QUANTUM: std::time::Duration = std::time::Duration::from_micros(32);

pub(super) struct Queued {
    moved: bool,
    ticket: u64,
    input: Value,
    since: Instant,
    followers: Vec<(usize, Value)>,
}
struct Run {
    replay: bool,
    code: Arc<Vec<Op>>,
    id: Id,
    route: Option<Arc<Route>>,
    submitted: Instant,
    lease: Arc<Lease>,
    scopes: HashMap<usize, Scope>,
    // Indexed by the right branch's exit. Only the first arrival is retained.
    partial: HashMap<usize, Value>,
    // The ready queue retains identifiers only. Expiry frees user payloads
    // even when all workers are occupied by other runs.
    queued: HashMap<usize, Queued>,
    // Disconnect the observer only after releasing this shard's lease.
    sink: Option<Sink>,
}
impl Run {
    fn notify(&mut self, e: Event<Value>) {
        let _scope = crate::worker::context::Scope::enter();
        // A faulty observer must not take down unrelated submissions.
        if let Some(sink) = &mut self.sink {
            let _ = catch_unwind(AssertUnwindSafe(|| sink(e)));
        } else {
            self.route
                .as_ref()
                .unwrap()
                .home()
                .post(Command::Observe(self.id, e));
        }
    }
}
#[derive(Default)]
struct Driver {
    balance: bool,
    capacity: usize,
    values: HashMap<Key, Value>,
    order: VecDeque<Key>,
    subscriptions: HashMap<Key, BTreeSet<Id>>,
    flights: HashMap<(Id, usize), (Key, CopyValue)>,
    runs: HashMap<Id, Run>,
    deadlines: BTreeSet<(Instant, Id, usize)>,
    ready: VecDeque<(Id, usize, Value)>,
    pending: [BTreeSet<(u64, Id, usize)>; LANES],
    ticket: u64,
    active: [usize; LANES],
}

impl Driver {
    fn run(mut self, pools: Arc<Pools>, address: Address) {
        let mut closing = false;

        loop {
            self.expire();
            let msg = address.queue.pop();
            let received = msg.is_some();
            match msg {
                Some(Command::Close) => closing = true,
                Some(Command::BeginBlocks(id, plan, input, budget)) => {
                    self.start_blocks(id, plan, input, budget, &pools, &address);
                }
                Some(Command::ForkBlocks(id, runner)) => {
                    if self.runs.contains_key(&id) {
                        self.dispatch_blocks(id, runner, &pools, &address);
                    }
                }
                Some(Command::YieldBlocks(id, runner)) => {
                    self.active[0] -= 1;
                    if let Some(runner) = runner
                        && self.runs.contains_key(&id)
                    {
                        self.dispatch_blocks(id, runner, &pools, &address);
                    }
                }
                Some(Command::Start(
                    Start {
                        id,
                        code,
                        sink,
                        submitted,
                        lease,
                        replay,
                        route,
                    },
                    input,
                )) => {
                    self.runs.insert(
                        id,
                        Run {
                            id,
                            route,
                            replay,
                            code,
                            submitted,
                            sink,
                            lease,
                            scopes: HashMap::new(),
                            partial: HashMap::new(),
                            queued: HashMap::new(),
                        },
                    );
                    if let Some(input) = input {
                        self.ready.push_back((id, 0, input));
                    }
                }
                Some(Command::Edge(id, pc, value)) => self.ready.push_back((id, pc, value)),
                Some(Command::Scatter(id, pc, offset, value)) => {
                    if let Some(run) = self.runs.get(&id) {
                        let Op::Route(targets, duplicate) = &run.code[pc] else {
                            unreachable!()
                        };
                        let width = run.route.as_ref().unwrap().width;
                        scatter(
                            &mut self.ready,
                            id,
                            targets,
                            *duplicate,
                            offset,
                            width,
                            value,
                        );
                    }
                }
                Some(Command::Observe(id, Event::Finished(result))) => self.finish(id, result),
                Some(Command::Observe(id, event)) => {
                    if let Some(run) = self.runs.get_mut(&id) {
                        run.notify(event);
                    }
                }
                Some(Command::Transfer(id, jobs)) => self.accept_transfer(id, jobs, &address),
                Some(Command::Resume(id, pc, tail)) => {
                    self.active[0] -= 1;
                    self.queue_imports(id, [(pc, tail)]);
                }
                Some(Command::Returned(id, values)) => {
                    if self.runs.contains_key(&id) {
                        self.ready
                            .extend(values.into_iter().map(|(pc, v)| (id, pc, v)));
                    }
                }
                Some(Command::Retire(id)) => {
                    self.detach(id, true);
                }
                Some(Command::Batch(id, values)) => {
                    self.active[0] -= 1;
                    if self.runs.contains_key(&id) {
                        self.ready
                            .extend(values.into_iter().map(|(next, value)| (id, next, value)));
                    }
                }
                Some(Command::Released(lane)) => self.active[lane] -= 1,
                Some(Command::Reply(id, pc, result)) => match result {
                    Ok(value) => self.ready.push_back((id, pc + 1, value)),
                    Err(e) => self.finish(id, Err(e)),
                },
                Some(Command::Done(lane, id, pc, result)) => {
                    self.active[lane] -= 1;
                    if let Some((key, duplicate)) = self.flights.remove(&(id, pc)) {
                        let subscribers = self.subscriptions.remove(&key).unwrap();
                        match result {
                            Ok(value) => {
                                for peer in subscribers {
                                    if self.runs.contains_key(&peer) {
                                        self.ready.push_back((peer, pc + 1, duplicate(&value)));
                                    }
                                }
                                if self.values.len() >= self.capacity {
                                    self.values.remove(&self.order.pop_front().unwrap());
                                }
                                self.order.push_back(key.clone());
                                self.values.insert(key, value);
                            }
                            Err(error) => {
                                for peer in subscribers {
                                    self.finish(peer, Err(error.clone()));
                                }
                            }
                        }
                        continue;
                    }
                    match result {
                        Ok(value) => self.ready.push_back((id, pc + 1, value)),
                        Err(e) => self.finish(id, Err(e)),
                    }
                }
                None => {}
            }
            // Keep excess work on the owner. A queued cancellation cannot
            // occupy worker capacity. Park only if all credits are in use.
            // Oldest admissible ticket wins. A saturated lane never
            // prevents another lane from making progress.
            let next = self
                .pending
                .iter()
                .enumerate()
                .filter(|(i, q)| {
                    q.first().is_some_and(|(_, id, _)| {
                        self.active[*i] < pools[*i].window(!self.runs[id].scopes.is_empty())
                    })
                })
                .filter_map(|(i, q)| q.first().map(|item| (item.0, i)))
                .min();
            if let Some((_, lane)) = next {
                if self.balance
                    && lane == 0
                    && self.pending[0].len() >= 32
                    && self.pending[0].len().is_multiple_of(4)
                {
                    self.offer_work(&address);
                }
                let (_, id, pc) = self.pending[lane].pop_first().unwrap();
                if let Some(run) = self.runs.get_mut(&id) {
                    let work = run.queued.remove(&pc).expect("admitted once");
                    self.advance(id, pc, work, &pools, &address);
                }
                continue;
            }
            if let Some((id, pc, input)) = self.ready.pop_front() {
                self.advance(
                    id,
                    pc,
                    Queued {
                        moved: false,
                        ticket: 0,
                        input,
                        since: Instant::now(),
                        followers: Vec::new(),
                    },
                    &pools,
                    &address,
                );
                continue;
            }
            if received {
                continue;
            }
            if closing && self.runs.is_empty() && self.active.iter().all(|n| *n == 0) {
                return;
            }
            // Only an idle event loop sleeps. unpark retains a token if a
            // producer posted between the empty search and this point.
            let offer = self.balance && self.active[0] == 0 && self.pending[0].is_empty();
            if offer {
                balance::advertise(&address);
            }
            if let Some(&(deadline, _, _)) = self.deadlines.first() {
                thread::park_timeout(deadline.saturating_duration_since(Instant::now()));
            } else {
                thread::park();
            }
            if offer {
                balance::withdraw(&address);
            }
        }
    }

    fn detach(&mut self, id: Id, discard: bool) -> Option<Run> {
        let mut run = self.runs.remove(&id)?;
        // A failed branch may still have ready siblings or subscribers.
        // Release their payloads before returning admission to the caller.
        if discard {
            self.ready.retain(|(owner, _, _)| *owner != id);
            for subscribers in self.subscriptions.values_mut() {
                subscribers.remove(&id);
            }
        }
        for (pc, Queued { ticket, .. }) in run.queued.drain() {
            let Op::Execute(_, resource, _) = run.code[pc] else {
                unreachable!()
            };
            self.pending[resource as usize].remove(&(ticket, id, pc));
        }
        run.partial.clear();
        for (&pc, scope) in &run.scopes {
            if let Some(deadline) = scope.deadline {
                self.deadlines.remove(&(deadline, id, pc));
            }
        }
        Some(run)
    }
    fn finish(&mut self, id: Id, result: Result<Value, Failure>) {
        let Some(mut run) = self.detach(id, result.is_err()) else {
            return;
        };
        run.lease.cancelled.store(true, Ordering::Release);
        if run.sink.is_none() {
            run.notify(Event::Finished(result));
            return;
        }
        if let Some(route) = &run.route {
            for lane in 1..route.width {
                route.peers[route.shard(lane)].post(Command::Retire(id));
            }
        }
        let stats = &run.lease.stats;
        if result.is_ok() {
            &stats.completed
        } else {
            &stats.failed
        }
        .fetch_add(1, Ordering::Relaxed);
        run.notify(Event::Finished(result));
    }

    fn expire(&mut self) {
        while let Some(&(deadline, id, pc)) = self.deadlines.first() {
            let now = Instant::now();
            if deadline > now {
                break;
            }
            self.deadlines.pop_first();
            let run = self.runs.get_mut(&id).expect("armed scope");
            let scope = run.scopes.get_mut(&pc).expect("armed deadline");
            scope.deadline = None;
            let m = scope.measure(now);
            run.notify(Event::BudgetExceeded(m.clone()));
            if m.budget.policy == Policy::Fail {
                self.finish(id, Err(Failure::Timeout(m)));
            }
        }
    }

    fn advance(&mut self, id: Id, pc: usize, work: Queued, pools: &Pools, address: &Address) {
        let Queued {
            moved,
            input,
            since: queued,
            mut followers,
            ..
        } = work;
        let Some(run) = self.runs.get_mut(&id) else {
            return;
        };
        // A one-target broadcast has no state or work. Forward directly
        // to the actual consumer, including across scheduler boundaries.
        let pc = match run.code.get(pc) {
            Some(Op::Route(targets, _)) if targets.len() == 1 => targets[0],
            _ => pc,
        };
        if let Some(route) = &run.route {
            if run.lease.cancelled.load(Ordering::Acquire) {
                return;
            }
            let owner = route.owner(pc);
            if !moved && owner != address.index {
                route.peers[owner].post(Command::Edge(id, pc, input));
                return;
            }
        }
        let Some(op) = run.code.get(pc) else {
            self.finish(id, Ok(input));
            return;
        };
        match op {
            Op::Enter(path, budget, root) => {
                let start = if *root { run.submitted } else { Instant::now() };
                let deadline = start.checked_add(budget.limit);
                if let Some(at) = deadline {
                    self.deadlines.insert((at, id, pc));
                }
                run.scopes.insert(
                    pc,
                    Scope {
                        start,
                        deadline,
                        budget: *budget,
                        path: path.clone(),
                    },
                );
                self.ready.push_back((id, pc + 1, input));
            }
            Op::Exit(start) => {
                let scope = run.scopes.remove(start).expect("balanced scopes");
                let m = scope.measure(Instant::now());
                if let Some(at) = scope.deadline {
                    self.deadlines.remove(&(at, id, *start));
                    if m.elapsed >= scope.budget.limit {
                        run.notify(Event::BudgetExceeded(m.clone()));
                        if scope.budget.policy == Policy::Fail {
                            self.finish(id, Err(Failure::Timeout(m)));
                            return;
                        }
                    }
                }
                run.notify(Event::Measured(m));
                self.ready.push_back((id, pc + 1, input));
            }
            Op::Route(targets, duplicate) => {
                if targets.len() == 1 {
                    self.ready.push_back((id, targets[0], input));
                    return;
                }
                let mut width = 1;
                if let Some(route) = &run.route {
                    width = route.width;
                    let chunks = targets.len().div_ceil(crate::plan::block(targets.len()));
                    for offset in 1..width.min(chunks) {
                        let owner = route.shard(route.lanes[pc] as usize + offset);
                        route.peers[owner].post(Command::Scatter(
                            id,
                            pc,
                            offset,
                            duplicate(&input),
                        ));
                    }
                }
                scatter(&mut self.ready, id, targets, *duplicate, 0, width, input);
            }
            Op::Fork(split, right) => {
                let (a, b) = split(input);
                self.ready.push_back((id, pc + 1, a));
                self.ready.push_back((id, *right, b));
            }
            Op::Left(_) | Op::Right(_) => {
                let join = if let Op::Left(j) = op { *j } else { pc };
                if let Some(first) = run.partial.remove(&join) {
                    let Op::Right(merge) = run.code[join] else {
                        unreachable!()
                    };
                    let joined = if pc == join {
                        merge(first, input)
                    } else {
                        merge(input, first)
                    };
                    self.ready.push_back((id, join + 1, joined));
                } else {
                    run.partial.insert(join, input);
                }
            }
            Op::Execute(_, resource, operation) => {
                let lane = *resource as usize;
                let available = self.active[lane] < pools[lane].window(!run.scopes.is_empty());
                let pure = operation
                    .pure
                    .as_ref()
                    .filter(|_| self.capacity > 0 && !run.replay);
                if let Some(kernel) = pure {
                    let key = (kernel.key)(kernel.id, &input);
                    if let Some(hit) = self.values.get(&key) {
                        run.lease.stats.hits.fetch_add(1, Ordering::Relaxed);
                        self.ready.push_back((id, pc + 1, (kernel.duplicate)(hit)));
                        return;
                    }
                    if let Some(peers) = self.subscriptions.get_mut(&key) {
                        run.lease.stats.coalesced.fetch_add(1, Ordering::Relaxed);
                        peers.insert(id);
                        return;
                    }
                    if available {
                        self.subscriptions.insert(key.clone(), BTreeSet::from([id]));
                        self.flights.insert((id, pc), (key, kernel.duplicate));
                    }
                }
                // Coalesce only already-ready, local synchronous compute work.
                // Never hold a node back to fill a batch.

                let groupable = !moved
                    && followers.is_empty()
                    && run.scopes.is_empty()
                    && (self.capacity == 0 || run.replay)
                    && *resource == crate::Resource::Compute
                    && matches!(operation.compute, Compute::Sync(_));
                // A join often unlocks one kernel at a time. Use space on
                // an existing backlogged ticket rather than creating another.
                if groupable
                    && !available
                    && self.pending[0].len() >= 4
                    && let Some(&(_, peer, last)) = self.pending[0].last()
                    && peer == id
                    && matches!(&run.code[last],Op::Execute(_,_,op) if matches!(op.compute,Compute::Sync(_)))
                    && let Some(tail) = run.queued.get_mut(&last)
                    && !tail.moved
                    && tail.followers.len() + 1 < MAX_BATCH
                {
                    tail.followers.push((pc, input));
                    return;
                }
                if groupable && self.ready.len() >= 32 {
                    while followers.len() + 1 < MAX_BATCH {
                        let Some((peer, next, _)) = self.ready.front() else {
                            break;
                        };
                        if *peer != id
                            || run
                                .route
                                .as_ref()
                                .is_some_and(|r| r.owner(*next) != address.index)
                        {
                            break;
                        }
                        let Some(Op::Execute(_, crate::Resource::Compute, op)) =
                            run.code.get(*next)
                        else {
                            break;
                        };
                        if !matches!(op.compute, Compute::Sync(_)) {
                            break;
                        }
                        let (_, next, value) = self.ready.pop_front().unwrap();
                        followers.push((next, value));
                    }
                }
                if !available {
                    self.ticket += 1;
                    run.queued.insert(
                        pc,
                        Queued {
                            moved,
                            ticket: self.ticket,
                            input,
                            since: queued,
                            followers,
                        },
                    );
                    self.pending[lane].insert((self.ticket, id, pc));
                    return;
                }
                let shared = pure.is_some();
                self.active[lane] += 1;
                let code = run.code.clone();
                let lease = run.lease.clone();
                // An already dispatched job can start after its deadline.
                let cutoff = run
                    .scopes
                    .values()
                    .filter(|s| s.budget.policy == Policy::Fail)
                    .filter_map(|s| s.deadline)
                    .min();
                let target = address.clone();

                let source = if moved {
                    let route = run.route.as_ref().unwrap();
                    Some(route.peers[route.owner(pc)].clone())
                } else {
                    None
                };
                let work = Work {
                    source,
                    code,
                    pc,
                    id,
                    input,
                    lane,
                    shared,
                    lease,
                    target,
                    queued,
                    cutoff,
                };
                if followers.is_empty() {
                    pools[lane].dispatch(move || work.execute());
                } else {
                    pools[lane].dispatch(move || work.execute_batch(followers));
                }
            }
        }
    }
}

struct Work {
    source: Option<Address>,
    code: Arc<Vec<Op>>,
    pc: usize,
    id: Id,
    input: Value,
    lane: usize,
    shared: bool,
    lease: Arc<Lease>,
    target: Address,
    queued: Instant,
    cutoff: Option<Instant>,
}
impl Work {
    fn execute_batch(self, followers: Vec<(usize, Value)>) {
        let _scope = crate::worker::context::Scope::enter();
        let Self {
            source,
            code,
            pc,
            id,
            input,
            lane,
            lease,
            target,
            queued,
            cutoff,
            ..
        } = self;
        let mut nodes = std::iter::once((pc, input)).chain(followers);
        let mut results = Vec::with_capacity(nodes.size_hint().0);
        let stats = &lease.stats;
        let mut count = 0;
        let mut execution = 0;
        let mut waiting = 0;
        let publish = |count, execution, waiting| {
            stats.batches.fetch_add(1, Ordering::Relaxed);
            stats.batched_nodes.fetch_add(count, Ordering::Relaxed);
            stats.executed.fetch_add(count, Ordering::Relaxed);
            if stats.trace.is_none() {
                stats.execution.fetch_add(execution, Ordering::Relaxed);
                stats.queue.fetch_add(waiting, Ordering::Relaxed);
                if source.is_some() {
                    stats.migrated_nodes.fetch_add(count, Ordering::Relaxed);
                }
            }
        };
        let began = Instant::now();
        while let Some((pc, value)) = nodes.next() {
            if lease.cancelled.load(Ordering::Acquire)
                || cutoff.is_some_and(|t| Instant::now() >= t)
            {
                publish(count, execution, waiting);
                target.post(Command::Released(lane));
                return;
            }
            let Op::Execute(path, resource, operation) = &code[pc] else {
                unreachable!()
            };
            let Compute::Sync(compute) = &operation.compute else {
                unreachable!()
            };
            let start = Instant::now();
            let result = invoke(path, compute.as_ref(), value);
            count += 1;
            if stats.trace.is_none() {
                execution += start.elapsed().as_nanos() as u64;
                waiting += start.duration_since(queued).as_nanos() as u64;
            } else {
                stats.record(
                    (
                        source.as_ref().map_or(target.index, |a| a.index),
                        target.index,
                    ),
                    path,
                    *resource,
                    queued,
                    start,
                );
            }
            match result {
                Ok(v) => results.push((pc + 1, v)),
                Err(e) => {
                    publish(count, execution, waiting);
                    target.post(Command::Done(lane, id, pc, Err(e)));
                    return;
                }
            }
            // A slow kernel must not monopolize the remaining independent inputs.
            if began.elapsed() >= BATCH_QUANTUM {
                // A relocated batch keeps the unstarted tail on the receiver.
                // Only completed outputs travel back to the graph owner.
                if let Some(owner) = &source
                    && let Some((next, input)) = nodes.next()
                {
                    publish(count, execution, waiting);
                    owner.post(Command::Returned(id, results));
                    target.post(Command::Resume(
                        id,
                        next,
                        Queued {
                            ticket: 0,
                            moved: true,
                            input,
                            since: queued,
                            followers: nodes.collect(),
                        },
                    ));
                    return;
                }
                results.extend(nodes);
                break;
            }
        }
        publish(count, execution, waiting);
        if let Some(owner) = source {
            owner.post(Command::Returned(id, results));
            target.post(Command::Released(lane));
        } else {
            target.post(Command::Batch(id, results));
        }
    }

    fn execute(self) {
        let Self {
            source,
            code,
            pc,
            id,
            input,
            lane,
            shared,
            lease,
            target,
            queued,
            cutoff,
        } = self;
        let _scope = crate::worker::context::Scope::enter();
        let Op::Execute(path, resource, compute) = &code[pc] else {
            unreachable!()
        };
        if !shared
            && (lease.cancelled.load(Ordering::Acquire)
                || cutoff.is_some_and(|at| Instant::now() >= at))
        {
            // Return the admission credit even when cancellation won.
            target.post(Command::Released(lane));
            return;
        }
        let start = Instant::now();

        lease.stats.executed.fetch_add(1, Ordering::Relaxed);
        let sync = match &compute.compute {
            Compute::Sync(sync) => sync,
            Compute::Request(submit) => {
                let destination = target.clone();
                let error_path = path.clone();
                let credit = lease.clone();
                let reply = crate::Reply::new(move |r: Result<Value, String>| {
                    let result = r.map_err(|message| Failure::Stage {
                        path: error_path,
                        message,
                    });
                    destination.post(Command::Reply(id, pc, result));
                    drop(credit);
                });
                let _ = catch_unwind(AssertUnwindSafe(|| submit(input, reply)));
                lease.stats.record(
                    (
                        source.as_ref().map_or(target.index, |a| a.index),
                        target.index,
                    ),
                    path,
                    *resource,
                    queued,
                    start,
                );
                target.post(Command::Released(lane));
                return;
            }
        };
        let result = invoke(path, sync.as_ref(), input);
        lease.stats.record(
            (
                source.as_ref().map_or(target.index, |a| a.index),
                target.index,
            ),
            path,
            *resource,
            queued,
            start,
        );
        target.post(Command::Done(lane, id, pc, result));
    }
}

// Expand only this shard's stripe. The coordinator sends at most one
// immutable seed per peer, independent of the number of outgoing edges.
fn scatter(
    ready: &mut VecDeque<(Id, usize, Value)>,
    id: Id,
    targets: &[usize],
    duplicate: CopyValue,
    offset: usize,
    width: usize,
    input: Value,
) {
    let mut edges = targets
        .chunks(crate::plan::block(targets.len()))
        .skip(offset)
        .step_by(width)
        .flatten();
    let &first = edges.next().expect("nonempty stripe");
    for &pc in edges {
        ready.push_back((id, pc, duplicate(&input)));
    }
    ready.push_back((id, first, input));
}

fn invoke(
    path: &str,
    sync: &dyn Fn(Value) -> Result<Value, String>,
    input: Value,
) -> Result<Value, Failure> {
    match catch_unwind(AssertUnwindSafe(|| sync(input))) {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(message)) => Err(Failure::Stage {
            path: path.to_owned(),
            message,
        }),
        Err(_) => Err(Failure::Panic {
            path: path.to_owned(),
        }),
    }
}
