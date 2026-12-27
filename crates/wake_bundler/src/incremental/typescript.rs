//! Runtime edges reuse scan resolution. Erased imports have separate ownership
//! and must never become runtime inputs, chunks or side effects.
use super::*;
use wake_compiler_core::{TypeImports, TypeResult};

struct Node<'a> {
    path: &'a Path,
    parsed: Arc<ParsedModule>,
    edges: Vec<(&'a str, usize)>,
}

impl IncrementalBundler {
    pub(super) fn check_typescript(
        &mut self,
        modules: &mut ModuleTable,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let ids: Vec<_> = modules
            .iter()
            .filter_map(|(&id, rec)| rec.source_type.is_typescript().then_some(id))
            .collect();
        for &id in &ids {
            if modules[&id].parsed.is_none() {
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
                rec.parsed = Some(parsed);
            }
        }
        if ids.is_empty() && self.typescript_files.is_empty() {
            return;
        }
        // The page iterator already visits IDs in ascending order.
        let index: FxHashMap<_, _> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let mut nodes = Vec::with_capacity(ids.len());

        let mut erased = Vec::new();
        for id in ids {
            let rec = &modules[&id];
            let parsed = rec.parsed.as_ref().unwrap().clone();
            if !parsed.compiler.type_requests().is_empty() {
                erased.push(nodes.len())
            }

            let edges = rec
                .dep_ids
                .iter()
                .filter(|e| e.request.kind == ModuleRequestKind::StaticImport)
                .filter_map(|e| Some((e.request.specifier.as_str(), *index.get(&e.module_id)?)))
                .collect();
            nodes.push(Node {
                path: &rec.path,
                parsed,
                edges,
            });
        }
        if erased.is_empty() && self.typescript_files.is_empty() {
            self.type_files.clear();
            return check_nodes(&nodes, &self.interner, diagnostics);
        }
        // Follow erased edges separately, including aliases in type-only dependencies.
        let mut paths: FxHashMap<PathBuf, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.path.to_owned(), i))
            .collect();
        let mut files = FxHashMap::default();
        let mut extra = Vec::new();
        let mut added = Vec::new();
        let mut pending: Vec<_> = erased
            .into_iter()
            .map(|id| (id, nodes[id].path.to_owned(), nodes[id].parsed.clone()))
            .collect();
        // Project roots share the type-only graph. They do not create runtime edges.
        let mut enqueue =
            |path: PathBuf, pending: &mut Vec<(usize, PathBuf, Arc<ParsedModule>)>| {
                if let Some(&target) = paths.get(&path) {
                    return Some(target);
                }
                let ty = match path.extension()?.to_str()? {
                    "ts" | "mts" | "cts" => SourceType::TypeScript,
                    "tsx" => SourceType::Tsx,
                    _ => return None,
                };
                let src = self.fs.read_to_string(&path).ok()?;
                let parsed = self
                    .type_files
                    .remove(&path)
                    .filter(|p| p.source.as_ref() == src)
                    .unwrap_or_else(|| {
                        Arc::new(parse_module(
                            &src,
                            &self.compiler,
                            ty,
                            self.jsx.for_path(&path),
                            self.target.clone(),
                            None,
                        ))
                    });
                extend_module_diagnostics(diagnostics, &parsed.diagnostics, &path);
                let target = nodes.len() + added.len();
                paths.insert(path.clone(), target);
                files.insert(path.clone(), parsed.clone());
                pending.push((target, path.clone(), parsed.clone()));
                added.push((path, parsed));
                Some(target)
            };
        for root in &self.typescript_files {
            enqueue(root.clone(), &mut pending);
        }
        while let Some((id, owner, parsed)) = pending.pop() {
            let dir = owner.parent().unwrap_or(Path::new("."));
            let static_requests = parsed
                .deps
                .iter()
                .filter(|d| {
                    id >= nodes.len()
                        && matches!(d.kind, DependencyKind::Import | DependencyKind::ExportFrom)
                })
                .map(|d| &d.specifier);
            for request in parsed
                .compiler
                .type_requests()
                .iter()
                .chain(static_requests)
            {
                if nodes
                    .get(id)
                    .is_some_and(|n| n.edges.iter().any(|(key, _)| key == request))
                {
                    continue;
                }
                if let Ok(path) = self.resolver.resolve(request, dir)
                    && let Some(target) = enqueue(path, &mut pending)
                {
                    extra.push((id, request.clone(), target));
                }
            }
        }
        self.type_files = files;
        for (path, parsed) in &added {
            nodes.push(Node {
                path,
                parsed: parsed.clone(),
                edges: vec![],
            });
        }
        for (id, request, target) in &extra {
            nodes[*id].edges.push((request.as_str(), *target))
        }
        check_nodes(&nodes, &self.interner, diagnostics);
    }
}

fn check_nodes(nodes: &[Node<'_>], interner: &Interner, diagnostics: &mut Vec<Diagnostic>) {
    let mut results: Vec<Option<TypeResult>> = vec![None; nodes.len()];
    let mut seen = vec![None; nodes.len()];
    let mut stack = Vec::new();
    let mut order = Vec::new();
    let mut cyclic = false;
    for root in 0..nodes.len() {
        stack.push((root, false));
        while let Some((id, exit)) = stack.pop() {
            if exit {
                order.push(id);
                seen[id] = Some(true);
                continue;
            }
            if let Some(done) = seen[id] {
                cyclic |= !done;
                continue;
            }
            seen[id] = Some(false);
            stack.push((id, true));
            for &(_, target) in &nodes[id].edges {
                stack.push((target, false));
            }
        }
    }
    // Bound circular inference. Unknown back edges are conservative.
    for _ in 0..if cyclic { 3 } else { 1 } {
        let mut changed = false;
        for &id in &order {
            let mut imports = TypeImports::default();
            for &(request, target) in &nodes[id].edges {
                if let Some(dep) = &results[target] {
                    imports.insert(request.into(), dep.exports.clone());
                }
            }
            if let Some(result) = nodes[id].parsed.compiler.check_imports(interner, imports) {
                changed |= results[id]
                    .as_ref()
                    .is_none_or(|prev| prev.exports != result.exports);
                results[id] = Some(result);
            }
        }
        if !changed {
            break;
        }
    }
    for (node, result) in nodes.iter().zip(results) {
        if let Some(result) = result {
            extend_module_diagnostics(diagnostics, &result.diagnostics, node.path);
        }
    }
}
