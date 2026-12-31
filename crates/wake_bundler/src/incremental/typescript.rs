//! Runtime edges reuse scan resolution. Erased imports have separate ownership
//! and must never become runtime inputs, chunks or side effects.
use super::*;
use std::collections::VecDeque;
mod aliases;
mod retained;
pub(super) use retained::Retained;
use wake_compiler_core::{TypeImports, TypeResult};

#[derive(Default)]
pub(crate) struct Work {
    pub(crate) evaluations: usize,
    pub(crate) nodes: usize,
    pub(crate) edges: usize,
    pub(crate) reads: usize,
}

/// Only erased sources belong here. Runtime inputs are charged by LoadCache.
#[derive(Default)]
pub(super) struct TypeFiles {
    entries: FxHashMap<PathBuf, (usize, Arc<ParsedModule>)>,
    pub(super) source_bytes: usize,
}

impl TypeFiles {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.source_bytes = 0;
    }

    fn replace(&mut self, path: &Path, parsed: Arc<ParsedModule>) {
        let previous = &mut self.entries.get_mut(path).expect("discovered type input").1;
        self.source_bytes -= previous.source.len();
        self.source_bytes += parsed.source.len();
        *previous = parsed;
    }
}

struct Node {
    path: PathBuf,
    parsed: Arc<ParsedModule>,
    edges: Vec<(String, usize)>,
}

impl Node {
    fn targets(&self) -> FxHashMap<&str, usize> {
        self.edges
            .iter()
            .map(|(spec, target)| (spec.as_str(), *target))
            .collect()
    }
}

fn erased_source_type(path: &Path) -> Option<SourceType> {
    match path.extension()?.to_str()? {
        "ts" | "mts" | "cts" => Some(SourceType::TypeScript),
        "tsx" => Some(SourceType::Tsx),
        _ => None,
    }
}

impl IncrementalBundler {
    fn type_input(&self, modules: &mut ModuleTable, id: u32) -> Arc<ParsedModule> {
        if let Some(parsed) = &modules[&id].parsed {
            return parsed.clone();
        }
        let rec = modules.get_mut(&id).expect("TypeScript input");
        let (vc, parsed) = self.engine.enter(|| {
            parse_request(
                rec.tracked_content(),
                self.compiler.clone(),
                rec.source_type,
                self.jsx.for_path(&rec.path),
                self.target.clone(),
                self.jsx.dev.then(|| Arc::from(path_to_slash(&rec.path))),
            )
        });
        rec.parse_vc = Some(vc);
        rec.parsed = Some(parsed.clone());
        parsed
    }

    fn read_type_file(&mut self, path: &Path) -> Option<Arc<ParsedModule>> {
        let ty = erased_source_type(path)?;
        self.type_work.reads += 1;
        let src = self.fs.read_to_string(path).ok()?;
        #[cfg(feature = "stage-profile")]
        crate::work::read_bytes(src.len());
        if let Some((_, previous)) = self.type_files.entries.get(path)
            && previous.source.as_ref() == src
        {
            return Some(previous.clone());
        }
        Some(Arc::new(parse_module(
            &Arc::<str>::from(src),
            &self.compiler,
            ty,
            self.jsx.for_path(path),
            self.target.clone(),
            None,
        )))
    }

    pub(super) fn check_typescript(
        &mut self,
        modules: &mut ModuleTable,
        diagnostics: &mut Vec<Diagnostic>,
        refreshed_graph: bool,
    ) {
        if let Some(mut graph) = self.type_graph.take()
            && refreshed_graph
            && diagnostics.is_empty()
            && graph.refresh(self, modules, diagnostics)
        {
            if diagnostics.is_empty() {
                self.type_graph = Some(graph);
            }
            return;
        }
        // Only a certified runtime refresh keeps IDs stable. Rebuild on any
        // changed request list, including erased imports invisible to the linker.
        let ids: Vec<_> = modules
            .iter()
            .filter_map(|(&id, rec)| rec.source_type.is_typescript().then_some(id))
            .collect();
        if ids.is_empty() && self.typescript_files.is_empty() {
            self.type_files.clear();
            return;
        }
        let index: FxHashMap<_, _> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let mut nodes = Vec::with_capacity(ids.len());
        let mut pending = Vec::new();
        for id in ids {
            let parsed = self.type_input(modules, id);
            let rec = &modules[&id];
            if !parsed.compiler.type_requests().is_empty() {
                pending.push(nodes.len())
            }
            let edges = rec
                .dep_ids
                .iter()
                .filter(|e| e.request.kind == ModuleRequestKind::StaticImport)
                .filter_map(|e| Some((e.request.specifier.clone(), *index.get(&e.module_id)?)))
                .collect();
            nodes.push(Node {
                path: rec.path.clone(),
                parsed,
                edges,
            });
        }

        let mut missing = aliases::Missing::default();
        let mut complete = true;
        if pending.is_empty() && self.typescript_files.is_empty() {
            self.type_files.clear();
        } else {
            complete = self.discover_types(&mut nodes, pending, &mut missing, diagnostics);
        }
        let (results, order) = check_nodes(
            &nodes,
            &self.interner,
            diagnostics,
            &missing,
            &mut self.type_work,
        );
        if self.load_cache_enabled
            && !self.one_shot
            && complete
            && diagnostics.is_empty()
            && let Some(order) = order
        {
            self.type_graph = Some(Box::new(Retained::new(nodes, results, index, order)));
        }
    }

    fn discover_types(
        &mut self,
        nodes: &mut Vec<Node>,
        mut pending: Vec<usize>,
        missing: &mut aliases::Missing,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        let runtime = nodes.len();
        let mut paths: FxHashMap<PathBuf, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.path.clone(), i))
            .collect();
        let mut files = TypeFiles::default();
        let mut complete = true;
        let mut enqueue =
            |this: &mut Self, path: PathBuf, nodes: &mut Vec<Node>, pending: &mut Vec<usize>| {
                if let Some(&target) = paths.get(&path) {
                    return Some(target);
                }
                let parsed = this.read_type_file(&path)?;
                extend_module_diagnostics(diagnostics, &parsed.diagnostics, &path);
                let target = nodes.len();
                paths.insert(path.clone(), target);
                files.source_bytes += parsed.source.len();
                files.entries.insert(path.clone(), (target, parsed.clone()));
                pending.push(target);
                nodes.push(Node {
                    path,
                    parsed,
                    edges: vec![],
                });
                Some(target)
            };
        for root in self.typescript_files.clone() {
            complete &= enqueue(self, root, nodes, &mut pending).is_some();
        }
        while let Some(id) = pending.pop() {
            let owner = nodes[id].path.clone();
            let parsed = nodes[id].parsed.clone();
            let dir = owner.parent().unwrap_or(Path::new("."));
            let static_requests = parsed
                .deps
                .iter()
                .filter(|d| {
                    id >= runtime
                        && matches!(d.kind, DependencyKind::Import | DependencyKind::ExportFrom)
                })
                .map(|d| &d.specifier);
            // Index each explicit and erased request once, including missing targets.
            let mut edges = std::mem::take(&mut nodes[id].edges);
            let mut visited = FxHashSet::default();
            visited.extend(edges.iter().map(|(spec, _)| spec.as_str()));
            let mut extra = Vec::with_capacity(parsed.compiler.type_requests().len());
            for request in parsed
                .compiler
                .type_requests()
                .iter()
                .chain(static_requests)
            {
                if !visited.insert(request.as_str()) {
                    continue;
                }
                match self.resolver.resolve(request, dir) {
                    Ok(path) => {
                        if let Some(target) = enqueue(self, path, nodes, &mut pending) {
                            extra.push((request.clone(), target));
                        } else {
                            complete = false;
                        }
                    }
                    Err(error) => {
                        complete = false;
                        if matches!(error.kind(), wake_resolver::ResolveErrorKind::NotFound) {
                            missing.entry(id).or_default().insert(request.clone());
                        }
                    }
                }
            }
            nodes[id].edges = if edges.is_empty() {
                extra
            } else {
                edges.extend(extra);
                edges
            };
        }
        self.type_files = files;
        complete
    }
}

type Results = Vec<Option<TypeResult>>;

// Iterative Kosaraju. Reverse edges also drive propagation within each SCC.
// Every build starts from the current edges, never a result from a removed edge.
fn check_nodes(
    nodes: &[Node],
    interner: &Interner,
    diagnostics: &mut Vec<Diagnostic>,
    missing: &aliases::Missing,
    work: &mut Work,
) -> (Results, Option<Vec<usize>>) {
    let mut order = Vec::with_capacity(nodes.len());
    let mut seen = vec![None; nodes.len()];
    let mut stack = Vec::new();
    let mut has_cycle = false;
    for root in 0..nodes.len() {
        if seen[root].is_some() {
            continue;
        }
        seen[root] = Some(false);
        stack.push((root, 0));
        while let Some((id, edge)) = stack.last_mut() {
            if let Some(&(_, dep)) = nodes[*id].edges.get(*edge) {
                *edge += 1;
                match seen[dep] {
                    None => {
                        seen[dep] = Some(false);
                        stack.push((dep, 0));
                    }
                    Some(false) => has_cycle = true,
                    Some(true) => {}
                }
            } else {
                seen[*id] = Some(true);
                order.push(*id);
                stack.pop();
            }
        }
    }

    let mut results: Vec<Option<TypeResult>> = vec![None; nodes.len()];
    let order = if has_cycle {
        solve_components(nodes, order, interner, diagnostics, work, &mut results);
        None
    } else {
        for &id in &order {
            aliases::diagnose(nodes, &[id], false, interner, diagnostics);
            results[id] = evaluate(nodes, id, &results, interner, false, work);
        }
        Some(order)
    };
    aliases::validate_imports(
        nodes,
        0..nodes.len(),
        &results,
        missing,
        interner,
        diagnostics,
    );
    for (node, result) in nodes.iter().zip(&results) {
        if let Some(result) = result {
            extend_module_diagnostics(diagnostics, &result.diagnostics, &node.path);
        }
    }
    (results, order)
}

fn evaluate(
    nodes: &[Node],
    id: usize,
    results: &[Option<TypeResult>],
    interner: &Interner,
    cyclic: bool,
    work: &mut Work,
) -> Option<TypeResult> {
    let node = &nodes[id];
    work.nodes += 1;
    work.edges += node.edges.len();
    let mut imports = TypeImports::default();
    imports.reserve(node.edges.len());
    for (request, dep) in &node.edges {
        if let Some(result) = &results[*dep] {
            imports.insert(request.clone(), result.exports.clone());
        }
    }
    #[cfg(feature = "stage-profile")]
    let before = work.evaluations;
    let result = node.parsed.compiler.check_imports_counted(
        interner,
        imports,
        cyclic,
        &mut work.evaluations,
    );
    #[cfg(feature = "stage-profile")]
    {
        use crate::work::CheckAction;
        let action = if work.evaluations != before {
            CheckAction::Evaluated
        } else if result.is_none() || node.edges.is_empty() {
            CheckAction::NoLinkedCheck
        } else {
            CheckAction::Reused
        };
        trace_step(nodes, id, cyclic, action);
    }
    result
}

#[cfg(feature = "stage-profile")]
fn trace_step(nodes: &[Node], id: usize, cyclic: bool, action: crate::work::CheckAction) {
    let node = &nodes[id];
    crate::work::type_step(|| crate::work::TypeStep {
        path: node.path.to_owned(),
        dependencies: node
            .edges
            .iter()
            .map(|&(_, dep)| nodes[dep].path.to_owned())
            .collect(),
        cyclic,
        action,
    });
}

fn solve_components(
    nodes: &[Node],
    order: Vec<usize>,
    interner: &Interner,
    diagnostics: &mut Vec<Diagnostic>,
    work: &mut Work,
    results: &mut [Option<TypeResult>],
) {
    let mut consumers = vec![Vec::new(); nodes.len()];
    for (id, node) in nodes.iter().enumerate() {
        for &(_, dep) in &node.edges {
            consumers[dep].push(id);
        }
    }
    let mut components = vec![usize::MAX; nodes.len()];
    let mut members = Vec::with_capacity(nodes.len());
    let mut ranges = Vec::new();
    for root in order.into_iter().rev() {
        if components[root] != usize::MAX {
            continue;
        }
        let start = members.len();
        members.push(root);
        components[root] = start;
        let mut cursor = start;
        while cursor < members.len() {
            for &id in &consumers[members[cursor]] {
                if components[id] == usize::MAX {
                    members.push(id);
                    components[id] = start;
                }
            }
            cursor += 1;
        }
        ranges.push(start..cursor);
    }

    let mut queue = VecDeque::new();
    let mut queued = vec![true; nodes.len()];
    for range in ranges.into_iter().rev() {
        let component = range.start;
        let group = &members[range];
        let cyclic = group.len() > 1 || consumers[group[0]].contains(&group[0]);
        aliases::diagnose(nodes, group, cyclic, interner, diagnostics);
        if !cyclic {
            let id = group[0];
            results[id] = evaluate(nodes, id, results, interner, false, work);
            continue;
        }
        queue.extend(group.iter().copied());
        // A divergent transfer function must fail explicitly. Budget work,
        // not rounds: long finite alias chains can traverse the SCC many times.
        let mut remaining = 1_000_000usize;
        while let Some(id) = queue.pop_front() {
            queued[id] = false;
            let node = &nodes[id];
            let Some(rest) = remaining.checked_sub(node.edges.len() + 1) else {
                diagnostics.push(
                    Diagnostic::error(
                        "Type inference exhausted its work budget before reaching a fixed point.",
                    )
                    .with_code("TS2589")
                    .with_path(path_to_slash(&node.path)),
                );
                return;
            };
            remaining = rest;
            let Some(result) = evaluate(nodes, id, results, interner, true, work) else {
                continue;
            };
            // An exhausted computation is not a provisional shape. Do not
            // feed its partial exports back into the component.
            if result
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("TS2589"))
            {
                results[id] = Some(result);
                return;
            }
            if results[id]
                .as_ref()
                .is_none_or(|prev| prev.exports != result.exports)
            {
                work.edges += consumers[id].len();
                for &consumer in &consumers[id] {
                    if components[consumer] == component && !queued[consumer] {
                        queued[consumer] = true;
                        queue.push_back(consumer);
                    }
                }
            }
            results[id] = Some(result);
        }
    }
}

#[cfg(test)]
#[test]
fn shared_type_input_does_not_detach_a_clean_runtime_page() {
    let fs = Arc::new(wake_common::MemoryFileSystem::from_files([(
        "main.ts",
        "export const x:number=1;",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.enable_load_cache();
    assert!(!bundler.build(Path::new("main.ts")).has_errors());
    let original = &bundler.stable_graph.as_ref().unwrap().modules;
    let mut fork = original.clone();
    let id = *original.keys().next().unwrap();
    assert!(original[&id].parsed.is_some());
    let _ = bundler.type_input(&mut fork, id);
    assert!(std::ptr::eq(&original[&id], &fork[&id]));
}
