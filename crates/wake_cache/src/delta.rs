//! One immutable full snapshot and one bounded, cumulative additions-only overlay.
//! The ordinary cache name remains the sole commit point. Worker caches and
//! filesystems without hard links keep using standalone snapshots.
use super::{
    BuildCache, CacheDecodeError, CacheLimits, CacheLoadOutcome, HEADER_LEN, MAGIC, SCHEMA,
    STAGE_BUDGET_SCHEMA, Snapshot, envelope_checksum, files, load_open_file,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) const SCHEMA_ID: u32 = 26;
pub(super) const MAX_BYTES: usize = 512 * 1024;
const MIN_BASE: usize = 1024 * 1024;

pub(super) struct Overlay {
    pub cache: BuildCache,
    pub bytes: Vec<u8>,
}

pub(super) fn base_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".base");
    name.into()
}

pub(super) fn matches(path: &Path, expected: &[u8]) -> io::Result<bool> {
    use io::Read;
    let mut file = match files::open_regular(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if file.metadata()?.len() != expected.len() as u64 {
        return Ok(false);
    }
    let mut buf = [0; 8192];
    for chunk in expected.chunks(buf.len()) {
        file.read_exact(&mut buf[..chunk.len()])?;
        if chunk != &buf[..chunk.len()] {
            return Ok(false);
        }
    }
    Ok(file.read(&mut buf[..1])? == 0)
}

impl Snapshot {
    pub(super) fn encode_delta(&self, path: &Path, cache: &BuildCache) -> Option<Vec<u8>> {
        if self.payload.len() < MIN_BASE {
            return None;
        }
        let mut delta = self
            .overlay
            .as_ref()
            .map(|o| o.cache.clone())
            .unwrap_or_default();
        macro_rules! append {
            ($table:ident, $authored:ident) => {
                for key in &cache.$authored {
                    delta
                        .$table
                        .insert(*key, Arc::clone(cache.$table.get(key)?));
                }
            };
        }
        append!(summaries, authored_summaries);
        append!(retained_requests, authored_retained_requests);
        append!(bodies, authored_bodies);
        append!(mappings, authored_mappings);
        if delta.usage().bytes > MAX_BYTES {
            return None;
        }
        let encoded = delta.encode_with_snapshot(None).ok()?;
        let size = HEADER_LEN + encoded.len();
        if size > MAX_BYTES || size > self.payload.len() / 4 {
            return None;
        }
        let mut out = Vec::with_capacity(HEADER_LEN + size);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&SCHEMA_ID.to_le_bytes());
        out.extend_from_slice(&(size as u64).to_le_bytes());
        let prefix = out.as_slice().try_into().ok()?;
        out.resize(HEADER_LEN, 0);
        out.extend_from_slice(&self.header);
        out.extend_from_slice(&encoded);
        let digest = envelope_checksum(&prefix, &out[HEADER_LEN..]);
        out[16..HEADER_LEN].copy_from_slice(&digest.to_le_bytes());

        // Link only the already verified generation under the writer lock. Never
        // overwrite another file. A failed first commit may have left this link.
        if self.overlay.is_none() {
            let base = base_path(path);
            files::reject_special(path).ok()?;
            if fs::hard_link(path, &base).is_err() {
                files::reject_special(&base).ok()?;
                if !self.matches_base(&base).ok()? {
                    return None;
                }
            }
        }
        Some(out)
    }
}

pub(super) fn load(path: &Path, header: [u8; HEADER_LEN], payload: Vec<u8>) -> CacheLoadOutcome {
    match decode(path, header, payload) {
        Ok(cache) => CacheLoadOutcome::Loaded(cache),
        Err(outcome) => outcome,
    }
}

fn decode(
    path: &Path,
    header: [u8; HEADER_LEN],
    payload: Vec<u8>,
) -> Result<Box<BuildCache>, CacheLoadOutcome> {
    use CacheDecodeError::{ChecksumMismatch, InvalidValue};
    use CacheLoadOutcome::Corrupt;
    if payload.len() < HEADER_LEN * 2 {
        return Err(Corrupt(CacheDecodeError::TruncatedHeader));
    }
    let (expected, wire) = payload.split_at(HEADER_LEN);
    let schema = u32::from_le_bytes(wire[4..8].try_into().unwrap());
    if &wire[..4] != MAGIC
        || !matches!(schema, SCHEMA | STAGE_BUDGET_SCHEMA)
        || wire[8..16] != ((wire.len() - HEADER_LEN) as u64).to_le_bytes()
        || envelope_checksum(wire[..16].try_into().unwrap(), &wire[HEADER_LEN..]).to_le_bytes()
            != wire[16..HEADER_LEN]
    {
        return Err(Corrupt(ChecksumMismatch));
    }
    let delta = BuildCache::decode_payload(&wire[HEADER_LEN..], schema, None, &mut None)
        .map_err(Corrupt)?;
    let file = files::open_regular(&base_path(path));
    let mut base = match load_open_file(file, super::snapshot::MAX_REUSE_BYTES, None, None) {
        CacheLoadOutcome::Loaded(cache) => cache,
        CacheLoadOutcome::Io(err) => return Err(CacheLoadOutcome::Io(err)),
        _ => return Err(Corrupt(InvalidValue("missing or incompatible delta base"))),
    };
    let Some(index) = base.snapshot.as_mut().and_then(Arc::get_mut) else {
        return Err(Corrupt(InvalidValue("unindexed delta base")));
    };
    if index.header != expected {
        return Err(Corrupt(ChecksumMismatch));
    }
    macro_rules! extend {
        ($table:ident) => {
            for (k, v) in &delta.$table {
                if base.$table.insert(*k, Arc::clone(v)).is_some() {
                    return Err(Corrupt(InvalidValue("duplicate delta key")));
                }
            }
        };
    }
    extend!(summaries);
    extend!(retained_requests);
    extend!(bodies);
    extend!(mappings);
    let bytes = [header.as_slice(), &payload].concat();
    index.overlay = Some(Box::new(Overlay {
        cache: delta,
        bytes,
    }));
    let limits = CacheLimits::default();
    if !base.entry_counts().fits(limits.max_entries) || !base.usage().fits(limits) {
        return Err(Corrupt(CacheDecodeError::BudgetExceeded("merged cache")));
    }
    Ok(base)
}
