//! Product-edge orchestration for Wake-native browser federation artifacts.
//!
//! The compiler only classifies runtime-owned requests. This module owns the I/O boundary:
//! building one multi-root container graph, binding immutable assets into a manifest, installing the
//! browser broker, and translating the production lock into host registrations.

pub(super) mod component;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wake_bundler::{
    BuildGeneration, BuildOptions as BundlerBuildOptions, BuildOutput, BuildRequest,
    FederationEntryExport,
};
#[cfg(test)]
use wake_bundler::{BuildSession, FederationBuildPlan, JsxOptions, ResolveOptions};
use wake_common::{
    FileSystem, OsFileSystem, OwnedFileTree, OwnedFileTreeBuilder, ProjectedRelativePath,
};
use wake_federation_build::{
    BuiltContainer, BuiltExposeRoot, asset_for, digest_bytes, hidden_source_map_path,
    safe_expose_name, short_hash,
};
#[cfg(test)]
use wake_federation_contract::ExposeMode;
use wake_federation_contract::{
    Asset, AssetKind, BuildId, ErrorCode as FederationErrorCode, ExposeConfig, ExposeKey,
    ExposedModule, FederationLock, Manifest, PackageKey, SharedManifest, SharedOffer, SharedPolicy,
    SharedRequirement, TypeArtifact,
};
use wake_resolver::{ModuleIdentity, ResolutionEnvironment};

use super::{
    BuildOptions, CancellationToken, OutputFile, OutputFileKind, PreparedBuild, WakeError,
    absolute_from, create_bundler_options, diagnostic_infos,
};

const MANIFEST_FILE: &str = "wake-federation.json";
const LOCK_FILE: &str = "wake-federation.lock";
const BOOTSTRAP_FILE: &str = "wake-federation-bootstrap.mjs";
const SHARED_EXPOSE: &str = "./__wake_shared__";
const CONTAINER_EXPOSE: &str = "./__wake_container__";
pub(super) const HOST_EXPOSE: &str = "./__wake_host__";
const RUNTIME_SOURCE: &str = include_str!("../assets/federation-runtime.mjs");
const RUNTIME_BOOTSTRAP_SOURCE: &str = r#"
const __wake_federation_runtime_options_symbol__=Symbol.for('wake.federation.runtime-options.v1');
const __wake_federation_nonce_pattern__=/^[A-Za-z0-9+/_-]+={0,2}$/u;
function __wake_federation_runtime_options_error__(message){const error=new TypeError(message);error.code='FED_CONFIG_INVALID';return error}
function __wake_federation_runtime_options__(){
  const explicitDescriptor=Object.getOwnPropertyDescriptor(globalThis,__wake_federation_runtime_options_symbol__);
  let nonce;
  if(explicitDescriptor!==undefined){
    if(!Object.prototype.hasOwnProperty.call(explicitDescriptor,'value'))throw __wake_federation_runtime_options_error__('Wake Federation runtime options symbol must be a data property');
    const explicit=explicitDescriptor.value;
    if(explicit===null||typeof explicit!=='object'||Array.isArray(explicit))throw __wake_federation_runtime_options_error__('Wake Federation runtime options must be a plain object containing only nonce');
    const prototype=Object.getPrototypeOf(explicit);
    const keys=Reflect.ownKeys(explicit);
    const descriptor=Object.getOwnPropertyDescriptor(explicit,'nonce');
    if((prototype!==Object.prototype&&prototype!==null)||keys.length!==1||keys[0]!=='nonce'||descriptor===undefined||!Object.prototype.hasOwnProperty.call(descriptor,'value'))throw __wake_federation_runtime_options_error__('Wake Federation runtime options must contain only a nonce data property');
    nonce=descriptor.value;
    if(typeof nonce!=='string'||!__wake_federation_nonce_pattern__.test(nonce))throw __wake_federation_runtime_options_error__('Wake Federation runtime nonce must be a non-empty CSP base64 value');
  }else if(typeof document!=='undefined'&&typeof document.querySelectorAll==='function'){
    for(const script of document.querySelectorAll('script[type="module"][src]')){
      if(script.src!==import.meta.url)continue;
      const candidate=script.nonce;
      if(candidate==='')break;
      if(typeof candidate!=='string'||!__wake_federation_nonce_pattern__.test(candidate))throw __wake_federation_runtime_options_error__('Wake Federation bootstrap script has an invalid CSP nonce');
      nonce=candidate;
      break;
    }
  }
  return nonce===undefined?{global:globalThis}:{global:globalThis,nonce};
}
const __wake_federation_broker__=getFederationRuntime(__wake_federation_runtime_options__());
"#;
const DEV_APP_ALIAS: &str = "@@@/__wake_federation_app_entry";
const DEV_STANDALONE_ALIAS: &str = "@@@/__wake_federation_standalone_entry";
const APPLICATION_LOADER_EXPORT: &str = "__wakeApp";
const SHARED_LOADER_EXPORT: &str = "__wakeShared";

pub(super) struct DevFederationSetup {
    pub(super) entry: PathBuf,
    pub(super) aliases: Vec<(String, PathBuf)>,
    pub(super) build: wake_dev_server::FederationBuildOptions,
    pub(super) generated_inputs: OwnedFileTree,
}

#[derive(Default)]
pub(super) struct FederationArtifacts {
    files: Vec<GeneratedFile>,
    hidden_source_maps: Vec<GeneratedFile>,
    pub(super) bootstrap_file: Option<String>,
    pub(super) module_count: usize,
    pub(super) updated_module_count: usize,
    pub(super) cached_module_count: usize,
    pub(super) diagnostics: Vec<super::DiagnosticInfo>,
}

impl FederationArtifacts {
    pub(super) fn output_files(&self) -> impl Iterator<Item = OutputFile> + '_ {
        self.files.iter().map(|file| OutputFile {
            path: file.path.clone(),
            kind: file.kind,
            bytes: file.bytes.len(),
        })
    }

    pub(super) fn write_public_to(&self, outdir: &Path) -> Result<(), WakeError> {
        for file in &self.files {
            let path = super::output_file_path(outdir, &file.path)?;
            super::atomic_write(&path, &file.bytes)?;
        }
        Ok(())
    }

    pub(super) fn write_hidden_source_maps_to(&self, project_root: &Path) -> Result<(), WakeError> {
        for file in &self.hidden_source_maps {
            let root = project_root.join(".wake");
            let path = super::output_file_path(&root, &file.path)?;
            super::atomic_write(&path, &file.bytes)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProductionSourceMapMode {
    Hidden,
    Public,
}

impl ProductionSourceMapMode {
    fn from_public(public: bool) -> Self {
        if public { Self::Public } else { Self::Hidden }
    }

    fn is_public(self) -> bool {
        self == Self::Public
    }
}

/// Render and bind the generated inputs for a retained development `BuildSession`.
///
/// Shared providers are first compiled into one self-contained module. The retained session then
/// imports that provider before resolving/fixing the host share context and only afterwards loads
/// the real application entry. This keeps application imports asynchronous without introducing a
/// second long-lived bundler path or evaluating a shared consumer before its context exists.
pub(super) fn prepare_dev(
    prepared: &PreparedBuild,
    _options: &BuildOptions,
    fs: Arc<dyn FileSystem>,
    captured_lock: Option<Arc<FederationLock>>,
) -> Result<DevFederationSetup, WakeError> {
    let federation = &prepared.config.federation;
    if !federation.enabled {
        return Ok(DevFederationSetup {
            entry: prepared.entry.clone(),
            aliases: Vec::new(),
            build: wake_dev_server::FederationBuildOptions::default(),
            generated_inputs: OwnedFileTreeBuilder::new().seal(),
        });
    }
    validate_configured_shared_owners(federation)?;

    let shared = resolve_shared_descriptors(prepared, true, Arc::clone(&fs))?;
    let mut generated_inputs = OwnedFileTreeBuilder::new();
    let mut aliases = Vec::new();
    let application = if shared.is_empty() {
        prepared.entry.clone()
    } else {
        let wrapper = development_host_entry(prepared, &shared);
        let wrapper_path = projected_federation_path(
            PathBuf::from("federation/generated")
                .join(format!("dev-host-{}.mjs", short_hash(wrapper.as_bytes()))),
        )?;
        insert_federation_input(
            &mut generated_inputs,
            wrapper_path.clone(),
            wrapper.as_bytes(),
        )?;
        aliases.push((DEV_APP_ALIAS.to_owned(), prepared.entry.clone()));
        logical_federation_path(prepared, &wrapper_path)
    };
    let synthetic = prepare_synthetic_container_entry_with_application(
        prepared,
        Some(&application),
        &shared,
        &mut generated_inputs,
    )?;
    aliases.extend(synthetic.aliases.clone());

    let expose_loaders = synthetic
        .exposes
        .iter()
        .map(|expose| (expose.key.clone(), expose.loader_export.clone()))
        .collect::<BTreeMap<_, _>>();
    let remote_entry_template = remote_entry_protocol_source(
        federation.name.as_str(),
        wake_dev_server::FEDERATION_BUILD_ID_PLACEHOLDER,
        &expose_loaders,
        &shared,
        synthetic
            .shared
            .as_ref()
            .map(|entry| entry.loader_export.as_str()),
    );
    let root = prepared.root.clone();
    let container = federation.name.clone();
    let type_entries = type_entries(prepared);
    let shared_fallback_root = synthetic.shared.as_ref().map(|entry| entry.entry.clone());
    let type_emitter = (!type_entries.is_empty()).then(|| {
        wake_dev_server::FederationTypeEmitter::new(move |generation_fs| {
            let file_system =
                super::federation_types::GenerationDeclarationFileSystem::new(generation_fs);
            let prepared = Arc::new(
                super::federation_types::prepare_federation_types_with_file_system(
                    &root,
                    &container,
                    &type_entries,
                    &file_system,
                )
                .map_err(|error| error.to_string())?,
            );
            let identity_bytes = prepared.identity_bytes().to_vec();
            Ok(wake_dev_server::FederationTypeGeneration::new(
                identity_bytes,
                move |build_id| {
                    prepared
                        .bind(build_id)
                        .map(|output| wake_dev_server::FederationTypeOutput {
                            bundle_json: output.bundle_json,
                            ambient_declaration: output.ambient_declaration,
                        })
                        .map_err(|error| error.to_string())
                },
            ))
        })
    });

    Ok(DevFederationSetup {
        entry: synthetic.entry,
        aliases,
        build: wake_dev_server::FederationBuildOptions {
            enabled: true,
            container_name: federation.name.as_str().to_owned(),
            remotes: federation
                .remotes
                .keys()
                .map(|name| name.as_str().to_owned())
                .collect(),
            shared: shared_mappings(prepared),
            entry_export: None,
            bootstrap: Some(development_bootstrap_source(
                prepared,
                captured_lock.as_deref(),
            )?),
            browser_target: browser_target(prepared)?,
            exposes: synthetic
                .exposes
                .iter()
                .map(|expose| wake_dev_server::FederationExposeBuild {
                    key: expose.key.clone(),
                    mode: expose.config.mode,
                    scope: expose.config.scope.clone(),
                    shadow: expose.config.shadow,
                    allow_global_css: expose.config.allow_global_css,
                    chunk_name: expose.chunk_name.clone(),
                    loader_export: expose.loader_export.clone(),
                })
                .collect(),
            shared_manifest: shared_manifest(federation, &shared, None),
            shared_fallback: synthetic
                .shared
                .map(|entry| wake_dev_server::FederationSharedBuild {
                    chunk_name: entry.chunk_name,
                    loader_export: entry.loader_export,
                }),
            shared_fallback_root,
            application_loader_export: Some(APPLICATION_LOADER_EXPORT.to_owned()),
            remote_entry_template: Some(remote_entry_template),
            type_emitter,
        },
        generated_inputs: generated_inputs.seal(),
    })
}

fn development_bootstrap_source(
    prepared: &PreparedBuild,
    lock: Option<&FederationLock>,
) -> Result<String, WakeError> {
    let federation = &prepared.config.federation;
    let mut source = String::with_capacity(RUNTIME_SOURCE.len() + 2048);
    source.push_str(RUNTIME_SOURCE);
    source.push_str(RUNTIME_BOOTSTRAP_SOURCE);
    for (name, remote) in &federation.remotes {
        let mut registration = serde_json::Map::new();
        registration.insert("name".to_owned(), serde_json::json!(name.as_str()));
        registration.insert(
            "manifestUrl".to_owned(),
            serde_json::json!(remote.manifest_url),
        );
        registration.insert(
            "mode".to_owned(),
            serde_json::json!(if remote.dev_follow {
                "development"
            } else {
                "production"
            }),
        );
        if !remote.allowed_origins.is_empty() {
            registration.insert(
                "allowedOrigins".to_owned(),
                serde_json::json!(remote.allowed_origins),
            );
        }
        if !remote.dev_follow {
            let locked = lock
                .and_then(|lock| lock.remotes.get(name))
                .ok_or_else(|| {
                    WakeError::new(
                        "FED_LOCK_MISMATCH",
                        format!("development-pinned remote `{name}` is missing from the lock"),
                    )
                })?;
            registration.insert(
                "lock".to_owned(),
                serde_json::to_value(locked).expect("remote lock serialization"),
            );
        }
        source.push_str("__wake_federation_broker__.registerRemote(");
        source.push_str(
            &serde_json::to_string(&registration).expect("remote registration serialization"),
        );
        source.push_str(");\n");
    }
    // Register the local development container as a followed remote as well. The dev coordinator
    // can then apply an isolated remount update to the preview page instead of treating its own
    // container as unknown and forcing an unconditional full reload.
    source.push_str("__wake_federation_broker__.registerRemote({name:");
    source.push_str(&serde_json::to_string(federation.name.as_str()).unwrap());
    source.push_str(",manifestUrl:new URL('../../wake-federation.json',import.meta.url).href,mode:'development'});\n");
    Ok(source)
}

fn development_host_entry(prepared: &PreparedBuild, shared: &[SharedDescriptor]) -> String {
    let federation = &prepared.config.federation;
    let name = serde_json::to_string(federation.name.as_str()).unwrap();
    let requester = serde_json::to_string(&format!("{}\0$host", federation.name)).unwrap();
    let mut source = format!(
        "const __wake_build_id__=__wake__?.federation?.buildId;\nif(typeof __wake_build_id__!=='string')throw Object.assign(new Error('Wake Federation build context is missing'),{{code:'FED_RUNTIME_ABI'}});\nconst __wake_shared_registry__=globalThis[Symbol.for('wake.federation.exposes.v1')];\nconst __wake_shared_loader__=__wake_shared_registry__?.[{name}]?.[__wake_build_id__]?.['./__wake_container__']?.[{loader}];\nif(typeof __wake_shared_loader__!=='function')throw Object.assign(new Error('Wake host shared fallback loader is unavailable'),{{code:'FED_CONTAINER_GET'}});\nconst __wake_local_shared__=await __wake_shared_loader__();\nconst __wake_broker__=globalThis[Symbol.for('wake.federation.v1')];\nif(!__wake_broker__)throw Object.assign(new Error('Wake Federation broker is not installed'),{{code:'FED_RUNTIME_ABI'}});\n",
        loader = serde_json::to_string(SHARED_LOADER_EXPORT).unwrap(),
    );
    for descriptor in shared {
        let provider = serde_json::json!({
            "shareKey": descriptor.share_key,
            "version": descriptor.package.version,
            "scope": descriptor.config.scope,
            "singleton": descriptor.config.singleton,
            "strict": descriptor.config.strict,
            "packageContext": descriptor.package.package_context,
            "buildVariant": descriptor.package.build_variant,
            "coherenceGroup": descriptor.config.coherence_group,
            "fallback": descriptor.config.fallback,
            "owner": federation.name.as_str(),
        });
        source.push_str("__wake_broker__.registerHostShared(Object.assign(");
        source.push_str(&provider.to_string());
        source.push_str(",{module:__wake_local_shared__[");
        source.push_str(&serde_json::to_string(&descriptor.export_name).unwrap());
        source.push_str("]}));\n");
    }
    source.push_str("await Promise.all([");
    for (index, owner) in remote_singleton_owners(federation, shared)
        .iter()
        .enumerate()
    {
        if index != 0 {
            source.push(',');
        }
        source.push_str("__wake_broker__.prepareRemote(");
        source.push_str(&serde_json::to_string(owner).unwrap());
        source.push(')');
    }
    source
        .push_str("]);\nconst __wake_resolved_shared__=Object.create(null);\nawait Promise.all([");
    for (index, descriptor) in shared.iter().enumerate() {
        if index != 0 {
            source.push(',');
        }
        let requirement = serde_json::json!({
            "shareKey": descriptor.share_key,
            "requiredVersion": descriptor.config.required_version.as_deref().unwrap_or(&descriptor.package.version),
            "packageContext": descriptor.package.package_context,
            "buildVariant": descriptor.package.build_variant,
            "scope": descriptor.config.scope,
            "singleton": descriptor.config.singleton,
            "strict": descriptor.config.strict,
            "coherenceGroup": descriptor.config.coherence_group,
            "fallback": descriptor.config.fallback,
            "owner": descriptor.config.owner.as_ref().map(wake_federation_contract::ContainerName::as_str),
        });
        let key = serde_json::to_string(&format!(
            "{}:{}",
            descriptor.config.scope, descriptor.share_key
        ))
        .unwrap();
        source.push_str("__wake_broker__.resolveShared(");
        source.push_str(&requirement.to_string());
        source.push_str(",{requester:");
        source.push_str(&requester);
        source.push_str("}).then(value=>{__wake_resolved_shared__[");
        source.push_str(&key);
        source.push_str("]=value})");
    }
    source.push_str("]);\nconst __wake_context__=Object.freeze({runtimeAbi:'wake.federation.v1',container:Object.freeze({name:");
    source.push_str(&name);
    source.push_str(",buildId:__wake_build_id__}),resolved:Object.freeze(__wake_resolved_shared__),resolve:(request)=>__wake_broker__.resolveShared(request,{requester:");
    source.push_str(&requester);
    source.push_str("}),getSync:(shareKey,scope='default')=>{const key=scope+':'+shareKey;if(!Object.prototype.hasOwnProperty.call(__wake_resolved_shared__,key))throw Object.assign(new Error('Wake host shared dependency was not initialized'),{code:'FED_SHARE_UNSATISFIABLE',details:{shareKey,scope}});return __wake_resolved_shared__[key]}});let contexts=globalThis[Symbol.for('wake.federation.share-contexts.v1')];if(!contexts){contexts=Object.create(null);Object.defineProperty(globalThis,Symbol.for('wake.federation.share-contexts.v1'),{value:contexts,configurable:false})}const containerContexts=contexts[");
    source.push_str(&name);
    source.push_str("]||(contexts[");
    source.push_str(&name);
    source.push_str("]=Object.create(null));const previous=containerContexts[__wake_build_id__];if(previous!==undefined&&previous!==__wake_context__)throw Object.assign(new Error('Wake host build already owns another share context'),{code:'FED_CONTAINER_INIT'});containerContexts[__wake_build_id__]=__wake_context__;await import(");
    source.push_str(&serde_json::to_string(DEV_APP_ALIAS).unwrap());
    source.push_str(");\n");
    source
}

struct GeneratedFile {
    path: String,
    bytes: Vec<u8>,
    kind: OutputFileKind,
}

struct BuiltShared {
    directory: String,
    output: BuildOutput,
}

/// Immutable, unbound Federation sources for one production configuration.
///
/// The files are rooted at the project's logical `.wake` tree. Rendering owns no filesystem and
/// therefore cannot observe or mutate a physical generation namespace.
pub(super) struct ProductionFederationInputs {
    files: OwnedFileTree,
    plan: Option<UnboundProductionFederationPlan>,
}

impl ProductionFederationInputs {
    pub(super) fn files(&self) -> &OwnedFileTree {
        &self.files
    }
}

struct UnboundProductionFederationPlan {
    source_map_mode: ProductionSourceMapMode,
    shared_slots: Vec<UnboundSharedSlot>,
    container: UnboundContainerBuild,
    shared_provider: Option<UnboundSharedBuild>,
}

struct UnboundSharedSlot {
    share_key: String,
    export_name: String,
}

struct UnboundContainerBuild {
    entry: ProjectedRelativePath,
    exposes: Vec<UnboundExposeRoot>,
}

struct UnboundExposeRoot {
    key: ExposeKey,
    config: ExposeConfig,
    configured_entry: PathBuf,
    alias: String,
    chunk_name: String,
    loader_export: String,
}

struct UnboundSharedBuild {
    entry: ProjectedRelativePath,
}

/// Generation-bound Federation facts shared by every production compilation view.
///
/// Synthetic sources were sealed by [`ProductionFederationInputs`] before this value was bound.
/// Package identities and the remote lock are captured through the generation filesystem, so the
/// application, container, provider, and bootstrap consume one stable observation set without
/// collapsing their deliberately different bundler profiles.
pub(super) struct PreparedFederationGeneration {
    source_map_mode: ProductionSourceMapMode,
    shared: Vec<SharedDescriptor>,
    container: PreparedContainerBuild,
    shared_provider: Option<PreparedSharedBuild>,
    types: Option<super::federation_types::FrozenFederationTypes>,
    lock: Option<Arc<FederationLock>>,
}

struct PreparedContainerBuild {
    directory: String,
    entry: PathBuf,
    options: BundlerBuildOptions,
    exposes: BTreeMap<ExposeKey, BuiltExposeRoot>,
}

struct PreparedSharedBuild {
    directory: String,
    entry: PathBuf,
    options: BundlerBuildOptions,
}

struct MaterializedContainer {
    exposes: BTreeMap<ExposeKey, ExposedModule>,
    files: Vec<GeneratedFile>,
    hidden_source_maps: Vec<GeneratedFile>,
}

#[derive(Clone)]
struct SharedDescriptor {
    share_key: String,
    export_name: String,
    source: PathBuf,
    package: PackageKey,
    config: wake_federation_contract::SharedConfig,
}

#[derive(Clone)]
struct AssetBytes {
    asset: Asset,
    path: String,
}

pub(super) fn render_production_inputs(
    prepared: &PreparedBuild,
    options: &BuildOptions,
) -> Result<ProductionFederationInputs, WakeError> {
    let config = &prepared.config.federation;
    if !config.enabled {
        return Ok(ProductionFederationInputs {
            files: OwnedFileTreeBuilder::new().seal(),
            plan: None,
        });
    }

    validate_production_shared_policy(config)?;
    let mut files = OwnedFileTreeBuilder::new();
    let shared_slots = config
        .shared
        .keys()
        .enumerate()
        .map(|(index, share_key)| UnboundSharedSlot {
            share_key: share_key.clone(),
            export_name: format!("s{index}"),
        })
        .collect::<Vec<_>>();
    let shared_provider = (!shared_slots.is_empty())
        .then(|| render_production_shared_provider(&shared_slots, &mut files))
        .transpose()?;
    let container = render_production_container(prepared, &mut files)?;
    Ok(ProductionFederationInputs {
        files: files.seal(),
        plan: Some(UnboundProductionFederationPlan {
            source_map_mode: ProductionSourceMapMode::from_public(options.source_map),
            shared_slots,
            container,
            shared_provider,
        }),
    })
}

pub(super) fn bind_production_generation(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    inputs: &ProductionFederationInputs,
    generation_fs: Arc<dyn FileSystem>,
) -> Result<Option<PreparedFederationGeneration>, WakeError> {
    let Some(plan) = &inputs.plan else {
        return Ok(None);
    };
    let shared = resolve_shared_descriptors(prepared, false, Arc::clone(&generation_fs))?;
    validate_bound_shared_slots(&plan.shared_slots, &shared)?;
    let shared_provider = plan
        .shared_provider
        .as_ref()
        .map(|provider| bind_shared_provider_build(prepared, options, provider, &shared, true))
        .transpose()?;
    let container = bind_container_build(prepared, options, &plan.container)?;
    let types = prepare_federation_types(prepared, Arc::clone(&generation_fs))?;
    let lock = load_production_lock_from_fs(prepared, generation_fs)?;
    Ok(Some(PreparedFederationGeneration {
        source_map_mode: plan.source_map_mode,
        shared,
        container,
        shared_provider,
        types,
        lock,
    }))
}

fn validate_bound_shared_slots(
    slots: &[UnboundSharedSlot],
    shared: &[SharedDescriptor],
) -> Result<(), WakeError> {
    let matches = slots.len() == shared.len()
        && slots.iter().zip(shared).all(|(slot, descriptor)| {
            slot.share_key == descriptor.share_key && slot.export_name == descriptor.export_name
        });
    if !matches {
        return Err(WakeError::new(
            "WAKE_INTERNAL",
            "rendered Federation shared slots do not match the bound configuration",
        ));
    }
    Ok(())
}

fn projected_federation_path(path: PathBuf) -> Result<ProjectedRelativePath, WakeError> {
    ProjectedRelativePath::new(&path).map_err(|error| {
        WakeError::new(
            "WAKE_INTERNAL",
            format!("generated Federation input has an invalid path: {error}"),
        )
    })
}

fn insert_federation_input(
    files: &mut OwnedFileTreeBuilder,
    path: ProjectedRelativePath,
    contents: &[u8],
) -> Result<(), WakeError> {
    files
        .insert(path.clone(), contents.to_vec())
        .map_err(|error| {
            WakeError::new(
                "WAKE_INTERNAL",
                format!("generated Federation input inventory is invalid: {error}"),
            )
        })
}

fn logical_federation_path(prepared: &PreparedBuild, relative: &ProjectedRelativePath) -> PathBuf {
    wake_common::fs::normalize(&prepared.root.join(".wake").join(relative.as_path()))
}

pub(super) fn build_artifacts(
    prepared: &PreparedBuild,
    application: Option<&BuildOutput>,
    prepared_generation: Option<PreparedFederationGeneration>,
    generation: &mut BuildGeneration,
    cancellation: &CancellationToken,
) -> Result<FederationArtifacts, WakeError> {
    let Some(prepared_generation) = prepared_generation else {
        return Ok(FederationArtifacts::default());
    };
    let PreparedFederationGeneration {
        source_map_mode,
        shared,
        container,
        shared_provider,
        types,
        lock,
    } = prepared_generation;
    let config = &prepared.config.federation;

    cancellation.check()?;
    let built_shared = shared_provider
        .map(|provider| build_shared_provider(prepared, provider, generation))
        .transpose()?;
    cancellation.check()?;
    let container = build_container(prepared, container, generation)?;
    cancellation.check()?;

    let mut federation_module_count = container.output.module_count;
    let mut federation_updated_module_count = container.output.updated_module_count;
    let mut federation_cached_module_count = container.output.cached_module_count;
    let mut diagnostics = Vec::new();
    if application.is_none() {
        let fs = generation.file_system_view();
        for output in
            std::iter::once(&container.output).chain(built_shared.iter().map(|p| &p.output))
        {
            diagnostics.extend(diagnostic_infos(
                &output.diagnostics,
                &prepared.root,
                fs.as_ref(),
            ));
        }
    }
    if let Some(provider) = &built_shared {
        federation_module_count += provider.output.module_count;
        federation_updated_module_count += provider.output.updated_module_count;
        federation_cached_module_count += provider.output.cached_module_count;
    }

    let browser_target = browser_target(prepared)?;
    let mut identity_inputs = Vec::<(String, Vec<u8>)>::new();
    collect_output_identity(
        &container.directory,
        &container.output,
        &mut identity_inputs,
    );
    if let Some(provider) = &built_shared {
        collect_output_identity(&provider.directory, &provider.output, &mut identity_inputs);
    }
    identity_inputs.push((
        "federation-policy.json".to_owned(),
        canonical_federation_identity_bytes(config, &shared, &browser_target),
    ));
    if let Some(types) = &types {
        identity_inputs.push((
            "federation-types.json".to_owned(),
            types.identity_bytes().to_vec(),
        ));
    }
    let build_id = build_id_from_identity_inputs(&identity_inputs);

    let mut generated = Vec::new();
    let MaterializedContainer {
        exposes: manifest_exposes,
        files: mut container_files,
        mut hidden_source_maps,
    } = materialize_container(config.name.as_str(), &build_id, &container, source_map_mode)?;
    generated.append(&mut container_files);

    let (shared_manifest, shared_asset, mut shared_files, mut hidden_shared_maps) =
        match built_shared {
            Some(provider) => {
                let (asset, files, hidden_maps) =
                    materialize_shared(config.name.as_str(), &build_id, provider, source_map_mode)?;
                (
                    shared_manifest(config, &shared, Some(&asset.asset)),
                    Some(asset),
                    files,
                    hidden_maps,
                )
            }
            None => (
                shared_manifest(config, &shared, None),
                None,
                Vec::new(),
                Vec::new(),
            ),
        };
    generated.append(&mut shared_files);
    hidden_source_maps.append(&mut hidden_shared_maps);

    let remote_entry_source = remote_entry_source(
        config.name.as_str(),
        build_id.as_str(),
        &container.output.entry().code,
        &container.exposes,
        &shared,
    );
    let remote_entry_name = format!(
        "federation/{}/{}/remoteEntry.{}.mjs",
        config.name,
        build_id,
        short_hash(remote_entry_source.as_bytes())
    );
    let remote_entry = asset_for(
        AssetKind::JavaScript,
        format!("./{remote_entry_name}"),
        remote_entry_source.as_bytes(),
        "text/javascript",
    );
    generated.push(GeneratedFile {
        path: remote_entry_name.clone(),
        bytes: remote_entry_source.into_bytes(),
        kind: OutputFileKind::FederationEntry,
    });

    let mut manifest = Manifest::new(
        config.name.clone(),
        build_id.clone(),
        browser_target,
        remote_entry,
    );
    manifest.exposes = manifest_exposes;
    manifest.shared = shared_manifest;
    if let Some(source_map) = &container.output.entry().source_map {
        let rewritten = rewrite_remote_source_map(
            source_map,
            config.name.as_str(),
            build_id.as_str(),
            &remote_entry_name,
        )?;
        let map_path = format!("{remote_entry_name}.map");
        let map_bytes = rewritten.into_bytes();
        if source_map_mode.is_public() {
            manifest.remote_entry_source_map = Some(asset_for(
                AssetKind::SourceMap,
                format!("./{map_path}"),
                &map_bytes,
                "application/source-map+json",
            ));
            generated.push(GeneratedFile {
                path: map_path,
                bytes: map_bytes,
                kind: OutputFileKind::SourceMap,
            });
        } else {
            let file_name = remote_entry_name
                .rsplit('/')
                .next()
                .expect("remote entry has a file name");
            hidden_source_maps.push(GeneratedFile {
                path: hidden_source_map_path(
                    config.name.as_str(),
                    &build_id,
                    &format!("{file_name}.map"),
                ),
                bytes: map_bytes,
                kind: OutputFileKind::SourceMap,
            });
        }
    }

    let type_artifact = materialize_type_artifact(prepared, &build_id, types)?;
    if let Some((artifact, mut files)) = type_artifact {
        manifest.types = Some(artifact);
        generated.append(&mut files);
    }

    manifest.validate().map_err(|error| {
        WakeError::new(
            "FED_MANIFEST_SCHEMA",
            format!("generated federation manifest is invalid: {error}"),
        )
    })?;
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| {
        WakeError::new(
            "WAKE_INTERNAL",
            format!("could not serialize federation manifest: {error}"),
        )
    })?;
    generated.push(GeneratedFile {
        path: MANIFEST_FILE.to_owned(),
        bytes: manifest_bytes,
        kind: OutputFileKind::FederationManifest,
    });

    if let Some(application) = application {
        let bootstrap = bootstrap_source(
            prepared,
            application.entry().file_name.as_str(),
            &build_id,
            &shared,
            shared_asset.as_ref(),
            lock.as_deref(),
        )?;
        generated.push(GeneratedFile {
            path: BOOTSTRAP_FILE.to_owned(),
            bytes: bootstrap.into_bytes(),
            kind: OutputFileKind::FederationBootstrap,
        });
    }

    let artifacts = FederationArtifacts {
        files: generated,
        hidden_source_maps,
        bootstrap_file: application.map(|_| BOOTSTRAP_FILE.to_owned()),
        diagnostics,
        module_count: federation_module_count,
        updated_module_count: federation_updated_module_count,
        cached_module_count: federation_cached_module_count,
    };
    Ok(artifacts)
}

fn validate_production_shared_policy(
    config: &wake_federation_contract::FederationConfig,
) -> Result<(), WakeError> {
    validate_configured_shared_owners(config)?;
    for (share_key, shared) in &config.shared {
        if shared.singleton && shared.owner.is_none() {
            return Err(WakeError::new(
                "FED_CONFIG_INVALID",
                format!(
                    "production singleton `{share_key}` requires an explicit owner to avoid navigation-order selection"
                ),
            ));
        }
    }
    Ok(())
}

fn validate_configured_shared_owners(
    config: &wake_federation_contract::FederationConfig,
) -> Result<(), WakeError> {
    for (share_key, shared) in &config.shared {
        if let Some(owner) = &shared.owner
            && owner != &config.name
            && !config.remotes.contains_key(owner)
        {
            return Err(WakeError::new(
                "FED_CONFIG_INVALID",
                format!(
                    "singleton owner `{owner}` for `{share_key}` is neither this host nor a configured remote"
                ),
            ));
        }
    }
    Ok(())
}

fn resolve_shared_descriptors(
    prepared: &PreparedBuild,
    development: bool,
    fs: Arc<dyn FileSystem>,
) -> Result<Vec<SharedDescriptor>, WakeError> {
    let config = &prepared.config.federation;
    if config.shared.is_empty() {
        return Ok(Vec::new());
    }
    let environment = ResolutionEnvironment::with_options(
        fs,
        wake_resolver::ResolveOptions {
            alias: prepared.aliases.clone(),
            conditions: shared_resolution_conditions(development),
            ..wake_resolver::ResolveOptions::default()
        },
    );
    let resolver = environment.resolver();
    let build_variant = shared_build_variant(prepared, development)?;
    let mut descriptors = Vec::with_capacity(config.shared.len());
    for (index, (share_key, shared)) in config.shared.iter().enumerate() {
        let resolved = resolver
            .resolve_module(share_key, &prepared.root)
            .map_err(|error| {
                WakeError::new(
                    "FED_SHARE_UNSATISFIABLE",
                    format!("cannot resolve shared dependency `{share_key}`: {error}"),
                )
                .at(&prepared.root)
            })?;
        let ModuleIdentity::Package { package, .. } = resolved.identity else {
            return Err(WakeError::new(
                "FED_CONFIG_INVALID",
                format!(
                    "shared dependency `{share_key}` must resolve to a package identity, not a project file"
                ),
            ));
        };
        descriptors.push(SharedDescriptor {
            share_key: share_key.clone(),
            export_name: format!("s{index}"),
            source: wake_common::fs::normalize(&resolved.path),
            package: PackageKey {
                name: package.name,
                version: package.version,
                package_context: package.context.unwrap_or_else(|| "default".to_owned()),
                build_variant: build_variant.clone(),
            },
            config: shared.clone(),
        });
    }
    Ok(descriptors)
}

fn shared_resolution_conditions(development: bool) -> Vec<String> {
    if development {
        ["browser", "development", "import", "module", "default"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    } else {
        wake_bundler::ResolveOptions::default().conditions
    }
}

fn shared_build_variant(prepared: &PreparedBuild, development: bool) -> Result<String, WakeError> {
    let mut transform_include = prepared.config.transforms.include.clone();
    let mut transform_exclude = prepared.config.transforms.exclude.clone();
    transform_include.sort();
    transform_include.dedup();
    transform_exclude.sort();
    transform_exclude.dedup();
    let identity = serde_json::json!({
        "runtimeAbi": wake_federation_contract::FEDERATION_RUNTIME_ABI,
        "browserTarget": browser_target(prepared)?,
        "resolutionConditions": shared_resolution_conditions(development),
        "defines": super::build_defines(&prepared.config, development),
        "typescript": {
            "scriptKey": prepared.config.typescript.script.cache_key(),
        },
        "jsx": {
            "enabled": prepared.config.aot_dom.enabled,
            "importSource": prepared.config.typescript.jsx_import_source,
            "developmentRuntime": development,
        },
        "transforms": {
            "autoImportStyle": prepared.config.transform.auto_import_style,
            "include": transform_include,
            "exclude": transform_exclude,
        },
        "emit": {
            "platform": "browser",
            "format": "wake-iife",
            "treeShaking": !development,
            "deadModuleElimination": !development,
            "minify": !development,
            "cssInJs": true,
        },
    });
    let bytes = serde_json::to_vec(&identity).expect("shared build variant serialization");
    Ok(format!("wake-browser-{}", &digest_bytes(&bytes).0[..24]))
}

#[derive(Clone)]
pub(super) struct SyntheticExposeEntry {
    pub(super) key: ExposeKey,
    pub(super) config: ExposeConfig,
    pub(super) chunk_name: String,
    pub(super) loader_export: String,
}

pub(super) struct SyntheticContainerEntry {
    pub(super) entry: PathBuf,
    pub(super) aliases: Vec<(String, PathBuf)>,
    pub(super) exposes: Vec<SyntheticExposeEntry>,
    pub(super) shared: Option<SyntheticSharedEntry>,
}

#[derive(Clone)]
pub(super) struct SyntheticSharedEntry {
    pub(super) chunk_name: String,
    pub(super) loader_export: String,
    pub(super) entry: PathBuf,
}

fn prepare_synthetic_container_entry_with_application(
    prepared: &PreparedBuild,
    application: Option<&Path>,
    shared: &[SharedDescriptor],
    generated_inputs: &mut OwnedFileTreeBuilder,
) -> Result<SyntheticContainerEntry, WakeError> {
    let generated_relative = PathBuf::from("federation/generated/container");

    let mut source = String::new();
    let mut aliases = Vec::new();
    let mut exposes = Vec::with_capacity(prepared.config.federation.exposes.len());
    if let Some(application) = application {
        aliases.push((DEV_STANDALONE_ALIAS.to_owned(), application.to_path_buf()));
        source.push_str("export const ");
        source.push_str(APPLICATION_LOADER_EXPORT);
        source.push_str("=()=>import(");
        source.push_str(
            &serde_json::to_string(DEV_STANDALONE_ALIAS)
                .expect("synthetic application serialization"),
        );
        source.push_str(");\n");
    }
    let shared_entry = if shared.is_empty() {
        None
    } else {
        let chunk_name = "shared-fallback".to_owned();
        let wrapper_file = format!("{chunk_name}.mjs");
        let wrapper_path = projected_federation_path(generated_relative.join(&wrapper_file))?;
        let mut wrapper = String::new();
        for (index, descriptor) in shared.iter().enumerate() {
            let alias = format!("@@@/__wake_federation_shared_{index:04}");
            wrapper.push_str("import * as ");
            wrapper.push_str(&descriptor.export_name);
            wrapper.push_str(" from ");
            wrapper.push_str(&serde_json::to_string(&alias).unwrap());
            wrapper.push_str(";\n");
            aliases.push((alias, descriptor.source.clone()));
        }
        wrapper.push_str("export {");
        for (index, descriptor) in shared.iter().enumerate() {
            if index != 0 {
                wrapper.push(',');
            }
            wrapper.push_str(&descriptor.export_name);
        }
        wrapper.push_str("};\n");
        insert_federation_input(generated_inputs, wrapper_path.clone(), wrapper.as_bytes())?;
        let loader_export = SHARED_LOADER_EXPORT.to_owned();
        source.push_str("export const __wakeShared=()=>import(");
        source.push_str(&serde_json::to_string(&format!("./{wrapper_file}")).unwrap());
        source.push_str(");\n");
        Some(SyntheticSharedEntry {
            chunk_name,
            loader_export,
            entry: logical_federation_path(prepared, &wrapper_path),
        })
    };
    for (index, (key, expose)) in prepared.config.federation.exposes.iter().enumerate() {
        let configured = absolute_from(&prepared.root, Path::new(&expose.entry));
        let entry = configured.canonicalize().map_err(|error| {
            WakeError::new(
                "WAKE_IO",
                format!("cannot resolve federation expose `{key}`: {error}"),
            )
            .at(&configured)
        })?;
        let entry = wake_common::fs::normalize(&entry);
        if !entry.starts_with(&prepared.root) {
            return Err(WakeError::new(
                "FED_CONFIG_INVALID",
                format!("federation expose `{key}` resolves outside the project root"),
            )
            .at(&entry));
        }

        let safe = safe_expose_name(key.as_str());
        let wrapper_stem = format!("expose-{index:04}-{safe}");
        let wrapper_file = format!("{wrapper_stem}.mjs");
        let alias = format!("@@@/__wake_federation_expose_{index:04}");
        let wrapper = format!(
            "import * as namespace from {};\nexport default namespace;\n",
            serde_json::to_string(&alias).expect("synthetic expose alias serialization")
        );
        let wrapper_path = projected_federation_path(generated_relative.join(&wrapper_file))?;
        insert_federation_input(generated_inputs, wrapper_path, wrapper.as_bytes())?;
        aliases.push((alias, entry));

        let loader_export = format!("e{index}");
        source.push_str("export const ");
        source.push_str(&loader_export);
        source.push_str("=()=>import(");
        source.push_str(
            &serde_json::to_string(&format!("./{wrapper_file}"))
                .expect("synthetic wrapper serialization"),
        );
        source.push_str(").then(module=>module.default);\n");
        exposes.push(SyntheticExposeEntry {
            key: key.clone(),
            config: expose.clone(),
            chunk_name: wrapper_stem,
            loader_export,
        });
    }

    let entry = projected_federation_path(
        generated_relative.join(format!("container-{}.mjs", short_hash(source.as_bytes()))),
    )?;
    insert_federation_input(generated_inputs, entry.clone(), source.as_bytes())?;
    Ok(SyntheticContainerEntry {
        entry: logical_federation_path(prepared, &entry),
        aliases,
        exposes,
        shared: shared_entry,
    })
}

fn render_production_container(
    prepared: &PreparedBuild,
    generated_inputs: &mut OwnedFileTreeBuilder,
) -> Result<UnboundContainerBuild, WakeError> {
    let generated_relative = PathBuf::from("federation/generated/container");
    let mut source = String::new();
    let mut exposes = Vec::with_capacity(prepared.config.federation.exposes.len());
    for (index, (key, expose)) in prepared.config.federation.exposes.iter().enumerate() {
        let safe = safe_expose_name(key.as_str());
        let wrapper_stem = format!("expose-{index:04}-{safe}");
        let wrapper_file = format!("{wrapper_stem}.mjs");
        let alias = format!("@@@/__wake_federation_expose_{index:04}");
        let wrapper = format!(
            "import * as namespace from {};\nexport default namespace;\n",
            serde_json::to_string(&alias).expect("synthetic expose alias serialization")
        );
        let wrapper_path = projected_federation_path(generated_relative.join(&wrapper_file))?;
        insert_federation_input(generated_inputs, wrapper_path, wrapper.as_bytes())?;

        let loader_export = format!("e{index}");
        source.push_str("export const ");
        source.push_str(&loader_export);
        source.push_str("=()=>import(");
        source.push_str(
            &serde_json::to_string(&format!("./{wrapper_file}"))
                .expect("synthetic wrapper serialization"),
        );
        source.push_str(").then(module=>module.default);\n");
        exposes.push(UnboundExposeRoot {
            key: key.clone(),
            config: expose.clone(),
            configured_entry: absolute_from(&prepared.root, Path::new(&expose.entry)),
            alias,
            chunk_name: wrapper_stem,
            loader_export,
        });
    }
    let entry = projected_federation_path(
        generated_relative.join(format!("container-{}.mjs", short_hash(source.as_bytes()))),
    )?;
    insert_federation_input(generated_inputs, entry.clone(), source.as_bytes())?;
    Ok(UnboundContainerBuild { entry, exposes })
}

fn bind_container_build(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    unbound: &UnboundContainerBuild,
) -> Result<PreparedContainerBuild, WakeError> {
    let mut aliases = prepared.aliases.clone();
    let mut exposes = BTreeMap::new();
    for expose in &unbound.exposes {
        let entry = expose.configured_entry.canonicalize().map_err(|error| {
            WakeError::new(
                "WAKE_IO",
                format!("cannot resolve federation expose `{}`: {error}", expose.key),
            )
            .at(&expose.configured_entry)
        })?;
        let entry = wake_common::fs::normalize(&entry);
        if !entry.starts_with(&prepared.root) {
            return Err(WakeError::new(
                "FED_CONFIG_INVALID",
                format!(
                    "federation expose `{}` resolves outside the project root",
                    expose.key
                ),
            )
            .at(&entry));
        }
        aliases.push((expose.alias.clone(), entry));
        exposes.insert(
            expose.key.clone(),
            BuiltExposeRoot {
                config: expose.config.clone(),
                chunk_name: expose.chunk_name.clone(),
                loader_export: expose.loader_export.clone(),
            },
        );
    }
    let expose_roots = unbound
        .exposes
        .iter()
        .map(|expose| (expose.chunk_name.clone(), expose.key.as_str().to_owned()))
        .collect();
    let mut bundler_options = create_bundler_options(prepared, options, true)?;
    bundler_options.resolve.alias = aliases;
    bundler_options.federation.entry_export = Some(FederationEntryExport::build_scoped(
        prepared.config.federation.name.as_str(),
        CONTAINER_EXPOSE,
    ));
    bundler_options.federation.expose_roots = expose_roots;
    bundler_options.federation.shared = shared_mappings(prepared);
    bundler_options.entry_chunk_name = Some("container".to_owned());
    bundler_options.source_map = true;
    Ok(PreparedContainerBuild {
        directory: format!("federation/{}/container", prepared.config.federation.name),
        entry: logical_federation_path(prepared, &unbound.entry),
        options: bundler_options,
        exposes,
    })
}

fn build_container(
    prepared: &PreparedBuild,
    build: PreparedContainerBuild,
    generation: &mut BuildGeneration,
) -> Result<BuiltContainer, WakeError> {
    let PreparedContainerBuild {
        directory,
        entry,
        options,
        exposes,
    } = build;
    let output = generation.build_once(options, BuildRequest::new(entry));
    ensure_output(
        prepared,
        &output,
        "federation container",
        generation.file_system_view().as_ref(),
    )?;
    Ok(BuiltContainer {
        directory,
        output,
        exposes,
    })
}

fn render_production_shared_provider(
    shared: &[UnboundSharedSlot],
    generated_inputs: &mut OwnedFileTreeBuilder,
) -> Result<UnboundSharedBuild, WakeError> {
    let mut source = String::new();
    for descriptor in shared {
        source.push_str("import * as ");
        source.push_str(&descriptor.export_name);
        source.push_str(" from ");
        source.push_str(
            &serde_json::to_string(&descriptor.share_key).expect("share key serialization"),
        );
        source.push_str(";\n");
    }
    source.push_str("export {");
    for (index, descriptor) in shared.iter().enumerate() {
        if index != 0 {
            source.push(',');
        }
        source.push_str(&descriptor.export_name);
    }
    source.push_str("};\n");

    let entry = projected_federation_path(
        PathBuf::from("federation/generated")
            .join(format!("shared-{}.mjs", short_hash(source.as_bytes()))),
    )?;
    insert_federation_input(generated_inputs, entry.clone(), source.as_bytes())?;
    Ok(UnboundSharedBuild { entry })
}

fn bind_shared_provider_build(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    unbound: &UnboundSharedBuild,
    shared: &[SharedDescriptor],
    build_scoped: bool,
) -> Result<PreparedSharedBuild, WakeError> {
    let mut bundler_options = create_bundler_options(prepared, options, false)?;
    bundler_options.resolve.alias.extend(
        shared
            .iter()
            .map(|descriptor| (descriptor.share_key.clone(), descriptor.source.clone())),
    );
    // `project_defaults=false` selects the self-contained provider emission shape; it must not
    // accidentally select development defines. Production container, application and shared
    // provider identities all use the same production replacement set hashed below.
    bundler_options.define = super::build_defines(&prepared.config, false);
    bundler_options.federation.remotes.clear();
    bundler_options.federation.shared.clear();
    bundler_options.entry_chunk_name = Some("shared".to_owned());
    bundler_options.asset_inline_limit = usize::MAX;
    bundler_options.tree_shaking = true;
    bundler_options.dead_module_elimination = true;
    bundler_options.minify = true;
    bundler_options.source_map = true;
    bundler_options.federation.entry_export = Some(if build_scoped {
        FederationEntryExport::build_scoped(prepared.config.federation.name.as_str(), SHARED_EXPOSE)
    } else {
        FederationEntryExport::page_scoped(prepared.config.federation.name.as_str(), SHARED_EXPOSE)
    });
    Ok(PreparedSharedBuild {
        directory: format!("federation/{}/shared", prepared.config.federation.name),
        entry: logical_federation_path(prepared, &unbound.entry),
        options: bundler_options,
    })
}

fn build_shared_provider(
    prepared: &PreparedBuild,
    build: PreparedSharedBuild,
    generation: &mut BuildGeneration,
) -> Result<BuiltShared, WakeError> {
    let PreparedSharedBuild {
        directory,
        entry,
        options,
    } = build;
    let output = generation.build_once(options, BuildRequest::new(entry));
    ensure_output(
        prepared,
        &output,
        "federation shared provider",
        generation.file_system_view().as_ref(),
    )?;
    Ok(BuiltShared { directory, output })
}

fn ensure_output(
    prepared: &PreparedBuild,
    output: &BuildOutput,
    label: &str,
    diagnostic_file_system: &dyn FileSystem,
) -> Result<(), WakeError> {
    if output.has_errors() {
        return Err(
            WakeError::new("WAKE_BUILD", format!("failed to build {label}")).with_diagnostic_infos(
                diagnostic_infos(&output.diagnostics, &prepared.root, diagnostic_file_system),
            ),
        );
    }
    Ok(())
}

fn shared_mappings(prepared: &PreparedBuild) -> Vec<(String, String, String)> {
    prepared
        .config
        .federation
        .shared
        .iter()
        .map(|(share_key, config)| (share_key.clone(), share_key.clone(), config.scope.clone()))
        .collect()
}

fn remote_singleton_owners(
    federation: &wake_federation_contract::FederationConfig,
    shared: &[SharedDescriptor],
) -> Vec<String> {
    shared
        .iter()
        .filter(|descriptor| descriptor.config.singleton)
        .filter_map(|descriptor| descriptor.config.owner.as_ref())
        .filter(|owner| *owner != &federation.name)
        .map(|owner| owner.as_str().to_owned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn collect_output_identity(
    directory: &str,
    output: &BuildOutput,
    destination: &mut Vec<(String, Vec<u8>)>,
) {
    for chunk in &output.chunks {
        destination.push((
            format!("{directory}/{}", chunk.file_name),
            chunk.code.as_bytes().to_vec(),
        ));
    }
    for asset in &output.assets {
        destination.push((
            format!("{directory}/{}", asset.file_name),
            asset.bytes.clone(),
        ));
        let owner_chunks = output
            .chunks
            .iter()
            .filter(|chunk| {
                chunk
                    .module_ids
                    .iter()
                    .any(|module_id| asset.owner_module_ids.contains(module_id))
            })
            .map(|chunk| chunk.file_name.as_str())
            .collect::<BTreeSet<_>>();
        destination.push((
            format!("{directory}/{}.owners", asset.file_name),
            serde_json::to_vec(&owner_chunks).expect("asset owner chunk serialization"),
        ));
        let unscoped_owner_chunks = output
            .chunks
            .iter()
            .filter(|chunk| {
                chunk
                    .module_ids
                    .iter()
                    .any(|module_id| asset.unscoped_css_owner_module_ids.contains(module_id))
            })
            .map(|chunk| chunk.file_name.as_str())
            .collect::<BTreeSet<_>>();
        destination.push((
            format!("{directory}/{}.unscoped-css-owners", asset.file_name),
            serde_json::to_vec(&unscoped_owner_chunks)
                .expect("unscoped CSS owner chunk serialization"),
        ));
    }
}

fn canonical_federation_identity_bytes(
    config: &wake_federation_contract::FederationConfig,
    shared: &[SharedDescriptor],
    browser_target: &str,
) -> Vec<u8> {
    let exposes = config
        .exposes
        .iter()
        .map(|(key, expose)| {
            (
                key.as_str().to_owned(),
                serde_json::json!({
                    "mode": expose.mode,
                    "scope": expose.scope,
                    "shadow": expose.shadow,
                }),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let identity = serde_json::json!({
        "schemaVersion": wake_federation_contract::FEDERATION_SCHEMA_VERSION,
        "runtimeAbi": wake_federation_contract::FEDERATION_RUNTIME_ABI,
        "container": config.name,
        "browserTarget": browser_target,
        "exposes": exposes,
        "shared": shared_manifest(config, shared, None),
    });

    // Remote URLs, origin allowlists, and dev-follow policy belong to deployment/bootstrap state,
    // not to this producer's immutable container. Expose entry paths are represented by emitted
    // bytes, while allowGlobalCss is a producer validation gate and has no Manifest wire field.
    serde_json::to_vec(&identity).expect("federation identity serialization")
}

fn build_id_from_identity_inputs(inputs: &[(String, Vec<u8>)]) -> BuildId {
    BuildId::new(format!("sha384-{}", &stable_digest(inputs).0[..32]))
}

fn stable_digest(inputs: &[(String, Vec<u8>)]) -> (String, String) {
    let mut ordered = inputs.to_vec();
    ordered.sort_by(|left, right| left.0.cmp(&right.0));
    let mut framed = Vec::new();
    for (path, bytes) in ordered {
        framed.extend_from_slice(&(path.len() as u64).to_be_bytes());
        framed.extend_from_slice(path.as_bytes());
        framed.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        framed.extend_from_slice(&bytes);
    }
    digest_bytes(&framed)
}

fn materialize_container(
    container_name: &str,
    build_id: &BuildId,
    container: &BuiltContainer,
    source_map_mode: ProductionSourceMapMode,
) -> Result<MaterializedContainer, WakeError> {
    let mode = if source_map_mode.is_public() {
        wake_federation_build::ProductionSourceMapMode::Public
    } else {
        wake_federation_build::ProductionSourceMapMode::Hidden
    };
    let result =
        wake_federation_build::materialize_container(container_name, build_id, container, mode)
            .map_err(|error| WakeError::new(error.code, error.message))?;
    fn project(file: wake_federation_build::GeneratedFile) -> GeneratedFile {
        use wake_federation_build::ArtifactKind;
        GeneratedFile {
            path: file.path,
            bytes: file.bytes,
            kind: match file.kind {
                ArtifactKind::Css => OutputFileKind::Css,
                ArtifactKind::Asset => OutputFileKind::Asset,
                ArtifactKind::SourceMap => OutputFileKind::SourceMap,
                ArtifactKind::FederationChunk => OutputFileKind::FederationChunk,
            },
        }
    }
    Ok(MaterializedContainer {
        exposes: result.exposes,
        files: result.files.into_iter().map(project).collect(),
        hidden_source_maps: result.hidden_source_maps.into_iter().map(project).collect(),
    })
}

fn materialize_shared(
    container: &str,
    build_id: &BuildId,
    shared: BuiltShared,
    source_map_mode: ProductionSourceMapMode,
) -> Result<(AssetBytes, Vec<GeneratedFile>, Vec<GeneratedFile>), WakeError> {
    if shared.output.chunks.len() != 1 || !shared.output.assets.is_empty() {
        return Err(WakeError::new(
            "FED_CONFIG_INVALID",
            "shared fallback must compile to one self-contained JavaScript asset",
        ));
    }
    let chunk = shared.output.entry();
    let path = format!(
        "federation/{container}/{build_id}/shared/{}",
        chunk.file_name
    );
    let bytes = chunk.code.as_bytes().to_vec();
    let asset = asset_for(
        AssetKind::JavaScript,
        format!("./{path}"),
        &bytes,
        "text/javascript",
    );
    let mut files = vec![GeneratedFile {
        path: path.clone(),
        bytes: bytes.clone(),
        kind: OutputFileKind::FederationShared,
    }];
    let mut hidden_source_maps = Vec::new();
    if let Some(map) = &chunk.source_map {
        let rewritten =
            rewrite_remote_source_map(map, container, build_id.as_str(), &chunk.file_name)?;
        let bytes = rewritten.into_bytes();
        if source_map_mode.is_public() {
            files.push(GeneratedFile {
                path: format!("{path}.map"),
                bytes,
                kind: OutputFileKind::SourceMap,
            });
        } else {
            hidden_source_maps.push(GeneratedFile {
                path: hidden_source_map_path(
                    container,
                    build_id,
                    &format!("shared/{}.map", chunk.file_name),
                ),
                bytes,
                kind: OutputFileKind::SourceMap,
            });
        }
    }
    Ok((AssetBytes { asset, path }, files, hidden_source_maps))
}

fn shared_manifest(
    federation: &wake_federation_contract::FederationConfig,
    shared: &[SharedDescriptor],
    fallback: Option<&Asset>,
) -> SharedManifest {
    let mut manifest = SharedManifest::default();
    for descriptor in shared {
        let policy = SharedPolicy {
            scope: descriptor.config.scope.clone(),
            singleton: descriptor.config.singleton,
            strict: descriptor.config.strict,
            fallback: descriptor.config.fallback,
            coherence_group: descriptor.config.coherence_group.clone(),
            owner: descriptor.config.owner.clone(),
        };
        manifest.requirements.push(SharedRequirement {
            share_key: descriptor.share_key.clone(),
            required_version: descriptor
                .config
                .required_version
                .clone()
                .unwrap_or_else(|| descriptor.package.version.clone()),
            package_context: descriptor.package.package_context.clone(),
            build_variant: descriptor.package.build_variant.clone(),
            policy: policy.clone(),
            fallback: descriptor
                .config
                .fallback
                .then(|| fallback.cloned())
                .flatten(),
        });
        if descriptor.config.fallback {
            manifest.offers.push(SharedOffer {
                share_key: descriptor.share_key.clone(),
                package: descriptor.package.clone(),
                provider: federation.name.clone(),
                policy,
                asset: fallback.cloned(),
            });
        }
    }
    manifest
}

fn rewrite_remote_source_map(
    map: &str,
    container: &str,
    build_id: &str,
    file_name: &str,
) -> Result<String, WakeError> {
    wake_federation_build::rewrite_remote_source_map(map, container, build_id, file_name)
        .map_err(|error| WakeError::new(error.code, error.message))
}

fn browser_target(prepared: &PreparedBuild) -> Result<String, WakeError> {
    let targets = prepared
        .config
        .resolve_browser_targets(&prepared.root)
        .map_err(|error| WakeError::new("WAKE_CONFIG", error.to_string()).at(&prepared.root))?;
    Ok(targets
        .into_iter()
        .map(|target| format!("{}>={}", target.name, target.version))
        .collect::<Vec<_>>()
        .join(","))
}

fn type_entries(prepared: &PreparedBuild) -> Vec<(ExposeKey, PathBuf)> {
    prepared
        .config
        .federation
        .exposes
        .iter()
        .map(|(key, expose)| {
            (
                key.clone(),
                absolute_from(&prepared.root, Path::new(&expose.entry)),
            )
        })
        .collect()
}

fn prepare_federation_types(
    prepared: &PreparedBuild,
    generation_fs: Arc<dyn FileSystem>,
) -> Result<Option<super::federation_types::FrozenFederationTypes>, WakeError> {
    let entries = type_entries(prepared);
    if entries.is_empty() {
        return Ok(None);
    }
    let file_system = super::federation_types::GenerationDeclarationFileSystem::new(generation_fs);
    let types = super::federation_types::prepare_federation_types_with_file_system(
        &prepared.root,
        &prepared.config.federation.name,
        &entries,
        &file_system,
    )
    .map_err(|error| WakeError::new("FED_TYPES_INVALID", error.to_string()))?;
    Ok(Some(types))
}

fn materialize_type_artifact(
    prepared: &PreparedBuild,
    build_id: &BuildId,
    prepared_types: Option<super::federation_types::FrozenFederationTypes>,
) -> Result<Option<(TypeArtifact, Vec<GeneratedFile>)>, WakeError> {
    let Some(prepared_types) = prepared_types else {
        return Ok(None);
    };
    let output = prepared_types
        .bind(build_id)
        .map_err(|error| WakeError::new("FED_TYPES_INVALID", error.to_string()))?;
    let file_name = format!(
        "federation/{}/{}/types/types.{}.json",
        prepared.config.federation.name,
        build_id,
        short_hash(&output.bundle_json)
    );
    let (content_hash, integrity) = digest_bytes(&output.bundle_json);
    let artifact = TypeArtifact {
        build_id: build_id.clone(),
        url: format!("./{file_name}"),
        content_hash,
        integrity,
        size: output.bundle_json.len() as u64,
        format: wake_federation_contract::TypeArtifactFormat::DeclarationBundle,
    };
    let ambient_file = format!(
        "federation/{}/{}/types/index.d.ts",
        prepared.config.federation.name, build_id
    );
    Ok(Some((
        artifact,
        vec![
            GeneratedFile {
                path: file_name,
                bytes: output.bundle_json,
                kind: OutputFileKind::FederationTypes,
            },
            GeneratedFile {
                path: ambient_file,
                bytes: output.ambient_declaration.into_bytes(),
                kind: OutputFileKind::FederationTypes,
            },
        ],
    )))
}

fn remote_entry_source(
    container: &str,
    build_id: &str,
    container_entry: &str,
    exposes: &BTreeMap<ExposeKey, BuiltExposeRoot>,
    shared: &[SharedDescriptor],
) -> String {
    let expose_loaders = exposes
        .iter()
        .map(|(key, expose)| (key.clone(), expose.loader_export.clone()))
        .collect::<BTreeMap<_, _>>();
    let protocol = remote_entry_protocol_source(container, build_id, &expose_loaders, shared, None);
    format!("{container_entry}\n{protocol}")
}

fn remote_entry_protocol_source(
    container: &str,
    build_id: &str,
    expose_loaders: &BTreeMap<ExposeKey, String>,
    shared: &[SharedDescriptor],
    shared_loader_export: Option<&str>,
) -> String {
    let shared_exports = shared
        .iter()
        .filter(|descriptor| descriptor.config.fallback)
        .map(|descriptor| (descriptor.share_key.clone(), descriptor.export_name.clone()))
        .collect();
    wake_federation_build::remote_entry_protocol_source(
        container,
        build_id,
        expose_loaders,
        &shared_exports,
        shared_loader_export,
    )
}

pub(super) fn load_production_lock(
    prepared: &PreparedBuild,
) -> Result<Option<FederationLock>, WakeError> {
    load_production_lock_from_fs(prepared, Arc::new(OsFileSystem))
        .map(|lock| lock.map(|lock| (*lock).clone()))
}

pub(super) fn load_production_lock_from_fs(
    prepared: &PreparedBuild,
    fs: Arc<dyn FileSystem>,
) -> Result<Option<Arc<FederationLock>>, WakeError> {
    let remotes = &prepared.config.federation.remotes;
    if remotes.is_empty() {
        return Ok(None);
    }
    let path = prepared.root.join(LOCK_FILE);
    let bytes = fs.read(&path).map_err(|error| {
        WakeError::new(
            "FED_LOCK_REQUIRED",
            format!(
                "production federation build requires `{LOCK_FILE}`: {error}; generate and review the remote lock before building"
            ),
        )
        .at(&path)
    })?;
    let lock = serde_json::from_slice::<FederationLock>(&bytes).map_err(|error| {
        WakeError::new(
            "FED_LOCK_INVALID",
            format!("invalid federation lock: {error}"),
        )
        .at(&path)
    })?;
    lock.validate().map_err(|error| {
        let code = if error
            .violations
            .iter()
            .any(|violation| violation.code == FederationErrorCode::TypeBuildMismatch)
        {
            FederationErrorCode::TypeBuildMismatch.as_str()
        } else {
            "FED_LOCK_INVALID"
        };
        WakeError::new(code, format!("invalid federation lock: {error}")).at(&path)
    })?;
    for (name, remote) in remotes {
        let locked = lock.remotes.get(name).ok_or_else(|| {
            WakeError::new(
                "FED_LOCK_MISMATCH",
                format!("federation lock is missing configured remote `{name}`"),
            )
            .at(&path)
        })?;
        if locked.manifest_url != remote.manifest_url {
            return Err(WakeError::new(
                "FED_LOCK_MISMATCH",
                format!(
                    "locked manifest URL for `{name}` does not match configuration: `{}` != `{}`",
                    locked.manifest_url, remote.manifest_url
                ),
            )
            .at(&path));
        }
        if locked.allowed_assets.is_empty() {
            return Err(WakeError::new(
                "FED_LOCK_INVALID",
                format!("production remote `{name}` has an empty asset closure"),
            )
            .at(&path));
        }
        if locked.has_exposes && locked.types_integrity.is_none() {
            return Err(WakeError::new(
                "FED_TYPE_BUILD_MISMATCH",
                format!("production remote `{name}` has no locked declaration artifact"),
            )
            .at(&path));
        }
    }
    Ok(Some(Arc::new(lock)))
}

fn bootstrap_source(
    prepared: &PreparedBuild,
    application_entry: &str,
    build_id: &BuildId,
    shared: &[SharedDescriptor],
    shared_asset: Option<&AssetBytes>,
    lock: Option<&FederationLock>,
) -> Result<String, WakeError> {
    let federation = &prepared.config.federation;
    let mut source = String::with_capacity(RUNTIME_SOURCE.len() + 4096);
    source.push_str(RUNTIME_SOURCE);
    source.push_str(RUNTIME_BOOTSTRAP_SOURCE);

    for (name, remote) in &federation.remotes {
        let locked = lock
            .and_then(|lock| lock.remotes.get(name))
            .ok_or_else(|| {
                WakeError::new(
                    "FED_LOCK_MISMATCH",
                    format!("production lock is missing remote `{name}`"),
                )
            })?;
        let mut registration = serde_json::Map::new();
        registration.insert("name".to_owned(), serde_json::json!(name.as_str()));
        registration.insert(
            "manifestUrl".to_owned(),
            serde_json::json!(remote.manifest_url),
        );
        registration.insert("mode".to_owned(), serde_json::json!("production"));
        if !remote.allowed_origins.is_empty() {
            registration.insert(
                "allowedOrigins".to_owned(),
                serde_json::json!(remote.allowed_origins),
            );
        }
        registration.insert(
            "lock".to_owned(),
            serde_json::to_value(locked).expect("remote lock serialization"),
        );
        source.push_str("__wake_federation_broker__.registerRemote(");
        source.push_str(
            &serde_json::to_string(&registration).expect("remote registration serialization"),
        );
        source.push_str(");\n");
    }

    if let Some(asset) = shared_asset {
        source.push_str("const __wake_shared_url__=new URL(");
        source.push_str(&serde_json::to_string(&format!("./{}", asset.path)).unwrap());
        source.push_str(",import.meta.url).href;\nlet __wake_asset_contexts__=globalThis[Symbol.for('wake.federation.asset-contexts.v1')];\nif(__wake_asset_contexts__===undefined){__wake_asset_contexts__=new Map();Object.defineProperty(globalThis,Symbol.for('wake.federation.asset-contexts.v1'),{value:__wake_asset_contexts__,configurable:false})}\nif(!(__wake_asset_contexts__ instanceof Map))throw Object.assign(new Error('Wake federation asset context registry is incompatible'),{code:'FED_RUNTIME_ABI'});\n__wake_asset_contexts__.set(__wake_shared_url__,Object.freeze({name:");
        source.push_str(&serde_json::to_string(federation.name.as_str()).unwrap());
        source.push_str(",buildId:");
        source.push_str(&serde_json::to_string(build_id.as_str()).unwrap());
        source.push_str(",generation:0}));\nawait import(__wake_shared_url__);\n");
        source.push_str(
            "const __wake_local_shared__=globalThis[Symbol.for('wake.federation.exposes.v1')]?.[",
        );
        source.push_str(&serde_json::to_string(federation.name.as_str()).unwrap());
        source.push_str("]?.[");
        source.push_str(&serde_json::to_string(build_id.as_str()).unwrap());
        source.push_str("]?.['./__wake_shared__'];\nif(!__wake_local_shared__)throw Object.assign(new Error('Wake host shared provider did not register'),{code:'FED_SHARE_UNSATISFIABLE'});\n");
        for descriptor in shared {
            let provider = serde_json::json!({
                "shareKey": descriptor.share_key,
                "version": descriptor.package.version,
                "scope": descriptor.config.scope,
                "singleton": descriptor.config.singleton,
                "strict": descriptor.config.strict,
                "packageContext": descriptor.package.package_context,
                "buildVariant": descriptor.package.build_variant,
                "coherenceGroup": descriptor.config.coherence_group,
                "fallback": descriptor.config.fallback,
                "owner": federation.name.as_str(),
            });
            source.push_str("__wake_federation_broker__.registerHostShared(Object.assign(");
            source.push_str(&provider.to_string());
            source.push_str(",{module:__wake_local_shared__[");
            source.push_str(&serde_json::to_string(&descriptor.export_name).unwrap());
            source.push_str("]}));\n");
        }

        for owner in remote_singleton_owners(federation, shared) {
            source.push_str("await __wake_federation_broker__.prepareRemote(");
            source.push_str(&serde_json::to_string(&owner).unwrap());
            source.push_str(");\n");
        }

        source.push_str("const __wake_resolved_shared__=Object.create(null);\n");
        for descriptor in shared {
            let requirement = serde_json::json!({
                "shareKey": descriptor.share_key,
                "requiredVersion": descriptor.config.required_version.as_deref().unwrap_or(&descriptor.package.version),
                "packageContext": descriptor.package.package_context,
                "buildVariant": descriptor.package.build_variant,
                "scope": descriptor.config.scope,
                "singleton": descriptor.config.singleton,
                "strict": descriptor.config.strict,
                "coherenceGroup": descriptor.config.coherence_group,
                "fallback": descriptor.config.fallback,
                "owner": descriptor.config.owner.as_ref().map(wake_federation_contract::ContainerName::as_str),
            });
            let resolved_key = format!("{}:{}", descriptor.config.scope, descriptor.share_key);
            source.push_str("__wake_resolved_shared__[");
            source.push_str(&serde_json::to_string(&resolved_key).unwrap());
            source.push_str("]=await __wake_federation_broker__.resolveShared(");
            source.push_str(&requirement.to_string());
            source.push_str(",{requester:");
            source
                .push_str(&serde_json::to_string(&format!("{}\0$host", federation.name)).unwrap());
            source.push_str("});\n");
        }
        let name = serde_json::to_string(federation.name.as_str()).unwrap();
        let id = serde_json::to_string(build_id.as_str()).unwrap();
        source.push_str(&format!(
            "const __wake_host_context__=Object.freeze({{runtimeAbi:'wake.federation.v1',container:Object.freeze({{name:{name},buildId:{id}}}),resolved:Object.freeze(__wake_resolved_shared__),resolve:(request)=>__wake_federation_broker__.resolveShared(request,{{requester:{name}+'\\0$host'}}),getSync:(shareKey,scope='default')=>{{const key=scope+':'+shareKey;if(!Object.prototype.hasOwnProperty.call(__wake_resolved_shared__,key))throw Object.assign(new Error('Wake host shared dependency was not initialized'),{{code:'FED_SHARE_UNSATISFIABLE',details:{{shareKey,scope}}}});return __wake_resolved_shared__[key]}}}});\nlet __wake_contexts__=globalThis[Symbol.for('wake.federation.share-contexts.v1')];if(!__wake_contexts__){{__wake_contexts__=Object.create(null);Object.defineProperty(globalThis,Symbol.for('wake.federation.share-contexts.v1'),{{value:__wake_contexts__,configurable:false}})}}__wake_contexts__[{name}]=__wake_host_context__;\n"
        ));
    }

    source.push_str("await import(new URL(");
    source.push_str(&serde_json::to_string(&format!("./{application_entry}")).unwrap());
    source.push_str(",import.meta.url));\n");
    Ok(source)
}

#[cfg(test)]
mod tests;
