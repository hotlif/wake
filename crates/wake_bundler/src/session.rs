mod planner;
pub use planner::{CacheReleaseReason, ExecutionMode, ExecutionReport, PlanReason};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wake_common::FileSystem;
use wake_transform_ecma_env::TargetEnv;

use crate::{BuildOutput, BuildPlatform, IncrementalBundler, ModuleFormat, ResolveOptions};

#[cfg(test)]
thread_local! {
    pub(super) static ONE_SHOT_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ONE_SHOT_BODY_EMISSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// JSX automatic runtime options owned by a build session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsxOptions {
    pub script: wake_common::ScriptOptions,
    /// Emit development-runtime calls and source locations.
    pub development: bool,
    /// Package prefix used for `jsx-runtime` / `jsx-dev-runtime` imports.
    pub import_source: String,
}

impl Default for JsxOptions {
    fn default() -> Self {
        Self {
            script: Default::default(),
            development: false,
            import_source: "@crab-dev/aot-dom".to_string(),
        }
    }
}

/// Federation identity published by the entry module of this build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FederationEntryExport {
    /// Development/application entry published in the page-scoped registry.
    PageScoped { container: String, expose: String },
    /// Immutable producer entry published in the broker's build-scoped registry.
    BuildScoped { container: String, expose: String },
    /// Register definitions only. The v2 loader owns every evaluation graph.
    ComponentFactories,
    /// Stop after the actual scan, before any provider requests are externalized.
    ComponentDiscovery,
}

impl FederationEntryExport {
    pub fn page_scoped(container: impl Into<String>, expose: impl Into<String>) -> Self {
        Self::PageScoped {
            container: container.into(),
            expose: expose.into(),
        }
    }

    pub fn build_scoped(container: impl Into<String>, expose: impl Into<String>) -> Self {
        Self::BuildScoped {
            container: container.into(),
            expose: expose.into(),
        }
    }
}

/// Build-scoped federation inputs already resolved by the product layer.
///
/// Manifest I/O, origin policy, and public contract validation intentionally stay outside the
/// bundler. This plan contains only facts that alter graph construction or emitted runtime code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FederationBuildPlan {
    pub remotes: Vec<String>,
    /// `(source request, public share key, share scope)`.
    pub shared: Vec<(String, String, String)>,
    pub shared_fallback_roots: Vec<PathBuf>,
    pub entry_export: Option<FederationEntryExport>,
    /// `(synthetic chunk name, canonical expose key)`.
    pub expose_roots: Vec<(String, String)>,
}

/// 一次构建使用的稳定配置。配置在 session 创建时归一化，避免构建过程中通过 setter
/// 改变任务语义。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildOptions {
    /// 项目根，用于生成跨 checkout/跨平台稳定的 CSS module identity。
    pub project_root: Option<PathBuf>,
    pub resolve: ResolveOptions,
    pub platform: BuildPlatform,
    pub module_format: ModuleFormat,
    pub external_packages: Vec<String>,
    pub define: Vec<(String, String)>,
    pub extract_css: bool,
    pub asset_inline_limit: usize,
    pub public_path: String,
    pub minify: bool,
    pub dead_module_elimination: bool,
    pub source_map: bool,
    /// Capture synchronous factories for self-accepted development updates.
    pub module_hot: bool,
    pub css_in_js: bool,
    pub auto_import_style: crate::AutoImportStyle,
    pub drop_console: bool,
    pub drop_debugger: bool,
    pub tree_shaking: bool,
    pub code_splitting: bool,
    /// Experimental classic-script registration for ordinary browser builds (ADR 0094).
    #[doc(hidden)]
    pub experimental_isolated_chunks: bool,
    pub browser_delivery: crate::BrowserDelivery,
    pub content_hash: bool,
    /// Give the entry chunk a product-owned logical name in both single- and multi-chunk builds.
    pub entry_chunk_name: Option<String>,
    /// Hash the single JavaScript entry filename instead of retaining the legacy `bundle.js`.
    pub single_chunk_content_hash: bool,
    pub persistent_cache: Option<PathBuf>,
    /// Absolute directory for independent persistent module caches of this build's top-level native Workers.
    pub worker_cache_dir: Option<PathBuf>,
    pub typescript_files: Vec<PathBuf>,
    pub jsx: JsxOptions,
    pub federation: FederationBuildPlan,
    /// 已规范化的浏览器目标。
    pub target_env: TargetEnv,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            project_root: None,
            resolve: ResolveOptions::default(),
            platform: BuildPlatform::Browser,
            module_format: ModuleFormat::Iife,
            external_packages: Vec::new(),
            define: vec![
                (
                    "process.env.NODE_ENV".to_string(),
                    "\"production\"".to_string(),
                ),
                ("import.meta.hot".to_string(), "false".to_string()),
                (
                    "import.meta.url".to_string(),
                    "__wake_require__.metaUrl()".to_string(),
                ),
            ],
            extract_css: false,
            asset_inline_limit: usize::MAX,
            public_path: "/".to_string(),
            minify: false,
            dead_module_elimination: false,
            source_map: false,
            module_hot: false,
            css_in_js: false,
            auto_import_style: Default::default(),
            drop_console: false,
            drop_debugger: false,
            tree_shaking: false,
            code_splitting: false,
            experimental_isolated_chunks: false,
            browser_delivery: crate::BrowserDelivery::default(),
            content_hash: true,
            entry_chunk_name: None,
            single_chunk_content_hash: false,
            persistent_cache: None,
            worker_cache_dir: None,
            typescript_files: Vec::new(),
            jsx: JsxOptions::default(),
            federation: FederationBuildPlan::default(),
            target_env: TargetEnv::default(),
        }
    }
}

/// 单次构建请求。构建选项属于 [`BuildSession`]，请求只携带本次变化的输入。
#[derive(Clone, Debug)]
pub struct BuildRequest {
    pub entry: PathBuf,
}

impl BuildRequest {
    pub fn new(entry: impl Into<PathBuf>) -> Self {
        Self {
            entry: entry.into(),
        }
    }
}

/// 唯一构建会话入口。普通构建、增量构建和未来的 watch 构建应复用此类型。
pub struct BuildSession {
    bundler: IncrementalBundler,
    options: BuildOptions,
    lifetime: SessionLifetime,
    generation: u64,
    committed: Option<CommittedBuild>,
    planner: planner::Planner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionLifetime {
    Retained,
    OneShot,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Publication {
    Eager,
    Deferred,
    Http,
    HttpLazy,
    Files,
}

struct CommittedBuild {
    http: bool,
    lazy_maps: Option<crate::DeferredSourceMaps>,
    clean_hit: bool,
    generation: u64,
    entry: PathBuf,
    output: Arc<BuildOutput>,
    files_only: bool,
    deferred: Option<Arc<crate::DeferredChunk>>,
    eager_layout: Option<Arc<crate::DeferredChunk>>,
    recheck: Option<crate::incremental::Recheck>,
}

impl BuildSession {
    pub fn new(fs: Arc<dyn FileSystem>, options: BuildOptions) -> Self {
        let _progress = wake_common::progress::phase("session-prepare", String::new);
        let mut bundler = IncrementalBundler::new(fs);
        apply_options(&mut bundler, options.clone());
        bundler.enable_load_cache();
        bundler.fixed_output_options = true;
        Self {
            bundler,
            options,
            lifetime: SessionLifetime::Retained,
            generation: 0,
            committed: None,
            planner: Default::default(),
        }
    }

    /// Create a session for exactly one owned build.
    ///
    /// Unlike retained sessions, this path does not retain loader snapshots or commit an output
    /// for future generations. Call [`BuildSession::build_once`] to consume it.
    pub fn new_one_shot(fs: Arc<dyn FileSystem>, options: BuildOptions) -> Self {
        let _progress = wake_common::progress::phase("session-prepare", String::new);
        let mut bundler = IncrementalBundler::new_one_shot(fs);
        apply_options(&mut bundler, options.clone());
        Self {
            bundler,
            options,
            lifetime: SessionLifetime::OneShot,
            generation: 0,
            committed: None,
            planner: Default::default(),
        }
    }

    pub(super) fn build_worker_once(
        mut self,
        request: BuildRequest,
        cache_path: Option<PathBuf>,
    ) -> BuildOutput {
        self.bundler
            .set_browser_delivery(self.options.browser_delivery);
        if let Some(path) = cache_path {
            self.bundler.enable_worker_cache(path);
        }
        self.build_once(request)
    }

    /// Execute an owned one-shot build without committing and cloning its output.
    ///
    /// Taking `self` makes a second invocation impossible at the type level.
    ///
    /// ```compile_fail
    /// # use wake_bundler::{BuildRequest, BuildSession};
    /// # fn consume_twice(session: BuildSession) {
    /// let request = BuildRequest::new("src/index.js");
    /// let _ = session.build_once(request.clone());
    /// let _ = session.build_once(request);
    /// # }
    /// ```
    pub fn build_once(self, request: BuildRequest) -> BuildOutput {
        self.build_once_inner(request, None, None, false)
    }

    pub(crate) fn build_once_inner(
        mut self,
        request: BuildRequest,
        linked: Option<&mut Vec<crate::LinkedModule>>,
        publication: Option<&mut crate::incremental::PublicationStore>,
        files_only: bool,
    ) -> BuildOutput {
        assert_eq!(
            self.lifetime,
            SessionLifetime::OneShot,
            "build_once requires BuildSession::new_one_shot"
        );
        #[cfg(test)]
        ONE_SHOT_BUILDS.set(ONE_SHOT_BUILDS.get() + 1);
        let output =
            self.bundler
                .build_output(&request.entry, linked, publication, None, files_only);
        #[cfg(test)]
        ONE_SHOT_BODY_EMISSIONS.set(ONE_SHOT_BODY_EMISSIONS.get() + output.updated_module_count);
        output
    }

    /// 强制执行一次构建。适合一次性 build；推进 generation，且不会使用已提交产物短路。
    pub fn build(&mut self, request: BuildRequest) -> BuildOutput {
        self.assert_retained_api();
        self.invalidate_filesystem();
        self.rebuild_and_commit(request, None).clone()
    }

    /// Like `build`, but collect ephemeral module ranges in this pass. Single-file
    /// concatenation and failed builds have no attributable ranges.
    #[doc(hidden)]
    pub fn build_with_linked_modules(
        &mut self,
        request: BuildRequest,
    ) -> (BuildOutput, Vec<crate::LinkedModule>) {
        self.assert_retained_api();
        self.invalidate_filesystem();
        let mut linked = Vec::new();
        let output = self.rebuild_and_commit(request, Some(&mut linked)).clone();
        if output.has_errors() {
            linked.clear();
        }
        (output, linked)
    }

    pub fn build_entry(&mut self, entry: &Path) -> BuildOutput {
        self.build(BuildRequest::new(entry))
    }

    /// 构建当前 generation。同一入口且没有新的文件事件时直接复用最后一次完整产物。
    pub fn build_current(&mut self, request: BuildRequest) -> BuildOutput {
        self.build_current_ref(request).clone()
    }

    /// `build_current` 的零拷贝形式，供 watch/dev server 直接读取会话内已提交产物。
    pub fn build_current_ref(&mut self, request: BuildRequest) -> &BuildOutput {
        self.ensure_current(request, Publication::Eager);
        let committed = self.committed.as_mut().unwrap();
        if let Some(mut pending) = committed.deferred.take() {
            let output = Arc::make_mut(&mut committed.output);
            let chunk = output
                .chunks
                .iter_mut()
                .find(|c| c.chunk_id == pending.id())
                .unwrap();
            chunk.code = crate::DeferredChunk::eager_code(&mut pending);
            if chunk.is_entry {
                output.bundle = crate::DeferredChunk::eager_bundle(&chunk.code);
            }
            committed.eager_layout = Some(pending);
        }
        &committed.output
    }

    /// Immutable directory publication. Read every file from chunks/assets,
    /// including the entry. The compatibility bundle is intentionally empty.
    /// An outstanding writer can retain this generation across invalidations.
    #[doc(hidden)]
    pub fn build_files(&mut self, request: BuildRequest) -> Arc<BuildOutput> {
        self.ensure_current(request, Publication::Files);
        Arc::clone(&self.committed.as_ref().unwrap().output)
    }

    /// HTTP publication only. If present, the returned handle owns the code
    /// for its chunk (and bundle for chunk zero) until the first request.
    pub fn build_for_dev(
        &mut self,
        request: BuildRequest,
    ) -> (&BuildOutput, Option<Arc<crate::DeferredChunk>>) {
        self.ensure_current(request, Publication::Deferred);
        let committed = self.committed.as_ref().unwrap();
        (&committed.output, committed.deferred.clone())
    }

    /// The development server owns the stable bundle.js route. Only this
    /// publication may skip hashing a single deferred entry. Other requests
    /// retain their normal filenames, even within the same generation.
    pub fn build_for_dev_server(
        &mut self,
        request: BuildRequest,
    ) -> (&BuildOutput, Option<Arc<crate::DeferredChunk>>) {
        self.ensure_current(request, Publication::Http);
        let committed = self.committed.as_ref().unwrap();
        (&committed.output, committed.deferred.clone())
    }

    /// Publish immutable HTTP bytes. Active readers keep their generation alive.
    pub fn build_for_dev_server_shared(
        &mut self,
        request: BuildRequest,
    ) -> (Arc<BuildOutput>, Option<Arc<crate::DeferredChunk>>) {
        self.ensure_current(request, Publication::Http);
        let committed = self.committed.as_ref().unwrap();
        (Arc::clone(&committed.output), committed.deferred.clone())
    }

    /// HTTP publication with independently addressable, immutable source maps.
    /// Use `maps.get(chunk.chunk_id)` instead of `chunk.source_map`. Reading
    /// any map is safe after a subsequent build or after dropping the session.
    #[doc(hidden)]
    pub fn build_for_dev_server_lazy(
        &mut self,
        request: BuildRequest,
    ) -> (
        Arc<BuildOutput>,
        Option<Arc<crate::DeferredChunk>>,
        crate::DeferredSourceMaps,
    ) {
        self.ensure_current(request, Publication::HttpLazy);
        let committed = self.committed.as_ref().unwrap();
        (
            Arc::clone(&committed.output),
            committed.deferred.clone(),
            committed.lazy_maps.clone().unwrap(),
        )
    }

    fn ensure_current(&mut self, request: BuildRequest, publication: Publication) {
        self.assert_retained_api();
        if let Some(c) = &mut self.committed {
            c.clean_hit = c.generation == self.generation
                && c.entry == request.entry
                && c.files_only == (publication == Publication::Files)
                && c.http == matches!(publication, Publication::Http | Publication::HttpLazy)
                && c.lazy_maps.is_some() == (publication == Publication::HttpLazy);
            if c.clean_hit {
                // Do not touch the cold counters unless a caller requests them.
                return;
            }
        }
        self.prepare_report();
        if let Some(committed) = &mut self.committed
            && let Some(check) = committed.recheck.take()
            && committed.entry == request.entry
            && self.bundler.confirm_unchanged(check)
        {
            // The filesystem generation still advances together with the dev server.
            committed.generation = self.generation;
            if committed.output.updated_module_count != 0 {
                self.planner.detach_output(&committed.output);
                let output = Arc::make_mut(&mut committed.output);
                output.cached_module_count += output.updated_module_count;
                output.updated_module_count = 0;
            }
        }
        let needs_build = self.committed.as_ref().is_none_or(|committed| {
            committed.generation != self.generation
                || committed.entry != request.entry
                || committed.files_only != (publication == Publication::Files)
                || committed.http
                    != matches!(publication, Publication::Http | Publication::HttpLazy)
                || committed.lazy_maps.is_some() != (publication == Publication::HttpLazy)
        });
        if needs_build {
            self.commit_output(request, None, publication);
        } else {
            self.finish_report(false);
        }
    }

    fn rebuild_and_commit(
        &mut self,
        request: BuildRequest,
        linked: Option<&mut Vec<crate::LinkedModule>>,
    ) -> &BuildOutput {
        self.prepare_report();
        self.commit_output(request, linked, Publication::Eager)
    }

    fn prepare_report(&mut self) {
        self.verify_reported_siblings();
        let has_inputs = self.committed.is_some() || self.planner.inherited;
        self.planner.inherited = false;
        let (selected, reason) = self.planner.choose(has_inputs);
        if selected == ExecutionMode::Dense && !self.planner.rescan && has_inputs {
            self.bundler.invalidate_filesystem();
            if let Some(committed) = &mut self.committed {
                committed.recheck = None;
            }
        }
        self.planner.last = ExecutionReport {
            selected,
            reason,
            generation: self.generation,
            events: self.planner.events,
            loads: self.load_exec_count(),
            resolutions: self.resolve_exec_count(),
            tasks: self.task_exec_count(),
            ..Default::default()
        };
    }

    fn commit_output(
        &mut self,
        request: BuildRequest,
        linked: Option<&mut Vec<crate::LinkedModule>>,
        publication: Publication,
    ) -> &BuildOutput {
        let topology = self.topology_reuse_count();
        #[cfg(feature = "stage-profile")]
        let compile = std::time::Instant::now();

        let link = self.link_plan_reuse_count();
        let files_only = publication == Publication::Files;
        let http = matches!(publication, Publication::Http | Publication::HttpLazy);
        let defer = http || publication == Publication::Deferred;
        let lazy_maps = publication == Publication::HttpLazy;
        let _progress =
            wake_common::progress::phase("rebuild", || request.entry.display().to_string());
        let previous = self.committed.as_mut().and_then(|old| {
            // A deferred snapshot owns its pages but has no eager text to patch.
            // Its ID vector can still move to another deferred publication.
            let layout = if defer {
                old.deferred.as_ref().or(old.eager_layout.as_ref())
            } else {
                old.eager_layout.as_ref()
            }?;
            Some((layout, Arc::get_mut(&mut old.output)?))
        });
        let mut chunks = crate::incremental::SessionChunks {
            http,
            lazy_maps,
            defer,
            previous,
            layout: None,
        };
        let output = self.bundler.build_output(
            &request.entry,
            linked,
            None,
            (!files_only || !self.bundler.module_hot).then_some(&mut chunks),
            files_only,
        );
        #[cfg(feature = "stage-profile")]
        let publish = {
            crate::work::compile_ns(compile.elapsed().as_nanos() as usize);
            std::time::Instant::now()
        };

        let (deferred, eager_layout) = if defer {
            (chunks.layout, None)
        } else {
            (None, chunks.layout)
        };
        self.planner.observe_readers(self.committed.as_ref());
        self.committed = Some(CommittedBuild {
            http,
            lazy_maps: lazy_maps.then(|| {
                if output.has_errors() {
                    crate::DeferredSourceMaps::default()
                } else {
                    self.bundler.map_fragments.clone().unwrap_or_default()
                }
            }),
            clean_hit: false,
            generation: self.generation,
            entry: request.entry,
            output: Arc::new(output),
            files_only,
            deferred,
            eager_layout,
            recheck: None,
        });
        self.planner.last.reused_topology = self.topology_reuse_count() != topology;
        self.planner.last.reused_link_plan = self.link_plan_reuse_count() != link;
        self.finish_report(true);
        #[cfg(feature = "stage-profile")]
        crate::work::publish_ns(publish.elapsed().as_nanos() as usize);

        &self.committed.as_ref().expect("build committed").output
    }

    /// 提交一批文件系统变化，推进 generation 并使 resolver 路径缓存失效。
    pub fn invalidate_filesystem(&mut self) -> u64 {
        self.assert_retained_api();
        self.generation = self.generation.wrapping_add(1);
        self.planner.reported.pending.clear();
        self.mark_rescan();
        self.generation
    }

    fn mark_rescan(&mut self) {
        if let Some(committed) = &mut self.committed {
            committed.recheck = None;
        }
        self.planner.rescan = true;
        self.bundler.invalidate_filesystem();
    }

    fn verify_reported_siblings(&mut self) {
        if !self
            .bundler
            .verify_reported_siblings(&mut self.planner.reported)
        {
            self.planner.reported.rescans += 1;
            // The report already advanced our generation.
            self.mark_rescan();
        }
    }

    /// 提交 watcher 合并后的一批具体变更。
    ///
    /// `structural=true` 用于 create/remove/rename，会额外清空 resolver 路径缓存；
    /// 单纯 modify 只失效对应 loader 快照。
    pub fn invalidate_paths(&mut self, paths: &[PathBuf], structural: bool) -> u64 {
        self.assert_retained_api();
        self.planner.events = self.planner.events.saturating_add(paths.len());
        self.planner.structural |= structural;
        let check = self.bundler.invalidate_and_check(paths, structural);
        if let Some(committed) = &mut self.committed {
            // Coalesced batches cannot certify an earlier pending change.
            committed.recheck = check.filter(|_| {
                committed.generation == self.generation && committed.output.diagnostics.is_empty()
            });
        }
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    /// Application context only. Reports have no create/modify tags. A single
    /// path must be an ordinary file at its physical project path. Batches
    /// remain structural even if each script has a known loader snapshot.
    /// Alias verification runs against the next observed generation, before
    /// either rebuilding or copying loader snapshots into a candidate.
    #[doc(hidden)]
    pub fn invalidate_reported_paths(&mut self, paths: &[PathBuf]) -> u64 {
        use crate::incremental::ReportedFile;
        let known = match self
            .bundler
            .classify_reported_files(paths, &mut self.planner.reported)
        {
            ReportedFile::Ambiguous => {
                self.planner.reported.rescans += 1;
                self.planner.events = self.planner.events.saturating_add(paths.len());
                return self.invalidate_filesystem();
            }
            ReportedFile::Structural => false,
            ReportedFile::CurrentScript => self.committed.as_ref().is_some_and(|committed| {
                committed.generation == self.generation && committed.output.diagnostics.is_empty()
            }),
        };
        self.invalidate_paths(paths, !known)
    }

    /// Derive an isolated candidate against a new filesystem, with no committed output.
    ///
    /// `None` means authoritative Rescan: reread every source. `Some((paths, structural))`
    /// follows the same explicit-invalidation contract as `invalidate_paths`; callers must include
    /// all source and generated changes since this accepted session. Changed options cold-start.
    /// The candidate starts at generation zero and never mutates this session's input cells.
    pub fn fork(
        &mut self,
        fs: Arc<dyn FileSystem>,
        options: BuildOptions,
        changes: Option<(&[PathBuf], bool)>,
    ) -> Self {
        self.assert_retained_api();
        self.verify_reported_siblings();
        let mut candidate = Self::new(fs, options);
        candidate.set_execution_mode(self.planner.mode);
        candidate.set_memory_budget(self.planner.memory_budget);
        candidate.set_optimizer_budget(self.bundler.optimizer_budget);
        if candidate.options == self.options
            && candidate.bundler.inherit_compilation(&mut self.bundler)
        {
            candidate.planner.inherited = self.committed.is_some() || self.planner.inherited;
            candidate.planner.pressure = self.planner.pressure;
            candidate.planner.budget_floor = self.planner.budget_floor;
            candidate.planner.reentry_bytes = self.planner.reentry_bytes;
            match changes {
                None => {
                    candidate.planner.rescan = true;
                    candidate.bundler.invalidate_filesystem();
                }
                Some((paths, structural)) => {
                    candidate.planner.events = paths.len();
                    candidate.planner.structural = structural;
                    candidate.bundler.invalidate_paths(paths, structural);
                }
            }
        }
        candidate
    }

    /// Return the exact decorated filesystem used by this compilation session.
    ///
    /// Product coordinators use this read-only capability when a sibling artifact must observe
    /// the same path projection and generation query cache as the runtime build.
    pub fn file_system_view(&self) -> Arc<dyn FileSystem> {
        self.bundler.file_system_view()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn task_exec_count(&self) -> u64 {
        self.bundler.task_exec_count()
    }

    pub fn load_exec_count(&self) -> u64 {
        self.bundler.load_exec_count()
    }

    pub fn resolve_exec_count(&self) -> u64 {
        self.bundler.resolve_exec_count()
    }

    pub fn topology_reuse_count(&self) -> u64 {
        self.bundler.topology_reuse_count()
    }

    pub fn link_plan_reuse_count(&self) -> u64 {
        self.bundler.link_plan_reuse_count()
    }

    fn assert_retained_api(&self) {
        assert_ne!(
            self.lifetime,
            SessionLifetime::OneShot,
            "one-shot sessions must be consumed with BuildSession::build_once"
        );
    }
}

fn apply_options(bundler: &mut IncrementalBundler, options: BuildOptions) {
    let BuildOptions {
        project_root,
        resolve,
        platform,
        module_format,
        external_packages,
        define,
        extract_css,
        asset_inline_limit,
        public_path,
        minify,
        dead_module_elimination,
        source_map,
        module_hot,
        css_in_js,
        auto_import_style,
        drop_console,
        drop_debugger,
        tree_shaking,
        code_splitting,
        experimental_isolated_chunks,
        browser_delivery,
        content_hash,
        entry_chunk_name,
        single_chunk_content_hash,
        persistent_cache,
        worker_cache_dir,
        typescript_files,
        jsx,
        federation,
        target_env,
    } = options;
    bundler.typescript_files = typescript_files;
    if code_splitting
        && platform == BuildPlatform::Browser
        && module_format == ModuleFormat::Iife
        && federation == FederationBuildPlan::default()
    {
        bundler.module_hot = module_hot && !experimental_isolated_chunks && !minify;
        if experimental_isolated_chunks {
            bundler.enable_isolated_chunks();
        }
        bundler.set_browser_delivery(browser_delivery);
    }
    let FederationBuildPlan {
        remotes,
        shared,
        shared_fallback_roots,
        entry_export,
        expose_roots,
    } = federation;

    if let Some(root) = project_root {
        bundler.set_project_root(root);
    }
    bundler
        .set_resolve_options(resolve)
        .set_platform(platform)
        .set_module_format(module_format)
        .set_external_packages(external_packages)
        .set_federation_remotes(remotes)
        .set_federation_shared(shared)
        .set_federation_shared_fallback_roots(shared_fallback_roots)
        .set_federation_expose_roots(expose_roots)
        .set_define(define)
        .set_asset_inline_limit(asset_inline_limit)
        .set_public_path(public_path)
        .set_content_hash(content_hash)
        .set_script_options(jsx.development, jsx.import_source, jsx.script);
    bundler.set_target_env(target_env);

    if let Some(entry_export) = entry_export {
        match entry_export {
            FederationEntryExport::PageScoped { container, expose } => {
                bundler.set_federation_entry_export(container, expose);
            }
            FederationEntryExport::BuildScoped { container, expose } => {
                bundler.set_federation_build_scoped_entry_export(container, expose);
            }
            FederationEntryExport::ComponentFactories => {
                bundler.enable_component_factories();
            }
            FederationEntryExport::ComponentDiscovery => bundler.enable_component_discovery(),
        }
    }
    if let Some(name) = entry_chunk_name {
        bundler.set_entry_chunk_name(name);
    }
    if single_chunk_content_hash {
        bundler.enable_single_chunk_content_hash();
    }
    if extract_css {
        bundler.enable_css_extraction();
    }
    if minify {
        bundler.enable_minify();
    }
    if dead_module_elimination {
        bundler.enable_dead_module_elimination();
    }
    if source_map {
        bundler.enable_sourcemap();
    }
    bundler.set_auto_import_style(auto_import_style);
    if css_in_js {
        bundler.enable_css_in_js();
    }
    if drop_console {
        bundler.enable_drop_console();
    }
    if drop_debugger {
        bundler.enable_drop_debugger();
    }
    if tree_shaking {
        bundler.enable_tree_shaking();
    }
    if code_splitting {
        bundler.enable_code_splitting();
    }
    if let Some(path) = persistent_cache {
        bundler.enable_persistent_cache(path);
    }
    bundler.set_worker_cache_dir(worker_cache_dir);
}

#[cfg(test)]
mod tests;
