use super::*;
use serde_json::{Value, json};
use wake_federation_contract::ExposeKey;
use wake_federation_contract::component::EntryPack;

const MAX_ENTRIES: usize = 10;
const MAX_SCRIPT: usize = 512 * 1024;
const STYLE_BUDGET: usize = 32 * 1024;

impl Assembly {
    pub(super) fn pack_entries(
        &mut self,
        publication: &Publication,
        manifest: &mut Manifest,
        public_maps: bool,
    ) -> Result<(), ArtifactError> {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for (key, spec) in &publication.components {
            if spec.load_group.is_none() && spec.frequency.is_none() {
                continue;
            }
            if spec
                .load_group
                .as_ref()
                .is_some_and(|s| s.trim().is_empty())
            {
                return Err(invalid("empty component loadGroup"));
            }
            let expose = &manifest.exposes[key];
            let size = expose.graph[0].script.size as usize;
            if size <= MAX_SCRIPT {
                groups
                    .entry((expose.scope.clone(), &spec.load_group))
                    .or_default()
                    .push((std::cmp::Reverse(spec.frequency.unwrap_or(0)), key, size));
            }
        }
        let mut remaining = STYLE_BUDGET;
        for entries in groups.values_mut() {
            entries.sort_unstable();
            let mut batch = Vec::new();
            let mut bytes = 0;
            for &(_, key, size) in entries.iter() {
                if batch.len() == MAX_ENTRIES || bytes + size > MAX_SCRIPT {
                    self.emit_pack(
                        manifest,
                        std::mem::take(&mut batch),
                        public_maps,
                        &mut remaining,
                    )?;
                    bytes = 0;
                }
                batch.push(key.clone());
                bytes += size;
            }
            self.emit_pack(manifest, batch, public_maps, &mut remaining)?;
        }
        Ok(())
    }

    fn emit_pack(
        &mut self,
        manifest: &mut Manifest,
        members: Vec<ExposeKey>,
        public_maps: bool,
        remaining: &mut usize,
    ) -> Result<(), ArtifactError> {
        if members.len() < 2 {
            return Ok(());
        }
        let file = format!("pack-{}.mjs", manifest.packs.len());
        let mut script = Vec::new();
        let mut sections = Vec::new();
        let mut line = 0;
        for key in &members {
            let graph = &manifest.exposes[key].graph;
            let entry = &graph[0];
            let path = &entry.script.url;
            let mut body = self.files[path].as_slice();
            if let Some(map) = self.maps.get(path) {
                let map: Value =
                    serde_json::from_str(map).map_err(|_| invalid("invalid factory map"))?;
                sections.push(json!({"offset":{"line":line,"column":0},"map":map}));
                if public_maps {
                    body = body
                        .strip_suffix(b"\n//# sourceMappingURL=0.mjs.map\n")
                        .ok_or_else(|| invalid("invalid entry map reference"))?;
                }
            }
            script.extend_from_slice(body);
            line += body.iter().filter(|&&b| b == b'\n').count();
            if !body.ends_with(b"\n") {
                script.push(b'\n');
                line += 1;
            }
            // Avoid mixing adopted sheets and links across the cascade.
            if graph.len() == 1 && entry.shared.is_empty() && entry.css.len() == 1 {
                let css = &entry.css[0];
                if css.size as usize <= *remaining
                    && !manifest.styles.contains_key(&css.integrity)
                    && let Ok(text) = std::str::from_utf8(&self.files[&css.url])
                    && !text.contains(['@', '\\'])
                    && !text.to_ascii_lowercase().contains("url(")
                    && !text.to_ascii_lowercase().contains("image-set(")
                {
                    *remaining -= text.len();
                    manifest
                        .styles
                        .insert(css.integrity.clone(), text.to_owned());
                }
            }
        }
        if !sections.is_empty() {
            self.maps.insert(
                file.clone(),
                json!({"version":3,"sections":sections}).to_string(),
            );
            if public_maps {
                script.extend_from_slice(format!("//# sourceMappingURL={file}.map\n").as_bytes());
            }
        }
        if script.len() > MAX_SCRIPT {
            self.maps.remove(&file);
            return Ok(());
        }
        manifest.packs.push(EntryPack {
            members,
            script: asset_for(
                AssetKind::JavaScript,
                file.clone(),
                &script,
                "text/javascript",
            ),
        });
        self.files.insert(file, script);
        Ok(())
    }
}

pub(super) fn rewrite_map(
    map: &str,
    container: &str,
    id: &str,
    file: &str,
) -> Result<String, ArtifactError> {
    if !file.starts_with("pack-") {
        return rewrite_remote_source_map(map, container, id, file);
    }
    let mut index: Value = serde_json::from_str(map).map_err(|_| invalid("invalid indexed map"))?;
    for section in index["sections"]
        .as_array_mut()
        .ok_or_else(|| invalid("missing sections"))?
    {
        let rewritten =
            rewrite_remote_source_map(&section["map"].to_string(), container, id, file)?;
        section["map"] =
            serde_json::from_str(&rewritten).map_err(|_| invalid("invalid section"))?;
    }
    index["file"] = json!(file);
    Ok(index.to_string())
}
