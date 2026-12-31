//! Accelerate repeated non-local lookups during one depth-first binding walk.
//! The scope tree remains authoritative and survives after this index is dropped.
use super::{Atom, FxHashMap, Scope, ScopeId, SymbolId};

#[derive(Default)]
pub(super) struct Lookup {
    parent_probes: usize,
    active: Option<Box<ActiveBindings>>,
}

#[derive(Default)]
struct ActiveBindings {
    visible: FxHashMap<Atom, SymbolId>,
    undo: Vec<(ScopeId, Atom, Option<SymbolId>)>,
}

impl ActiveBindings {
    fn bind(&mut self, scope: ScopeId, name: Atom, symbol: SymbolId) {
        let previous = self.visible.insert(name, symbol);
        self.undo.push((scope, name, previous));
    }
}

impl Lookup {
    pub(super) fn resolve(
        &mut self,
        scopes: &[Scope],
        stack: &[ScopeId],
        symbols: usize,
        name: Atom,
    ) -> Option<SymbolId> {
        // Keep shallow and local-only modules allocation-free. Charge the
        // snapshot to parent probes already spent, including after a reset.
        if self.active.is_none() && self.parent_probes >= symbols.max(64) {
            let mut active = Box::<ActiveBindings>::default();
            for &id in stack {
                for (&name, &symbol) in &scopes[id as usize].bindings {
                    active.bind(id, name, symbol);
                }
            }
            self.active = Some(active);
        }
        if let Some(index) = &self.active {
            #[cfg(test)]
            LOOKUP_PROBES.set(LOOKUP_PROBES.get() + 1);
            return index.visible.get(&name).copied();
        }
        let mut walked = 0;
        let mut result = None;
        for &id in stack.iter().rev() {
            #[cfg(test)]
            LOOKUP_PROBES.set(LOOKUP_PROBES.get() + 1);
            result = scopes[id as usize].bindings.get(&name).copied();
            if result.is_some() {
                break;
            }
            walked += 1;
        }
        if stack.len() >= 8 {
            self.parent_probes = self.parent_probes.saturating_add(walked);
        }
        result
    }

    pub(super) fn bind(&mut self, current: ScopeId, scope: ScopeId, name: Atom, symbol: SymbolId) {
        if let Some(active) = &mut self.active {
            if scope == current {
                active.bind(scope, name, symbol);
            } else {
                // A late var/hoist into an ancestor could change a shadowed
                // binding below an undo record. Restart from the scope tree.
                self.active = None;
                self.parent_probes = 0;
            }
        }
    }

    pub(super) fn exit(&mut self, scope: ScopeId) {
        let Some(active) = &mut self.active else {
            return;
        };
        while active.undo.last().is_some_and(|entry| entry.0 == scope) {
            let (_, name, previous) = active.undo.pop().unwrap();
            if let Some(symbol) = previous {
                active.visible.insert(name, symbol);
            } else {
                active.visible.remove(&name);
            }
        }
    }
}

// Compare actual lookup work on the parser's real scope hierarchy.
#[cfg(test)]
thread_local! {
    static LOOKUP_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod lookup_tests {
    use super::LOOKUP_PROBES;
    use crate::{Interner, SemanticModel, SourceType, analyze};

    fn bind(src: &str, ty: SourceType) -> SemanticModel {
        let interner = Interner::new();
        let parsed = wake_ecma_parser::parse(src, &interner, ty);
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        LOOKUP_PROBES.set(0);
        parsed
            .module
            .with_ast(|program| analyze(program, &interner))
    }

    #[test]
    fn deep_resolution_bounds_scope_probes() {
        let depth = 16;
        let count = 256;
        let src = format!(
            "const outer=0;{}{}{}",
            "{".repeat(depth),
            "outer;missing;".repeat(count),
            "}".repeat(depth)
        );
        let model = bind(&src, SourceType::Module);
        assert_eq!(model.references.len(), 2 * count);
        assert_eq!(model.unresolved_count(), count);
        let baseline = (depth + 1) * 2 * count;
        let probes = LOOKUP_PROBES.get();
        assert_eq!(probes, 576);
        assert!(
            probes <= model.references.len() + 128,
            "{probes} probes for {baseline} baseline lookups"
        );
    }

    #[test]
    fn deep_resolution_matches_scope_chain_after_shadowing_and_unwind() {
        let src = format!("let outer=1; {} {} {}
            {{outer;let outer=2;outer;}}
            outer;
            function f(x=outer) {{ let outer=3; x; outer; arguments; try {{throw 1}} catch(outer) {{ outer; }} }}
            {{function nested() {{ return outer; }} nested();}}
            nested();
            outer;",
            "{".repeat(12), "outer;other;".repeat(80), "}".repeat(12));
        for goal in [SourceType::Script, SourceType::Module] {
            let model = bind(&src, goal);
            for reference in &model.references {
                assert_eq!(
                    reference.resolved,
                    model.resolve_in(reference.scope, reference.name)
                );
            }
            assert_ne!(
                model.references[160].resolved,
                model.references[162].resolved
            );
            assert_eq!(
                model.references[162].resolved,
                model.references.last().unwrap().resolved
            );
        }
    }
}
