//! Assemble independent factory graphs into one content-bound release.
use super::{
    ArtifactError, asset_for, digest_bytes, hidden_source_map_path, rewrite_remote_source_map,
};
use std::collections::{BTreeMap, BTreeSet};
use wake_bundler::BuildOutput;
use wake_federation_contract::component::{
    Approval, Chunk, Descriptor, Manifest, Publication, SCHEMA,
};
use wake_federation_contract::{
    AssetKind, BuildId, Execution, FEDERATION_RUNTIME_ABI, FEDERATION_SCHEMA_VERSION,
};
use wake_federation_contract::{ExposeMode, FederationConfig, ShadowMode, component as wire};

mod center;
mod packs;
use wake_federation_contract::ExposeKey;

#[derive(Default)]
pub struct Assembly {
    files: BTreeMap<String, Vec<u8>>,
    dependencies: wake_dependency_center::DependencyCenter,
    maps: BTreeMap<String, String>,
    pub hidden: BTreeMap<String, Vec<u8>>,
}

fn invalid(message: &str) -> ArtifactError {
    ArtifactError::new("FED_CONFIG_INVALID", message)
}

/// Validate the entire publication before resolving entries or starting a graph build.
/// Both discovery and compilation use the same deterministic expose order.
pub struct PublicationPlan<'a> {
    publication: Publication,
    manifest: Manifest,
    bindings: BTreeMap<ExposeKey, usize>,
    variants: Vec<BTreeMap<String, wire::Share>>,
    config: &'a FederationConfig,
}

impl<'a> PublicationPlan<'a> {
    pub fn new(
        config: &'a FederationConfig,
        publication: Publication,
    ) -> Result<Self, ArtifactError> {
        if !config.enabled || publication.publisher.is_empty() || publication.components.is_empty()
        {
            return Err(invalid("expected a publisher and at least one component"));
        }
        let mut manifest = wire::Manifest {
            packs: Vec::new(),
            styles: BTreeMap::new(),
            execution: wake_federation_contract::Execution::Sandbox,
            schema_version: wake_federation_contract::FEDERATION_SCHEMA_VERSION.to_owned(),
            runtime_abi: wake_federation_contract::FEDERATION_RUNTIME_ABI.to_owned(),
            publisher: publication.publisher.clone(),
            name: config.name.as_str().to_owned(),
            build_id: String::new(),
            exposes: BTreeMap::new(),
            shared: BTreeMap::new(),
        };
        let mut paths = BTreeSet::new();
        for (key, component) in &publication.components {
            let path = &component.path;
            if component.api_major == 0
                || path.len() > 1024
                || path.split('/').any(|s| {
                    s.is_empty()
                        || s == "."
                        || s == ".."
                        || !s
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
                || matches!(
                    path.split('/').next(),
                    Some("releases" | "dependencies" | "wake-components.lock.json")
                )
                || !paths.insert(path.to_ascii_lowercase())
            {
                return Err(invalid(
                    "invalid or conflicting public component path or API version",
                ));
            }

            if !component.valid_contract() {
                return Err(invalid(&format!("{key} has an invalid data contract")));
            }
            let expose = config
                .exposes
                .get(key)
                .ok_or_else(|| invalid(&format!("unknown component {key}")))?;
            if expose.mode != ExposeMode::Isolated
                || expose.shadow != ShadowMode::Open
                || expose.scope == "default"
            {
                return Err(invalid(&format!(
                    "{key} needs isolated mode, open shadow and a non-default scope"
                )));
            }
            manifest.exposes.insert(
                key.clone(),
                wire::Expose {
                    mode: expose.mode,
                    shadow: expose.shadow,
                    scope: expose.scope.clone(),
                    adapter: component.adapter.clone(),
                    contract: wire::Contract {
                        props: component.props.clone(),
                        events: component.events.clone(),
                        slots: component.slots.clone(),
                    },
                    graph: Vec::new(),
                },
            );
        }

        Ok(Self {
            publication,
            manifest,
            bindings: BTreeMap::new(),
            variants: Vec::new(),
            config,
        })
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.manifest.exposes.iter().map(|(key, expose)| {
            (
                self.config.exposes[key].entry.as_str(),
                expose.scope.as_str(),
            )
        })
    }

    pub fn sharing(&self) -> &wire::Sharing {
        &self.publication.sharing
    }

    pub fn exposes_mut(&mut self) -> impl Iterator<Item = &mut wire::Expose> {
        self.manifest.exposes.values_mut()
    }

    pub fn bind_dependencies(
        &mut self,
        bindings: &[usize],
        count: usize,
    ) -> Result<(), ArtifactError> {
        if bindings.len() != self.manifest.exposes.len() || bindings.iter().any(|&id| id >= count) {
            return Err(invalid("missing component dependency plan"));
        }
        self.bindings = self
            .manifest
            .exposes
            .keys()
            .cloned()
            .zip(bindings.iter().copied())
            .collect();
        self.variants = (0..count).map(|_| BTreeMap::new()).collect();
        Ok(())
    }

    pub fn insert_share(&mut self, variant: usize, key: String, share: wire::Share) {
        self.variants[variant].insert(key, share);
    }
}

pub enum Graph {
    Component(usize),
    Provider { variant: usize, index: usize },
}

impl Assembly {
    pub fn graph(
        &mut self,
        graph: Graph,
        output: &BuildOutput,
        public_maps: bool,
    ) -> Result<Vec<Chunk>, ArtifactError> {
        let Some(wake_bundler::ComponentPlan::Shares {
            bindings: shares,
            parallel,
            intents,
        }) = &output.component_plan
        else {
            return Err(invalid("expected component factories"));
        };
        if output.has_errors() || output.assets.iter().any(|asset| !asset.is_css) {
            return Err(invalid(
                "component graph requires successful compilation and inline binary assets",
            ));
        }
        let provider = matches!(graph, Graph::Provider { .. });
        let directory = match graph {
            Graph::Component(index) => format!("component-{index}"),
            Graph::Provider { variant, index } => format!("provider-{variant}-{index}"),
        };
        let mut pairs = if provider || parallel.is_empty() {
            BTreeMap::new()
        } else {
            self.lazy_pairs(output, &directory, parallel, public_maps)?
        };
        let mut chunks = Vec::new();
        for chunk in &output.chunks {
            if chunk.chunk_id as usize != chunks.len() {
                return Err(invalid("non-contiguous component chunk ids"));
            }
            if let Some(script) = pairs.remove(&chunk.chunk_id) {
                chunks.push(Chunk {
                    parallel: parallel.get(&chunk.chunk_id).copied(),
                    script,
                    intents: BTreeMap::new(),
                    css: Vec::new(),
                    shared: shares[&chunk.chunk_id].clone(),
                    imports: Vec::new(),
                });
                continue;
            }
            let file = format!("{directory}/{}.mjs", chunk.chunk_id);
            let mut script = chunk.code.clone();
            if let Some(map) = &chunk.source_map {
                if provider && public_maps {
                    let map =
                        rewrite_remote_source_map(map, "dependencies", "shared", "module.mjs")?;
                    let resource = self
                        .dependencies
                        .register(wake_dependency_center::Kind::SourceMap, map.into_bytes());
                    script.push_str(&format!("\n//# sourceMappingURL={}.map\n", resource.hash));
                } else {
                    self.maps.insert(file.clone(), map.clone());
                    if public_maps {
                        script.push_str(&format!(
                            "\n//# sourceMappingURL={}.mjs.map\n",
                            chunk.chunk_id
                        ));
                    }
                }
            }
            let mut css = Vec::new();
            for (index, name) in chunk.styles.iter().enumerate() {
                let style = output
                    .assets
                    .iter()
                    .find(|s| s.is_css && &s.file_name == name)
                    .ok_or_else(|| invalid("missing component stylesheet"))?;
                let path = format!("{directory}/{}-{index}.css", chunk.chunk_id);
                css.push(self.store(provider, AssetKind::Css, path, style.bytes.clone()));
            }
            chunks.push(Chunk {
                parallel: parallel.get(&chunk.chunk_id).copied(),
                intents: if !provider && chunk.chunk_id == 0 {
                    intents.clone()
                } else {
                    BTreeMap::new()
                },
                script: self.store(provider, AssetKind::JavaScript, file, script.into_bytes()),
                css,
                shared: shares[&chunk.chunk_id].clone(),
                imports: chunk
                    .imports
                    .iter()
                    .map(|name| {
                        output
                            .chunks
                            .iter()
                            .find(|other| &other.file_name == name)
                            .map(|other| other.chunk_id)
                            .ok_or_else(|| invalid("unknown factory dependency"))
                    })
                    .collect::<Result<_, _>>()?,
            });
        }
        Ok(chunks)
    }

    /// A local entry has no publisher, remote grants or release descriptors.
    pub fn finish_host(
        mut self,
        public_maps: bool,
    ) -> Result<BTreeMap<String, Vec<u8>>, ArtifactError> {
        self.files.extend(self.dependencies.into_files());
        if public_maps {
            for (path, map) in self.maps {
                let rewritten = packs::rewrite_map(&map, "host", "local", &path)?;
                self.files
                    .insert(format!("{path}.map"), rewritten.into_bytes());
            }
        }
        Ok(self.files)
    }

    pub fn finish(
        &mut self,
        plan: PublicationPlan<'_>,
        public_maps: bool,
    ) -> Result<BTreeMap<String, Vec<u8>>, ArtifactError> {
        let PublicationPlan {
            mut publication,
            mut manifest,
            bindings,
            variants,
            ..
        } = plan;
        if manifest.execution != Execution::Sandbox
            || manifest.schema_version != FEDERATION_SCHEMA_VERSION
            || manifest.runtime_abi != FEDERATION_RUNTIME_ABI
        {
            return Err(invalid("expected a sandboxed Wake Federation manifest"));
        }
        if bindings.len() != manifest.exposes.len() {
            return Err(invalid("missing component dependency bindings"));
        }
        self.pack_entries(&publication, &mut manifest, public_maps, &bindings)?;
        // Hash the emitted membership and order, not the counters used to plan them.
        for spec in publication.components.values_mut() {
            spec.frequency = None;
            spec.load_group = None;
        }
        // Styles are verified files. Duplicating their text in every page wastes bandwidth.
        manifest.styles.clear();
        // Hash the complete closure (including maps before URL rewriting) before
        // inserting the release directory or descriptor digests.
        let canonical =
            serde_json::to_vec(&(&publication, &manifest, &bindings, &variants, &self.maps))
                .unwrap();
        manifest.build_id = digest_bytes(&canonical).0[..32].to_owned();
        let id = manifest.build_id.clone();
        let directory = format!("releases/{id}");
        let mut files = std::mem::take(&mut self.dependencies).into_files();
        for (path, bytes) in std::mem::take(&mut self.files) {
            files.insert(format!("{directory}/{path}"), bytes);
        }
        for (file, map) in std::mem::take(&mut self.maps) {
            let bytes = packs::rewrite_map(&map, &manifest.name, &id, &file)?.into_bytes();
            if public_maps {
                files.insert(format!("{directory}/{file}.map"), bytes);
            } else {
                self.hidden.insert(
                    hidden_source_map_path(
                        &manifest.name,
                        &BuildId::new(&id),
                        &format!("{file}.map"),
                    ),
                    bytes,
                );
            }
        }
        let pages = center::pages(&mut manifest, bindings, variants, &directory, &mut files)?;
        // Never duplicate a page across approvals. Budget the escaped JSON
        // stored in the lock, not just the unescaped manifest payload.
        let single = publication.components.len() == 1;
        let mut locks = BTreeMap::new();
        for (expose, component) in publication.components {
            let prefix = "../".repeat(component.path.matches('/').count());
            let (file, digest) = &pages[&expose];
            let descriptor = Descriptor {
                schema: SCHEMA.to_owned(),
                publisher: publication.publisher.clone(),
                component: component.path.clone(),
                container: manifest.name.clone(),
                build_id: id.clone(),
                api_major: component.api_major,
                expose,
                export: "default".to_owned(),
                manifest: format!("{prefix}{directory}/{file}"),
                manifest_integrity: digest.clone(),
            };
            let bytes = serde_json::to_vec(&descriptor).unwrap();
            locks.insert(
                component.path.clone(),
                Approval {
                    descriptor: Some(String::from_utf8(bytes.clone()).unwrap()),
                    manifest: single
                        .then(|| files.get(&format!("{directory}/{file}")))
                        .flatten()
                        .filter(|page| page.len() <= 16 * 1024)
                        .and_then(|page| std::str::from_utf8(page).ok())
                        .filter(|text| serde_json::to_vec(text).unwrap().len() <= 16 * 1024)
                        .map(str::to_owned),
                    publisher: descriptor.publisher,
                    api_major: descriptor.api_major,
                    container: descriptor.container,
                    build_id: descriptor.build_id,
                    integrity: digest_bytes(&bytes).1,
                },
            );
            files.insert(component.path, bytes);
        }
        files.insert(
            "wake-components.lock.json".to_owned(),
            serde_json::to_vec(&locks).unwrap(),
        );
        Ok(files)
    }
}
