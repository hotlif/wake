//! Resolve AOT DOM API names across linked ESM re-exports.

use crate::incremental::ModuleTable;
use wake_common::{Atom, FxHashMap, FxHashSet, Interner};
use wake_ecma_minify::{LinkerExportStar, LinkerExportStarResolution};
use wake_graph::ModuleLiveness;

/// Consumer-local import name, optional namespace member, package export name.
pub(super) type Import = (String, Option<String>, String);
type Binding = (u32, Atom);
const CORE: &str = "@crab-dev/aot-dom";

fn bindings(live: &ModuleLiveness) -> impl Iterator<Item = (Atom, &str, Option<Atom>)> {
    live.named_imports
        .iter()
        .map(|i| (i.local, i.spec.as_str(), Some(i.imported)))
        .chain(
            live.namespace_imports
                .iter()
                .map(|(local, source)| (*local, source.as_str(), None)),
        )
}

fn forwards_core(live: &ModuleLiveness) -> bool {
    live.reexport_named.iter().any(|(_, s, _)| s == CORE)
        || live.reexport_star.iter().any(|s| s == CORE)
        || live.ns_reexports.iter().any(|(_, s)| s == CORE)
        || (!live.exports.is_empty()
            && bindings(live).any(|(local, source, _)| {
                source == CORE && live.exports.iter().any(|e| e.1 == Some(local))
            }))
}

// The linker assigns every unambiguous export to one star for emission.
// That star can point back into a cycle. For provenance, follow all paths
// but propagate only names proven visible in this module's public surface.
fn star_names(star: &LinkerExportStar) -> &[String] {
    match star.resolution() {
        LinkerExportStarResolution::Exact(names) => names,
        LinkerExportStarResolution::Runtime { .. } => &[],
    }
}

pub(super) fn resolve(
    modules: &ModuleTable,
    lookup: &dyn Fn(u32, &str) -> Option<u32>,
    interner: &Interner,
    stars: &FxHashMap<u32, Vec<LinkerExportStar>>,
) -> FxHashMap<u32, Vec<Import>> {
    let live_modules = || {
        modules
            .iter()
            .filter_map(|(&id, m)| Some((id, m.liveness.as_deref()?)))
    };
    if !live_modules().any(|(_, live)| forwards_core(live)) {
        return FxHashMap::default();
    }

    let plans = |id: u32| stars.get(&id).map_or(&[][..], Vec::as_slice);
    let mut named: FxHashMap<Binding, Vec<Binding>> = FxHashMap::default();
    let mut namespaces: FxHashMap<u32, Vec<Binding>> = FxHashMap::default();
    let mut wildcard: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    let mut packages = FxHashSet::default();
    let mut pending = Vec::new();
    for (id, live) in live_modules() {
        for source in &live.reexport_star {
            if let Some(target) = lookup(id, source) {
                if source == CORE {
                    packages.insert(target);
                }
                wildcard.entry(target).or_default().push(id);
            }
        }
        let mut forward = |exported, source: &str, imported| {
            let binding = (id, exported);
            // Stop at the package edge. useState and useCell may share one
            // implementation, but only the former implies value semantics.
            if source == CORE
                && let Some(name) = imported
            {
                pending.push((binding, None, Some(name)));
            } else if let Some(target) = lookup(id, source) {
                if let Some(name) = imported {
                    named.entry((target, name)).or_default().push(binding);
                } else {
                    if source == CORE {
                        packages.insert(target);
                    }
                    namespaces.entry(target).or_default().push(binding);
                }
            }
        };
        for &(exported, ref source, imported) in &live.reexport_named {
            forward(exported, source, Some(imported));
        }
        for (exported, source) in &live.ns_reexports {
            forward(*exported, source, None);
        }
        if !live.exports.is_empty() {
            let by_local: FxHashMap<_, _> = bindings(live)
                .map(|(local, source, name)| (local, (source, name)))
                .collect();
            for &(exported, local) in &live.exports {
                if let Some(&(source, name)) = local.and_then(|l| by_local.get(&l)) {
                    forward(exported, source, name);
                }
            }
        }
    }
    for id in packages {
        let Some(api) = modules.get(&id).and_then(|m| m.liveness.as_deref()) else {
            continue;
        };
        for name in api
            .exports
            .iter()
            .map(|e| e.0)
            .chain(api.reexport_named.iter().map(|e| e.0))
            .chain(
                plans(id)
                    .iter()
                    .flat_map(star_names)
                    .map(|name| interner.intern(name)),
            )
        {
            pending.push(((id, name), None, Some(name)));
        }
    }

    // The same runtime binding can have different public API names. When
    // they meet, propagate the conflict (None) and infer neither contract.
    let mut origins: FxHashMap<u32, FxHashMap<_, Option<Atom>>> = FxHashMap::default();
    while let Some((binding @ (id, name), member, mut api)) = pending.pop() {
        let surface = origins.entry(id).or_default();
        if let Some(&previous) = surface.get(&(name, member)) {
            if previous == api || previous.is_none() {
                continue;
            }
            api = None;
        }
        surface.insert((name, member), api);
        if let Some(next) = named.get(&binding) {
            pending.extend(next.iter().map(|&b| (b, member, api)));
        }
        if let Some(next) = wildcard.get(&id) {
            interner.with_resolved(name, |text| {
                for &target in next {
                    if plans(target).iter().any(|star| {
                        star_names(star)
                            .binary_search_by(|n| n.as_str().cmp(text))
                            .is_ok()
                    }) {
                        pending.push(((target, name), member, api));
                    }
                }
            });
        }
        if member.is_none()
            && let Some(next) = namespaces.get(&id)
        {
            pending.extend(next.iter().map(|&b| (b, Some(name), api)));
        }
    }

    let mut output = FxHashMap::default();
    for (id, live) in live_modules() {
        let mut imports = Vec::new();
        for (local, source, imported) in bindings(live) {
            if source == CORE {
                continue;
            }
            let Some(names) = lookup(id, source).and_then(|target| origins.get(&target)) else {
                continue;
            };
            for (&(name, member), &api) in names {
                let Some(api) = api else { continue };
                let field = match imported {
                    Some(key) if key == name => member,
                    None if member.is_none() => Some(name),
                    _ => continue,
                };
                imports.push((
                    interner.resolve(local),
                    field.map(|n| interner.resolve(n)),
                    interner.resolve(api),
                ));
            }
        }
        if !imports.is_empty() {
            imports.sort_unstable();
            output.insert(id, imports);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::super::{IncrementalBundler, static_import_resolver};
    use super::*;
    use std::path::Path;
    use std::sync::Arc;
    use wake_common::MemoryFileSystem;

    fn imports(files: &[(&str, &str)]) -> Vec<Import> {
        let fs = Arc::new(MemoryFileSystem::from_files(files.iter().copied().chain([
            (
                "node_modules/@crab-dev/aot-dom/index.js",
                "export function useCell(){} export {useCell as useState};",
            ),
        ])));
        let mut bundler = IncrementalBundler::new(fs);
        bundler.enable_load_cache();
        let entry = Path::new("src/index.js");
        let output = bundler.build(entry);
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        let modules = &bundler.stable_graph.as_ref().unwrap().modules;
        let lookup = static_import_resolver(modules);
        let stars = bundler.compute_export_star_lowering(modules, &lookup, &mut Vec::new());
        let mut facts = resolve(modules, &lookup, &bundler.interner, &stars);
        let id = modules.iter().find(|(_, m)| m.path == entry).unwrap().0;
        facts.remove(id).unwrap_or_default()
    }

    #[test]
    fn retains_the_package_name_through_aliases_and_local_exports() {
        let actual = imports(&[
            (
                "src/index.js",
                "import { count as init, read } from './ui'; import { useState } from '@crab-dev/aot-dom'; export {init, read, useState}",
            ),
            (
                "src/ui.js",
                "import { source as local } from './state'; export { local as count }; export { useCell as read } from './state'",
            ),
            (
                "src/state.js",
                "export {useState as source, useCell} from '@crab-dev/aot-dom'",
            ),
        ]);
        assert_eq!(
            actual,
            [
                ("init".into(), None, "useState".into()),
                ("read".into(), None, "useCell".into()),
            ]
        );
    }

    #[test]
    fn namespace_members_are_scoped_to_their_own_barrel() {
        let actual = imports(&[
            (
                "src/index.js",
                "import * as ui from './ui'; import * as other from './other'; import { api } from './ns'; export {ui, other, api}",
            ),
            (
                "src/ui.js",
                "export {useState as init} from '@crab-dev/aot-dom'",
            ),
            ("src/other.js", "export function init(){}"),
            ("src/ns.js", "export * as api from '@crab-dev/aot-dom'"),
        ]);
        assert_eq!(
            actual,
            [
                ("api".into(), Some("useCell".into()), "useCell".into()),
                ("api".into(), Some("useState".into()), "useState".into()),
                ("ui".into(), Some("init".into()), "useState".into()),
            ]
        );
    }

    #[test]
    fn stars_follow_only_unambiguous_exports_through_cycles() {
        let actual = imports(&[
            ("src/index.js", "import * as api from './ui'; export {api}"),
            (
                "src/ui.js",
                "export * from './state'; export * from './other'",
            ),
            (
                "src/state.js",
                "export * from '@crab-dev/aot-dom'; export * from './ui'",
            ),
            ("src/other.js", "export function useState(){}"),
        ]);
        assert_eq!(
            actual,
            [("api".into(), Some("useCell".into()), "useCell".into())]
        );
    }

    #[test]
    fn the_source_can_follow_a_star_cycle_in_declaration_order() {
        let actual = imports(&[
            (
                "src/index.js",
                "import {useState} from './a'; export {useState}",
            ),
            ("src/a.js", "export * from './b'; export * from './state'"),
            ("src/b.js", "export * from './a'"),
            ("src/state.js", "export {useState} from '@crab-dev/aot-dom'"),
        ]);
        assert_eq!(actual, [("useState".into(), None, "useState".into())]);
    }

    #[test]
    fn two_public_api_names_sharing_a_runtime_binding_are_not_interchangeable() {
        let actual = imports(&[
            ("src/index.js", "import {value} from './ui'; export {value}"),
            (
                "src/ui.js",
                "export * from './reader'; export * from './state'",
            ),
            (
                "src/reader.js",
                "export {useCell as value} from '@crab-dev/aot-dom'",
            ),
            (
                "src/state.js",
                "export {useState as value} from '@crab-dev/aot-dom'",
            ),
        ]);
        assert!(actual.is_empty());
    }

    #[test]
    fn an_explicit_export_can_shadow_a_star_without_adopting_core_semantics() {
        let actual = imports(&[
            (
                "src/index.js",
                "import {useState} from './shadow'; import {useState as custom} from './other'; export {useState,custom}",
            ),
            (
                "src/shadow.js",
                "export * from '@crab-dev/aot-dom'; export {useState} from './other'",
            ),
            ("src/other.js", "export function useState(){}"),
        ]);
        assert!(actual.is_empty());
    }
}
