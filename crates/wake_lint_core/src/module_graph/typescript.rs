//! Dependency-first TypeScript checks on an immutable lint snapshot.
//! A job owns one strongly connected component and only its imported signatures.
use super::{ModuleGraph, ModuleId, ModuleResolution, topology};
use crate::{LintError, SourceType};
use std::sync::Arc;
use wake_common::{Diagnostic, FxHashMap, Interner, ScriptOptions};
use wake_ecma_parser::{ParseOptions, parse_configured};
use wake_typescript_checker::{CheckOptions, Exports, Imports, PreparedModule};

pub struct TypeOutput {
    exports: Arc<Exports>,
    pub diagnostics: Vec<Diagnostic>,
}
struct Input {
    id: ModuleId,
    text: Arc<str>,
    language: SourceType,
    edges: Vec<(String, ModuleId)>,
}
pub struct TypeGroup(Vec<Input>);

impl ModuleGraph {
    /// Components in one layer are independent. Kosaraju visits importers
    /// first, so reversing its component order gives dependencies first.
    pub fn typescript_layers(&self) -> Result<Vec<Vec<TypeGroup>>, LintError> {
        let policy = topology::Policy {
            commonjs: false,
            dynamic: false,
            types: true,
            ignore_external: false,
        };
        let facts = self.cycles[policy.key()]
            .get_or_init(|| topology::build(self, policy))
            .as_ref()
            .map_err(Clone::clone)?;
        let mut groups: Vec<Vec<Input>> = (0..self.files.len()).map(|_| Vec::new()).collect();
        for (index, file) in self.files.iter().enumerate() {
            if !file.source_type.is_typescript() {
                continue;
            }
            let mut edges = Vec::new();
            for (req, res) in file.edges() {
                if policy.includes(req, res)
                    && req.attributes_known
                    && let ModuleResolution::File { target, .. } = res
                    && self.files[target.0].source_type.is_typescript()
                    && let Some(spec) = req.specifier.as_ref().and_then(|s| s.as_str())
                {
                    edges.push((spec.to_string(), *target));
                }
            }
            groups[facts.component[index]].push(Input {
                id: ModuleId(index),
                text: file.source.clone(),
                language: file.source_type,
                edges,
            });
        }
        let mut depths = vec![0; groups.len()];
        let mut layers = Vec::new();
        for &root in facts.order.iter().rev() {
            let inputs = std::mem::take(&mut groups[root]);
            if inputs.is_empty() {
                continue;
            }
            let depth = inputs
                .iter()
                .flat_map(|f| f.edges.iter())
                .map(|(_, id)| facts.component[id.0])
                .filter(|&dep| dep != root)
                .map(|dep| depths[dep] + 1)
                .max()
                .unwrap_or(0);
            depths[root] = depth;
            layers.resize_with(layers.len().max(depth + 1), Vec::new);
            layers[depth].push(TypeGroup(inputs));
        }
        Ok(layers)
    }
}

impl TypeGroup {
    pub fn prepare(
        self,
        previous: &FxHashMap<ModuleId, TypeOutput>,
        script: Arc<ScriptOptions>,
    ) -> impl FnOnce() -> FxHashMap<ModuleId, TypeOutput> + Send + 'static {
        let mut signatures: FxHashMap<_, _> = self
            .0
            .iter()
            .flat_map(|input| &input.edges)
            .filter_map(|(_, id)| previous.get(id).map(|r| (*id, r.exports.clone())))
            .collect();
        move || {
            let interner = Interner::new();
            let mut results = FxHashMap::default();
            let cyclic = self.0.len() > 1
                || self
                    .0
                    .iter()
                    .any(|f| f.edges.iter().any(|(_, id)| *id == f.id));
            let modules: Vec<_> = self
                .0
                .into_iter()
                .filter_map(|input| {
                    let parsed = parse_configured(
                        &input.text,
                        &interner,
                        input.language,
                        ParseOptions::default(),
                        true,
                        Some(&script),
                    );
                    // Configured parsing can report TS1294 even when the
                    // ordinary syntax pass succeeds. The host de-duplicates
                    // ordinary parse errors before presenting diagnostics.
                    if parsed.has_errors() || script.no_check {
                        results.insert(
                            input.id,
                            TypeOutput {
                                exports: Arc::default(),
                                diagnostics: parsed.diagnostics,
                            },
                        );
                        return None;
                    }
                    let bound = PreparedModule::new(&parsed.module, &interner);
                    Some((input, parsed, bound))
                })
                .collect();
            // Match the bundler's bounded inference for cycles. Acyclic
            // modules are checked once, using the final dependency exports.
            for _ in 0..if cyclic { 3 } else { 1 } {
                let mut changed = false;
                for (input, parsed, bound) in &modules {
                    let imports: Imports = input
                        .edges
                        .iter()
                        .filter_map(|(spec, id)| {
                            signatures.get(id).map(|e| (spec.clone(), e.clone()))
                        })
                        .collect();
                    let (diagnostics, exports) = bound.check_with_options(
                        &parsed.module,
                        &interner,
                        &parsed.annotations,
                        CheckOptions::from(script.as_ref()),
                        &imports,
                    );
                    let exports = Arc::new(exports);
                    changed |= signatures
                        .insert(input.id, exports.clone())
                        .is_none_or(|old| old != exports);
                    results.insert(
                        input.id,
                        TypeOutput {
                            exports,
                            diagnostics,
                        },
                    );
                }
                if !changed {
                    break;
                }
            }
            results
        }
    }
}
