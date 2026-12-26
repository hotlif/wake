//! Resolver-owned Yarn PnP discovery, registry, filesystem and invalidation.
mod node_modules;
pub use node_modules::{NodeModulesPath, NodeModulesView};

use arc_swap::ArcSwap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wake_common::{FileSystem, fs::normalize, index::AppendIndex};

use crate::{PnpFileSystem, ResolveOptions, Resolver, pnp::PnpLoadError, pnp::PnpManifest};

#[derive(Clone)]
pub(crate) enum PnpRoute {
    NoManifest,
    Classic,
    Managed(Arc<PnpManifest>),
}

/// Resolver-owned authority retained when an installed package lives outside its PnP project.
/// A new filesystem generation revalidates the referenced manifest; callers cannot forge roots.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ResolutionContext {
    pnp_root: Option<PathBuf>,
}

/// 按 issuer 发现最近 PnP 根，并缓存成功及失败清单。
pub(crate) struct PnpRegistry {
    fs: Arc<dyn FileSystem>,
    context: ResolutionContext,
    roots: ArcSwap<AppendIndex<PathBuf, Option<PathBuf>>>,
    manifests: ArcSwap<AppendIndex<PathBuf, Result<Arc<PnpManifest>, PnpLoadError>>>,
}

impl PnpRegistry {
    fn new(fs: Arc<dyn FileSystem>, context: ResolutionContext) -> Self {
        Self {
            fs,
            context,
            roots: ArcSwap::from_pointee(AppendIndex::default()),
            manifests: ArcSwap::from_pointee(AppendIndex::default()),
        }
    }

    pub(crate) fn discover_root(&self, issuer_dir: &Path) -> Option<PathBuf> {
        let issuer_dir = normalize(issuer_dir);
        let cache = self.roots.load();
        if let Some(root) = cache.get(&issuer_dir).cloned() {
            return root;
        }
        let root = PnpManifest::discover_root(self.fs.as_ref(), &issuer_dir);
        cache.insert(issuer_dir, root.clone());
        root
    }

    fn manifest(&self, root: &Path) -> Result<Arc<PnpManifest>, PnpLoadError> {
        let root = normalize(root);
        let cache = self.manifests.load();
        if let Some(manifest) = cache.get(&root).cloned() {
            return manifest;
        }
        let manifest = PnpManifest::load(self.fs.as_ref(), &root).map(Arc::new);
        cache.insert(root, manifest.clone());
        manifest
    }

    fn context_for_issuer(&self, issuer_dir: &Path) -> Result<ResolutionContext, PnpLoadError> {
        self.context_for_issuer_with(issuer_dir, &self.context)
    }

    fn context_for_issuer_with(
        &self,
        issuer_dir: &Path,
        inherited: &ResolutionContext,
    ) -> Result<ResolutionContext, PnpLoadError> {
        if let Some(root) = self.discover_root(issuer_dir) {
            // Nearest physical authority is final, including ignored/unmanaged or invalid input.
            self.manifest(&root)?;
            return Ok(ResolutionContext {
                pnp_root: Some(root),
            });
        }
        if let Some(root) = &inherited.pnp_root
            && self.manifest(root)?.owns_issuer(issuer_dir)
        {
            return Ok(inherited.clone());
        }
        Ok(ResolutionContext::default())
    }

    pub(crate) fn route(&self, issuer_dir: &Path) -> Result<PnpRoute, PnpLoadError> {
        self.route_with(issuer_dir, &self.context)
    }

    fn route_with(
        &self,
        issuer_dir: &Path,
        inherited: &ResolutionContext,
    ) -> Result<PnpRoute, PnpLoadError> {
        let Some(root) = self
            .context_for_issuer_with(issuer_dir, inherited)?
            .pnp_root
        else {
            return Ok(PnpRoute::NoManifest);
        };
        let manifest = self.manifest(&root)?;
        if manifest.is_ignored(issuer_dir) || !manifest.owns_issuer(issuer_dir) {
            Ok(PnpRoute::Classic)
        } else {
            Ok(PnpRoute::Managed(manifest))
        }
    }

    fn clear(&self) {
        self.roots.store(Arc::default());
        self.manifests.store(Arc::default());
    }
}

/// JavaScript 解析的唯一运行环境。
///
/// 它统一持有基础文件系统、PnP/zip 投影、按 issuer 的清单 registry、Resolver 与失效状态；
/// Bundler、Library、Test runtime 和 CSS LSP 不再各自发现或加载 `.pnp.*`。
pub struct ResolutionEnvironment {
    base_fs: Arc<dyn FileSystem>,
    pnp_fs: Arc<PnpFileSystem>,
    registry: Arc<PnpRegistry>,
    resolver: Arc<Resolver>,
}

/// Physical coverage required before building PnP package-local resources.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PackageResourceWatch {
    Archive(PathBuf),
    Directory(PathBuf),
}

impl ResolutionEnvironment {
    pub fn new(base_fs: Arc<dyn FileSystem>) -> Self {
        Self::with_options(base_fs, ResolveOptions::default())
    }

    pub fn with_options(base_fs: Arc<dyn FileSystem>, options: ResolveOptions) -> Self {
        Self::with_context(base_fs, options, ResolutionContext::default())
    }

    /// Create an isolated resolver cache for a previously observed authority and new filesystem.
    /// Actual ancestor PnP roots still win; inherited authority only owns declared package paths.
    pub fn with_context(
        base_fs: Arc<dyn FileSystem>,
        options: ResolveOptions,
        context: ResolutionContext,
    ) -> Self {
        let pnp_fs = Arc::new(PnpFileSystem::new(Arc::clone(&base_fs)));
        let registry = Arc::new(PnpRegistry::new(Arc::clone(&base_fs), context));
        let fs: Arc<dyn FileSystem> = pnp_fs.clone();
        let resolver = Arc::new(Resolver::with_registry(fs, Arc::clone(&registry), options));
        Self {
            base_fs,
            pnp_fs,
            registry,
            resolver,
        }
    }

    pub fn resolver(&self) -> Arc<Resolver> {
        Arc::clone(&self.resolver)
    }

    pub fn context_for_issuer(&self, issuer_dir: &Path) -> Result<ResolutionContext, PnpLoadError> {
        self.registry.context_for_issuer(&normalize(issuer_dir))
    }

    /// Read-only node_modules lookup projection for tools that query an installation filesystem.
    /// Package visibility and physical/logical target selection remain resolver-owned.
    pub fn node_modules_view(&self, issuer: &Path) -> Result<NodeModulesView, PnpLoadError> {
        Ok(NodeModulesView::new(
            self.registry.clone(),
            self.context_for_issuer(issuer)?,
        ))
    }

    pub fn file_system(&self) -> Arc<dyn FileSystem> {
        self.pnp_fs.clone()
    }

    pub fn base_file_system(&self) -> Arc<dyn FileSystem> {
        Arc::clone(&self.base_fs)
    }

    /// Additional physical watcher key for an already normalized logical path.
    /// Ordinary paths need no reverse edge or owned path allocation.
    pub fn watch_alias(&self, normalized: &Path) -> Option<PathBuf> {
        PnpFileSystem::watch_alias(normalized)
    }

    pub fn watch_path(&self, path: &Path) -> PathBuf {
        self.pnp_fs.watch_path(path)
    }

    /// Validate existence and obtain a physical identity for containment/cycle checks only.
    /// Keep the original logical path for resolution, reads and module identity.
    pub fn resource_identity(&self, path: &Path) -> std::io::Result<PathBuf> {
        self.pnp_fs.canonicalize(path)?;
        self.pnp_fs.containment_identity(path)
    }

    /// Check an extra resource boundary against the project's authoritative installation graph.
    /// Both logical locator and physical containment must agree; no cache-directory heuristic.
    pub fn allows_package_resource(
        &self,
        project: &Path,
        issuer: &Path,
        target: &Path,
    ) -> Result<bool, String> {
        let PnpRoute::Managed(manifest) =
            self.registry.route(project).map_err(|e| e.to_string())?
        else {
            return Ok(false);
        };
        let issuer = normalize(issuer);
        let target = normalize(target);
        if manifest.is_ignored(&issuer)
            || manifest.is_ignored(&target)
            || !manifest.same_package(&issuer, &target)
        {
            return Ok(false);
        }
        let Some(root) = manifest.issuer_location(&issuer) else {
            return Ok(false);
        };
        if normalize(project).starts_with(root) {
            return Ok(false);
        }
        let identity = self
            .pnp_fs
            .containment_identity(root)
            .map_err(|e| e.to_string())?;
        let issuer_identity = self
            .pnp_fs
            .containment_identity(&issuer)
            .map_err(|e| e.to_string())?;
        let target_identity = self
            .pnp_fs
            .containment_identity(&target)
            .map_err(|e| e.to_string())?;
        Ok(issuer_identity.starts_with(&identity) && target_identity.starts_with(&identity))
    }

    /// Conservative installation coverage available before AST/resource discovery.
    /// The application owns registration and generation publication, not this resolver.
    pub fn package_resource_watches(
        &self,
        project: &Path,
    ) -> Result<Vec<PackageResourceWatch>, PnpLoadError> {
        let PnpRoute::Managed(manifest) = self.registry.route(project)? else {
            return Ok(Vec::new());
        };
        let project = normalize(project);
        let mut watches = Vec::new();
        for location in manifest.package_locations() {
            if project.starts_with(location) {
                continue;
            }
            let physical = self.pnp_fs.physical_path(location);
            let watch = self.watch_path(location);
            watches.push(if watch != physical {
                PackageResourceWatch::Archive(watch)
            } else {
                PackageResourceWatch::Directory(watch)
            });
        }
        watches.sort();
        watches.dedup();
        Ok(watches)
    }

    pub fn has_pnp_root(&self, issuer_dir: &Path) -> bool {
        self.registry.discover_root(issuer_dir).is_some()
    }

    pub fn invalidate_all(&self) {
        self.resolver.clear_cache();
        self.registry.clear();
        self.pnp_fs.clear_cache();
    }

    /// 文件 generation 变化后使解析状态失效。
    ///
    /// PnP manifest/lock 变化清除全部 registry 与 zip；物理 archive watcher 路径只驱逐
    /// 完全匹配的 zip cache key。
    pub fn invalidate_paths<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) {
        let mut reload_pnp = false;
        let mut archive_paths = Vec::new();
        for path in paths {
            if matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some(".pnp.cjs" | ".pnp.data.json" | "yarn.lock")
            ) {
                reload_pnp = true;
            } else {
                archive_paths.push(path);
            }
        }
        self.resolver.clear_cache();
        if reload_pnp {
            self.registry.clear();
            self.pnp_fs.clear_cache();
        } else {
            for path in archive_paths {
                self.pnp_fs.invalidate_archive(path);
            }
        }
    }
}

#[cfg(test)]
mod tests;
