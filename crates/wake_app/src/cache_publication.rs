//! Candidate-local immutable URL inventory for the experimental browser product.
//! Fixed HTML/manifest names are still owned by the directory publication transaction.
use std::{collections::BTreeMap, fs, path::Path};

use super::{BuildOutput, SHA256, WakeError, metadata_is_link_or_reparse_point, output_file_path};

fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in ring::digest::digest(&SHA256, bytes).as_ref() {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

fn collision(path: &Path) -> WakeError {
    WakeError::new(
        "WAKE_OUTPUT_COLLISION",
        "immutable resource URL already has different contents",
    )
    .at(path)
}

pub(super) struct Release {
    pub maps: BTreeMap<String, String>,
    pub digests: BTreeMap<String, String>,
}

impl Release {
    pub fn new<'a>(output: &'a BuildOutput) -> Result<Self, WakeError> {
        let mut maps = BTreeMap::new();
        let mut digests = BTreeMap::new();
        let mut addresses = BTreeMap::new();
        let mut insert = |name: &str, bytes: &'a [u8], hash: String| -> Result<(), WakeError> {
            let path = output_file_path(Path::new(""), name)?;
            // These emitters only produce one path component. Do not traverse an
            // attacker-controlled directory or normalize two spellings differently.
            if path.components().count() != 1
                || name.contains(['/', '\\'])
                || name.ends_with([' ', '.'])
            {
                return Err(collision(&path));
            }
            let key = if cfg!(windows) {
                name.to_lowercase()
            } else {
                name.to_owned()
            };
            if let Some((old_hash, old_bytes)) = addresses.insert(key, (hash.clone(), bytes))
                && (old_hash != hash || old_bytes != bytes)
            {
                return Err(collision(&path));
            }
            digests.insert(name.to_owned(), hash);
            Ok(())
        };
        for chunk in &output.chunks {
            let name = &chunk.file_name;
            insert(name, chunk.code.as_bytes(), sha256(chunk.code.as_bytes()))?;
            if let Some(map) = &chunk.source_map {
                let hash = sha256(map.as_bytes());
                let address = format!("{name}.{}.map", &hash[..32]);
                insert(&address, map.as_bytes(), hash)?;
                maps.insert(name.clone(), address);
            }
        }
        for asset in &output.assets {
            insert(&asset.file_name, &asset.bytes, sha256(&asset.bytes))?;
        }
        Ok(Self { maps, digests })
    }

    // Called inside the existing output lock, before the first destructive operation.
    // Old resources may have come from an earlier release or an interrupted upload.
    pub fn check_existing(&self, stage: &Path, target: &Path) -> Result<(), WakeError> {
        for (name, hash) in &self.digests {
            let path = target.join(name);
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(WakeError::new("WAKE_IO", e.to_string()).at(&path)),
            };
            if !meta.is_file() || metadata_is_link_or_reparse_point(&meta) {
                return Err(collision(&path));
            }
            let read = |file: &Path| {
                fs::read(file).map_err(|e| WakeError::new("WAKE_IO", e.to_string()).at(file))
            };
            let old = read(&path)?;
            if sha256(&old) != *hash || old != read(&stage.join(name))? {
                return Err(collision(&path));
            }
        }
        Ok(())
    }
}
