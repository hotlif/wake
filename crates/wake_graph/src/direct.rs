//! For a dense graph with local exports and named imports, only named
//! demands cross a module boundary. Close local references in one scratch
//! stack, and keep the remote worklist independent of declaration depth.
//! Star, namespace and forwarding edges use the general resolver.

use super::*;

struct State<'a> {
    facts: &'a ModuleLiveness,
    wide: Option<Box<FxHashMap<Atom, &'a NamedImport>>>,
    live: u64,
    all: bool,
    observed: FxHashSet<Atom>,
    retained: FxHashSet<Atom>,
}

impl<'a> State<'a> {
    fn new(facts: &'a ModuleLiveness) -> Option<Self> {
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
                    .map(|row| (row.local, row))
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

    fn import(&self, local: Atom) -> Option<&'a NamedImport> {
        match &self.wide {
            Some(table) => table.get(&local).copied(),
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
            table.values().copied().for_each(visit);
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
        .map(|id| State::new(mods.get(&id)?))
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
    while let Some((id, name)) = remote.pop() {
        if let Some(state) = states.get_mut(id as usize) {
            state.propagate(Some(name), &mut refs, |row| {
                if let Some(target) = resolve(id, &row.spec) {
                    remote.push((target, row.imported));
                }
            });
        }
    }
    Some(
        (0..count)
            .zip(states.into_iter().map(State::finish))
            .collect(),
    )
}
