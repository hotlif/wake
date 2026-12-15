//! Standalone producer. Each graph has its own numeric module space and the same
//! generation filesystem. A fallback can import other shares, never a private scope.
use super::*;
use wake_federation_build::component::Assembly;
use wake_federation_contract::component as wire;
use wake_federation_contract::{ExposeMode, ShadowMode};

mod discovery;
mod providers;

fn invalid(message: impl Into<String>) -> WakeError {
    WakeError::new("FED_CONFIG_INVALID", message.into())
}

fn artifact(error: wake_federation_build::ArtifactError) -> WakeError {
    WakeError::new(error.code, error.message)
}

pub(crate) fn build(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    path: &Path,
    generation: &mut BuildGeneration,
    cancellation: &CancellationToken,
) -> Result<FederationArtifacts, WakeError> {
    let fs = generation.file_system_view();
    let local_path = |path: &Path| -> Result<PathBuf, WakeError> {
        let file = absolute_from(&prepared.root, path);
        let canonical = fs
            .canonicalize(&file)
            .map_err(|e| invalid(e.to_string()).at(&file))?;
        let normalized = wake_common::fs::normalize(&canonical);
        if !normalized.starts_with(&prepared.root) {
            return Err(invalid("component input outside project root").at(&file));
        }
        Ok(normalized)
    };
    let path = local_path(path)?;
    let bytes = fs
        .read(&path)
        .map_err(|e| invalid(e.to_string()).at(&path))?;
    if let Ok(spec) = serde_json::from_slice::<wire::HostSpec>(&bytes) {
        if spec.host.scope.is_empty() || spec.host.scope == "default" {
            return Err(invalid("host needs a non-default component scope"));
        }
        let entry = local_path(Path::new(&spec.host.entry))?;
        let plan = discovery::discover(
            prepared,
            options,
            &[(entry, spec.host.scope)],
            &spec.sharing,
            generation,
            cancellation,
        )?;
        return providers::host(prepared, options, generation, &plan, cancellation);
    }
    let publication: wire::Publication =
        serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()).at(&path))?;
    let config = &prepared.config.federation;
    if !config.enabled || publication.publisher.is_empty() || publication.components.is_empty() {
        return Err(invalid("expected a publisher and at least one component"));
    }
    let entries = publication
        .components
        .keys()
        .map(|key| {
            let expose = config
                .exposes
                .get(key)
                .ok_or_else(|| invalid(format!("unknown component {key}")))?;
            Ok((local_path(Path::new(&expose.entry))?, expose.scope.clone()))
        })
        .collect::<Result<Vec<_>, WakeError>>()?;
    let shared = discovery::discover(
        prepared,
        options,
        &entries,
        &publication.sharing,
        generation,
        cancellation,
    )?;
    let mut manifest = wire::Manifest {
        packs: Vec::new(),
        styles: BTreeMap::new(),
        schema_version: wire::MANIFEST.to_owned(),
        runtime_abi: wire::ABI.to_owned(),
        publisher: publication.publisher.clone(),
        name: config.name.as_str().to_owned(),
        build_id: String::new(),
        exposes: BTreeMap::new(),
        shared: BTreeMap::new(),
    };
    let mut result = FederationArtifacts::default();
    let mut assembly = Assembly::default();
    let mut assemble = |output: BuildOutput, scope: &str, directory: String| {
        ensure_output(prepared, &output, "component graph", fs.as_ref())?;
        result.module_count += output.module_count;
        result.updated_module_count += output.updated_module_count;
        result.cached_module_count += output.cached_module_count;
        result.diagnostics.extend(diagnostic_infos(
            &output.diagnostics,
            &prepared.root,
            fs.as_ref(),
        ));
        let graph = assembly
            .graph(&directory, &output, options.source_map)
            .map_err(artifact)?;
        for key in graph.iter().flat_map(|chunk| &chunk.shared) {
            if shared
                .get(key)
                .is_none_or(|share| share.config.scope != scope)
            {
                return Err(invalid(format!(
                    "shared dependency {key} is outside scope {scope}"
                )));
            }
        }
        Ok::<_, WakeError>(graph)
    };
    for (i, (key, spec)) in publication.components.iter().enumerate() {
        if !spec.valid_contract() {
            return Err(invalid(format!("{key} has an invalid data contract")));
        }
        let expose = config
            .exposes
            .get(key)
            .ok_or_else(|| invalid(format!("unknown component {key}")))?;
        if expose.mode != ExposeMode::Isolated
            || expose.shadow != ShadowMode::Open
            || expose.scope == "default"
        {
            return Err(invalid(format!(
                "{key} needs isolated mode, open shadow and a non-default scope"
            )));
        }
        let entry = local_path(Path::new(&expose.entry))?;
        cancellation.check()?;
        let mut bundle = create_bundler_options(prepared, options, true)?;
        bundle.federation.entry_export = Some(FederationEntryExport::ComponentFactories);
        bundle.federation.shared = providers::mappings(&shared);
        bundle.federation.shared.push((
            wire::INSTANCE.into(),
            wire::INSTANCE.into(),
            expose.scope.clone(),
        ));
        bundle.asset_inline_limit = usize::MAX;
        bundle.source_map = true;
        let output = generation.build_once(bundle, BuildRequest::new(entry));
        let graph = assemble(output, &expose.scope, format!("component-{i}"))?;
        manifest.exposes.insert(
            key.clone(),
            wire::Expose {
                mode: expose.mode,
                shadow: expose.shadow,
                scope: expose.scope.clone(),
                adapter: spec.adapter.clone(),
                contract: wire::Contract {
                    props: spec.props.clone(),
                    events: spec.events.clone(),
                    slots: spec.slots.clone(),
                },
                graph,
            },
        );
    }
    for (i, unit) in providers::groups(&shared).into_iter().enumerate() {
        cancellation.check()?;
        let output = providers::compile(prepared, options, generation, &shared, &unit)?;
        let (fallback, requires) = if unit.iter().all(|d| d.config.fallback) {
            (
                Some(assemble(
                    output,
                    &unit[0].config.scope,
                    format!("provider-{i}"),
                )?),
                Vec::new(),
            )
        } else {
            let Some(wake_bundler::ComponentPlan::Shares(shares)) = output.component_plan else {
                return Err(invalid("expected host-only requirements"));
            };
            (None, shares[&0].clone())
        };
        for d in unit {
            manifest.shared.insert(
                d.share_key.clone(),
                wire::Share {
                    required_version: d
                        .config
                        .required_version
                        .clone()
                        .unwrap_or_else(|| d.package.version.clone()),
                    package: d.package.clone(),
                    scope: d.config.scope.clone(),
                    group: d.config.coherence_group.clone(),
                    member: d
                        .config
                        .coherence_group
                        .as_ref()
                        .map(|_| d.export_name.clone()),
                    requires: requires.clone(),
                    fallback: fallback.clone(),
                },
            );
        }
    }
    let files = assembly
        .finish(publication, manifest, options.source_map)
        .map_err(artifact)?;
    for (path, bytes) in files {
        let kind = if path.ends_with(".mjs") {
            OutputFileKind::FederationChunk
        } else if path.ends_with(".css") {
            OutputFileKind::Css
        } else if path.ends_with(".map") {
            OutputFileKind::SourceMap
        } else {
            OutputFileKind::FederationManifest
        };
        result.files.push(GeneratedFile { path, bytes, kind });
    }
    for (path, bytes) in assembly.hidden {
        result.hidden_source_maps.push(GeneratedFile {
            path,
            bytes,
            kind: OutputFileKind::SourceMap,
        });
    }
    Ok(result)
}
