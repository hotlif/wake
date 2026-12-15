//! Assemble independent factory graphs into one content-bound release.
use super::{
    ArtifactError, asset_for, digest_bytes, hidden_source_map_path, rewrite_remote_source_map,
};
use std::collections::{BTreeMap, BTreeSet};
use wake_bundler::BuildOutput;
use wake_federation_contract::component::{
    Approval, Chunk, Descriptor, Manifest, Publication, SCHEMA,
};
use wake_federation_contract::{AssetKind, BuildId};

mod packs;

#[derive(Default)]
pub struct Assembly {
    files: BTreeMap<String, Vec<u8>>,
    maps: BTreeMap<String, String>,
    pub hidden: BTreeMap<String, Vec<u8>>,
}

fn invalid(message: &str) -> ArtifactError {
    ArtifactError::new("FED_CONFIG_INVALID", message)
}

impl Assembly {
    pub fn graph(
        &mut self,
        directory: &str,
        output: &BuildOutput,
        public_maps: bool,
    ) -> Result<Vec<Chunk>, ArtifactError> {
        let Some(wake_bundler::ComponentPlan::Shares(shares)) = &output.component_plan else {
            return Err(invalid("expected v2 factories"));
        };
        if output.has_errors() || output.assets.iter().any(|asset| !asset.is_css) {
            return Err(invalid(
                "component graph requires successful compilation and inline binary assets",
            ));
        }
        let mut chunks = Vec::new();
        for chunk in &output.chunks {
            if chunk.chunk_id as usize != chunks.len() {
                return Err(invalid("non-contiguous component chunk ids"));
            }
            let file = format!("{directory}/{}.mjs", chunk.chunk_id);
            let mut script = chunk.code.clone();
            if let Some(map) = &chunk.source_map {
                self.maps.insert(file.clone(), map.clone());
                if public_maps {
                    script.push_str(&format!(
                        "\n//# sourceMappingURL={}.mjs.map\n",
                        chunk.chunk_id
                    ));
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
                css.push(asset_for(
                    AssetKind::Css,
                    path.clone(),
                    &style.bytes,
                    "text/css",
                ));
                self.files.insert(path, style.bytes.clone());
            }
            chunks.push(Chunk {
                script: asset_for(
                    AssetKind::JavaScript,
                    file.clone(),
                    script.as_bytes(),
                    "text/javascript",
                ),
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
            self.files.insert(file, script.into_bytes());
        }
        Ok(chunks)
    }

    pub fn finish(
        &mut self,
        mut publication: Publication,
        mut manifest: Manifest,
        public_maps: bool,
    ) -> Result<BTreeMap<String, Vec<u8>>, ArtifactError> {
        let mut paths = BTreeSet::new();
        for component in publication.components.values() {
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
                    Some("releases" | "wake-components.lock.json")
                )
                || !paths.insert(path.to_ascii_lowercase())
            {
                return Err(invalid(
                    "invalid or conflicting public component path or API version",
                ));
            }
        }
        self.pack_entries(&publication, &mut manifest, public_maps)?;
        // Hash the emitted membership and order, not the counters used to plan them.
        for spec in publication.components.values_mut() {
            spec.frequency = None;
            spec.load_group = None;
        }
        // Reserve space for the fixed-width build ID under the consumer's JSON limit.
        if !manifest.packs.is_empty() {
            let fits =
                |value: &Manifest| serde_json::to_vec(value).unwrap().len() + 32 <= 1024 * 1024;
            if !fits(&manifest) {
                manifest.styles.clear();
                if !fits(&manifest) {
                    return Err(invalid("packed component manifest exceeds 1 MiB"));
                }
            }
        }
        // Hash the complete closure (including maps before URL rewriting) before
        // inserting the release directory or descriptor digests.
        let canonical = serde_json::to_vec(&(&publication, &manifest, &self.maps)).unwrap();
        manifest.build_id = digest_bytes(&canonical).0[..32].to_owned();
        let id = &manifest.build_id;
        let directory = format!("releases/{id}");
        let mut files = BTreeMap::new();
        for (path, bytes) in std::mem::take(&mut self.files) {
            files.insert(format!("{directory}/{path}"), bytes);
        }
        for (file, map) in std::mem::take(&mut self.maps) {
            let bytes = packs::rewrite_map(&map, &manifest.name, id, &file)?.into_bytes();
            if public_maps {
                files.insert(format!("{directory}/{file}.map"), bytes);
            } else {
                self.hidden.insert(
                    hidden_source_map_path(
                        &manifest.name,
                        &BuildId::new(id),
                        &format!("{file}.map"),
                    ),
                    bytes,
                );
            }
        }
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        let digest = digest_bytes(&manifest_bytes).1;
        files.insert(format!("{directory}/manifest.json"), manifest_bytes);
        let mut locks = BTreeMap::new();
        for (expose, component) in publication.components {
            let prefix = "../".repeat(component.path.matches('/').count());
            let descriptor = Descriptor {
                schema: SCHEMA.to_owned(),
                publisher: publication.publisher.clone(),
                component: component.path.clone(),
                container: manifest.name.clone(),
                build_id: id.clone(),
                api_major: component.api_major,
                expose,
                export: "default".to_owned(),
                manifest: format!("{prefix}{directory}/manifest.json"),
                manifest_integrity: digest.clone(),
            };
            let bytes = serde_json::to_vec(&descriptor).unwrap();
            locks.insert(
                component.path.clone(),
                Approval {
                    descriptor: Some(String::from_utf8(bytes.clone()).unwrap()),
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
