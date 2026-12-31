//! Reuse the split emitter's typed factory bodies, including their original parameter
//! names and placements. No graph runtime or evaluation is emitted into a registration.
use super::*;
use wake_ecma_ast::visit::{Visit, walk_expression};
use wake_ecma_ast::{ExportDefaultKind, Expression, Statement};
use wake_federation_contract::component::INSTANCE;

pub(super) fn discovery(modules: &ModuleTable, diagnostics: Vec<Diagnostic>) -> BuildOutput {
    let mut dependencies = Vec::new();
    for issuer in modules.values() {
        for dep in issuer.dep_ids.iter() {
            let Some(target) = modules.get(&dep.module_id) else {
                continue;
            };
            dependencies.push(crate::ComponentDependency {
                issuer: issuer.path.clone(),
                target: target.path.clone(),
                specifier: dep.request.specifier.clone(),
                require: dep.request.kind == ModuleRequestKind::Require,
                dynamic: dep.request.kind == ModuleRequestKind::DynamicImport,
                target_uses_instance: target
                    .shared_imports
                    .iter()
                    .any(|(_, key, _)| key == INSTANCE),
            });
        }
    }
    dependencies.sort();
    dependencies.dedup();
    let mut output = crate::single_chunk(String::new(), modules.len(), diagnostics, vec![], false);
    output.component_plan = Some(crate::ComponentPlan::Dependencies(dependencies));
    output
}

/// Hand the compiler an asynchronous broker request for direct import("package").
/// A static import of the same key still uses the prepared synchronous binding.
pub(super) fn defer_dynamic_shares(data: &mut EmitLinkerData) {
    data.shared_imports.retain(|(request, _, _)| {
        if request.kind == ModuleRequestKind::DynamicImport {
            data.runtime_imports.push(request.specifier.clone());
            false
        } else {
            true
        }
    });
}

pub(super) fn registration(index: u32, entry: u32, entries: &str) -> (String, usize) {
    let mut source = format!(
        "globalThis[Symbol.for(\"wake.federation.factories.v1\")](import.meta.url,{index},{entry},{{\n"
    );
    let offset = source.len();
    source.push_str(entries);
    source.push_str("});\n");
    (source, offset)
}

pub(super) fn single_graph(
    edges: &FxHashMap<u32, ModuleEdges>,
    entry: u32,
    ids: &[u32],
) -> ChunkGraph {
    crate::chunk::connect_chunks(
        edges,
        vec![crate::chunk::ChunkPlan {
            id: 0,
            kind: ChunkKind::Initial,
            name: "entry".to_owned(),
            roots: vec![entry],
            modules: ids.to_vec(),
        }],
    )
}

pub(super) fn shared_requirements(
    chunks: &[OutputChunk],
    modules: &ModuleTable,
    names: &FxHashMap<u32, GeneratedModuleRuntimeNames>,
) -> BTreeMap<u32, Vec<String>> {
    chunks
        .iter()
        .map(|chunk| {
            let keys = chunk
                .module_ids
                .iter()
                .filter(|id| names.get(id).is_some_and(|n| n.capabilities.shared))
                .flat_map(|id| &modules[id].shared_imports)
                .filter(|(request, key, _)| {
                    key != INSTANCE && request.kind != ModuleRequestKind::DynamicImport
                })
                .map(|(_, key, _)| key.clone())
                .collect::<BTreeSet<_>>();
            (chunk.chunk_id, keys.into_iter().collect())
        })
        .collect()
}

// Only the first executable expression can be proven here without a
// control-flow walk. Never look through calls, functions or conditional arms.
fn immediate_import<'a>(statement: &'a Statement<'a>) -> Option<&'a Expression<'a>> {
    let expr = match statement {
        Statement::Expression(expr) => Some(&expr.expression),
        Statement::VariableDeclaration(decl) => decl.declarations.first()?.init.as_ref(),
        Statement::ExportNamed(export) => immediate_import(export.declaration.as_ref()?),
        Statement::ExportDefault(export) => match &export.declaration {
            ExportDefaultKind::Expression(expr) => Some(expr),
            _ => None,
        },
        _ => None,
    }?;
    Some(match expr {
        Expression::Await(expr) => &expr.argument,
        _ => expr,
    })
}

pub(super) fn parallel_reads(
    graph: &ChunkGraph,
    edges: &FxHashMap<u32, u32>,
) -> BTreeMap<u32, u32> {
    if edges.is_empty() {
        return BTreeMap::new();
    }
    let mut hints = BTreeMap::new();
    for chunk in &graph.chunks {
        // A shared or multi-module chunk can be registered without running
        // this module. Only a single entry or async root is unambiguous.
        if let [id] = chunk.modules.as_slice()
            && chunk.kind != ChunkKind::Shared
            && let Some(target) = edges.get(id).and_then(|id| graph.module_chunk.get(id))
            && graph
                .chunk_dynamic_deps
                .get(&chunk.id)
                .is_some_and(|ids| ids.contains(target))
        {
            hints.insert(chunk.id, *target);
        }
    }
    hints
}

#[derive(Default)]
struct UnboundImport(Option<Span>);

impl<'a> Visit<'a> for UnboundImport {
    fn visit_expression(&mut self, expression: &Expression<'a>) {
        if let Expression::Import(import) = expression
            && (!matches!(import.source, Expression::StringLiteral(_)) || import.options.is_some())
        {
            self.0 = Some(import.span);
        }
        walk_expression(self, expression);
    }
}

impl IncrementalBundler {
    pub(crate) fn enable_component_discovery(&mut self) {
        self.component_discovery = true;
    }

    pub(super) fn validate_component_modules(
        &self,
        modules: &ModuleTable,
        ids: &[u32],
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (FxHashMap<u32, u32>, BTreeMap<String, Option<u32>>) {
        let mut intents = BTreeMap::new();
        let mut immediate = FxHashMap::default();
        for id in ids {
            let module = &modules[id];
            let reject = |message: &str| {
                Diagnostic::error(message.to_owned())
                    .with_code(FederationErrorCode::RuntimeAbi.as_str())
                    .with_path(path_to_slash(&module.path))
            };
            if !module.external_deps.is_empty() || !module.runtime_imports.is_empty() {
                diagnostics.push(reject(
                    "component factories cannot import external or container modules",
                ));
            }
            for (request, key, scope) in &module.shared_imports {
                if request.kind == ModuleRequestKind::DynamicImport
                    && (request.specifier != *key
                        || key == INSTANCE
                        || !self
                            .federation_shared
                            .iter()
                            .any(|(_, name, allowed)| name == INSTANCE && allowed == scope))
                {
                    diagnostics.push(reject(
                        "dynamic shares require a matching private component scope",
                    ));
                }
            }
            let parsed = module.parsed.clone().unwrap_or_else(|| {
                self.engine.enter(|| {
                    parse_request(
                        module.tracked_content(),
                        self.compiler.clone(),
                        module.source_type,
                        self.jsx.for_path(&module.path),
                        self.target.clone(),
                        None,
                    )
                    .1
                })
            });
            if let Some(keys) = &parsed.intents {
                for dep in module.dep_ids.iter() {
                    if dep.request.kind == ModuleRequestKind::DynamicImport
                        && keys.contains(&dep.request.specifier)
                    {
                        let token = intent::token(&dep.request.specifier);
                        let target = intents.entry(token).or_insert(Some(dep.module_id));
                        if *target != Some(dep.module_id) {
                            *target = None;
                        }
                    }
                }
            }
            let mut scan = UnboundImport::default();
            parsed.ast.with_ast(|program| {
                scan.visit_program(program);
                if !module.dep_ids.is_empty()
                    && module.shared_imports.is_empty()
                    && let Some(Expression::Import(import)) =
                        program.body.first().and_then(immediate_import)
                    && import.options.is_none()
                    && let Expression::StringLiteral(literal) = import.source
                    && let Some(spec) = self.compiler.interner().resolve_js(literal.value).as_str()
                    && module
                        .dep_ids
                        .iter()
                        .all(|dep| dep.request.kind == ModuleRequestKind::DynamicImport)
                    && let Some(dep) = module
                        .dep_ids
                        .iter()
                        .find(|dep| dep.request.specifier == spec)
                {
                    immediate.insert(*id, dep.module_id);
                }
            });
            if let Some(span) = scan.0 {
                diagnostics.push(
                    reject("component imports require a literal private target")
                        .with_primary(span, "not part of the factory graph"),
                );
            }
        }
        (immediate, intents)
    }
}
