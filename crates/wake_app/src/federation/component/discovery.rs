//! Discovery consumes the same parser and resolution edges as the browser build.
//! Only recognized libraries cross a mount boundary. Never serialize an installation path.
use super::*;
use wake_bundler::{ComponentDependency, ComponentPlan};
use wake_federation_contract::SharedConfig;
use wake_resolver::Resolver;

const AOT: &str = "@crab-dev/aot-dom";
const JSX: &str = "@crab-dev/aot-dom/jsx-runtime";

pub(super) type Plan = BTreeMap<String, SharedDescriptor>;

fn preset(name: &str) -> bool {
    matches!(name, AOT | "dayjs" | "date-fns" | "lodash" | "lodash-es")
        // Token contracts are compile-time inputs to CSS extraction.
        // Keep the whole palette/semantic closure available to the evaluator.
        || name.starts_with("@crab-dev/rc-") && !name.starts_with("@crab-dev/rc-token-")
            && name != "@crab-dev/rc-realm"
}

fn package_root(path: &Path, subpath: &str) -> Result<PathBuf, WakeError> {
    path.ancestors()
        .nth(Path::new(subpath).components().count())
        .map(Path::to_owned)
        .ok_or_else(|| invalid("invalid package entry"))
}

pub(super) struct Planner<'a> {
    base: BundlerBuildOptions,
    prepared: &'a PreparedBuild,
    policy: &'a wire::Sharing,
    fs: Arc<dyn FileSystem>,
    resolver: Arc<Resolver>,
    variant: String,
    plan: Plan,
    roots: BTreeMap<String, PathBuf>,
    metadata: BTreeMap<PathBuf, serde_json::Value>,
    private: BTreeSet<PathBuf>,
}

impl Planner<'_> {
    fn metadata(&mut self, root: &Path) -> Result<&serde_json::Value, WakeError> {
        if !self.metadata.contains_key(root) {
            let path = root.join("package.json");
            let bytes = self
                .fs
                .read(&path)
                .map_err(|e| invalid(e.to_string()).at(&path))?;
            let json =
                serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()).at(&path))?;
            self.metadata.insert(root.to_owned(), json);
        }
        Ok(&self.metadata[root])
    }

    fn peers(&mut self, root: &Path, stack: &mut BTreeSet<PathBuf>) -> Result<String, WakeError> {
        if !stack.insert(root.to_owned()) {
            return Ok("cycle".into());
        }
        let names = self.metadata(root)?["peerDependencies"]
            .as_object()
            .map(|peers| peers.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut keys = BTreeMap::new();
        for name in names {
            let value = if let Ok(path) = self.resolver.resolve_package_root(&name, root) {
                let package = self.metadata(&path)?;
                let identity = (package["name"].clone(), package["version"].clone());
                serde_json::json!([identity, self.peers(&path, stack)?])
            } else {
                serde_json::Value::Null
            };
            keys.insert(name, value);
        }
        stack.remove(root);
        Ok(if keys.is_empty() {
            "default".into()
        } else {
            format!(
                "factory-peers:{}",
                &digest_bytes(&serde_json::to_vec(&keys).unwrap()).0[..32]
            )
        })
    }

    fn consider(
        &mut self,
        edge: &ComponentDependency,
        scope: &str,
        paired: bool,
    ) -> Result<(), WakeError> {
        let key = &edge.specifier;
        if key.starts_with(['.', '/', '#']) || key.contains(':') || key.ends_with(".css") {
            return Ok(());
        }
        let explicit = self.prepared.config.federation.shared.get(key);
        let ModuleIdentity::Package { package, subpath } =
            self.resolver.module_identity(&edge.target)
        else {
            if explicit.is_some() {
                return Err(invalid(format!(
                    "shared dependency {key} must resolve to a package"
                )));
            }
            return Ok(());
        };
        let name = &package.name;
        if key != name && !key.starts_with(&format!("{name}/")) {
            return Ok(());
        }
        let root = package_root(&edge.target, &subpath)?;
        let declaration = self.metadata(&root)?["wakeFederation"].clone();
        let matches = |items: &[String]| items.iter().any(|v| v == name || v == key);
        if matches(&self.policy.private) || declaration["share"] == false {
            if paired || explicit.is_some() || matches(&self.policy.include) {
                return Err(invalid(format!(
                    "conflicting private and shared policy for {key}"
                )));
            }
            self.private.insert(edge.target.clone());
            return Ok(());
        }
        if !paired
            && explicit.is_none()
            && !matches(&self.policy.include)
            && !(self.policy.automatic && (preset(name) || declaration["share"] == true))
        {
            return Ok(());
        }
        let mut config = explicit.cloned().unwrap_or_else(|| SharedConfig {
            scope: scope.to_owned(),
            ..Default::default()
        });
        if config.scope != scope || config.owner.is_some() {
            return Err(invalid(format!(
                "incompatible scope or fixed owner for {key}"
            )));
        }
        if name == AOT {
            config.coherence_group = Some(AOT.into());
        } else if config.coherence_group.is_none() {
            config.coherence_group = declaration["group"].as_str().map(str::to_owned);
        }
        if config
            .coherence_group
            .as_deref()
            .is_some_and(|g| g.is_empty() || g == AOT && name != AOT)
        {
            return Err(invalid(format!("invalid runtime group for {key}")));
        }
        if let Some(previous) = self.roots.insert(name.clone(), root.clone())
            && previous != root
        {
            return Err(invalid(format!(
                "multiple installations of shared package {name} in {scope}"
            )));
        }
        let conditions = if edge.require {
            "browser/require"
        } else {
            "browser/import/module"
        };
        let variant = (&self.variant, key, &subpath, conditions);
        let build_variant = format!(
            "wake-factory-{}",
            &digest_bytes(&serde_json::to_vec(&variant).unwrap()).0[..32]
        );
        let package = PackageKey {
            name: name.clone(),
            version: package.version,
            build_variant,
            package_context: self.peers(&root, &mut BTreeSet::new())?,
        };
        if let Some(previous) = self.plan.get(key) {
            if previous.package != package
                || previous.config.scope != scope
                || previous.source != edge.target
            {
                return Err(invalid(format!(
                    "ambiguous resolved provider {key} from {}",
                    edge.issuer.display()
                )));
            }
            return Ok(());
        }
        self.plan.insert(
            key.clone(),
            SharedDescriptor {
                share_key: key.clone(),
                source: edge.target.clone(),
                export_name: String::new(),
                package,
                config,
            },
        );
        if name == AOT && !paired {
            let issuer = edge.issuer.parent().unwrap_or(&self.prepared.root);
            for sibling in [AOT, JSX] {
                if self.plan.contains_key(sibling) {
                    continue;
                }
                let target = self.resolver.resolve(sibling, issuer).map_err(|e| {
                    invalid(format!("missing AOT runtime group member {sibling}: {e}"))
                })?;
                self.consider(
                    &ComponentDependency {
                        issuer: edge.issuer.clone(),
                        target,
                        specifier: sibling.into(),
                        require: false,
                        dynamic: false,
                        target_uses_instance: false,
                    },
                    scope,
                    true,
                )?;
            }
        }
        Ok(())
    }
}

impl<'a> Planner<'a> {
    pub(super) fn new(
        prepared: &'a PreparedBuild,
        options: &BuildOptions,
        policy: &'a wire::Sharing,
        generation: &BuildGeneration,
    ) -> Result<Self, WakeError> {
        let base = create_bundler_options(prepared, options, true)?;
        let env = ResolutionEnvironment::with_options(
            generation.file_system_view(),
            base.resolve.clone(),
        );
        Ok(Self {
            base,
            prepared,
            policy,
            fs: env.file_system(),
            resolver: env.resolver(),
            variant: shared_build_variant(prepared, false)?,
            plan: BTreeMap::new(),
            roots: BTreeMap::new(),
            metadata: BTreeMap::new(),
            private: BTreeSet::new(),
        })
    }

    // Keep package metadata and the resolver for this filesystem generation.
    // An entry's private modules and selected versions never cross into another entry.
    pub(super) fn discover(
        &mut self,
        path: &Path,
        scope: &str,
        generation: &mut BuildGeneration,
        cancellation: &CancellationToken,
    ) -> Result<Plan, WakeError> {
        cancellation.check()?;
        self.roots.clear();
        self.private.clear();
        self.plan.clear();
        self.private.insert(path.to_owned());
        let prepared = self.prepared;
        let policy = self.policy;
        let mut consumers = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
        let mut bundle = self.base.clone();
        bundle.federation.entry_export = Some(FederationEntryExport::ComponentDiscovery);
        bundle.federation.shared = vec![(
            wire::INSTANCE.into(),
            wire::INSTANCE.into(),
            scope.to_owned(),
        )];
        bundle.persistent_cache = None;
        let output = generation.build_once(bundle, BuildRequest::new(path));
        ensure_output(prepared, &output, "component discovery", self.fs.as_ref())?;
        let Some(ComponentPlan::Dependencies(edges)) = output.component_plan else {
            return Err(invalid("component scan did not return dependencies"));
        };
        for edge in edges {
            // Entries are already private. Propagate the same constraint from
            // nested instance consumers, including barrels and lazy imports.
            if edge.target_uses_instance {
                self.private.insert(edge.target.clone());
            }
            self.consider(&edge, scope, false)?;
            consumers.entry(edge.target).or_default().push(edge.issuer);
        }
        // A shared factory would otherwise close over a private store. Follow all
        // reverse edges, including local re-exports and lazy dependencies. If one
        // member must stay private, the other members must stay with it.
        for unit in super::providers::groups(&self.plan) {
            if unit.len() > 1 {
                for pair in unit.windows(2) {
                    consumers
                        .entry(pair[0].source.clone())
                        .or_default()
                        .push(pair[1].source.clone());
                    consumers
                        .entry(pair[1].source.clone())
                        .or_default()
                        .push(pair[0].source.clone());
                }
            }
        }
        let mut pending: Vec<_> = self.private.iter().cloned().collect();
        while let Some(path) = pending.pop() {
            for parent in consumers.remove(&path).unwrap_or_default() {
                if self.private.insert(parent.clone()) {
                    pending.push(parent);
                }
            }
        }
        for (key, d) in &self.plan {
            if self.private.contains(&d.source)
                && (prepared.config.federation.shared.contains_key(key)
                    || policy
                        .include
                        .iter()
                        .any(|v| v == key || v == &d.package.name))
            {
                return Err(invalid(format!(
                    "shared provider {key} depends on a private module"
                )));
            }
        }
        self.plan.retain(|_, d| !self.private.contains(&d.source));
        // Only split distinct leaf entries. Barrels and linked subpaths may
        // share private module state, even if their exports look independent.
        let issuers: BTreeSet<_> = consumers.values().flatten().collect();
        let mut packages = BTreeMap::new();
        let mut sources = BTreeSet::new();
        for d in self.plan.values() {
            let (count, linked) = packages.entry(d.package.name.clone()).or_insert((0, false));
            *count += 1;
            *linked |= issuers.contains(&d.source) || !sources.insert(&d.source);
        }
        // Names are local to one coherence group. Unrelated imports must not
        // change the bytes of an otherwise identical provider.
        let mut positions = BTreeMap::new();
        for d in self.plan.values_mut() {
            if matches!(packages[&d.package.name], (2.., true))
                && d.config.coherence_group.is_none()
            {
                d.config.coherence_group = Some(d.package.name.clone());
            }
            let position = positions
                .entry(d.config.coherence_group.clone())
                .or_insert(0usize);
            d.export_name = format!("s{position}");
            *position += 1;
        }
        Ok(std::mem::take(&mut self.plan))
    }
}
