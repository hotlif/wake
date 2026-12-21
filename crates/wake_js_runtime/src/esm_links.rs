//! Resolve source-level ESM forwarding before lowering a module to CommonJS.
//! The runtime owns its resolver and graph. Reuse each prefetched parse when
//! the ordinary loader reaches it, without adding speculative execution edges.

use super::{
    CompilerBackend, ModuleResolutionContext, ModuleResolutionMode, OptimizeLinkFacts,
    ParsedModule, RuntimeError, TextRewriteMap, TranspiledModule, is_builtin_module,
    is_test_builtin_module, parse_source, transpile_parsed, virtual_module_relative,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wake_compiler_core::EsmBindings;

const CORE: &str = "@crab-dev/aot-dom";
type Prepared = (ParsedModule, TextRewriteMap);
type Binding = (String, Option<String>);

// Resolve local export aliases once. A local definition with no import
// still occupies its public name and shadows all stars of that name.
struct Surface {
    imports: BTreeMap<String, Binding>,
    exports: BTreeMap<String, Option<Binding>>,
    stars: Vec<String>,
    forwards: bool,
}

impl From<EsmBindings> for Surface {
    fn from(facts: EsmBindings) -> Self {
        let imports: BTreeMap<_, _> = facts
            .imports
            .into_iter()
            .map(|(local, source, key)| (local, (source, key)))
            .collect();
        let mut exports: BTreeMap<_, _> = facts
            .forwards
            .into_iter()
            .map(|(export, source, key)| (export, Some((source, key))))
            .collect();
        for (name, local) in facts.exports {
            exports.insert(name, local.and_then(|local| imports.get(&local).cloned()));
        }
        let forwards = !facts.stars.is_empty() || exports.values().any(Option::is_some);
        Self {
            imports,
            exports,
            stars: facts.stars,
            forwards,
        }
    }
}

#[derive(Default)]
pub(super) struct GraphCompiler {
    backend: CompilerBackend,
    pending: BTreeMap<PathBuf, (String, Prepared)>,
    surfaces: BTreeMap<PathBuf, Arc<Surface>>,
    names: BTreeMap<PathBuf, Arc<BTreeSet<String>>>,
    edges: BTreeMap<(PathBuf, String), Option<PathBuf>>,
}

#[derive(PartialEq)]
enum Origin {
    Api(PathBuf, String),
    Namespace(PathBuf, bool),
}

impl GraphCompiler {
    pub(super) fn take(
        &mut self,
        path: &Path,
        supplied: Option<String>,
    ) -> (Option<String>, Option<Prepared>) {
        if supplied.is_none()
            && let Some((source, parsed)) = self.pending.remove(path)
        {
            return (Some(source), Some(parsed));
        }
        (supplied, None)
    }

    pub(super) fn compile(
        &mut self,
        context: &ModuleResolutionContext,
        path: &Path,
        source: &str,
        prepared: Option<Prepared>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<TranspiledModule, RuntimeError> {
        let (parsed, edits) = match prepared {
            Some(prepared) => prepared,
            None => parse_source(&self.backend, path, source)?,
        };
        let bindings = self
            .surfaces
            .entry(path.to_owned())
            .or_insert_with(|| Arc::new(self.backend.esm_bindings(&parsed).into()))
            .clone();
        let mut linked = Vec::new();
        for (local, (source, name)) in &bindings.imports {
            if cancelled() {
                break;
            }
            if source == CORE {
                // Keep the package's public name when this graph both calls
                // and forwards a hook. The result is executed, not published.
                if let Some(api) = name {
                    linked.push((local.clone(), None, api.clone()));
                }
                continue;
            }
            let Some(target) = self.target(context, path, source) else {
                continue;
            };
            if !self.surfaces[&target].forwards {
                continue;
            }
            let origin = match name {
                Some(name) => self.origin(context, &target, name, cancelled),
                None => Some(Origin::Namespace(target, false)),
            };
            match origin {
                Some(Origin::Api(_, api)) => linked.push((local.clone(), None, api)),
                Some(Origin::Namespace(target, core)) => {
                    for member in self.names(context, &target, cancelled).iter() {
                        if cancelled() {
                            break;
                        }
                        let api = if core {
                            member.clone()
                        } else if let Some(Origin::Api(_, api)) =
                            self.origin(context, &target, member, cancelled)
                        {
                            api
                        } else {
                            continue;
                        };
                        linked.push((local.clone(), Some(member.clone()), api));
                    }
                }
                None => {}
            }
        }
        let mut links = OptimizeLinkFacts::default();
        links.set_aot_imports(&linked);
        transpile_parsed(&self.backend, path, &parsed, edits, &links)
    }

    pub(super) fn resolve(
        &self,
        context: &ModuleResolutionContext,
        path: &Path,
        source: &str,
        mode: ModuleResolutionMode,
    ) -> Result<PathBuf, RuntimeError> {
        if mode == ModuleResolutionMode::Import
            && let Some(Some(target)) = self.edges.get(&(path.to_owned(), source.to_owned()))
        {
            return Ok(target.clone());
        }
        context.resolve(path, source, mode)
    }

    fn target(
        &mut self,
        context: &ModuleResolutionContext,
        path: &Path,
        source: &str,
    ) -> Option<PathBuf> {
        if is_builtin_module(source) || is_test_builtin_module(source) {
            return None;
        }
        let edge = (path.to_owned(), source.to_owned());
        if let Some(target) = self.edges.get(&edge) {
            return target.clone();
        }
        // Resolution and parse errors are reported by the actual loader with
        // its full watch witnesses. An unproven edge supplies no API facts.
        let target = context
            .resolve(path, source, ModuleResolutionMode::Import)
            .ok()
            .filter(|p| {
                virtual_module_relative(p).is_none()
                    && !matches!(
                        p.extension().and_then(|s| s.to_str()),
                        Some("json" | "node")
                    )
            })
            .filter(|p| {
                if self.surfaces.contains_key(p) {
                    return true;
                }
                let Ok(text) = context.read_to_string(p) else {
                    return false;
                };
                let Ok(prepared) = parse_source(&self.backend, p, &text) else {
                    return false;
                };
                self.surfaces.insert(
                    p.clone(),
                    Arc::new(self.backend.esm_bindings(&prepared.0).into()),
                );
                self.pending.insert(p.clone(), (text, prepared));
                true
            });
        self.edges.insert(edge, target.clone());
        target
    }

    fn names(
        &mut self,
        context: &ModuleResolutionContext,
        path: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Arc<BTreeSet<String>> {
        if let Some(names) = self.names.get(path) {
            return names.clone();
        }
        let mut names = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut pending = vec![path.to_owned()];
        while let Some(current) = pending.pop() {
            if cancelled() {
                break;
            }
            if !seen.insert(current.clone()) {
                continue;
            }
            let facts = self.surfaces[&current].clone();
            names.extend(
                facts
                    .exports
                    .keys()
                    .filter(|name| current == path || *name != "default")
                    .cloned(),
            );
            for source in &facts.stars {
                if let Some(next) = self.target(context, &current, source) {
                    pending.push(next)
                }
            }
        }
        let names = Arc::new(names);
        self.names.insert(path.to_owned(), names.clone());
        names
    }

    fn origin(
        &mut self,
        context: &ModuleResolutionContext,
        target: &Path,
        name: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Origin> {
        let mut pending = vec![(target.to_owned(), name.to_owned())];
        let mut seen = BTreeSet::new();
        let mut found = None;
        while let Some((path, name)) = pending.pop() {
            if cancelled() {
                return None;
            }
            if !seen.insert((path.clone(), name.clone())) {
                continue;
            }
            let facts = self.surfaces[&path].clone();
            let next = if let Some(explicit) = facts.exports.get(&name) {
                let (source, imported) = explicit.as_ref()?;
                match imported {
                    Some(api) if source == CORE => {
                        Origin::Api(self.target(context, &path, source)?, api.clone())
                    }
                    Some(key) => {
                        pending.push((self.target(context, &path, source)?, key.clone()));
                        continue;
                    }
                    None => Origin::Namespace(self.target(context, &path, source)?, source == CORE),
                }
            } else {
                if name == "default" {
                    continue;
                }
                let mut core = None;
                for source in &facts.stars {
                    let next = self.target(context, &path, source)?;
                    let surface = &self.surfaces[&next];
                    // An opaque star could supply the same name at runtime.
                    if surface.exports.is_empty() && surface.stars.is_empty() {
                        return None;
                    }
                    if source == CORE {
                        if self.names(context, &next, cancelled).contains(&name) {
                            core = Some(next);
                        }
                    } else {
                        pending.push((next, name.clone()));
                    }
                }
                let Some(core) = core else { continue };
                Origin::Api(core, name)
            };
            if found.as_ref().is_some_and(|previous| previous != &next) {
                return None;
            }
            found = Some(next);
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn resolved(files: &[(&str, &str)]) -> bool {
        let fixture = tempfile::tempdir().unwrap();
        let entry = fixture.path().join("entry.js");
        for (name, text) in files {
            let file = fixture.path().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        let context = ModuleResolutionContext::new(&entry).unwrap();
        let mut compiler = GraphCompiler::default();
        let target = compiler.target(&context, &entry, "./barrel.js").unwrap();
        compiler
            .origin(&context, &target, "useState", &|| false)
            .is_some()
    }

    #[test]
    fn a_graph_can_call_and_forward_a_single_value_hook() {
        let fixture = tempfile::tempdir().unwrap();
        let entry = fixture.path().join("hooks.ts");
        let context = ModuleResolutionContext::new(&entry).unwrap();
        let source = "import {useState as init} from '@crab-dev/aot-dom'; export {init}; export function useCount(){const [n,set]=init(0);return {value:n+1,set}}";
        GraphCompiler::default()
            .compile(&context, &entry, source, None, &|| false)
            .unwrap();
    }

    #[test]
    fn an_opaque_star_cannot_prove_a_hook_origin() {
        let core = (
            "node_modules/@crab-dev/aot-dom/index.js",
            "export function useState(){}",
        );
        let foreign = ("other.cjs", "exports.useState = () => 0");
        assert!(!resolved(&[
            core,
            foreign,
            (
                "barrel.js",
                "export * from './other.cjs'; export * from '@crab-dev/aot-dom'"
            ),
        ]));
        assert!(resolved(&[
            core,
            foreign,
            (
                "barrel.js",
                "export * from './other.cjs'; export {useState} from '@crab-dev/aot-dom'"
            ),
        ]));
    }

    #[test]
    fn two_package_instances_are_distinct_star_origins() {
        assert!(!resolved(&[
            (
                "a/node_modules/@crab-dev/aot-dom/index.js",
                "export function useState(){}"
            ),
            (
                "b/node_modules/@crab-dev/aot-dom/index.js",
                "export function useState(){}"
            ),
            ("a/index.js", "export {useState} from '@crab-dev/aot-dom'"),
            ("b/index.js", "export {useState} from '@crab-dev/aot-dom'"),
            (
                "barrel.js",
                "export * from './a/index.js'; export * from './b/index.js'"
            ),
        ]));
    }
}
