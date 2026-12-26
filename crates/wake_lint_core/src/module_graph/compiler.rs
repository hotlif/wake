//! Optional project hints use the compiler's liveness algorithm. Only source ranges
//! survive the analysis; no parser arena or interner is retained in the graph.
use super::{ModuleFile, ModuleResolution};
use crate::ModuleRequestKind;
use wake_common::{FxHashMap, FxHashSet, Interner, Span};
use wake_ecma_ast::{Pattern, Statement};
use wake_ecma_parser::{ParseOptions, parse_source};
use wake_graph::{LiveResult, collect_module_liveness, compute_live_keep};

#[derive(Default, Debug)]
pub(super) struct Hints {
    pub exports: Vec<Span>,
    pub calls: Vec<Span>,
}

pub(super) fn analyze(files: &[ModuleFile]) -> Vec<Hints> {
    let mut hints: Vec<_> = files.iter().map(|_| Hints::default()).collect();
    let mut targets = vec![FxHashMap::default(); files.len()];
    let mut imported = FxHashSet::default();
    let mut public = FxHashSet::default();
    for (id, file) in files.iter().enumerate() {
        if file.incomplete {
            return hints;
        }
        for (req, res) in file.edges() {
            if req.type_only {
                continue;
            }
            let Some(spec) = req.specifier.as_ref().and_then(|s| s.as_str()) else {
                return hints;
            };
            let ModuleResolution::File { target, .. } = res else {
                if !matches!(
                    res,
                    ModuleResolution::Builtin(_) | ModuleResolution::Resource { .. }
                ) {
                    return hints;
                }
                continue;
            };
            let tid = target.0 as u32;
            if !matches!(
                req.kind,
                ModuleRequestKind::Import | ModuleRequestKind::Export
            ) {
                public.insert(tid);
                continue;
            }
            if targets[id].insert(spec, tid).is_some_and(|old| old != tid) {
                return hints;
            }
            imported.insert(tid);
        }
    }
    // No entry configuration is needed. Treat every root as public. Disconnected
    // cycles without an identifiable root are excluded from export diagnostics.
    public.extend((0..files.len() as u32).filter(|id| !imported.contains(id)));
    let Some(entry) = public.iter().copied().min() else {
        return hints;
    };
    let mut reachable = public.clone();
    let mut pending: Vec<_> = public.iter().copied().collect();
    while let Some(id) = pending.pop() {
        for &target in targets[id as usize].values() {
            if reachable.insert(target) {
                pending.push(target);
            }
        }
    }
    let interner = Interner::new();
    let mut facts = Vec::with_capacity(files.len());
    let mut names = Vec::with_capacity(files.len());
    for file in files {
        let parsed = parse_source(
            &file.source,
            &interner,
            file.source_type,
            ParseOptions::default(),
        );
        if parsed.parsed.has_errors() {
            return hints;
        }
        let mut spans = Vec::new();
        facts.push(parsed.parsed.module.with_ast(|program| {
            for stmt in &program.body {
                let Statement::ExportNamed(export) = stmt else {
                    continue;
                };
                match &export.declaration {
                    Some(Statement::VariableDeclaration(d)) => {
                        for v in &d.declarations {
                            if let Pattern::Ident(id) = v.id {
                                spans.push((id.name, id.span));
                            }
                        }
                    }
                    Some(Statement::FunctionDeclaration(f)) => {
                        if let Some(id) = f.id {
                            spans.push((id.name, id.span));
                        }
                    }
                    Some(Statement::ClassDeclaration(c)) => {
                        if let Some(id) = c.id {
                            spans.push((id.name, id.span));
                        }
                    }
                    _ => {}
                }
            }
            collect_module_liveness(program, &interner)
        }));
        for e in &parsed.exports {
            if !e.type_only {
                for s in &e.specifiers {
                    if !s.type_only {
                        spans.push((interner.intern(&s.exported.value), s.exported.span));
                    }
                }
            }
        }
        names.push(spans);
    }
    let modules = facts
        .iter()
        .enumerate()
        .map(|(id, m)| (id as u32, m))
        .collect();
    let resolve = |id: u32, spec: &str| targets[id as usize].get(spec).copied();
    let live = compute_live_keep(&modules, &resolve, entry, &public);
    for (i, m) in facts.iter().enumerate() {
        let id = i as u32;
        if !reachable.contains(&id) {
            continue;
        }
        if !public.contains(&id)
            && let Some(LiveResult::Names { observed, .. }) = live.get(&id)
        {
            for &(name, span) in &names[i] {
                if !observed.contains(&name) {
                    hints[i].exports.push(span);
                }
            }
        }
        if m.discarded_calls.is_empty() {
            continue;
        }
        let imports: FxHashMap<_, _> = m.named_imports.iter().map(|imp| (imp.local, imp)).collect();
        for &(callee, span) in &m.discarded_calls {
            if let Some(imp) = imports.get(&callee)
                && let Some(target) = resolve(id, &imp.spec)
                && files[target as usize].requests.is_empty()
                && facts[target as usize].pure_exports.contains(&imp.imported)
            {
                hints[i].calls.push(span);
            }
        }
    }
    hints
}
