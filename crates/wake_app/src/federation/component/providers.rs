//! Each group has one synthetic namespace entry and one module cache. Reuse
//! the same provider compilation for transitive requirements and host CSS.
use super::*;
use discovery::Plan;
use wake_common::OwnedOverlayFileSystem;

pub(super) fn mappings(plan: &Plan) -> Vec<(String, String, String)> {
    plan.iter()
        .map(|(key, d)| (key.clone(), key.clone(), d.config.scope.clone()))
        .collect()
}

pub(super) fn groups(plan: &Plan) -> Vec<Vec<&SharedDescriptor>> {
    let mut units = BTreeMap::<_, Vec<_>>::new();
    for (key, d) in plan {
        let group = d.config.coherence_group.as_ref();
        units
            .entry((&d.config.scope, group.is_some(), group.unwrap_or(key)))
            .or_default()
            .push(d);
    }
    units.into_values().collect()
}

pub(super) fn compile(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    generation: &mut BuildGeneration,
    plan: &Plan,
    unit: &[&SharedDescriptor],
) -> Result<BuildOutput, WakeError> {
    let mut bundle = create_bundler_options(prepared, options, true)?;
    bundle.federation.entry_export = Some(FederationEntryExport::ComponentFactories);
    bundle.federation.shared = mappings(plan);
    bundle
        .federation
        .shared
        .retain(|(key, _, _)| !unit.iter().any(|d| &d.share_key == key));
    // Scope authorization stays on each graph edge. A provider's generated
    // references use a local scope independent of the consuming application.
    for (_, _, scope) in &mut bundle.federation.shared {
        *scope = "provider".into();
    }
    bundle.federation.shared.push((
        wire::INSTANCE.into(),
        wire::INSTANCE.into(),
        "provider".into(),
    ));
    // Share only the ordinary compiler's content/linker-keyed cache. Project
    // assembly, manifests, paths and trust decisions are always regenerated.
    if options.cache
        && let Some(dir) = std::env::var_os("WAKE_DEPENDENCY_CACHE")
    {
        let dir = PathBuf::from(dir);
        if !dir.is_absolute() {
            return Err(invalid(
                "WAKE_DEPENDENCY_CACHE must be an absolute trusted directory",
            ));
        }
        let keys = unit
            .iter()
            .map(|d| (&d.share_key, &d.package))
            .collect::<Vec<_>>();
        let key = digest_bytes(&serde_json::to_vec(&keys).unwrap()).0;
        bundle.persistent_cache = Some(dir.join(format!("{key}.bin")));
    }
    bundle.asset_inline_limit = usize::MAX;
    bundle.source_map = true;
    let fs = generation.file_system_view();
    let output = if unit[0].config.coherence_group.is_some() {
        let mut wrapper = String::new();
        for (index, d) in unit.iter().enumerate() {
            let alias = format!("@@@/__wake_group_{index}");
            bundle.resolve.alias.push((alias.clone(), d.source.clone()));
            wrapper.push_str(&format!(
                "import * as {0} from '{alias}';export {{ {0} }};\n",
                d.export_name
            ));
        }
        let root = prepared.root.join(".wake").join("component-groups");
        let mut tree = OwnedFileTreeBuilder::new();
        insert_federation_input(
            &mut tree,
            projected_federation_path("entry.mjs".into())?,
            wrapper.as_bytes(),
        )?;
        let overlay = OwnedOverlayFileSystem::try_new(fs.clone(), &root, tree.seal())
            .map_err(|e| invalid(e.to_string()))?;
        BuildGeneration::new(Arc::new(overlay))
            .build_once(bundle, BuildRequest::new(root.join("entry.mjs")))
    } else {
        generation.build_once(bundle, BuildRequest::new(&unit[0].source))
    };
    ensure_output(
        prepared,
        &output,
        &format!("provider {}", unit[0].share_key),
        fs.as_ref(),
    )?;
    Ok(output)
}

// Prefer bare imports so the application and its providers use the very same
// module. A transitive-only PnP package may be invisible to the root issuer.
fn host_request(
    prepared: &PreparedBuild,
    resolver: &wake_resolver::Resolver,
    d: &SharedDescriptor,
) -> Result<String, WakeError> {
    if resolver
        .resolve(&d.share_key, &prepared.root)
        .is_ok_and(|p| p == d.source)
    {
        return Ok(d.share_key.clone());
    }
    let dir = absolute_from(&prepared.root, &prepared.outdir);
    for (levels, ancestor) in dir.ancestors().enumerate() {
        if let Ok(path) = d.source.strip_prefix(ancestor) {
            return Ok(format!(
                "{}{}",
                if levels == 0 {
                    "./".into()
                } else {
                    "../".repeat(levels)
                },
                path.to_string_lossy().replace('\\', "/")
            ));
        }
    }
    Err(invalid(format!(
        "cannot address host provider {}",
        d.share_key
    )))
}

pub(super) fn host(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    generation: &mut BuildGeneration,
    plan: &Plan,
    (entry, scope): (&Path, &str),
    cancellation: &CancellationToken,
) -> Result<FederationArtifacts, WakeError> {
    let resolver = ResolutionEnvironment::with_options(
        generation.file_system_view(),
        create_bundler_options(prepared, options, true)?.resolve,
    )
    .resolver();
    let mut result = FederationArtifacts::default();
    let mut assembly = Assembly::default();
    let mut shared = BTreeMap::new();
    let entry_output = entry_factories(prepared, options, generation, plan, entry, scope)?;
    ensure_output(
        prepared,
        &entry_output,
        "host entry",
        generation.file_system_view().as_ref(),
    )?;
    result.module_count += entry_output.module_count;
    result.updated_module_count += entry_output.updated_module_count;
    result.cached_module_count += entry_output.cached_module_count;
    let graph = assembly
        .graph(Graph::Component(0), &entry_output, options.source_map)
        .map_err(artifact)?;
    let mut source = String::from("const source=Object.freeze({});\nexport const providers=[\n");
    for (index, unit) in groups(plan).into_iter().enumerate() {
        cancellation.check()?;
        let output = compile(prepared, options, generation, plan, &unit)?;
        result.module_count += output.module_count;
        result.updated_module_count += output.updated_module_count;
        result.cached_module_count += output.cached_module_count;
        let mut fallback = assembly
            .graph(
                Graph::Provider { variant: 0, index },
                &output,
                options.source_map,
            )
            .map_err(artifact)?;
        // Host descriptors live at the output root, unlike release manifests.
        for chunk in &mut fallback {
            for asset in std::iter::once(&mut chunk.script).chain(&mut chunk.css) {
                asset.url = asset
                    .url
                    .strip_prefix("../../")
                    .ok_or_else(|| invalid("invalid provider path"))?
                    .to_owned();
            }
        }
        let Some(wake_bundler::ComponentPlan::Shares {
            bindings: shares, ..
        }) = output.component_plan
        else {
            return Err(invalid("expected provider graph"));
        };
        let css = output.chunks[0]
            .styles
            .iter()
            .map(|style| {
                output
                    .assets
                    .iter()
                    .find(|s| s.is_css && s.file_name == *style)
                    .and_then(|s| std::str::from_utf8(&s.bytes).ok())
                    .ok_or_else(|| invalid("missing host provider CSS"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        for d in unit {
            shared.insert(d.share_key.clone(), provider_descriptor(d, &fallback));
            let record = serde_json::json!({
                "key":d.share_key, "scope":d.config.scope, "package":d.package,
                "group":d.config.coherence_group, "requires":shares[&0], "css":css,
                "namespace":true,
            });
            let request = serde_json::to_string(&host_request(prepared, &resolver, d)?).unwrap();
            source.push_str(&format!(
                "{{...{record},source,load:()=>import({request})}},\n"
            ));
        }
    }
    source.push_str("];\n");
    result.files.push(GeneratedFile {
        path: "providers.mjs".into(),
        bytes: source.into_bytes(),
        kind: OutputFileKind::FederationShared,
    });
    // Host provider tables are local build outputs, never a sandbox capability.
    let types = r#"export declare const providers: readonly {
  readonly key: string
  readonly scope: string
  readonly package: import('@crab-dev/wake/federation').FederationPackageIdentity
  readonly group: string | null
  readonly requires: readonly string[]
  readonly css: readonly string[]
  readonly namespace: true
  readonly source: object
  load(): Promise<unknown>
}[]
"#;
    result.files.push(GeneratedFile {
        path: "providers.d.mts".into(),
        bytes: types.as_bytes().to_vec(),
        kind: OutputFileKind::Declaration,
    });
    let descriptor = serde_json::json!({ "scope": scope, "graph": graph, "shared": shared });
    let data = serde_json::to_string(&descriptor.to_string()).unwrap();
    result.files.push(GeneratedFile {
        path: "host.mjs".into(),
        bytes: format!("export default {{base:import.meta.url,plan:JSON.parse({data})}};\n")
            .into_bytes(),
        kind: OutputFileKind::FederationShared,
    });
    result.files.push(GeneratedFile {
        path: "host.d.mts".into(),
        bytes: b"declare const host: { readonly base: string; readonly plan: unknown };\nexport default host;\n".to_vec(),
        kind: OutputFileKind::Declaration,
    });
    for (path, bytes) in assembly.finish_host(options.source_map).map_err(artifact)? {
        let kind = if path.ends_with(".css") {
            OutputFileKind::Css
        } else if path.ends_with(".map") {
            OutputFileKind::SourceMap
        } else {
            OutputFileKind::FederationChunk
        };
        result.files.push(GeneratedFile { path, bytes, kind });
    }
    Ok(result)
}
