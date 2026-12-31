//! Linker request lookup keeps import conditions distinct and dependency order intact.
//! Wide modules index each list once rather than rescanning it for every retained request.

use super::{
    CoreModuleRequestKind, EmitLinkerData, FxHashMap, ModuleFinalizeFacts, ModuleRequestKind,
    ResolvedModuleRequest, core_module_request_kind,
};

// Amortize building an index only when both the list and the probe count are large.
// This is the existing threshold from the optimizer's retained-edge selection.
fn should_index(len: usize, probes: usize) -> bool {
    len > 16 && probes > 8
}

/// Resolve a retained edge or a dynamic chunk as the first matching entry.
/// A missing edge still invalidates the whole cached request list on restoration.
pub(super) enum FirstResolution<'a> {
    Linear(&'a [ResolvedModuleRequest]),
    Indexed(FxHashMap<(&'a str, ModuleRequestKind), &'a ResolvedModuleRequest>),
}

impl<'a> FirstResolution<'a> {
    pub(super) fn new(deps: &'a [ResolvedModuleRequest], probes: usize) -> Self {
        if !should_index(deps.len(), probes) {
            return Self::Linear(deps);
        }
        let mut index = FxHashMap::default();
        index.reserve(deps.len());
        for dep in deps {
            index
                .entry((dep.request.specifier.as_str(), dep.request.kind))
                .or_insert(dep);
        }
        Self::Indexed(index)
    }

    pub(super) fn get(
        &self,
        specifier: &str,
        kind: ModuleRequestKind,
    ) -> Option<&'a ResolvedModuleRequest> {
        match self {
            Self::Linear(deps) => deps
                .iter()
                .find(|dep| dep.request.kind == kind && dep.request.specifier == specifier),
            Self::Indexed(index) => index.get(&(specifier, kind)).copied(),
        }
    }
}

enum Target<'a> {
    Internal(u32),
    Shared(&'a str, &'a str),
    Runtime,
}

pub(super) fn compiler_finalize_facts(
    data: &EmitLinkerData,
    retained_requests: &[wake_compiler_core::ModuleRequest],
) -> ModuleFinalizeFacts {
    let mut facts = ModuleFinalizeFacts::default();
    if data.ordered_evaluation || !data.async_deps.is_empty() {
        facts.enable_ordered_async_evaluation();
    }
    for (span, source, url) in &data.resource_urls {
        facts.rewrite_resource_url(*span, source.clone(), url.clone());
    }
    facts.set_no_esmodule(data.no_esmodule);
    if retained_requests.is_empty() {
        return facts;
    }

    // Last match wins for final resolutions. Runtime dynamic overrides shared, then internal.
    let internal = data.deps.iter().map(|dep| {
        (
            (
                dep.request.specifier.as_str(),
                core_module_request_kind(dep.request.kind),
            ),
            Target::Internal(dep.module_id),
        )
    });
    let shared = data.shared_imports.iter().map(|(request, key, scope)| {
        (
            (
                request.specifier.as_str(),
                core_module_request_kind(request.kind),
            ),
            Target::Shared(key, scope),
        )
    });
    let runtime = data.runtime_imports.iter().map(|name| {
        (
            (name.as_str(), CoreModuleRequestKind::DynamicImport),
            Target::Runtime,
        )
    });
    let candidates = internal.chain(shared).chain(runtime);
    let chunks = FirstResolution::new(&data.dyn_chunks, data.deps.len());
    let mut emit = |(specifier, kind): (&str, CoreModuleRequestKind), target| match target {
        Target::Internal(id) => {
            let chunk = if kind == CoreModuleRequestKind::DynamicImport {
                chunks
                    .get(specifier, ModuleRequestKind::DynamicImport)
                    .map(|dep| dep.module_id)
            } else {
                None
            };
            facts.resolve_internal(
                specifier,
                kind,
                id,
                data.async_deps.binary_search(&id).is_ok(),
                chunk,
            );
        }
        Target::Shared(key, scope) => facts.resolve_runtime_shared(specifier, kind, key, scope),
        Target::Runtime => {
            facts.resolve_runtime_dynamic(specifier, specifier, data.runtime_import_expose.clone())
        }
    };
    let probes = data.deps.len() + data.shared_imports.len() + data.runtime_imports.len();
    if should_index(retained_requests.len(), probes) {
        let mut selected: FxHashMap<_, _> = retained_requests
            .iter()
            .map(|request| ((request.specifier.as_str(), request.kind), None))
            .collect();
        for (key, target) in candidates {
            #[cfg(test)]
            MEMBERSHIP_PROBES.set(MEMBERSHIP_PROBES.get() + 1);
            if let Some(slot) = selected.get_mut(&key) {
                *slot = Some(target);
            }
        }
        // ModuleFinalizeFacts stores a sorted Vec. Emit in key order to avoid
        // shifting that Vec on every insertion for reverse-ordered barrels.
        let mut resolutions: Vec<_> = selected
            .into_iter()
            .filter_map(|(key, target)| target.map(|target| (key, target)))
            .collect();
        resolutions.sort_unstable_by_key(|(key, _)| *key);
        for (key, target) in resolutions {
            emit(key, target);
        }
    } else {
        for (key, target) in candidates {
            if retained_requests.iter().any(|request| {
                #[cfg(test)]
                MEMBERSHIP_PROBES.set(MEMBERSHIP_PROBES.get() + 1);
                (request.specifier.as_str(), request.kind) == key
            }) {
                emit(key, target);
            }
        }
    }
    facts
}

#[cfg(test)]
thread_local! {
    static MEMBERSHIP_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::super::{
        CoreModuleRequestKind as Kind, EmitLinkerData, ModuleFinalizeFacts, ModuleRequestKey,
        ModuleRequestKind, ResolvedModuleRequest, compiler_finalize_facts,
    };
    use super::{FirstResolution, MEMBERSHIP_PROBES};
    use wake_compiler_core::ModuleRequest;

    fn dependency(
        specifier: &str,
        kind: ModuleRequestKind,
        module_id: u32,
    ) -> ResolvedModuleRequest {
        ResolvedModuleRequest {
            request: ModuleRequestKey::new(specifier, kind),
            module_id,
        }
    }

    #[test]
    fn first_match_and_missing_edge_are_identical_across_threshold() {
        let kind = ModuleRequestKind::StaticImport;
        let mut deps = vec![dependency("mod", kind, 7), dependency("mod", kind, 8)];
        deps.resize(17, dependency("other", kind, 9));
        for (len, probes) in [(16, 9), (17, 8), (17, 9)] {
            let lookup = FirstResolution::new(&deps[..len], probes);
            assert_eq!(
                matches!(lookup, FirstResolution::Indexed(_)),
                len == 17 && probes == 9
            );
            assert_eq!(lookup.get("mod", kind), Some(&deps[0]));
            assert_eq!(lookup.get("mod", ModuleRequestKind::Require), None);
            assert_eq!(lookup.get("missing", kind), None);
        }
    }

    #[test]
    fn wide_finalize_preserves_conditions_first_chunk_and_runtime_precedence() {
        let mut data = EmitLinkerData::default();
        let mut retained = Vec::new();
        let mut expected = ModuleFinalizeFacts::default();
        expected.enable_ordered_async_evaluation();
        for id in (0..256).rev() {
            let specifier = format!("./m{id:03}");
            for kind in [ModuleRequestKind::StaticImport, ModuleRequestKind::Require] {
                data.deps.push(dependency(&specifier, kind, id));
            }
            retained.push(ModuleRequest::new(&specifier, Kind::StaticImport));
            expected.resolve_internal(&specifier, Kind::StaticImport, id, id % 2 == 0, None);
            let dynamic = ModuleRequestKind::DynamicImport;
            data.deps.push(dependency(&specifier, dynamic, id + 256));
            data.dyn_chunks
                .push(dependency(&specifier, dynamic, id + 512));
            data.dyn_chunks
                .push(dependency(&specifier, dynamic, id + 768));
            retained.push(ModuleRequest::new(&specifier, Kind::DynamicImport));
            expected.resolve_internal(
                &specifier,
                Kind::DynamicImport,
                id + 256,
                false,
                Some(id + 512),
            );
        }
        data.async_deps.extend((0..256).step_by(2));
        for name in ["./m003", "./m005", "./unused"] {
            data.shared_imports.push((
                ModuleRequestKey::new(name, ModuleRequestKind::DynamicImport),
                "share".into(),
                "scope".into(),
            ));
        }
        data.runtime_imports = vec!["./m005".into(), "./unused".into()];
        expected.resolve_runtime_shared("./m003", Kind::DynamicImport, "share", "scope");
        expected.resolve_runtime_dynamic("./m005", "./m005", None);
        MEMBERSHIP_PROBES.set(0);
        assert_eq!(compiler_finalize_facts(&data, &retained), expected);
        assert_eq!(
            MEMBERSHIP_PROBES.get(),
            data.deps.len() + data.shared_imports.len() + data.runtime_imports.len()
        );

        // Final resolution uses the last dependency, even with duplicate retained keys.
        data.deps
            .push(dependency("./m010", ModuleRequestKind::StaticImport, 901));
        retained.push(ModuleRequest::new("./m010", Kind::StaticImport));
        expected.resolve_internal("./m010", Kind::StaticImport, 901, false, None);
        assert_eq!(compiler_finalize_facts(&data, &retained), expected);
    }
}
