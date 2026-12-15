//! Reuse the split emitter's typed factory bodies, including their original parameter
//! names and placements. No graph runtime or evaluation is emitted into a registration.
use super::*;
use wake_ecma_ast::Expression;
use wake_ecma_ast::visit::{Visit, walk_expression};
use wake_federation_contract::component::INSTANCE;

pub(super) fn discovery(
    modules: &FxHashMap<u32, ModuleRec>,
    diagnostics: Vec<Diagnostic>,
) -> BuildOutput {
    let mut dependencies = Vec::new();
    for issuer in modules.values() {
        for dep in &issuer.dep_ids {
            let Some(target) = modules.get(&dep.module_id) else {
                continue;
            };
            dependencies.push(crate::ComponentDependency {
                issuer: issuer.path.clone(),
                target: target.path.clone(),
                specifier: dep.request.specifier.clone(),
                require: dep.request.kind == ModuleRequestKind::Require,
                dynamic: dep.request.kind == ModuleRequestKind::DynamicImport,
            });
        }
    }
    dependencies.sort();
    dependencies.dedup();
    let mut output = crate::single_chunk(String::new(), modules.len(), diagnostics, vec![]);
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
        "globalThis[Symbol.for(\"wake.federation.factories.v2\")](import.meta.url,{index},{entry},{{\n"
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
    modules: &FxHashMap<u32, ModuleRec>,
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
        modules: &FxHashMap<u32, ModuleRec>,
        ids: &[u32],
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for id in ids {
            let module = &modules[id];
            let reject = |message: &str| {
                Diagnostic::error(message.to_owned())
                    .with_code(FederationErrorCode::RuntimeAbi.as_str())
                    .with_path(path_to_slash(&module.path))
            };
            if !module.external_deps.is_empty() || !module.runtime_imports.is_empty() {
                diagnostics.push(reject(
                    "component factories cannot import external or v1 modules",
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
                        self.jsx.clone(),
                        self.target.clone(),
                        None,
                    )
                    .1
                })
            });
            let mut scan = UnboundImport::default();
            parsed.ast.with_ast(|program| scan.visit_program(program));
            if let Some(span) = scan.0 {
                diagnostics.push(
                    reject("component imports require a literal private target")
                        .with_primary(span, "not part of the factory graph"),
                );
            }
        }
    }
}
