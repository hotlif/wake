//! Content-addressed provider files and directly addressable manifest pages.
//! No client ever needs a catalog of other applications or package versions.
use super::*;
use wake_dependency_center::Kind;
use wake_federation_contract::Asset;

const PAGE_TARGET: usize = 64 * 1024;
const JSON_LIMIT: usize = 1024 * 1024;

impl Assembly {
    pub(super) fn store(
        &mut self,
        provider: bool,
        kind: AssetKind,
        path: String,
        bytes: Vec<u8>,
    ) -> Asset {
        let (resource, mime) = match kind {
            AssetKind::Css => (Kind::Css, "text/css"),
            AssetKind::JavaScript => (Kind::JavaScript, "text/javascript"),
            _ => unreachable!("only component scripts and styles are registered"),
        };
        if provider {
            let item = self.dependencies.register(resource, bytes);
            Asset::new(
                kind,
                format!("../../{}", item.path),
                item.hash,
                item.integrity,
                mime,
                item.size,
            )
        } else {
            let asset = asset_for(kind, path.clone(), &bytes, mime);
            self.files.insert(path, bytes);
            asset
        }
    }
}

type Locations = BTreeMap<ExposeKey, (String, String)>;

fn flush(
    manifest: &mut Manifest,
    directory: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
    locations: &mut Locations,
) -> Result<(), ArtifactError> {
    let bytes = serde_json::to_vec(manifest).unwrap();
    if bytes.len() > JSON_LIMIT {
        return Err(invalid(
            "one component or entry pack exceeds the 1 MiB manifest limit",
        ));
    }
    let name = if locations.is_empty() {
        "manifest.json".to_owned()
    } else {
        format!("manifest-{}.json", locations.len())
    };
    let digest = digest_bytes(&bytes).1;
    files.insert(format!("{directory}/{name}"), bytes);
    for key in std::mem::take(&mut manifest.exposes).into_keys() {
        locations.insert(key, (name.clone(), digest.clone()));
    }
    manifest.packs.clear();
    Ok(())
}

pub(super) fn pages(
    manifest: &mut Manifest,
    bindings: BTreeMap<ExposeKey, usize>,
    variants: Vec<BTreeMap<String, wire::Share>>,
    directory: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<Locations, ArtifactError> {
    let mut exposes = std::mem::take(&mut manifest.exposes);
    let mut units = BTreeMap::new();
    // A pack is indivisible: its factory registration positions are signed.
    for pack in std::mem::take(&mut manifest.packs) {
        let key = pack.members[0].clone();
        let members = pack
            .members
            .iter()
            .map(|k| (k.clone(), exposes.remove(k).unwrap()))
            .collect::<BTreeMap<_, _>>();
        units.insert((bindings[&key], key), (members, Some(pack)));
    }
    for (key, expose) in exposes {
        units.insert(
            (bindings[&key], key.clone()),
            (BTreeMap::from([(key, expose)]), None),
        );
    }
    let mut locations = Locations::new();
    let mut units = units.into_iter().peekable();
    for (index, shared) in variants.into_iter().enumerate() {
        manifest.shared = shared;
        let header = serde_json::to_vec(manifest).unwrap().len();
        let mut size = header;
        while let Some((_, (members, pack))) = units.next_if(|((variant, _), _)| *variant == index)
        {
            let cost = serde_json::to_vec(&(&members, &pack)).unwrap().len() + 10;
            if !manifest.exposes.is_empty() && size + cost > PAGE_TARGET {
                flush(manifest, directory, files, &mut locations)?;
                size = header;
            }
            manifest.exposes.extend(members);
            manifest.packs.extend(pack);
            size += cost;
        }
        if !manifest.exposes.is_empty() {
            flush(manifest, directory, files, &mut locations)?;
        }
    }
    Ok(locations)
}
