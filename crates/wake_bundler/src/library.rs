//! Format-neutral module graph used by Wake's component-library pipeline.
//!
//! This module deliberately does not reuse the application bundler's CommonJS module table. A
//! runtime dependency is either an internal source module or a bare external. An external may also
//! point at an analysis-only module; that target is available to static CSS evaluation but is never
//! emitted or promoted into the runtime graph.

mod aot;

use crate::css_metadata;

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use wake_common::{FileSystem, FxHashMap, FxHashSet, OsFileSystem, fs::normalize};
use wake_compiler_core::{
    CompilerBackend, LifetimeMode, MapMode, ModuleFinalizeFacts, ModuleRequest, OptimizeLinkFacts,
    OptimizeOptions, ParseInput, ParsedModule, TransformEdits,
};
use wake_ecma_ast::SourceType;
pub use wake_ecma_codegen::PreserveModuleFormat;
use wake_resolver::{ModuleIdentity, ResolutionEnvironment, ResolveOptions};
use wake_transform::Transform;
pub use wake_transform_auto_import_style::style_path;
use wake_transform_css_in_js::{CssInJs, ScopeTarget, static_scope};

/// Compile a typed module once, even if many public entries import it.
#[derive(Default)]
pub struct LibraryModules {
    pub jsx: crate::JsxOptions,
    compiler: CompilerBackend,
    sources: FxHashMap<PathBuf, aot::Module>,
}

impl LibraryModules {
    pub fn compile(
        &mut self,
        path: &Path,
        source: &str,
        formats: &[PreserveModuleFormat],
        outputs: &std::collections::BTreeSet<PathBuf>,
        node_default: Option<bool>,
    ) -> Result<Vec<String>, String> {
        let (hashbang, body) = if source.starts_with("#!") {
            source.split_at(source.find('\n').map_or(source.len(), |n| n + 1))
        } else {
            ("", source)
        };
        let parsed = self
            .compiler
            .parse_module(
                ParseInput::new(body, source_type(path)?)
                    .with_script(self.jsx.script.clone())
                    .with_jsx(
                        &self.jsx.import_source,
                        self.jsx.development,
                        &path.to_string_lossy(),
                    ),
            )
            .map_err(|error| error.to_string())?;
        if parsed.has_errors() {
            return Err(parsed
                .diagnostics()
                .iter()
                .map(|d| d.message())
                .collect::<Vec<_>>()
                .join("; "));
        }
        let mut code = Vec::new();
        for format in formats {
            if *format == PreserveModuleFormat::EsModule
                && let Some(default) = node_default
            {
                code.push(self.node_facade(path, &parsed, default)?);
                continue;
            }
            let mut options = match format {
                PreserveModuleFormat::EsModule => OptimizeOptions::preserve_esm(),
                PreserveModuleFormat::CommonJs if parsed.has_top_level_await() => {
                    return Err("CommonJS library output does not support top-level await".into());
                }
                PreserveModuleFormat::CommonJs => OptimizeOptions::preserve_commonjs(),
            };
            options.module_name = Some(path_to_slash(path));
            let optimized = self
                .compiler
                .optimize_module(
                    &parsed,
                    &options,
                    &OptimizeLinkFacts::default(),
                    &TransformEdits::default(),
                    LifetimeMode::OneShot,
                )
                .map_err(|e| e.message().to_owned())?;
            let mut facts = ModuleFinalizeFacts::default();
            facts.set_no_esmodule(true);
            for request in optimized.retained_requests() {
                let name = &request.specifier;
                if is_bare_specifier(name) {
                    continue;
                }
                let parent = path.parent().unwrap_or(Path::new(""));
                let target = normalize(&parent.join(name));
                let mut output = target.clone();
                if target.extension().is_some_and(|ext| ext == "js") {
                    let esm = target.with_extension("mjs");
                    output = if *format == PreserveModuleFormat::EsModule && outputs.contains(&esm)
                    {
                        esm
                    } else {
                        target.with_extension("cjs")
                    };
                }
                if !outputs.contains(&output) {
                    return Err(format!("missing library output for request `{name}`"));
                }
                facts.rewrite_request(name, request.kind, relative_specifier(parent, &output));
            }
            let emission = self
                .compiler
                .emit_module(&optimized, &facts, MapMode::None)
                .map_err(|e| e.message().to_owned())?;
            code.push(format!("{hashbang}{}\n", emission.into_code().trim_end()));
        }
        self.sources.insert(
            path.to_owned(),
            aot::Module::collect(&self.compiler, &parsed),
        );
        Ok(code)
    }

    /// The exact-file layout has no entry point. Validate cross-module
    /// contracts after the last input and before committing any output.
    pub fn validate(self) -> Result<(), String> {
        aot::validate(self.sources, |path, specifier| {
            let target = normalize(&path.parent()?.join(specifier));
            Some(target.with_extension("ts"))
        })
    }

    // Both entry points must share constructors, weak maps and the same native addon.
    // Derive the facade from parser-owned bindings, never by loading the user's module.
    fn node_facade(
        &self,
        path: &Path,
        parsed: &ParsedModule,
        default: bool,
    ) -> Result<String, String> {
        let interner = self.compiler.interner();
        let info = parsed
            .ast()
            .with_ast(|program| wake_graph::collect_module_liveness(program, interner));
        if !info.reexport_star.is_empty() {
            return Err("Node facades require explicit named exports".into());
        }
        let mut names = info
            .exports
            .iter()
            .map(|(name, _)| *name)
            .chain(info.ns_reexports.iter().map(|(name, _)| *name))
            .chain(info.reexport_named.iter().map(|(name, _, _)| *name))
            .map(|name| interner.resolve(name))
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        let file = path.with_extension("cjs");
        let name = file
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid Node module path")?;
        let specifier = serde_json::to_string(&format!("./{name}")).map_err(|e| e.to_string())?;
        let mut code = format!("import api from {specifier};\n");
        for (index, name) in names.iter().enumerate() {
            if name == "default" {
                return Err("Node facades require named exports, not an explicit default".into());
            }
            let quoted = serde_json::to_string(name).map_err(|e| e.to_string())?;
            code.push_str(&format!(
                "const binding{index} = api[{quoted}];\nexport {{ binding{index} as {quoted} }};\n"
            ));
        }
        if default {
            code.push_str("export default api;\n");
        }
        Ok(code)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryDependencyTarget {
    Internal(u32),
    External {
        specifier: String,
        analysis_target: Option<u32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryDependency {
    pub specifier: String,
    pub target: LibraryDependencyTarget,
}

struct LibraryModule {
    path: PathBuf,
    runtime: bool,
    dependencies: Vec<LibraryDependency>,
    parsed: ParsedModule,
    css_metadata: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryOutputModule {
    pub id: u32,
    pub source: PathBuf,
    pub file_name: String,
    pub code: String,
    pub css: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryJavaScriptOutput {
    pub entry: String,
    pub modules: Vec<LibraryOutputModule>,
    pub css_metadata: Option<String>,
    pub runtime_module_count: usize,
    pub analysis_module_count: usize,
}

#[derive(Clone, Debug)]
pub struct LibraryGraphOptions {
    pub jsx: crate::JsxOptions,
    pub project_root: PathBuf,
    pub entry: PathBuf,
    /// Bare package names that static evaluation is allowed to inspect. They remain runtime
    /// externals even when resolution succeeds.
    pub analysis_packages: Vec<String>,
    pub resolve: ResolveOptions,
}

impl LibraryGraphOptions {
    pub fn new(project_root: impl Into<PathBuf>, entry: impl Into<PathBuf>) -> Self {
        Self {
            jsx: Default::default(),
            project_root: project_root.into(),
            entry: entry.into(),
            analysis_packages: Vec::new(),
            resolve: ResolveOptions::default(),
        }
    }
}

struct LibraryStyles {
    modules: FxHashMap<u32, wake_transform_css_in_js::CssOutput>,
    exports: FxHashMap<u32, wake_css_in_js::StaticExports>,
}

pub struct LibraryGraph {
    root: PathBuf,
    package_name: String,
    class_prefix: String,
    entry_id: u32,
    compiler: CompilerBackend,
    modules: FxHashMap<u32, LibraryModule>,
    styles: std::sync::OnceLock<LibraryStyles>,
}

impl LibraryGraph {
    pub fn scan(options: LibraryGraphOptions) -> Result<Self, String> {
        let root = normalize(&options.project_root);
        let package_identity = read_package_name(&root)?;
        let package_scope = package_identity
            .strip_prefix('@')
            .and_then(|name| name.split_once('/').map(|(scope, _)| format!("@{scope}/")));
        let class_prefix = package_identity
            .rsplit('/')
            .next()
            .unwrap_or(&package_identity)
            .chars()
            .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
            .collect::<String>()
            .to_ascii_lowercase();
        if class_prefix.is_empty() {
            return Err(format!(
                "package name `{package_identity}` cannot produce a CSS class prefix"
            ));
        }
        let entry = if options.entry.is_absolute() {
            normalize(&options.entry)
        } else {
            normalize(&root.join(&options.entry))
        };
        if !entry.starts_with(&root) {
            return Err(format!(
                "library entry must stay inside project root: {}",
                entry.display()
            ));
        }

        let os: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
        let environment = ResolutionEnvironment::with_options(os, options.resolve);
        let fs = environment.file_system();
        let resolver = environment.resolver();

        let analysis_packages: FxHashSet<String> = options.analysis_packages.into_iter().collect();
        let compiler = CompilerBackend::new();
        let entry_identity = resolver.module_identity(&entry);
        let mut identities = FxHashMap::default();
        identities.insert(entry_identity, 0);
        let mut next_id = 1u32;
        let mut manifests = css_metadata::Manifests::default();
        let mut modules: FxHashMap<u32, LibraryModule> = FxHashMap::default();
        let mut requested_runtime = FxHashSet::default();
        requested_runtime.insert(0);
        let mut queue = VecDeque::from([(0u32, entry, true)]);

        while let Some((id, path, runtime_request)) = queue.pop_front() {
            if modules.contains_key(&id) {
                let promote_targets = {
                    let module = modules.get_mut(&id).expect("checked above");
                    if runtime_request && !module.runtime {
                        module.runtime = true;
                        module
                            .dependencies
                            .iter()
                            .filter_map(|dependency| match dependency.target {
                                LibraryDependencyTarget::Internal(target) => Some(target),
                                LibraryDependencyTarget::External { .. } => None,
                            })
                            .collect::<Vec<_>>()
                    } else {
                        Vec::new()
                    }
                };
                for target in promote_targets {
                    if requested_runtime.insert(target) {
                        let target_path = modules
                            .get(&target)
                            .map(|module| module.path.clone())
                            .ok_or_else(|| format!("missing module {target}"))?;
                        queue.push_back((target, target_path, true));
                    }
                }
                continue;
            }

            let source = fs
                .read_to_string(&path)
                .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
            let source_type = source_type(&path)?;
            let parsed = compiler
                .parse_module(
                    ParseInput::new(&source, source_type)
                        .with_script(options.jsx.script.clone())
                        .with_jsx(
                            &options.jsx.import_source,
                            options.jsx.development,
                            &path.to_string_lossy(),
                        ),
                )
                .map_err(|error| format!("cannot parse `{}`: {}", path.display(), error))?;
            if parsed.has_errors() {
                let messages = parsed
                    .diagnostics()
                    .iter()
                    .map(|diagnostic| diagnostic.message())
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(format!("cannot parse `{}`: {messages}", path.display()));
            }

            let issuer = path.parent().unwrap_or(&root);
            let mut dependencies = Vec::with_capacity(parsed.dependencies().len());
            for dependency in parsed.dependencies() {
                let specifier = dependency.specifier().to_owned();
                if is_bare_specifier(&specifier) {
                    let package = bare_package_name(&specifier);
                    let same_workspace_scope = package_scope
                        .as_deref()
                        .is_some_and(|scope| package.starts_with(scope));
                    let analysis_target = if !wake_css_in_js::is_css_in_js_source(package) {
                        resolver
                            .resolve_module(&specifier, issuer)
                            .ok()
                            .filter(|resolved| {
                                same_workspace_scope
                                    || analysis_packages.contains(package)
                                    || css_metadata::path(&resolved.path)
                                        .is_some_and(|path| fs.is_file(&path))
                            })
                            .filter(|resolved| !crate::loader::is_css_path(&resolved.path))
                            .map(|resolved| {
                                assign_module(
                                    resolved.identity,
                                    resolved.path,
                                    false,
                                    &mut identities,
                                    &mut next_id,
                                    &mut queue,
                                    &mut requested_runtime,
                                )
                            })
                    } else {
                        None
                    };
                    dependencies.push(LibraryDependency {
                        specifier: specifier.clone(),
                        target: LibraryDependencyTarget::External {
                            specifier,
                            analysis_target,
                        },
                    });
                    continue;
                }

                let resolved = resolver
                    .resolve_module(&specifier, issuer)
                    .map_err(|error| {
                        format!(
                            "cannot resolve `{specifier}` from `{}`: {error:?}",
                            path.display()
                        )
                    })?;
                // External modules are scanned only for static JS values. Their styles
                // belong to the consuming application, never to this library.
                if !runtime_request && crate::loader::is_css_path(&resolved.path) {
                    continue;
                }
                if runtime_request && !resolved.path.starts_with(&root) {
                    return Err(format!(
                        "relative library dependency escapes project root: {}",
                        resolved.path.display()
                    ));
                }
                let target = assign_module(
                    resolved.identity,
                    resolved.path,
                    runtime_request,
                    &mut identities,
                    &mut next_id,
                    &mut queue,
                    &mut requested_runtime,
                );
                dependencies.push(LibraryDependency {
                    specifier,
                    target: LibraryDependencyTarget::Internal(target),
                });
            }

            modules.insert(
                id,
                LibraryModule {
                    css_metadata: if runtime_request {
                        None
                    } else {
                        manifests.read(fs.as_ref(), &path).cloned()
                    },
                    path,
                    runtime: runtime_request,
                    dependencies,
                    parsed,
                },
            );
        }

        // A module can first be reached for analysis and later be promoted by a runtime edge. The
        // queued promotion above propagates through its already-scanned internal dependencies.
        for id in requested_runtime {
            if let Some(module) = modules.get_mut(&id) {
                module.runtime = true;
            }
        }

        let runtime = modules.values().filter(|module| module.runtime);
        if runtime
            .clone()
            .any(|m| m.dependencies.iter().any(|d| d.specifier == aot::CORE))
        {
            let by_path: FxHashMap<_, _> = runtime.clone().map(|m| (m.path.as_path(), m)).collect();
            aot::validate(
                runtime
                    .map(|m| (m.path.clone(), aot::Module::collect(&compiler, &m.parsed)))
                    .collect(),
                |path, specifier| {
                    let edge = by_path
                        .get(path)?
                        .dependencies
                        .iter()
                        .find(|edge| edge.specifier == specifier)?;
                    match edge.target {
                        LibraryDependencyTarget::Internal(id) => Some(modules[&id].path.clone()),
                        LibraryDependencyTarget::External { .. } => None,
                    }
                },
            )?;
        }
        Ok(Self {
            root,
            package_name: package_identity,
            class_prefix,
            entry_id: 0,
            styles: Default::default(),
            compiler,
            modules,
        })
    }

    pub fn dependency(&self, module_id: u32, specifier: &str) -> Option<&LibraryDependency> {
        self.modules
            .get(&module_id)?
            .dependencies
            .iter()
            .find(|dependency| dependency.specifier == specifier)
    }

    pub fn emit(&self, format: PreserveModuleFormat) -> Result<LibraryJavaScriptOutput, String> {
        if format == PreserveModuleFormat::CommonJs
            && self
                .modules
                .values()
                .any(|module| module.runtime && module.parsed.has_top_level_await())
        {
            return Err(
                "CommonJS library output does not support modules with top-level await".to_string(),
            );
        }
        let extension = match format {
            PreserveModuleFormat::EsModule => "mjs",
            PreserveModuleFormat::CommonJs => "cjs",
        };
        let mut output_paths = FxHashMap::default();
        let mut destinations = FxHashSet::default();
        for (&id, module) in &self.modules {
            if !module.runtime {
                continue;
            }
            let output = if id == self.entry_id {
                PathBuf::from(format!("index.{extension}"))
            } else {
                let relative = module.path.strip_prefix(&self.root).map_err(|_| {
                    format!(
                        "runtime module escapes project root: {}",
                        module.path.display()
                    )
                })?;
                let mut output = PathBuf::from("_wake").join(relative);
                output.set_extension(extension);
                output
            };
            if !destinations.insert(output.clone()) {
                return Err(format!(
                    "duplicate library module output: {}",
                    output.display()
                ));
            }
            output_paths.insert(id, output);
        }

        let mut ids = output_paths.keys().copied().collect::<Vec<_>>();
        ids.sort_unstable();
        // CSS names and edits must describe the same source in both formats.
        let styles = self.styles.get_or_init(|| {
            let (scopes, exports) = self.css_scopes();
            let modules = ids
                .iter()
                .map(|&id| {
                    let module = &self.modules[&id];
                    let seed = self.css_seed(&module.path);
                    let empty = wake_css_in_js::value::Scope::default();
                    let style = module.parsed.ast().with_ast(|program| {
                        CssInJs::Library {
                            seed: &seed,
                            imported: scopes.get(&id).unwrap_or(&empty),
                            source: module.parsed.source(),
                            class_prefix: &self.class_prefix,
                        }
                        .transform(program, self.compiler.interner())
                    });
                    (id, style)
                })
                .collect();
            LibraryStyles { modules, exports }
        });
        let mut output = Vec::with_capacity(ids.len());

        for id in ids {
            let module = &self.modules[&id];
            let file_name = &output_paths[&id];
            let rewriter = GraphSpecifierRewriter {
                module,
                current_output: file_name,
                output_paths: &output_paths,
                lower_dynamic_import_to_require: format == PreserveModuleFormat::CommonJs,
            };
            let transformed = &styles.modules[&id];
            if transformed
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.is_error())
            {
                let messages = transformed
                    .diagnostics
                    .iter()
                    .map(|diagnostic| diagnostic.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(format!(
                    "cannot statically compile CSS in `{}`: {messages}",
                    module.path.display()
                ));
            }
            let css = transformed
                .style
                .as_ref()
                .filter(|style| !style.trim().is_empty())
                .cloned()
                .map(|mut css| {
                    wake_css::deduplicate_rules(&mut css);
                    css
                });
            let mut optimize_options = match format {
                PreserveModuleFormat::EsModule => OptimizeOptions::preserve_esm(),
                PreserveModuleFormat::CommonJs => OptimizeOptions::preserve_commonjs(),
            };
            optimize_options.module_name = Some(path_to_slash(&module.path));
            let optimized = self
                .compiler
                .optimize_module(
                    &module.parsed,
                    &optimize_options,
                    &OptimizeLinkFacts::default(),
                    &transformed.edits,
                    LifetimeMode::OneShot,
                )
                .map_err(|error| error.message().to_owned())?;
            let facts = rewriter.finalize_facts(optimized.retained_requests());
            let mut code = self
                .compiler
                // LibraryJavaScriptOutput has no detached map field; keep its existing
                // zero-map contract instead of collecting and discarding mappings.
                .emit_module(&optimized, &facts, MapMode::None)
                .map(|emission| emission.into_code())
                .map_err(|error| error.message().to_owned())?;
            // Preserve evaluation of statically consumed providers across
            // publication. CommonJS already preserves the require call.
            if format == PreserveModuleFormat::EsModule {
                for provider in &transformed.style_providers {
                    let target = rewriter
                        .rewrite(provider)
                        .unwrap_or_else(|| provider.clone());
                    code.push_str("\nimport ");
                    code.push_str(&serde_json::to_string(&target).expect("UTF-8 specifier"));
                    code.push_str(";\n");
                }
            }

            output.push(LibraryOutputModule {
                id,
                source: module.path.clone(),
                file_name: path_to_slash(file_name),
                css,
                code,
            });
        }

        Ok(LibraryJavaScriptOutput {
            entry: format!("index.{extension}"),
            css_metadata: css_metadata::encode(self.entry_id, &output, &styles.exports),
            runtime_module_count: output.len(),
            analysis_module_count: self.modules.len().saturating_sub(output.len()),
            modules: output,
        })
    }

    fn css_scopes(
        &self,
    ) -> (
        FxHashMap<u32, wake_css_in_js::value::Scope>,
        FxHashMap<u32, wake_css_in_js::StaticExports>,
    ) {
        let mut order = Vec::with_capacity(self.modules.len());
        let mut state = FxHashMap::default();
        let mut roots = self.modules.keys().copied().collect::<Vec<_>>();
        roots.sort_unstable();
        for root in roots {
            let mut stack = vec![(root, false)];
            while let Some((id, expanded)) = stack.pop() {
                if expanded {
                    if state.insert(id, 1u8) != Some(1) {
                        order.push(id);
                    }
                    continue;
                }
                if state.contains_key(&id) {
                    continue;
                }
                state.insert(id, 0u8);
                stack.push((id, true));
                if let Some(module) = self.modules.get(&id) {
                    for dependency in &module.dependencies {
                        if let Some(target) = dependency_analysis_target(dependency)
                            && !state.contains_key(&target)
                        {
                            stack.push((target, false));
                        }
                    }
                }
            }
        }

        let mut opaque = Vec::new();
        for module in self.modules.values() {
            let escapes = module
                .parsed
                .ast()
                .with_ast(|p| wake_css_in_js::value::escaping_imports(p, self.compiler.interner()));
            opaque.extend(
                module
                    .dependencies
                    .iter()
                    .filter(|dep| escapes.contains(&dep.specifier))
                    .filter_map(dependency_analysis_target),
            );
        }
        let blocked = wake_transform_css_in_js::blocked_providers(opaque, |id, pending| {
            pending.extend(
                self.modules[&id]
                    .dependencies
                    .iter()
                    .filter_map(dependency_analysis_target),
            );
        });
        let mut exports_of: FxHashMap<u32, wake_css_in_js::StaticExports> = FxHashMap::default();
        let mut scopes = FxHashMap::default();
        for id in order {
            let module = &self.modules[&id];
            let seed = self.css_seed(&module.path);
            let target = ScopeTarget::Library {
                class_prefix: &self.class_prefix,
            };
            let (scope, mut exports) = module.parsed.ast().with_ast(|program| {
                static_scope(
                    program,
                    self.compiler.interner(),
                    &seed,
                    target,
                    |specifier| {
                        let dep = module
                            .dependencies
                            .iter()
                            .find(|dep| dep.specifier == specifier)?;
                        exports_of.get(&dependency_analysis_target(dep)?)
                    },
                )
            });
            if let Some(metadata) = &module.css_metadata {
                css_metadata::restore(&mut exports, metadata);
            }
            wake_transform_css_in_js::check_exports(&mut exports, blocked.contains(&id));
            exports_of.insert(id, exports);
            scopes.insert(id, scope);
        }
        (scopes, exports_of)
    }

    fn css_seed(&self, path: &Path) -> String {
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        format!("{}/{}", self.package_name, path_to_slash(relative))
    }
}

fn dependency_analysis_target(dependency: &LibraryDependency) -> Option<u32> {
    match dependency.target {
        LibraryDependencyTarget::Internal(target) => Some(target),
        LibraryDependencyTarget::External {
            analysis_target, ..
        } => analysis_target,
    }
}

fn assign_module(
    identity: ModuleIdentity,
    path: PathBuf,
    runtime: bool,
    identities: &mut FxHashMap<ModuleIdentity, u32>,
    next_id: &mut u32,
    queue: &mut VecDeque<(u32, PathBuf, bool)>,
    requested_runtime: &mut FxHashSet<u32>,
) -> u32 {
    if let Some(&id) = identities.get(&identity) {
        if runtime && requested_runtime.insert(id) {
            queue.push_back((id, path, true));
        }
        return id;
    }
    let id = *next_id;
    *next_id += 1;
    identities.insert(identity, id);
    if runtime {
        requested_runtime.insert(id);
    }
    queue.push_back((id, path, runtime));
    id
}

struct GraphSpecifierRewriter<'a> {
    module: &'a LibraryModule,
    current_output: &'a Path,
    output_paths: &'a FxHashMap<u32, PathBuf>,
    lower_dynamic_import_to_require: bool,
}

impl GraphSpecifierRewriter<'_> {
    fn rewrite(&self, specifier: &str) -> Option<String> {
        let dependency = self
            .module
            .dependencies
            .iter()
            .find(|dependency| dependency.specifier == specifier)?;
        let LibraryDependencyTarget::Internal(target) = dependency.target else {
            return None;
        };
        let target = self.output_paths.get(&target)?;
        Some(relative_specifier(
            self.current_output.parent().unwrap_or(Path::new("")),
            target,
        ))
    }

    fn finalize_facts(&self, retained_requests: &[ModuleRequest]) -> ModuleFinalizeFacts {
        let mut facts = ModuleFinalizeFacts::default();
        for request in retained_requests {
            let Some(rewritten) = self.rewrite(&request.specifier) else {
                continue;
            };
            facts.rewrite_request(&request.specifier, request.kind, rewritten);
        }
        facts.set_lower_external_dynamic_to_require(self.lower_dynamic_import_to_require);
        facts
    }
}

fn relative_specifier(from: &Path, to: &Path) -> String {
    let from = from.components().collect::<Vec<_>>();
    let to = to.components().collect::<Vec<_>>();
    let common = from
        .iter()
        .zip(&to)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for _ in common..from.len() {
        relative.push("..");
    }
    for component in &to[common..] {
        relative.push(component.as_os_str());
    }
    let relative = path_to_slash(&relative);
    if relative.starts_with('.') {
        relative
    } else {
        format!("./{relative}")
    }
}

fn source_type(path: &Path) -> Result<SourceType, String> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "ts" | "mts" | "cts" => Ok(SourceType::TypeScript),
        "tsx" => Ok(SourceType::Tsx),
        "jsx" => Ok(SourceType::Jsx),
        "cjs" => Ok(SourceType::Script),
        "js" | "mjs" => Ok(SourceType::Module),
        extension => Err(format!(
            "unsupported library module extension `{extension}`: {}",
            path.display()
        )),
    }
}

fn is_bare_specifier(specifier: &str) -> bool {
    !specifier.starts_with('.')
        && !specifier.starts_with('/')
        && !Path::new(specifier).is_absolute()
        && !matches!(
            Path::new(specifier).components().next(),
            Some(Component::Prefix(_)) | Some(Component::RootDir)
        )
}

fn bare_package_name(specifier: &str) -> &str {
    if specifier.starts_with('@') {
        specifier
            .match_indices('/')
            .nth(1)
            .map(|(index, _)| &specifier[..index])
            .unwrap_or(specifier)
    } else {
        specifier
            .split_once('/')
            .map(|(package, _)| package)
            .unwrap_or(specifier)
    }
}

fn path_to_slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn read_package_name(root: &Path) -> Result<String, String> {
    let path = root.join("package.json");
    let source = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&source)
        .map_err(|error| format!("cannot parse `{}`: {error}", path.display()))?;
    value
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("`{}` must contain a package name", path.display()))
}

#[cfg(test)]
mod tests;
