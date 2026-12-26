use super::{DevServerOptions, PreparedBuild, PreparedBuildProbe, PreparedDocsProbe};
use std::path::{Path, PathBuf};
use wake_config::FederationOptions;
use wake_docs::DocsPresentation;
use wake_transform_ecma_env::TargetEnv;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScanTopology {
    namespace: String,
    cwd: String,
    generate_source: bool,
    include: Option<String>,
    exclude: Option<String>,
}

fn scan_topology(config: &wake_config::Config) -> Vec<ScanTopology> {
    config
        .component_scan
        .iter()
        .map(|rule| ScanTopology {
            namespace: rule.namespace.clone(),
            cwd: rule.cwd.clone(),
            generate_source: rule.generate_source,
            include: rule.include.clone(),
            exclude: rule.exclude.clone(),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProxyTopology {
    context: Vec<String>,
    target: String,
    ws: bool,
    change_origin: bool,
    rewrites: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ServerTopology {
    protocol: Option<String>,
    port: u16,
    host: String,
    open: bool,
    proxies: Vec<ProxyTopology>,
}

fn server_topology(
    server: &wake_config::DevServer,
    options: &DevServerOptions,
    default_port: u16,
) -> ServerTopology {
    ServerTopology {
        protocol: server.server.clone(),
        port: options.port.or(server.port).unwrap_or(default_port),
        host: options
            .host
            .clone()
            .or_else(|| server.host.clone())
            .unwrap_or_else(|| "127.0.0.1".to_owned()),
        open: options.open.unwrap_or(server.open),
        proxies: server
            .proxy
            .iter()
            .map(|rule| ProxyTopology {
                context: rule.context.clone(),
                target: rule.target.clone(),
                ws: rule.ws,
                change_origin: rule.change_origin,
                rewrites: rule.path_rewrite.clone(),
            })
            .collect(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DevTopology {
    config_dir: PathBuf,
    root: PathBuf,
    entry: PathBuf,
    public_path: String,
    component_scan: Vec<ScanTopology>,
    server: ServerTopology,
    federation: FederationOptions,
    federation_browser_target: Option<TargetEnv>,
}

pub(super) fn dev_topology(
    prepared: &PreparedBuild,
    options: &DevServerOptions,
    default_port: u16,
    target_env: &TargetEnv,
) -> DevTopology {
    dev_topology_from(
        &prepared.config_dir,
        &prepared.root,
        &prepared.logical_entry,
        &prepared.config,
        options,
        default_port,
        target_env,
    )
}

pub(super) fn dev_probe_topology(
    prepared: &PreparedBuildProbe,
    options: &DevServerOptions,
    default_port: u16,
    target_env: &TargetEnv,
) -> DevTopology {
    dev_topology_from(
        &prepared.config_dir,
        &prepared.root,
        &prepared.logical_entry,
        &prepared.config,
        options,
        default_port,
        target_env,
    )
}

fn dev_topology_from(
    config_dir: &Path,
    root: &Path,
    logical_entry: &Path,
    config: &wake_config::Config,
    options: &DevServerOptions,
    default_port: u16,
    target_env: &TargetEnv,
) -> DevTopology {
    let server = &config.dev_server;
    DevTopology {
        config_dir: config_dir.to_path_buf(),
        root: root.to_path_buf(),
        entry: logical_entry.to_path_buf(),
        public_path: config.public_path().to_owned(),
        component_scan: scan_topology(config),
        server: server_topology(server, options, default_port),
        federation: config.federation.clone(),
        federation_browser_target: config.federation.enabled.then(|| target_env.clone()),
    }
}

pub(super) fn dev_topology_change(
    current: &DevTopology,
    candidate: &DevTopology,
) -> Option<String> {
    if current.config_dir != candidate.config_dir {
        return Some("configuration source changed".to_owned());
    }
    if current.root != candidate.root {
        return Some("project root changed".to_owned());
    }
    if current.entry != candidate.entry {
        return Some("development entry changed".to_owned());
    }
    if current.public_path != candidate.public_path {
        return Some("public URL base changed".to_owned());
    }
    if current.component_scan != candidate.component_scan {
        return Some("component scan topology changed".to_owned());
    }
    if current.server != candidate.server {
        return Some("development server or proxy topology changed".to_owned());
    }
    if current.federation != candidate.federation
        || current.federation_browser_target != candidate.federation_browser_target
    {
        return Some("Federation topology changed".to_owned());
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BuildTopology {
    config_dir: PathBuf,
    root: PathBuf,
    entry: PathBuf,
    outdir: PathBuf,
    component_scan: Vec<ScanTopology>,
    federation: FederationOptions,
}

pub(super) fn build_topology(prepared: &PreparedBuild) -> BuildTopology {
    build_topology_from(
        &prepared.config_dir,
        &prepared.root,
        &prepared.logical_entry,
        &prepared.outdir,
        &prepared.config,
    )
}

pub(super) fn build_probe_topology(prepared: &PreparedBuildProbe) -> BuildTopology {
    build_topology_from(
        &prepared.config_dir,
        &prepared.root,
        &prepared.logical_entry,
        &prepared.outdir,
        &prepared.config,
    )
}

fn build_topology_from(
    config_dir: &Path,
    root: &Path,
    logical_entry: &Path,
    outdir: &Path,
    config: &wake_config::Config,
) -> BuildTopology {
    BuildTopology {
        config_dir: config_dir.to_path_buf(),
        root: root.to_path_buf(),
        entry: logical_entry.to_path_buf(),
        outdir: outdir.to_path_buf(),
        component_scan: scan_topology(config),
        federation: config.federation.clone(),
    }
}

pub(super) fn build_topology_change(
    current: &BuildTopology,
    candidate: &BuildTopology,
) -> Option<String> {
    if current.config_dir != candidate.config_dir {
        return Some("configuration source changed".to_owned());
    }
    if current.root != candidate.root {
        return Some("project root changed".to_owned());
    }
    if current.entry != candidate.entry {
        return Some("build entry changed".to_owned());
    }
    if current.outdir != candidate.outdir {
        return Some("build output directory changed".to_owned());
    }
    if current.component_scan != candidate.component_scan {
        return Some("component scan topology changed".to_owned());
    }
    if current.federation != candidate.federation {
        return Some("Federation topology changed".to_owned());
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DocsDevTopology {
    config_dir: PathBuf,
    root: PathBuf,
    entry: PathBuf,
    source_dir: PathBuf,
    preview: Option<PathBuf>,
    ui: Option<PathBuf>,
    required_ui_slots: Vec<String>,
    theme_css: Option<PathBuf>,
    base_path: String,
    presentation: DocsPresentation,
    component_scan: Vec<ScanTopology>,
    federation: FederationOptions,
    server: Option<ServerTopology>,
}

pub(super) fn docs_dev_topology(
    prepared: &PreparedBuild,
    docs: &wake_docs::DocsOptions,
    dev_options: &DevServerOptions,
    owns_server: bool,
) -> DocsDevTopology {
    docs_dev_topology_from(
        &prepared.config_dir,
        &prepared.root,
        &prepared.logical_entry,
        &prepared.config,
        docs,
        dev_options,
        owns_server,
    )
}

pub(super) fn docs_probe_topology(
    prepared: &PreparedDocsProbe,
    dev_options: &DevServerOptions,
    owns_server: bool,
) -> DocsDevTopology {
    docs_dev_topology_from(
        &prepared.prepared.config_dir,
        &prepared.prepared.root,
        &prepared.prepared.logical_entry,
        &prepared.prepared.config,
        &prepared.docs,
        dev_options,
        owns_server,
    )
}

fn docs_dev_topology_from(
    config_dir: &Path,
    root: &Path,
    logical_entry: &Path,
    config: &wake_config::Config,
    docs: &wake_docs::DocsOptions,
    dev_options: &DevServerOptions,
    owns_server: bool,
) -> DocsDevTopology {
    let server = &config.dev_server;
    DocsDevTopology {
        config_dir: config_dir.to_path_buf(),
        root: root.to_path_buf(),
        entry: logical_entry.to_path_buf(),
        source_dir: docs.source_dir.clone(),
        preview: docs.preview.clone(),
        required_ui_slots: docs.required_ui_slots.clone(),
        ui: docs.ui.clone(),
        theme_css: docs.theme_css.clone(),
        base_path: docs.base_path.clone(),
        presentation: docs.presentation,
        component_scan: scan_topology(config),
        federation: config.federation.clone(),
        server: owns_server.then(|| server_topology(server, dev_options, 5173)),
    }
}

pub(super) fn docs_topology_change(
    current: &DocsDevTopology,
    candidate: &DocsDevTopology,
) -> Option<String> {
    if current.config_dir != candidate.config_dir {
        return Some("Docs configuration source changed".to_owned());
    }
    if current.root != candidate.root {
        return Some("Docs project root changed".to_owned());
    }
    if current.entry != candidate.entry {
        return Some("Docs generated entry topology changed".to_owned());
    }
    if current.source_dir != candidate.source_dir
        || current.preview != candidate.preview
        || current.ui != candidate.ui
        || current.theme_css != candidate.theme_css
    {
        return Some("Docs source, Preview, UI, or theme topology changed".to_owned());
    }
    if current.base_path != candidate.base_path || current.presentation != candidate.presentation {
        return Some("Docs mount URL or presentation changed".to_owned());
    }
    if current.component_scan != candidate.component_scan {
        return Some("Docs component scan topology changed".to_owned());
    }
    if current.federation != candidate.federation {
        return Some("Federation topology changed".to_owned());
    }
    if current.server != candidate.server {
        return Some("Docs server or proxy topology changed".to_owned());
    }
    None
}
