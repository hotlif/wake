//! A bounded, process-local index over a fully decoded module cache. It is
//! useful only until the first store. The on-disk format has no index.
use super::{BuildCache, CacheEncodeError, CacheLimits, HEADER_LEN, append_bytes};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

// Do not retain a second representation of arbitrarily large projects.
pub(super) const MAX_REUSE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Snapshot {
    pub overlay: Option<Box<super::delta::Overlay>>,
    pub header: [u8; HEADER_LEN],
    pub payload: Vec<u8>,
    pub items: usize,
    pub summaries: Table<u64>,
    pub bodies: Table<u128>,
    pub requests: Table<u128>,
    pub mappings: Table<u128>,
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("bytes", &self.payload.len())
            .finish()
    }
}

#[derive(Debug, Default)]
pub(super) struct Table<K> {
    start: usize,
    // Each offset points just past a complete, validated record.
    rows: Vec<(K, u32)>,
}

impl<K: Ord + Copy> Table<K> {
    pub fn begin(&mut self, start: usize, count: usize) -> bool {
        self.start = start;
        self.rows.try_reserve_exact(count).is_ok()
    }

    pub fn record(&mut self, key: K, end: usize) -> bool {
        // The decoder also accepts unsorted snapshots. Such files need
        // the ordinary full encoder to restore canonical key order.
        if self.rows.last().is_some_and(|&(prev, _)| prev >= key) {
            return false;
        }
        self.rows.push((key, end as u32));
        true
    }

    fn additions_only(&self, total: usize, authored: usize) -> bool {
        // An overwrite increases authored but not total. An eviction
        // decreases total. Neither can satisfy this equality.
        total.checked_sub(authored) == Some(self.rows.len())
    }

    pub fn runs<'a>(&'a self, payload: &'a [u8]) -> Runs<'a, K> {
        Runs {
            rows: &self.rows,
            payload,
            start: self.start,
        }
    }
}

pub(super) struct Runs<'a, K> {
    rows: &'a [(K, u32)],
    payload: &'a [u8],
    start: usize,
}

impl<K: Ord + Copy> Runs<'_, K> {
    /// Copy a whole run between new keys with one append. None drains the tail.
    pub fn copy_before(
        &mut self,
        out: &mut Vec<u8>,
        key: Option<K>,
    ) -> Result<(), CacheEncodeError> {
        let n = key.map_or(self.rows.len(), |key| {
            self.rows.partition_point(|&(k, _)| k < key)
        });
        if n != 0 {
            let end = self.rows[n - 1].1 as usize;
            append_bytes(out, &self.payload[self.start..end])?;
            self.start = end;
            self.rows = &self.rows[n..];
        }
        Ok(())
    }
}

impl Snapshot {
    pub fn can_extend(&self, cache: &BuildCache, limits: CacheLimits) -> bool {
        let overlay = self.overlay.as_ref().map(|o| &o.cache);
        self.summaries.additions_only(
            cache.summaries.len(),
            cache.authored_summaries.len() + overlay.map_or(0, |c| c.summaries.len()),
        ) && self.bodies.additions_only(
            cache.bodies.len(),
            cache.authored_bodies.len() + overlay.map_or(0, |c| c.bodies.len()),
        ) && self.requests.additions_only(
            cache.retained_requests.len(),
            cache.authored_retained_requests.len()
                + overlay.map_or(0, |c| c.retained_requests.len()),
        ) && self.mappings.additions_only(
            cache.mappings.len(),
            cache.authored_mappings.len() + overlay.map_or(0, |c| c.mappings.len()),
        ) && cache.entry_counts().fits(limits.max_entries)
            && cache.usage().fits(limits)
    }

    /// Called under the companion writer lock. Compare all bytes and EOF,
    /// never just the header checksum, file size, or modification time.
    pub fn matches(&self, path: &Path) -> io::Result<bool> {
        let base;
        let path = if let Some(overlay) = &self.overlay {
            if !super::delta::matches(path, &overlay.bytes)? {
                return Ok(false);
            }
            base = super::delta::base_path(path);
            super::files::reject_special(&base)?;
            &base
        } else {
            path
        };
        self.matches_base(path)
    }

    pub(super) fn matches_base(&self, path: &Path) -> io::Result<bool> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let mut buffer = [0u8; 32 * 1024];
        for expected in
            std::iter::once(self.header.as_slice()).chain(self.payload.chunks(buffer.len()))
        {
            let chunk = &mut buffer[..expected.len()];
            match file.read_exact(chunk) {
                Ok(()) if chunk == expected => {}
                Ok(()) => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(file.read(&mut buffer[..1])? == 0)
    }
}
