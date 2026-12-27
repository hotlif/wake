//! Standalone producer. Each graph has its own numeric module space and the same
//! generation filesystem. A fallback can import other shares, never a private scope.
use super::*;
use wake_federation_build::component::{Assembly, Graph, PublicationPlan};
use wake_federation_contract::component as wire;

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
        let plan = discovery::Planner::new(prepared, options, &spec.sharing, generation)?
            .discover(&entry, &spec.host.scope, generation, cancellation)?;
        return providers::host(
            prepared,
            options,
            generation,
            &plan,
            (&entry, &spec.host.scope),
            cancellation,
        );
    }
    let publication: wire::Publication =
        serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()).at(&path))?;
    let config = &prepared.config.federation;
    let mut plan = PublicationPlan::new(config, publication).map_err(artifact)?;
    let entries = plan
        .entries()
        .map(|(entry, scope)| Ok((local_path(Path::new(entry))?, scope.to_owned())))
        .collect::<Result<Vec<_>, WakeError>>()?;
    // Resolve from each issuer independently. Only identical local installations
    // and build contexts can share a compilation, even if semver matches.
    let mut variants = BTreeMap::new();
    let mut plans = Vec::new();
    let mut bindings = Vec::with_capacity(entries.len());
    let mut planner = discovery::Planner::new(prepared, options, plan.sharing(), generation)?;
    for (entry, scope) in &entries {
        let shared = planner.discover(entry, scope, generation, cancellation)?;
        let identity = shared
            .values()
            .map(|d| {
                (
                    d.share_key.clone(),
                    d.source.clone(),
                    d.package.clone(),
                    d.config.scope.clone(),
                )
            })
            .collect::<Vec<_>>();
        let variant = *variants.entry(identity).or_insert_with(|| {
            plans.push(shared);
            plans.len() - 1
        });
        bindings.push(variant);
    }
    drop(planner);
    drop(variants);
    plan.bind_dependencies(&bindings, plans.len())
        .map_err(artifact)?;
    let mut result = FederationArtifacts::default();
    let mut assembly = Assembly::default();
    let mut assemble =
        |output: BuildOutput, scope: &str, graph: Graph, shared: &discovery::Plan| {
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
                .graph(graph, &output, options.source_map)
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
    for (i, (expose, (entry, _))) in plan.exposes_mut().zip(&entries).enumerate() {
        cancellation.check()?;
        let shared = &plans[bindings[i]];
        let output = entry_factories(prepared, options, generation, shared, entry, &expose.scope)?;
        let graph = assemble(output, &expose.scope, Graph::Component(i), shared)?;
        expose.graph = graph;
    }
    for (variant, shared) in plans.iter().enumerate() {
        for (i, unit) in providers::groups(shared).into_iter().enumerate() {
            cancellation.check()?;
            if let Some(host_only) = unit.iter().find(|d| !d.config.fallback) {
                return Err(invalid(format!(
                    "sandbox requires a bundled fallback for {}",
                    host_only.share_key
                )));
            }
            let output = providers::compile(prepared, options, generation, shared, &unit)?;
            let fallback = assemble(
                output,
                &unit[0].config.scope,
                Graph::Provider { variant, index: i },
                shared,
            )?;
            for d in unit {
                plan.insert_share(
                    variant,
                    d.share_key.clone(),
                    provider_descriptor(d, &fallback),
                );
            }
        }
    }
    let files = assembly
        .finish(plan, options.source_map)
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

fn entry_factories(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    generation: &mut BuildGeneration,
    shared: &discovery::Plan,
    entry: &Path,
    scope: &str,
) -> Result<BuildOutput, WakeError> {
    let mut bundle = create_bundler_options(prepared, options, true)?;
    bundle.federation.entry_export = Some(FederationEntryExport::ComponentFactories);
    bundle.federation.shared = providers::mappings(shared);
    bundle.federation.shared.push((
        wire::INSTANCE.into(),
        wire::INSTANCE.into(),
        scope.to_owned(),
    ));
    bundle.asset_inline_limit = usize::MAX;
    bundle.source_map = true;
    let output = generation.build_once(bundle, BuildRequest::new(entry));
    Ok(output)
}

fn provider_descriptor(d: &SharedDescriptor, fallback: &[wire::Chunk]) -> wire::Share {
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
        requires: Vec::new(),
        fallback: Some(fallback.to_vec()),
    }
}
