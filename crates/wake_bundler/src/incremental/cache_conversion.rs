use super::{ParsedDep, ResolvedModuleRequest};
use std::sync::Arc;

use wake_cache::{
    CachedDep, CachedLiveness, CachedMapping, CachedModuleMappings, CachedModuleRequest,
    CachedModuleRequestKind, CachedModuleRequestRole, CachedModuleRuntimeCapabilities,
    CachedModuleRuntimeNames, CachedNamedImport, CachedUse,
};
use wake_common::{FxHashSet, Interner, Span};
use wake_ecma_ast::DependencyKind;
use wake_ecma_codegen::{
    GeneratedModuleRequest, GeneratedModuleRequestRole, GeneratedModuleRuntimeCapabilities,
    GeneratedModuleRuntimeNames, Mapping, ModuleMappings, ModuleRequestKind,
};
use wake_graph::{ImportUse, ModuleLiveness, NamedImport};

pub(super) fn cached_mappings_from_module(
    mappings: impl Iterator<Item = Mapping>,
    names: Vec<String>,
    generated_module_requests: impl Iterator<Item = GeneratedModuleRequest>,
    runtime_names: &GeneratedModuleRuntimeNames,
) -> CachedModuleMappings {
    CachedModuleMappings {
        mappings: mappings
            .map(|mapping| CachedMapping {
                gen_line: mapping.gen_line,
                gen_col: mapping.gen_col,
                src_index: mapping.src_index,
                src_offset: mapping.src_offset,
                name_index: mapping.name_index,
                is_unmapped: mapping.is_unmapped,
            })
            .collect(),
        names,
        generated_module_requests: generated_module_requests
            .map(|request| CachedModuleRequest {
                start: request.start,
                end: request.end,
                specifier: request.specifier,
                kind: cached_request_kind(request.kind),
                role: match request.role {
                    GeneratedModuleRequestRole::Value => CachedModuleRequestRole::Value,
                    GeneratedModuleRequestRole::DiscardedStatic => {
                        CachedModuleRequestRole::DiscardedStatic
                    }
                },
            })
            .collect(),
        runtime_names: CachedModuleRuntimeNames {
            module: runtime_names.module.clone(),
            exports: runtime_names.exports.clone(),
            require: runtime_names.require.clone(),
            capabilities: CachedModuleRuntimeCapabilities {
                meta_url: runtime_names.capabilities.meta_url,
                external_require: runtime_names.capabilities.external_require,
                promise_resolve: runtime_names.capabilities.promise_resolve,
                object_assign: runtime_names.capabilities.object_assign,
                object_keys: runtime_names.capabilities.object_keys,
                object_define_property: runtime_names.capabilities.object_define_property,
                live_export_getter: runtime_names.capabilities.live_export_getter,
                runtime_import: runtime_names.capabilities.runtime_import,
                shared: runtime_names.capabilities.shared,
            },
        },
    }
}

type RestoredModuleMetadata = (
    Option<Arc<ModuleMappings>>,
    Option<Arc<Vec<GeneratedModuleRequest>>>,
    GeneratedModuleRuntimeNames,
);

pub(super) fn module_metadata_from_cache(
    body: &str,
    deps: &[ResolvedModuleRequest],
    mappings: &CachedModuleMappings,
    want_map: bool,
) -> Option<RestoredModuleMetadata> {
    let generated_module_requests = mappings
        .generated_module_requests
        .iter()
        .map(|request| {
            let kind = module_request_kind(request.kind);
            if request.role == CachedModuleRequestRole::DiscardedStatic
                && kind != ModuleRequestKind::StaticImport
            {
                return None;
            }
            let target_module_id = deps.iter().find_map(|dependency| {
                (dependency.request.specifier == request.specifier
                    && dependency.request.kind == kind)
                    .then_some(dependency.module_id)
            })?;
            Some(GeneratedModuleRequest {
                start: request.start,
                end: request.end,
                target_module_id,
                role: match request.role {
                    CachedModuleRequestRole::Value => GeneratedModuleRequestRole::Value,
                    CachedModuleRequestRole::DiscardedStatic => {
                        GeneratedModuleRequestRole::DiscardedStatic
                    }
                },
                specifier: request.specifier.clone(),
                kind,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    if !generated_module_requests_are_valid(
        body,
        generated_module_requests
            .iter()
            .map(|request| (request.start, request.end, request.target_module_id)),
    ) {
        return None;
    }
    // Validate requests and restore runtime bindings on every hit. Mapping segments and
    // name strings stay in the immutable cache unless this build consumes a source map.
    let module_mappings = want_map.then(|| {
        Arc::new(ModuleMappings {
            mappings: mappings
                .mappings
                .iter()
                .map(|mapping| Mapping {
                    gen_line: mapping.gen_line,
                    gen_col: mapping.gen_col,
                    src_index: mapping.src_index,
                    src_offset: mapping.src_offset,
                    name_index: mapping.name_index,
                    is_unmapped: mapping.is_unmapped,
                })
                .collect(),
            names: mappings.names.clone(),
        })
    });
    let requests =
        (!generated_module_requests.is_empty()).then(|| Arc::new(generated_module_requests));
    let runtime_names = GeneratedModuleRuntimeNames {
        module: mappings.runtime_names.module.clone(),
        exports: mappings.runtime_names.exports.clone(),
        require: mappings.runtime_names.require.clone(),
        capabilities: GeneratedModuleRuntimeCapabilities {
            meta_url: mappings.runtime_names.capabilities.meta_url,
            external_require: mappings.runtime_names.capabilities.external_require,
            promise_resolve: mappings.runtime_names.capabilities.promise_resolve,
            object_assign: mappings.runtime_names.capabilities.object_assign,
            object_keys: mappings.runtime_names.capabilities.object_keys,
            object_define_property: mappings.runtime_names.capabilities.object_define_property,
            live_export_getter: mappings.runtime_names.capabilities.live_export_getter,
            runtime_import: mappings.runtime_names.capabilities.runtime_import,
            shared: mappings.runtime_names.capabilities.shared,
        },
    };
    Some((module_mappings, requests, runtime_names))
}

pub(super) fn cached_request_kind(kind: ModuleRequestKind) -> CachedModuleRequestKind {
    match kind {
        ModuleRequestKind::StaticImport => CachedModuleRequestKind::StaticImport,
        ModuleRequestKind::DynamicImport => CachedModuleRequestKind::DynamicImport,
        ModuleRequestKind::Require => CachedModuleRequestKind::Require,
    }
}

pub(super) fn module_request_kind(kind: CachedModuleRequestKind) -> ModuleRequestKind {
    match kind {
        CachedModuleRequestKind::StaticImport => ModuleRequestKind::StaticImport,
        CachedModuleRequestKind::DynamicImport => ModuleRequestKind::DynamicImport,
        CachedModuleRequestKind::Require => ModuleRequestKind::Require,
    }
}

pub(super) fn generated_module_requests_are_valid(
    body: &str,
    requests: impl IntoIterator<Item = (u32, u32, u32)>,
) -> bool {
    let mut previous_end = 0usize;
    for (start, end, target_module_id) in requests {
        let start = start as usize;
        let end = end as usize;
        if start < previous_end || start >= end {
            return false;
        }
        let Some(literal) = body.get(start..end) else {
            return false;
        };
        if literal != target_module_id.to_string() {
            return false;
        }
        previous_end = end;
    }
    true
}

fn dep_kind_to_u8(k: DependencyKind) -> u8 {
    match k {
        DependencyKind::Import => 0,
        DependencyKind::ExportFrom => 1,
        DependencyKind::DynamicImport => 2,
        DependencyKind::Require => 3,
    }
}
fn u8_to_dep_kind(v: u8) -> Option<DependencyKind> {
    match v {
        0 | 4 => Some(DependencyKind::Import),
        1 => Some(DependencyKind::ExportFrom),
        2 => Some(DependencyKind::DynamicImport),
        3 => Some(DependencyKind::Require),
        _ => None,
    }
}

pub(super) fn parsed_dep_to_cached(d: &ParsedDep) -> CachedDep {
    CachedDep {
        specifier: d.specifier.clone(),
        kind: if d.injected_polyfill {
            4
        } else {
            dep_kind_to_u8(d.kind)
        },
        lo: d.span.lo,
        hi: d.span.hi,
    }
}
pub(super) fn cached_dep_to_parsed(d: &CachedDep) -> ParsedDep {
    ParsedDep {
        specifier: d.specifier.clone(),
        injected_polyfill: d.kind == 4,
        kind: u8_to_dep_kind(d.kind)
            .expect("wake_cache schema validation must reject unknown dependency kinds"),
        span: Span::new(d.lo, d.hi),
    }
}

pub(super) fn import_use_to_cached((specifier, usage): (String, ImportUse)) -> CachedUse {
    let (all, reexport, names) = match usage {
        ImportUse::All => (true, false, Vec::new()),
        ImportUse::ReexportAll => (true, true, Vec::new()),
        ImportUse::Names(names) => (false, false, names),
    };
    CachedUse {
        specifier,
        all,
        reexport,
        names,
    }
}

pub(super) fn runtime_liveness_to_cached(
    l: &ModuleLiveness,
    interner: &Interner,
) -> CachedLiveness {
    let resolve = |atom| interner.resolve(atom);
    let sorted_refs = |refs: &FxHashSet<_>| {
        let mut values: Vec<String> = refs.iter().map(|&atom| resolve(atom)).collect();
        values.sort();
        values
    };
    CachedLiveness {
        pure_exports: l.pure_exports.iter().copied().map(resolve).collect(),
        discarded_calls: l
            .discarded_calls
            .iter()
            .map(|(name, span)| (resolve(*name), span.lo, span.hi))
            .collect(),
        decls: l
            .decls
            .iter()
            .map(|(name, refs)| (resolve(*name), sorted_refs(refs)))
            .collect(),
        root_refs: sorted_refs(&l.root_refs),
        named_imports: l
            .named_imports
            .iter()
            .map(|import| CachedNamedImport {
                local: resolve(import.local),
                spec: import.spec.clone(),
                imported: resolve(import.imported),
            })
            .collect(),
        namespace_imports: l
            .namespace_imports
            .iter()
            .map(|(local, spec)| (resolve(*local), spec.clone()))
            .collect(),
        namespace_members: {
            let mut entries = l
                .namespace_members
                .iter()
                .map(|(a, b)| (resolve(*a), resolve(*b)))
                .collect::<Vec<_>>();
            entries.sort_unstable();
            entries
        },
        dynamic_members: l
            .dynamic_members
            .iter()
            .map(|(a, b)| (a.clone(), resolve(*b)))
            .collect(),
        reexport_star: l.reexport_star.clone(),
        ns_reexports: l
            .ns_reexports
            .iter()
            .map(|(name, spec)| (resolve(*name), spec.clone()))
            .collect(),
        reexport_named: l
            .reexport_named
            .iter()
            .map(|(name, spec, imported)| (resolve(*name), spec.clone(), resolve(*imported)))
            .collect(),
        exports: l
            .exports
            .iter()
            .map(|(name, local)| (resolve(*name), local.map(resolve)))
            .collect(),
    }
}

pub(super) fn cached_liveness_to_runtime(
    l: &CachedLiveness,
    interner: &Interner,
) -> ModuleLiveness {
    let intern = |name: &str| interner.intern(name);
    ModuleLiveness {
        pure_exports: l.pure_exports.iter().map(|name| intern(name)).collect(),
        discarded_calls: l
            .discarded_calls
            .iter()
            .map(|(name, lo, hi)| (intern(name), Span::new(*lo, *hi)))
            .collect(),
        decls: l
            .decls
            .iter()
            .map(|(name, refs)| (intern(name), refs.iter().map(|name| intern(name)).collect()))
            .collect(),
        root_refs: l.root_refs.iter().map(|name| intern(name)).collect(),
        named_imports: l
            .named_imports
            .iter()
            .map(|import| NamedImport {
                local: intern(&import.local),
                spec: import.spec.clone(),
                imported: intern(&import.imported),
            })
            .collect(),
        namespace_imports: l
            .namespace_imports
            .iter()
            .map(|(local, spec)| (intern(local), spec.clone()))
            .collect(),
        namespace_members: l
            .namespace_members
            .iter()
            .map(|(a, b)| (intern(a), intern(b)))
            .collect(),
        dynamic_members: l
            .dynamic_members
            .iter()
            .map(|(a, b)| (a.clone(), intern(b)))
            .collect(),
        reexport_star: l.reexport_star.clone(),
        ns_reexports: l
            .ns_reexports
            .iter()
            .map(|(name, spec)| (intern(name), spec.clone()))
            .collect(),
        reexport_named: l
            .reexport_named
            .iter()
            .map(|(name, spec, imported)| (intern(name), spec.clone(), intern(imported)))
            .collect(),
        exports: l
            .exports
            .iter()
            .map(|(name, local)| (intern(name), local.as_deref().map(intern)))
            .collect(),
    }
}
