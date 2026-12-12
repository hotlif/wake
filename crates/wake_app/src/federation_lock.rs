//! Production lock generation for Wake Federation.
//!
//! This is deliberately a build-time control-plane boundary: it downloads and
//! validates immutable manifests, but it never downloads or executes remote code.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::digest::{SHA384, digest};
use wake_federation_contract::{
    Asset, AssetKind, ErrorCode, FederationConfig, FederationLock, Manifest, RemoteConfig,
    RemoteRef,
};

use super::WakeError;

const LOCK_FILE: &str = "wake-federation.lock";
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Fetch every configured production manifest and atomically publish the exact
/// immutable closure as `<project_root>/wake-federation.lock`.
///
/// A failure always leaves an existing lock untouched. In particular, network,
/// schema and integrity failures never fall back to an older lock.
pub fn generate_federation_lock(
    project_root: &Path,
    config: &FederationConfig,
) -> Result<FederationLock, WakeError> {
    generate_federation_lock_with(project_root, config, &UreqManifestFetcher)
}

/// Resolve an enabled Federation project without making a shell depend on `wake_config`.
pub fn federation_project_root(start: &Path) -> Result<PathBuf, WakeError> {
    load_federation_project(start).map(|(root, _)| root)
}

/// Resolve project configuration and generate its reviewed production lock.
pub fn generate_project_federation_lock(
    start: &Path,
) -> Result<(PathBuf, FederationLock), WakeError> {
    let (project_root, config) = load_federation_project(start)?;
    if config.remotes.is_empty() {
        return Err(WakeError::new(
            "FED_CONFIG_INVALID",
            "federation lock generation requires at least one configured remote",
        )
        .at(&project_root.join(wake_config::CONFIG_FILE)));
    }
    let lock = generate_federation_lock(&project_root, &config)?;
    Ok((project_root, lock))
}

fn load_federation_project(start: &Path) -> Result<(PathBuf, FederationConfig), WakeError> {
    let absolute = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| WakeError::new("WAKE_IO", error.to_string()))?
            .join(start)
    };
    let absolute = absolute.canonicalize().map_err(|error| {
        WakeError::new(
            "WAKE_IO",
            format!("cannot resolve project directory: {error}"),
        )
        .at(&absolute)
    })?;
    if !absolute.is_dir() {
        return Err(WakeError::new("WAKE_IO", "project path is not a directory").at(&absolute));
    }
    let project_root = wake_config::find_root(&absolute);
    let config_path = project_root.join(wake_config::CONFIG_FILE);
    if !config_path.is_file() {
        return Err(WakeError::new(
            "FED_CONFIG_INVALID",
            format!(
                "no {} was found from `{}`",
                wake_config::CONFIG_FILE,
                absolute.display()
            ),
        )
        .at(&config_path));
    }
    let config = wake_config::load(&project_root).map_err(|error| {
        WakeError::new("FED_CONFIG_INVALID", error.to_string()).at(&config_path)
    })?;
    if !config.federation.enabled {
        return Err(WakeError::new(
            "FED_CONFIG_INVALID",
            format!(
                "`{}` must set `federation.enabled = true`",
                config_path.display()
            ),
        )
        .at(&config_path));
    }
    Ok((project_root, config.federation))
}

#[derive(Debug)]
struct ManifestResponse {
    status: u16,
    content_type: Option<String>,
    content_length: Option<u64>,
    body: Vec<u8>,
}

trait ManifestFetcher {
    fn fetch(&self, url: String) -> Result<ManifestResponse, WakeError>;
}

impl<F> ManifestFetcher for F
where
    F: Fn(String) -> Result<ManifestResponse, WakeError>,
{
    fn fetch(&self, url: String) -> Result<ManifestResponse, WakeError> {
        self(url)
    }
}

struct UreqManifestFetcher;

impl ManifestFetcher for UreqManifestFetcher {
    fn fetch(&self, url: String) -> Result<ManifestResponse, WakeError> {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(MANIFEST_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .new_agent();
        let mut response = agent.get(&url).call().map_err(|error| {
            federation_error(
                ErrorCode::ManifestFetch,
                format!("could not fetch federation manifest `{url}`: {error}"),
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
                        format!("federation manifest `{url}` has a non-text Content-Type: {error}"),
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
                            ErrorCode::ManifestFetch,
                            format!("federation manifest `{url}` has an invalid Content-Length"),
                        )
                    })
            })
            .transpose()?;
        if content_length.is_some_and(|size| size > MAX_MANIFEST_BYTES as u64) {
            return Err(manifest_size_error(&url));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit((MAX_MANIFEST_BYTES + 1) as u64)
            .read_to_vec()
            .map_err(|error| {
                federation_error(
                    ErrorCode::ManifestFetch,
                    format!("could not read federation manifest `{url}`: {error}"),
                )
            })?;
        Ok(ManifestResponse {
            status,
            content_type,
            content_length,
            body,
        })
    }
}

fn generate_federation_lock_with(
    project_root: &Path,
    config: &FederationConfig,
    fetcher: &impl ManifestFetcher,
) -> Result<FederationLock, WakeError> {
    config.validate().map_err(|error| {
        federation_error(
            ErrorCode::ConfigInvalid,
            format!("invalid federation configuration: {error}"),
        )
    })?;

    let mut lock = FederationLock::new();
    for (expected_name, remote) in &config.remotes {
        let manifest_url = HttpsUrl::parse(&remote.manifest_url, "manifestUrl")?;
        let allowed_origins = production_origins(remote, &manifest_url)?;
        let response = fetcher.fetch(remote.manifest_url.clone())?;
        validate_manifest_response(&remote.manifest_url, &response)?;
        let manifest = serde_json::from_slice::<Manifest>(&response.body).map_err(|error| {
            federation_error(
                ErrorCode::ManifestSchema,
                format!("federation manifest for `{expected_name}` is not valid v1 JSON: {error}"),
            )
        })?;
        manifest.validate_for_production_lock().map_err(|error| {
            federation_validation_error(
                ErrorCode::ManifestSchema,
                format!("invalid federation manifest for `{expected_name}`"),
                &error,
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
        let (allowed_assets, types_integrity) =
            resolve_asset_closure(&manifest_url, &allowed_origins, &manifest)?;
        lock.remotes.insert(
            expected_name.clone(),
            RemoteRef {
                // Keep the normalized configuration spelling. The host's production
                // lock check intentionally compares this field byte-for-byte.
                manifest_url: remote.manifest_url.clone(),
                build_id: manifest.build_id,
                manifest_integrity: sha384_integrity(&response.body),
                has_exposes: !manifest.exposes.is_empty(),
                types_integrity,
                allowed_assets,
            },
        );
    }
    lock.validate().map_err(|error| {
        federation_error(
            ErrorCode::ManifestSchema,
            format!("generated federation lock is invalid: {error}"),
        )
    })?;

    let mut bytes = serde_json::to_vec_pretty(&lock).map_err(|error| {
        WakeError::new(
            "WAKE_INTERNAL",
            format!("could not serialize federation lock: {error}"),
        )
    })?;
    bytes.push(b'\n');
    let path = project_root.join(LOCK_FILE);
    if std::fs::read(&path).ok().as_deref() != Some(bytes.as_slice()) {
        super::atomic_write(&path, &bytes)?;
    }
    Ok(lock)
}

fn validate_manifest_response(url: &str, response: &ManifestResponse) -> Result<(), WakeError> {
    if response.status != 200 {
        return Err(federation_error(
            ErrorCode::ManifestFetch,
            format!(
                "federation manifest `{url}` returned HTTP {} (expected 200)",
                response.status
            ),
        ));
    }
    let content_type = response.content_type.as_deref().ok_or_else(|| {
        federation_error(
            ErrorCode::AssetMime,
            format!("federation manifest `{url}` is missing Content-Type"),
        )
    })?;
    if !is_json_content_type(content_type) {
        return Err(federation_error(
            ErrorCode::AssetMime,
            format!("federation manifest `{url}` must use application/json, got `{content_type}`"),
        ));
    }
    if response
        .content_length
        .is_some_and(|size| size > MAX_MANIFEST_BYTES as u64)
        || response.body.len() > MAX_MANIFEST_BYTES
    {
        return Err(manifest_size_error(url));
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

fn manifest_size_error(url: &str) -> WakeError {
    federation_error(
        ErrorCode::AssetSize,
        format!(
            "federation manifest `{url}` exceeds the {MAX_MANIFEST_BYTES} byte production limit"
        ),
    )
}

fn production_origins(
    remote: &RemoteConfig,
    manifest_url: &HttpsUrl,
) -> Result<BTreeSet<String>, WakeError> {
    if remote.allowed_origins.is_empty() {
        return Ok(BTreeSet::from([manifest_url.origin.clone()]));
    }

    let mut origins = BTreeSet::new();
    for origin in &remote.allowed_origins {
        let parsed = HttpsUrl::parse(origin, "allowedOrigins")?;
        if parsed.path != "/" || parsed.query.is_some() {
            return Err(federation_error(
                ErrorCode::OriginDenied,
                format!("production allowed origin `{origin}` must not contain a path or query"),
            ));
        }
        origins.insert(parsed.origin);
    }
    if !origins.contains(&manifest_url.origin) {
        return Err(federation_error(
            ErrorCode::OriginDenied,
            format!(
                "manifest origin `{}` is not in the configured production allowed origins",
                manifest_url.origin
            ),
        ));
    }
    Ok(origins)
}

fn resolve_asset_closure(
    manifest_url: &HttpsUrl,
    allowed_origins: &BTreeSet<String>,
    manifest: &Manifest,
) -> Result<(BTreeMap<String, String>, Option<String>), WakeError> {
    let mut allowed_assets = BTreeMap::<String, String>::new();
    let mut identities = BTreeMap::<String, LockedAssetIdentity>::new();
    for asset in manifest_assets(manifest) {
        insert_asset(
            &mut allowed_assets,
            &mut identities,
            manifest_url,
            allowed_origins,
            &asset.url,
            LockedAssetIdentity::from_asset(asset),
        )?;
    }
    let types_integrity = manifest.types.as_ref().map(|types| types.integrity.clone());
    if let Some(types) = &manifest.types {
        insert_asset(
            &mut allowed_assets,
            &mut identities,
            manifest_url,
            allowed_origins,
            &types.url,
            LockedAssetIdentity {
                kind: AssetKind::Other,
                content_hash: types.content_hash.clone(),
                integrity: types.integrity.clone(),
                mime: "application/json".to_owned(),
                size: types.size,
            },
        )?;
    }
    Ok((allowed_assets, types_integrity))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LockedAssetIdentity {
    kind: AssetKind,
    content_hash: String,
    integrity: String,
    mime: String,
    size: u64,
}

impl LockedAssetIdentity {
    fn from_asset(asset: &Asset) -> Self {
        Self {
            kind: asset.kind,
            content_hash: asset.content_hash.clone(),
            integrity: asset.integrity.clone(),
            mime: asset.mime.clone(),
            size: asset.size,
        }
    }
}

fn manifest_assets(manifest: &Manifest) -> Vec<&Asset> {
    let mut assets = Vec::new();
    assets.push(&manifest.remote_entry);
    assets.extend(manifest.remote_entry_source_map.iter());
    for expose in manifest.exposes.values() {
        assets.push(&expose.entry);
        assets.extend(&expose.css);
        assets.extend(expose.source_map.iter());
        assets.extend(&expose.synchronous_assets);
        assets.extend(&expose.asynchronous_assets);
    }
    for offer in &manifest.shared.offers {
        assets.extend(offer.asset.iter());
    }
    for requirement in &manifest.shared.requirements {
        assets.extend(requirement.fallback.iter());
    }
    assets
}

fn insert_asset(
    allowed_assets: &mut BTreeMap<String, String>,
    identities: &mut BTreeMap<String, LockedAssetIdentity>,
    manifest_url: &HttpsUrl,
    allowed_origins: &BTreeSet<String>,
    location: &str,
    identity: LockedAssetIdentity,
) -> Result<(), WakeError> {
    let resolved = manifest_url.join(location)?;
    if !allowed_origins.contains(&resolved.origin) {
        return Err(federation_error(
            ErrorCode::OriginDenied,
            format!(
                "federation asset `{}` resolves outside the production allowed origins",
                resolved.serialized
            ),
        ));
    }
    if let Some(previous) = identities.get(&resolved.serialized)
        && previous != &identity
    {
        return Err(federation_error(
            ErrorCode::AssetIntegrity,
            format!(
                "federation asset `{}` has conflicting manifest metadata",
                resolved.serialized
            ),
        ));
    }
    identities.insert(resolved.serialized.clone(), identity.clone());
    match allowed_assets.get(&resolved.serialized) {
        Some(_) => Ok(()),
        None => {
            allowed_assets.insert(resolved.serialized, identity.integrity);
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpsUrl {
    serialized: String,
    origin: String,
    path: String,
    query: Option<String>,
}

impl HttpsUrl {
    fn parse(value: &str, field: &str) -> Result<Self, WakeError> {
        if value.trim() != value
            || value.is_empty()
            || value.contains(['\\', '#'])
            || value.chars().any(char::is_control)
        {
            return Err(invalid_https_url(field, value));
        }
        let uri = value
            .parse::<ureq::http::Uri>()
            .map_err(|_| invalid_https_url(field, value))?;
        if uri.scheme_str() != Some("https") {
            return Err(invalid_https_url(field, value));
        }
        let authority = uri
            .authority()
            .ok_or_else(|| invalid_https_url(field, value))?;
        if authority.as_str().contains('@') {
            return Err(invalid_https_url(field, value));
        }
        let host = authority.host().to_ascii_lowercase();
        if !is_valid_host(&host) || (authority.port().is_some() && authority.port_u16().is_none()) {
            return Err(invalid_https_url(field, value));
        }
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        let port = authority.port_u16();
        let origin = match port {
            Some(443) | None => format!("https://{host}"),
            Some(port) => format!("https://{host}:{port}"),
        };
        let path = normalize_url_path(uri.path(), field, value)?;
        let query = uri.query().map(str::to_owned);
        let serialized = serialize_url(&origin, &path, query.as_deref());
        Ok(Self {
            serialized,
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
            return Err(invalid_https_url("asset.url", value));
        }
        if value.starts_with("https://") {
            return Self::parse(value, "asset.url");
        }
        if value.starts_with("//") {
            return Self::parse(&format!("https:{value}"), "asset.url");
        }
        if value.contains("://") {
            return Err(invalid_https_url("asset.url", value));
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
            return Err(invalid_https_url("asset.url", value));
        }
        let path = if raw_path.is_empty() {
            self.path.clone()
        } else if raw_path.starts_with('/') {
            normalize_url_path(raw_path, "asset.url", value)?
        } else {
            let directory = self
                .path
                .rsplit_once('/')
                .map_or("/", |(directory, _)| directory);
            normalize_url_path(&format!("{directory}/{raw_path}"), "asset.url", value)?
        };
        let serialized = serialize_url(&self.origin, &path, query.as_deref());
        Ok(Self {
            serialized,
            origin: self.origin.clone(),
            path,
            query,
        })
    }
}

fn normalize_url_path(path: &str, field: &str, original: &str) -> Result<String, WakeError> {
    let path = if path.is_empty() { "/" } else { path };
    if !path.starts_with('/') {
        return Err(invalid_https_url(field, original));
    }
    let lowercase = path.to_ascii_lowercase();
    if lowercase.contains("%2e") || lowercase.contains("%2f") || lowercase.contains("%5c") {
        // Browsers normalize encoded traversal and separators differently from
        // generic URI parsers. Reject the ambiguous spelling so lock keys exactly
        // match `new URL(...).href` in every supported browser.
        return Err(invalid_https_url(field, original));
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
    let normalized = format!("/{}", segments.join("/"));
    // Unlike filesystem paths, WHATWG URLs preserve duplicate slash bytes.
    debug_assert!(normalized.starts_with('/'));
    Ok(normalized)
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

fn invalid_https_url(field: &str, value: &str) -> WakeError {
    federation_error(
        ErrorCode::OriginDenied,
        format!("production {field} must be an unambiguous absolute HTTPS URL: `{value}`"),
    )
}

fn sha384_integrity(bytes: &[u8]) -> String {
    format!("sha384-{}", BASE64.encode(digest(&SHA384, bytes).as_ref()))
}

fn federation_error(code: ErrorCode, message: impl Into<String>) -> WakeError {
    WakeError::new(code.as_str(), message)
}

fn federation_validation_error(
    default_code: ErrorCode,
    context: impl Into<String>,
    error: &wake_federation_contract::ValidationErrors,
) -> WakeError {
    let code = error
        .violations
        .iter()
        .find(|violation| violation.code != ErrorCode::ManifestSchema)
        .map_or(default_code, |violation| violation.code);
    federation_error(code, format!("{}: {error}", context.into()))
}

#[cfg(test)]
mod tests;
