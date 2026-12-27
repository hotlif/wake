//! For a dense graph with local exports and named imports, only named
//! demands cross a module boundary. Close local references in one scratch
//! stack, and keep the remote worklist independent of declaration depth.
//! Star, namespace and forwarding edges use the general resolver.

use super::*;

struct State<F> {
    facts: F,
    wide: Option<Box<FxHashMap<Atom, usize>>>,
    live: u64,
    all: bool,
    observed: FxHashSet<Atom>,
    retained: FxHashSet<Atom>,
}

impl<F: std::ops::Deref<Target = ModuleLiveness>> State<F> {
    fn new(facts: F) -> Option<Self> {
        if !facts.namespace_imports.is_empty()
            || !facts.reexport_star.is_empty()
            || !facts.ns_reexports.is_empty()
            || !facts.reexport_named.is_empty()
            || facts.decls.len() > 64
            || facts.exports.len() > 64
        {
            return None;
        }
        let wide = (facts.named_imports.len() > 8).then(|| {
            Box::new(
                facts
                    .named_imports
                    .iter()
                    .enumerate()
                    .map(|(i, row)| (row.local, i))
                    .collect(),
            )
        });
        Some(Self {
            facts,
            wide,
            live: 0,
            all: false,
            observed: FxHashSet::default(),
            retained: FxHashSet::default(),
        })
    }

    fn import(&self, local: Atom) -> Option<&NamedImport> {
        match &self.wide {
            Some(table) => table.get(&local).map(|&i| &self.facts.named_imports[i]),
            None => self
                .facts
                .named_imports
                .iter()
                .rev()
                .find(|row| row.local == local),
        }
    }

    fn require_all(&mut self, visit: impl FnMut(&NamedImport)) {
        self.all = true;
        if let Some(table) = &self.wide {
            table
                .values()
                .map(|&i| &self.facts.named_imports[i])
                .for_each(visit);
        } else {
            // Like the general index, only the last binding of a name wins.
            self.facts
                .named_imports
                .iter()
                .filter(|row| {
                    self.import(row.local)
                        .is_some_and(|last| std::ptr::eq(last, *row))
                })
                .for_each(visit);
        }
    }

    fn propagate(
        &mut self,
        request: Option<Atom>,
        refs: &mut Vec<Atom>,
        mut visit: impl FnMut(&NamedImport),
    ) {
        if self.all {
            return;
        }
        let mut demanded = if let Some(name) = request {
            if !self.observed.insert(name) {
                return;
            }
            match self.facts.exports.iter().rev().find(|(n, _)| *n == name) {
                Some((_, Some(local))) => Some(*local),
                Some((_, None)) => return,
                None => return self.require_all(visit),
            }
        } else {
            refs.extend(self.facts.root_refs.iter().copied());
            None
        };
        while let Some(local) = demanded.or_else(|| refs.pop()) {
            let exported = demanded.take().is_some();
            let decl = self.facts.decls.iter().rposition(|(key, _)| *key == local);
            if let Some(index) = decl {
                let bit = 1u64 << index;
                if self.live & bit != 0 {
                    continue;
                }
                self.live |= bit;
                refs.extend(self.facts.decls[index].1.iter().copied());
            }
            // An ordinary reference to an import needs its target, but only
            // a demanded export or a live declaration keeps local aliases.
            if exported || decl.is_some() {
                for &(name, binding) in &self.facts.exports {
                    if binding == Some(local) {
                        self.retained.insert(name);
                    }
                }
            }
            if let Some(row) = self.import(local) {
                visit(row);
            }
        }
    }

    fn finish(mut self) -> LiveResult {
        if self.all {
            return LiveResult::All;
        }
        for &(name, local) in &self.facts.exports {
            if local.is_none() {
                self.retained.insert(name);
            }
        }
        LiveResult::Names {
            retained: self.retained,
            observed: self.observed,
        }
    }
}

pub(super) fn compute(
    mods: &FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    entry: u32,
    forced: &FxHashSet<u32>,
) -> Option<FxHashMap<u32, LiveResult>> {
    // Decide eligibility before calling the resolver. Never allocate by max ID.
    let count = u32::try_from(mods.len()).ok()?;
    let mut states = (0..count)
        .map(|id| State::new(*mods.get(&id)?))
        .collect::<Option<Vec<_>>>()?;
    let mut remote = Vec::new();
    let mut refs = Vec::new();
    for (id, state) in (0..count).zip(&mut states) {
        let visit = |row: &NamedImport| {
            if let Some(target) = resolve(id, &row.spec) {
                remote.push((target, row.imported));
            }
        };
        if id == entry || forced.contains(&id) {
            state.require_all(visit);
        } else {
            state.propagate(None, &mut refs, visit);
        }
    }
    propagate_remote(&mut states, remote, resolve);
    Some(
        (0..count)
            .zip(states.into_iter().map(State::finish))
            .collect(),
    )
}

fn propagate_remote<F: std::ops::Deref<Target = ModuleLiveness>>(
    states: &mut [State<F>],
    mut remote: Vec<(u32, Atom)>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
) {
    let mut refs = Vec::new();
    while let Some((id, name)) = remote.pop() {
        if let Some(state) = states.get_mut(id as usize) {
            state.propagate(Some(name), &mut refs, |row| {
                if let Some(target) = resolve(id, &row.spec) {
                    remote.push((target, row.imported));
                }
            });
        }
    }
}

/// Local reachability for a contiguous range of dense module IDs. Workers
/// close declaration cycles before any cross-module requests are resolved.
pub struct LiveBatch {
    states: Vec<State<std::sync::Arc<ModuleLiveness>>>,
    imports: Vec<(usize, Atom)>,
}

impl LiveBatch {
    /// Each flag marks an entry, dynamic target or otherwise forced module.
    /// Unsupported forwarding edges require the general graph solver.
    pub fn analyze(rows: Vec<(std::sync::Arc<ModuleLiveness>, bool)>) -> Option<Self> {
        let mut states = Vec::with_capacity(rows.len());
        let mut imports = Vec::new();
        let mut refs = Vec::new();
        for (index, (facts, force)) in rows.into_iter().enumerate() {
            let mut state = State::new(facts)?;
            let visit = |row: &NamedImport| imports.push((index, row.local));
            if force {
                state.require_all(visit);
            } else {
                state.propagate(None, &mut refs, visit);
            }
            states.push(state);
        }
        Some(Self { states, imports })
    }

    /// Join batches in ID order. Only cross-module demands need the shared
    /// worklist. A repeated demand in a diamond or cycle stops at observed.
    pub fn finish(
        batches: Vec<Self>,
        resolve: &dyn Fn(u32, &str) -> Option<u32>,
    ) -> FxHashMap<u32, LiveResult> {
        let mut remote = Vec::new();
        let mut states = Vec::with_capacity(batches.iter().map(|b| b.states.len()).sum());
        for batch in batches {
            for (index, local) in batch.imports {
                let row = batch.states[index].import(local).expect("recorded import");
                if let Some(target) = resolve((states.len() + index) as u32, &row.spec) {
                    remote.push((target, row.imported));
                }
            }
            states.extend(batch.states);
        }
        propagate_remote(&mut states, remote, resolve);
        (0..).zip(states.into_iter().map(State::finish)).collect()
    }
}

/// A batch has exactly one owner. Requests arriving during analysis wait in
/// its inbox. Different batches can propagate independently, including cycles.
pub struct LiveQueue {
    count: usize,
    width: usize,
    ready: std::collections::VecDeque<usize>,
    batches: Vec<Option<LiveBatch>>,
    inbox: Vec<Vec<(usize, Atom)>>,
    failed: bool,
}

impl LiveQueue {
    pub fn new(count: u32, width: usize) -> Self {
        let count = count as usize;
        let n = count.div_ceil(width);
        Self {
            count,
            width,
            ready: (0..n).collect(),
            batches: (0..n).map(|_| None).collect(),
            inbox: vec![Vec::new(); n],
            failed: false,
        }
    }

    /// Seed named demands before the first dispatch. Every batch is already ready.
    pub fn with_exports(mut self, exports: &[(u32, Atom)]) -> Self {
        for &(id, name) in exports {
            let index = id as usize;
            if index < self.count {
                self.inbox[index / self.width].push((index % self.width, name));
            } else {
                self.failed = true;
            }
        }
        self
    }

    /// Only the first visit reads module facts. Later visits own the previous
    /// marks and need to inspect just the newly demanded public names.
    pub fn dispatch(
        &mut self,
        lookup: &dyn Fn(u32) -> Option<(std::sync::Arc<ModuleLiveness>, bool)>,
    ) -> Option<impl FnOnce() -> (usize, Option<LiveBatch>) + use<>> {
        if self.failed {
            return None;
        }
        let id = self.ready.pop_front()?;
        let existing = self.batches[id].take();
        let start = id * self.width;
        let rows = if existing.is_none() {
            (start..(start + self.width).min(self.count))
                .map(|m| lookup(m as u32))
                .collect::<Option<Vec<_>>>()
        } else {
            None
        };
        let requests = std::mem::take(&mut self.inbox[id]);
        Some(move || {
            let Some(mut batch) = existing.or_else(|| LiveBatch::analyze(rows?)) else {
                return (id, None);
            };
            let mut refs = Vec::new();
            for (local, name) in requests {
                batch.states[local].propagate(Some(name), &mut refs, |row| {
                    batch.imports.push((local, row.local))
                });
            }
            (id, Some(batch))
        })
    }

    pub fn complete(
        &mut self,
        (id, result): (usize, Option<LiveBatch>),
        resolve: &dyn Fn(u32, &str) -> Option<u32>,
    ) {
        let Some(mut batch) = result else {
            self.failed = true;
            return;
        };
        if self.failed {
            return;
        }
        for (index, local) in batch.imports.drain(..) {
            let row = batch.states[index].import(local).expect("recorded import");
            let Some(target) = resolve((id * self.width + index) as u32, &row.spec) else {
                continue;
            };
            let target = target as usize;
            if target >= self.count {
                continue;
            }
            let owner = target / self.width;
            let offset = target % self.width;
            let pending = &mut self.inbox[owner];
            if let Some(other) = &self.batches[owner] {
                let state = &other.states[offset];
                if state.all || state.observed.contains(&row.imported) {
                    continue;
                }
                if pending.is_empty() {
                    self.ready.push_back(owner);
                }
            }
            pending.push((offset, row.imported));
        }
        self.batches[id] = Some(batch);
        if !self.inbox[id].is_empty() {
            self.ready.push_back(id);
        }
    }

    /// Transfer each converged group to its corresponding optimizer tasks.
    pub fn into_batches(self) -> Option<Vec<LiveBatch>> {
        if self.failed || !self.ready.is_empty() {
            return None;
        }
        self.batches.into_iter().collect()
    }

    pub fn finish(self) -> Option<FxHashMap<u32, LiveResult>> {
        let count = self.count;
        let mut out = FxHashMap::with_capacity_and_hasher(count, Default::default());
        for batch in self.into_batches()? {
            for result in batch.into_results() {
                out.insert(out.len() as u32, result);
            }
        }
        Some(out)
    }
}
impl LiveBatch {
    /// Consume a solved batch in dense module order.
    pub fn into_results(self) -> impl ExactSizeIterator<Item = LiveResult> {
        assert!(self.imports.is_empty(), "unresolved imports");
        self.states.into_iter().map(State::finish)
    }
}
