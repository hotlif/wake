//! Fail-closed host synchronization for build-bound Federation declarations.
//!
//! This module only performs explicit control-plane I/O. Callers decide when a remote
//! fetch is appropriate (development performs a startup sync and manifest-gated refreshes), and
//! an error never silently selects an older declaration package.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::digest::{SHA384, digest};
use wake_federation_contract::{
    BuildId, ContainerName, ErrorCode, FederationConfig, FederationLock, Manifest, RemoteConfig,
    RemoteRef,
};

use super::federation_types::{
    DeclarationBundle, FEDERATION_TYPE_BUNDLE_SCHEMA_VERSION, render_ambient_declaration,
    source_module_namespace,
};
use super::{WakeError, atomic_write};

const TYPES_ROOT: &str = ".wake/federation/types";
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_TYPE_BUNDLE_BYTES: usize = 16 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// One exact remote declaration build published by a synchronization pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedFederationTypes {
    pub remote: ContainerName,
    pub build_id: BuildId,
    /// SHA-384 content hash advertised by the exact build-bound type artifact.
    pub types_hash: String,
    pub declaration_file: PathBuf,
}

/// Deterministic output paths from one successful all-remotes synchronization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederationTypeSyncResult {
    pub remotes: Vec<SyncedFederationTypes>,
    pub index_file: PathBuf,
}

/// Minimal manifest identity used by the development control-plane monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FederationTypeRevision {
    pub build_id: BuildId,
    pub types_hash: String,
}

pub(crate) type FederationTypeRevisions = BTreeMap<ContainerName, FederationTypeRevision>;

/// Fetch and publish declarations for every configured remote that has public exposes.
///
/// All manifests and declaration bundles are fetched and validated before the
/// stable `index.d.ts` is replaced. Existing build-scoped files are immutable:
/// the same `(remote, buildId)` may only resolve to byte-identical declarations. Shared-only
/// remotes are validated but contribute no declaration entry.
pub fn sync_federation_types(
    project_root: &Path,
    config: &FederationConfig,
) -> Result<FederationTypeSyncResult, WakeError> {
    sync_federation_types_with(project_root, config, &UreqResourceFetcher)
}

/// Synchronize editor declarations while enforcing production locks for development-pinned
/// remotes. Followed remotes intentionally remain independent of the lock and can advance.
pub(crate) fn sync_federation_types_for_development(
    project_root: &Path,
    config: &FederationConfig,
    lock: Option<&FederationLock>,
) -> Result<FederationTypeSyncResult, WakeError> {
    sync_federation_types_with_constraints(project_root, config, lock, &UreqResourceFetcher)
}

/// Fetch only followed manifests and return their build/type identities.
///
/// This is deliberately separate from [`sync_federation_types`]: an unchanged development
/// remote costs one small control-plane response and never downloads its declaration bundle.
pub(crate) fn probe_followed_federation_type_revisions(
    config: &FederationConfig,
) -> Result<FederationTypeRevisions, WakeError> {
    probe_followed_federation_type_revisions_with(config, &UreqResourceFetcher)
}

pub(crate) fn followed_type_revisions(
    config: &FederationConfig,
    result: &FederationTypeSyncResult,
) -> FederationTypeRevisions {
    result
        .remotes
        .iter()
        .filter(|output| {
            config
                .remotes
                .get(&output.remote)
                .is_some_and(|remote| remote.dev_follow)
        })
        .map(|output| {
            (
                output.remote.clone(),
                FederationTypeRevision {
                    build_id: output.build_id.clone(),
                    types_hash: output.types_hash.clone(),
                },
            )
        })
        .collect()
}

#[derive(Debug, Clone)]
struct ResourceResponse {
    status: u16,
    content_type: Option<String>,
    content_length: Option<u64>,
    body: Vec<u8>,
}

trait ResourceFetcher {
    fn fetch(&self, url: String, maximum_bytes: usize) -> Result<ResourceResponse, WakeError>;
}

struct UreqResourceFetcher;

impl ResourceFetcher for UreqResourceFetcher {
    fn fetch(&self, url: String, maximum_bytes: usize) -> Result<ResourceResponse, WakeError> {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(FETCH_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .new_agent();
        let mut response = agent.get(&url).call().map_err(|error| {
            federation_error(
                ErrorCode::Network,
                format!("could not fetch federation resource `{url}`: {error}"),
            )
        })?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .map(|value| {
                value.to_str().map(str::to_owned).map_err(|error| {
                    federation_error(
                        ErrorCode::AssetMime,
                        format!("federation resource `{url}` has an invalid Content-Type: {error}"),
                    )
                })
            })
            .transpose()?;
        let content_length = response
            .headers()
            .get("content-length")
            .map(|value| {
                value
                    .to_str()
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or_else(|| {
                        federation_error(
                            ErrorCode::AssetSize,
                            format!("federation resource `{url}` has an invalid Content-Length"),
                        )
                    })
            })
            .transpose()?;
        if content_length.is_some_and(|size| size > maximum_bytes as u64) {
            return Err(resource_size_error(&url, maximum_bytes));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(maximum_bytes.saturating_add(1) as u64)
            .read_to_vec()
            .map_err(|error| {
                federation_error(
                    ErrorCode::Network,
                    format!("could not read federation resource `{url}`: {error}"),
                )
            })?;
        Ok(ResourceResponse {
            status,
            content_type,
            content_length,
            body,
        })
    }
}

#[derive(Debug)]
struct PreparedTypes {
    remote: ContainerName,
    build_id: BuildId,
    types_hash: String,
    declaration_file: PathBuf,
    declaration_bytes: Vec<u8>,
}

fn sync_federation_types_with(
    project_root: &Path,
    config: &FederationConfig,
    fetcher: &impl ResourceFetcher,
) -> Result<FederationTypeSyncResult, WakeError> {
    sync_federation_types_with_constraints(project_root, config, None, fetcher)
}

fn sync_federation_types_with_constraints(
    project_root: &Path,
    config: &FederationConfig,
    lock: Option<&FederationLock>,
    fetcher: &impl ResourceFetcher,
) -> Result<FederationTypeSyncResult, WakeError> {
    config.validate().map_err(|error| {
        federation_error(
            ErrorCode::ConfigInvalid,
            format!("invalid federation configuration: {error}"),
        )
    })?;

    let mut prepared = Vec::with_capacity(config.remotes.len());
    for (expected_name, remote) in &config.remotes {
        let locked = locked_development_remote(expected_name, remote, lock)?;
        let Some(mut output) = fetch_remote_types(expected_name, remote, locked, fetcher)? else {
            continue;
        };
        output.declaration_file = project_root.join(&output.declaration_file);
        prepared.push(output);
    }

    // Detect immutable-path collisions for every remote before writing any file.
    for output in &prepared {
        validate_existing_declaration(output)?;
    }
    for output in &prepared {
        write_declaration_if_missing(output)?;
    }

    let index_file = project_root.join(TYPES_ROOT).join("index.d.ts");
    let index_bytes = render_type_index(&prepared).into_bytes();
    write_if_changed(&index_file, &index_bytes)?;

    Ok(FederationTypeSyncResult {
        remotes: prepared
            .into_iter()
            .map(|output| SyncedFederationTypes {
                remote: output.remote,
                build_id: output.build_id,
                types_hash: output.types_hash,
                declaration_file: output.declaration_file,
            })
            .collect(),
        index_file,
    })
}

fn probe_followed_federation_type_revisions_with(
    config: &FederationConfig,
    fetcher: &impl ResourceFetcher,
) -> Result<FederationTypeRevisions, WakeError> {
    config.validate().map_err(|error| {
        federation_error(
            ErrorCode::ConfigInvalid,
            format!("invalid federation configuration: {error}"),
        )
    })?;

    let mut revisions = BTreeMap::new();
    for (expected_name, remote) in &config.remotes {
        if !remote.dev_follow {
            continue;
        }
        let fetched = fetch_validated_manifest(expected_name, remote, None, fetcher)?;
        if fetched.manifest.exposes.is_empty() {
            continue;
        }
        let types = required_types(expected_name, &fetched.manifest)?;
        revisions.insert(
            expected_name.clone(),
            FederationTypeRevision {
                build_id: fetched.manifest.build_id.clone(),
                types_hash: types.content_hash.clone(),
            },
        );
    }
    Ok(revisions)
}

struct FetchedManifest {
    manifest: Manifest,
    manifest_url: HttpUrl,
    allowed_origins: BTreeSet<String>,
}

fn fetch_remote_types(
    expected_name: &ContainerName,
    remote: &RemoteConfig,
    locked: Option<&RemoteRef>,
    fetcher: &impl ResourceFetcher,
) -> Result<Option<PreparedTypes>, WakeError> {
    let fetched = fetch_validated_manifest(expected_name, remote, locked, fetcher)?;
    let manifest = fetched.manifest;
    let manifest_url = fetched.manifest_url;
    let allowed_origins = fetched.allowed_origins;
    if manifest.exposes.is_empty() {
        return Ok(None);
    }
    let types = required_types(expected_name, &manifest)?;
    if let Some(locked) = locked {
        let locked_integrity = locked.types_integrity.as_deref().ok_or_else(|| {
            federation_error(
                ErrorCode::TypeBuildMismatch,
                format!("development-pinned remote `{expected_name}` has no locked type artifact"),
            )
        })?;
        if types.integrity != locked_integrity {
            return Err(federation_error(
                ErrorCode::TypeBuildMismatch,
                format!(
                    "type artifact for development-pinned remote `{expected_name}` does not match the lock"
                ),
            ));
        }
    }
    let types_hash = types.content_hash.clone();
    let build_id = manifest.build_id.clone();

    let declared_size = usize::try_from(types.size)
        .map_err(|_| resource_size_error(&types.url, MAX_TYPE_BUNDLE_BYTES))?;
    if declared_size == 0 || declared_size > MAX_TYPE_BUNDLE_BYTES {
        return Err(resource_size_error(&types.url, MAX_TYPE_BUNDLE_BYTES));
    }
    let types_url = manifest_url.join(&types.url)?;
    if !allowed_origins.contains(&types_url.origin) {
        return Err(federation_error(
            ErrorCode::OriginDenied,
            format!(
                "federation types `{}` resolve outside the configured allowed origins",
                types_url.serialized
            ),
        ));
    }

    let types_response = fetcher.fetch(types_url.serialized.clone(), declared_size)?;
    validate_json_response(
        &types_url.serialized,
        &types_response,
        declared_size,
        Some(types.size),
    )?;
    let (content_hash, integrity) = sha384_digests(&types_response.body);
    if integrity != types.integrity || content_hash != types.content_hash {
        return Err(federation_error(
            ErrorCode::AssetIntegrity,
            format!(
                "federation declarations for `{expected_name}` do not match their SHA-384 metadata"
            ),
        ));
    }

    let bundle =
        serde_json::from_slice::<DeclarationBundle>(&types_response.body).map_err(|error| {
            federation_error(
                ErrorCode::ManifestSchema,
                format!("declaration bundle for `{expected_name}` is invalid JSON: {error}"),
            )
        })?;
    validate_declaration_bundle(expected_name, &manifest, &bundle)?;
    let declaration =
        render_ambient_declaration(&manifest.name, &manifest.build_id, &bundle.modules);

    let declaration_file = PathBuf::from(TYPES_ROOT)
        .join(expected_name.as_str())
        .join(manifest.build_id.as_str())
        .join("index.d.ts");
    Ok(Some(PreparedTypes {
        remote: expected_name.clone(),
        build_id,
        types_hash,
        declaration_file,
        declaration_bytes: declaration.into_bytes(),
    }))
}

fn fetch_validated_manifest(
    expected_name: &ContainerName,
    remote: &RemoteConfig,
    locked: Option<&RemoteRef>,
    fetcher: &impl ResourceFetcher,
) -> Result<FetchedManifest, WakeError> {
    let manifest_url = HttpUrl::parse(&remote.manifest_url, "manifestUrl")?;
    let allowed_origins = allowed_origins(remote, &manifest_url)?;
    let manifest_response = fetcher.fetch(remote.manifest_url.clone(), MAX_MANIFEST_BYTES)?;
    validate_json_response(
        &remote.manifest_url,
        &manifest_response,
        MAX_MANIFEST_BYTES,
        None,
    )?;
    if let Some(locked) = locked {
        let observed_integrity = sha384_digests(&manifest_response.body).1;
        if observed_integrity != locked.manifest_integrity {
            return Err(federation_error(
                ErrorCode::ManifestIntegrity,
                format!(
                    "manifest for development-pinned remote `{expected_name}` does not match the lock"
                ),
            ));
        }
    }
    let manifest =
        serde_json::from_slice::<Manifest>(&manifest_response.body).map_err(|error| {
            federation_error(
                ErrorCode::ManifestSchema,
                format!("federation manifest for `{expected_name}` is not valid v1 JSON: {error}"),
            )
        })?;
    manifest.validate().map_err(|error| {
        let code = if error
            .violations
            .iter()
            .any(|violation| violation.code == ErrorCode::RuntimeAbi)
        {
            ErrorCode::RuntimeAbi
        } else if error
            .violations
            .iter()
            .any(|violation| violation.code == ErrorCode::TypeBuildMismatch)
        {
            ErrorCode::TypeBuildMismatch
        } else {
            ErrorCode::ManifestSchema
        };
        federation_error(
            code,
            format!("invalid federation manifest for `{expected_name}`: {error}"),
        )
    })?;
    if &manifest.name != expected_name {
        return Err(federation_error(
            ErrorCode::ManifestSchema,
            format!(
                "configured remote `{expected_name}` returned manifest for `{}`",
                manifest.name
            ),
        ));
    }
    if let Some(locked) = locked
        && manifest.build_id != locked.build_id
    {
        return Err(WakeError::new(
            "FED_LOCK_MISMATCH",
            format!(
                "manifest buildId for development-pinned remote `{expected_name}` does not match the lock: `{}` != `{}`",
                manifest.build_id, locked.build_id
            ),
        ));
    }
    let manifest_has_exposes = !manifest.exposes.is_empty();
    if let Some(locked) = locked
        && locked.has_exposes != manifest_has_exposes
    {
        return Err(WakeError::new(
            "FED_LOCK_MISMATCH",
            format!(
                "manifest expose presence for development-pinned remote `{expected_name}` does not match the lock"
            ),
        ));
    }
    validate_filesystem_build_id(&manifest.build_id)?;
    Ok(FetchedManifest {
        manifest,
        manifest_url,
        allowed_origins,
    })
}

fn locked_development_remote<'a>(
    expected_name: &ContainerName,
    remote: &RemoteConfig,
    lock: Option<&'a FederationLock>,
) -> Result<Option<&'a RemoteRef>, WakeError> {
    if remote.dev_follow {
        return Ok(None);
    }
    let lock = lock.ok_or_else(|| {
        WakeError::new(
            "FED_LOCK_REQUIRED",
            format!("development-pinned remote `{expected_name}` requires wake-federation.lock"),
        )
    })?;
    let locked = lock.remotes.get(expected_name).ok_or_else(|| {
        WakeError::new(
            "FED_LOCK_MISMATCH",
            format!("development-pinned remote `{expected_name}` is missing from the lock"),
        )
    })?;
    if locked.manifest_url != remote.manifest_url {
        return Err(WakeError::new(
            "FED_LOCK_MISMATCH",
            format!(
                "locked manifest URL for development-pinned remote `{expected_name}` does not match configuration"
            ),
        ));
    }
    Ok(Some(locked))
}

fn required_types<'a>(
    expected_name: &ContainerName,
    manifest: &'a Manifest,
) -> Result<&'a wake_federation_contract::TypeArtifact, WakeError> {
    manifest.types.as_ref().ok_or_else(|| {
        federation_error(
            ErrorCode::TypeBuildMismatch,
            format!(
                "federation manifest for `{expected_name}` does not publish build-bound declarations"
            ),
        )
    })
}

fn validate_declaration_bundle(
    expected_name: &ContainerName,
    manifest: &Manifest,
    bundle: &DeclarationBundle,
) -> Result<(), WakeError> {
    if bundle.schema_version != FEDERATION_TYPE_BUNDLE_SCHEMA_VERSION {
        return Err(type_schema_error(
            expected_name,
            format!(
                "expected schema `{FEDERATION_TYPE_BUNDLE_SCHEMA_VERSION}`, got `{}`",
                bundle.schema_version
            ),
        ));
    }
    if bundle.name != manifest.name.as_str() || bundle.build_id != manifest.build_id.as_str() {
        return Err(federation_error(
            ErrorCode::TypeBuildMismatch,
            format!(
                "declaration identity `{}`@`{}` does not match manifest {}@{}",
                bundle.name, bundle.build_id, manifest.name, manifest.build_id
            ),
        ));
    }

    let expected_exposes = manifest
        .exposes
        .keys()
        .map(|expose| {
            (
                expose.as_str().to_owned(),
                format!(
                    "{}/{}",
                    manifest.name,
                    expose.as_str().trim_start_matches("./")
                ),
            )
        })
        .collect::<BTreeMap<_, _>>();
    if bundle.exposes != expected_exposes {
        return Err(federation_error(
            ErrorCode::TypeBuildMismatch,
            format!(
                "declaration exposes for `{expected_name}` do not exactly cover the manifest exposes"
            ),
        ));
    }
    if bundle.modules.is_empty() {
        return Err(type_schema_error(
            expected_name,
            "declaration bundle does not contain any modules",
        ));
    }
    for public_specifier in bundle.exposes.values() {
        if !bundle.modules.contains_key(public_specifier) {
            return Err(federation_error(
                ErrorCode::TypeBuildMismatch,
                format!(
                    "declaration bundle for `{expected_name}` is missing public module `{public_specifier}`"
                ),
            ));
        }
    }
    let public_specifiers = bundle.exposes.values().collect::<BTreeSet<_>>();
    let source_namespace = source_module_namespace(&manifest.name, &manifest.build_id);
    for (specifier, body) in &bundle.modules {
        if specifier.is_empty() || specifier.len() > 4096 || specifier.chars().any(char::is_control)
        {
            return Err(type_schema_error(
                expected_name,
                format!("invalid declaration module specifier `{specifier}`"),
            ));
        }
        if !public_specifiers.contains(specifier)
            && (!specifier.starts_with(&source_namespace)
                || specifier.len() == source_namespace.len())
        {
            return Err(type_schema_error(
                expected_name,
                format!(
                    "declaration module `{specifier}` is outside the build-owned module namespace"
                ),
            ));
        }
        match wake_tsdoc::validate_ambient_declaration_body(Path::new("remote-module.d.ts"), body) {
            Ok(facts) if facts.contains_forbidden_any() => {
                return Err(federation_error(
                    ErrorCode::TypeBuildMismatch,
                    format!(
                        "declaration module `{specifier}` contains the forbidden public `any` type"
                    ),
                ));
            }
            Ok(_) => {}
            Err(error) => {
                return Err(type_schema_error(
                    expected_name,
                    format!("declaration module `{specifier}` is invalid: {error}"),
                ));
            }
        }
    }
    Ok(())
}

fn validate_json_response(
    url: &str,
    response: &ResourceResponse,
    maximum_bytes: usize,
    exact_size: Option<u64>,
) -> Result<(), WakeError> {
    if response.status != 200 {
        return Err(federation_error(
            ErrorCode::Network,
            format!(
                "federation resource `{url}` returned HTTP {} (expected 200)",
                response.status
            ),
        ));
    }
    let content_type = response.content_type.as_deref().ok_or_else(|| {
        federation_error(
            ErrorCode::AssetMime,
            format!("federation resource `{url}` is missing Content-Type"),
        )
    })?;
    if !is_json_content_type(content_type) {
        return Err(federation_error(
            ErrorCode::AssetMime,
            format!("federation resource `{url}` must use application/json, got `{content_type}`"),
        ));
    }
    let observed_size = response.body.len() as u64;
    if response.body.len() > maximum_bytes
        || response
            .content_length
            .is_some_and(|length| length != observed_size || length > maximum_bytes as u64)
        || exact_size.is_some_and(|size| size != observed_size)
    {
        return Err(resource_size_error(url, maximum_bytes));
    }
    Ok(())
}

fn is_json_content_type(value: &str) -> bool {
    value
        .split_once(';')
        .map_or(value, |(essence, _)| essence)
        .trim()
        .eq_ignore_ascii_case("application/json")
}

fn allowed_origins(
    remote: &RemoteConfig,
    manifest_url: &HttpUrl,
) -> Result<BTreeSet<String>, WakeError> {
    if remote.allowed_origins.is_empty() {
        return Ok(BTreeSet::from([manifest_url.origin.clone()]));
    }
    let mut origins = BTreeSet::new();
    for origin in &remote.allowed_origins {
        let parsed = HttpUrl::parse(origin, "allowedOrigins")?;
        if parsed.path != "/" || parsed.query.is_some() {
            return Err(federation_error(
                ErrorCode::OriginDenied,
                format!("allowed origin `{origin}` must not contain a path or query"),
            ));
        }
        origins.insert(parsed.origin);
    }
    if !origins.contains(&manifest_url.origin) {
        return Err(federation_error(
            ErrorCode::OriginDenied,
            format!(
                "manifest origin `{}` is not in the configured allowed origins",
                manifest_url.origin
            ),
        ));
    }
    Ok(origins)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpUrl {
    serialized: String,
    scheme: String,
    origin: String,
    path: String,
    query: Option<String>,
}

impl HttpUrl {
    fn parse(value: &str, field: &str) -> Result<Self, WakeError> {
        if value.trim() != value
            || value.is_empty()
            || value.contains(['\\', '#'])
            || value.chars().any(char::is_control)
        {
            return Err(invalid_http_url(field, value));
        }
        let uri = value
            .parse::<ureq::http::Uri>()
            .map_err(|_| invalid_http_url(field, value))?;
        let scheme = match uri.scheme_str() {
            Some("http") => "http",
            Some("https") => "https",
            _ => return Err(invalid_http_url(field, value)),
        };
        let authority = uri
            .authority()
            .ok_or_else(|| invalid_http_url(field, value))?;
        if authority.as_str().contains('@') {
            return Err(invalid_http_url(field, value));
        }
        let host = authority.host().to_ascii_lowercase();
        if !is_valid_host(&host) || (authority.port().is_some() && authority.port_u16().is_none()) {
            return Err(invalid_http_url(field, value));
        }
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        let port = authority.port_u16();
        let default_port =
            (scheme == "https" && port == Some(443)) || (scheme == "http" && port == Some(80));
        let origin = match port {
            None => format!("{scheme}://{host}"),
            Some(_) if default_port => format!("{scheme}://{host}"),
            Some(port) => format!("{scheme}://{host}:{port}"),
        };
        let path = normalize_url_path(uri.path(), field, value)?;
        let query = uri.query().map(str::to_owned);
        let serialized = serialize_url(&origin, &path, query.as_deref());
        Ok(Self {
            serialized,
            scheme: scheme.to_owned(),
            origin,
            path,
            query,
        })
    }

    fn join(&self, value: &str) -> Result<Self, WakeError> {
        if value.trim() != value
            || value.is_empty()
            || value.contains(['\\', '#'])
            || value.chars().any(char::is_control)
        {
            return Err(invalid_http_url("types.url", value));
        }
        if value.starts_with("http://") || value.starts_with("https://") {
            return Self::parse(value, "types.url");
        }
        if value.starts_with("//") {
            return Self::parse(&format!("{}:{value}", self.scheme), "types.url");
        }
        if value.contains("://") {
            return Err(invalid_http_url("types.url", value));
        }
        let (raw_path, query) = value
            .split_once('?')
            .map_or((value, None), |(path, query)| {
                (path, Some(query.to_owned()))
            });
        if !raw_path.starts_with('/')
            && raw_path
                .split('/')
                .next()
                .is_some_and(|segment| segment.contains(':'))
        {
            return Err(invalid_http_url("types.url", value));
        }
        let path = if raw_path.is_empty() {
            self.path.clone()
        } else if raw_path.starts_with('/') {
            normalize_url_path(raw_path, "types.url", value)?
        } else {
            let directory = self
                .path
                .rsplit_once('/')
                .map_or("/", |(directory, _)| directory);
            normalize_url_path(&format!("{directory}/{raw_path}"), "types.url", value)?
        };
        let serialized = serialize_url(&self.origin, &path, query.as_deref());
        Ok(Self {
            serialized,
            scheme: self.scheme.clone(),
            origin: self.origin.clone(),
            path,
            query,
        })
    }
}

fn normalize_url_path(path: &str, field: &str, original: &str) -> Result<String, WakeError> {
    let path = if path.is_empty() { "/" } else { path };
    if !path.starts_with('/') {
        return Err(invalid_http_url(field, original));
    }
    let lowercase = path.to_ascii_lowercase();
    if lowercase.contains("%2e") || lowercase.contains("%2f") || lowercase.contains("%5c") {
        return Err(invalid_http_url(field, original));
    }
    let mut segments = Vec::new();
    for (index, segment) in path.split('/').enumerate() {
        match segment {
            "" if index == 0 => {}
            "." => {}
            ".." => {
                segments.pop();
            }
            value => segments.push(value),
        }
    }
    if (path.ends_with("/.") || path.ends_with("/.."))
        && segments.last().is_some_and(|last| !last.is_empty())
    {
        segments.push("");
    }
    Ok(format!("/{}", segments.join("/")))
}

fn is_valid_host(host: &str) -> bool {
    if let Some(ipv6) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        return !ipv6.is_empty()
            && ipv6
                .chars()
                .all(|character| character.is_ascii_hexdigit() || matches!(character, ':' | '.'));
    }
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '-')
                && label
                    .chars()
                    .next()
                    .is_some_and(|character| character.is_ascii_alphanumeric())
                && label
                    .chars()
                    .last()
                    .is_some_and(|character| character.is_ascii_alphanumeric())
        })
}

fn serialize_url(origin: &str, path: &str, query: Option<&str>) -> String {
    let mut value = format!("{origin}{path}");
    if let Some(query) = query {
        value.push('?');
        value.push_str(query);
    }
    value
}

fn validate_filesystem_build_id(build_id: &BuildId) -> Result<(), WakeError> {
    let value = build_id.as_str();
    if value.is_empty()
        || value.len() > 256
        || matches!(value, "." | "..")
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(federation_error(
            ErrorCode::ManifestSchema,
            format!("federation buildId `{value}` is not a safe declaration path segment"),
        ));
    }
    Ok(())
}

fn validate_existing_declaration(output: &PreparedTypes) -> Result<(), WakeError> {
    match std::fs::read(&output.declaration_file) {
        Ok(existing) if existing == output.declaration_bytes => Ok(()),
        Ok(_) => Err(federation_error(
            ErrorCode::TypeBuildMismatch,
            format!(
                "immutable federation declarations at `{}` disagree with {}@{}",
                output.declaration_file.display(),
                output.remote,
                output.build_id
            ),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(WakeError::new("WAKE_IO", error.to_string()).at(&output.declaration_file))
        }
    }
}

fn write_declaration_if_missing(output: &PreparedTypes) -> Result<(), WakeError> {
    if output.declaration_file.is_file() {
        return Ok(());
    }
    atomic_write(&output.declaration_file, &output.declaration_bytes)
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<(), WakeError> {
    if std::fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    atomic_write(path, bytes)
}

fn render_type_index(outputs: &[PreparedTypes]) -> String {
    let mut index = String::from("// Generated by Wake Federation; do not edit.\n");
    for output in outputs {
        index.push_str("/// <reference path=\"./");
        index.push_str(output.remote.as_str());
        index.push('/');
        index.push_str(output.build_id.as_str());
        index.push_str("/index.d.ts\" />\n");
    }
    index
}

fn sha384_digests(bytes: &[u8]) -> (String, String) {
    let hash = digest(&SHA384, bytes);
    let raw = hash.as_ref();
    let mut hex = String::with_capacity(raw.len() * 2);
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for byte in raw {
        hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
        hex.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    (hex, format!("sha384-{}", BASE64.encode(raw)))
}

fn resource_size_error(url: &str, maximum_bytes: usize) -> WakeError {
    federation_error(
        ErrorCode::AssetSize,
        format!("federation resource `{url}` violates the {maximum_bytes} byte size limit"),
    )
}

fn invalid_http_url(field: &str, value: &str) -> WakeError {
    federation_error(
        ErrorCode::OriginDenied,
        format!("{field} must be an unambiguous absolute HTTP(S) URL: `{value}`"),
    )
}

fn type_schema_error(remote: &ContainerName, message: impl Into<String>) -> WakeError {
    federation_error(
        ErrorCode::ManifestSchema,
        format!(
            "invalid declaration bundle for `{remote}`: {}",
            message.into()
        ),
    )
}

fn federation_error(code: ErrorCode, message: impl Into<String>) -> WakeError {
    WakeError::new(code.as_str(), message)
}

#[cfg(test)]
mod tests;
