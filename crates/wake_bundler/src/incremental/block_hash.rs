//! Incremental XXH3-64 for retained factory pages. The default XXH3 long
//! input format adds 16 stripes before scrambling the eight accumulators.
//! Only the additions are independent of prior input. Cache those, never a
//! digest of digests, so the published name is identical to xxh3_64(bytes).
//! See the xxHash specification, XXH3, "Long inputs".

use super::{Executor, factory_pages::DeferredChunk, flow};
use std::sync::Arc;

const BLOCK: usize = 1024;
// Keep the same contribution budget at all output sizes. Beyond this
// prefix, fold uncached blocks in byte order without throwing away the index.
const CACHED_BLOCKS: usize = 16 * 1024 * 1024 / BLOCK;
// Each independent job owns a reusable 32 KiB buffer for 512 KiB of input.
const TILE: usize = 512;
type Lanes = [u64; 8];

#[derive(Default, Clone)]
pub(super) struct BlockHash {
    offsets: Vec<usize>,
    sums: Vec<Vec<Lanes>>,
}

impl BlockHash {
    // Offsets include the wrapper prefix and suffix. Small, uncached
    // artifacts cannot supply an index for a direct buffer patch.
    pub(super) fn patch_offsets(&self, page: usize) -> Option<(usize, usize)> {
        let start = *self.offsets.get(page + 1)?;
        Some((start, self.offsets[self.offsets.len() - 2]))
    }

    // The owner certifies that all pages except 'changed' are unchanged.
    // Wrappers can change independently on every publication.
    pub(super) fn digest<'a>(
        &mut self,
        prefix: &'a str,
        count: usize,
        page: impl Fn(usize) -> &'a str,
        suffix: &'a str,
        changed: Option<usize>,
    ) -> u64 {
        self.digest_inner(prefix, count, page, suffix, changed, None, || {})
    }

    // Host only. Queue independent contribution ranges before starting
    // publication. No worker depends on the strings being moved or copied.
    pub(super) fn publish_digest(
        &mut self,
        snapshot: &Arc<DeferredChunk>,
        changed: Option<usize>,
        exec: &Executor,
        publish: impl FnOnce(),
    ) -> u64 {
        let pages = snapshot.pages();
        self.digest_inner(
            snapshot.part(0).unwrap(),
            pages.len(),
            |i| snapshot.part(i + 1).unwrap(),
            snapshot.part(pages.len() + 1).unwrap(),
            changed,
            Some((snapshot, exec)),
            publish,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn digest_inner<'a>(
        &mut self,
        prefix: &'a str,
        count: usize,
        page: impl Fn(usize) -> &'a str,
        suffix: &'a str,
        changed: Option<usize>,
        parallel: Option<(&Arc<DeferredChunk>, &Executor)>,
        publish: impl FnOnce(),
    ) -> u64 {
        let mut publish = Some(publish);
        let part = |i: usize| match i {
            0 => prefix.as_bytes(),
            n if n > count => suffix.as_bytes(),
            n => page(n - 1).as_bytes(),
        };
        // Only the changed page can shift subsequent stripes. Keep all
        // complete blocks preceding it and adjust offsets without opening
        // the other pages. The wrappers are independent of the page proof.
        let mut stable = None;
        let mut reusable = 0;
        if let Some(i) = changed.filter(|&i| {
            i < count && self.offsets.len() == count + 3 && self.offsets[1] == prefix.len()
        }) {
            let start = self.offsets[i + 1];
            let old_end = self.offsets[i + 2];
            let end = start + page(i).len();
            reusable = start / BLOCK;
            if end == old_end && self.offsets[count + 2] - self.offsets[count + 1] == suffix.len() {
                stable = Some(i);
            } else {
                for offset in &mut self.offsets[i + 2..=count + 1] {
                    *offset = (*offset - old_end) + end;
                }
                self.offsets[count + 2] = self.offsets[count + 1] + suffix.len();
            }
        } else {
            self.offsets.clear();
            self.offsets.push(0);
            for i in 0..count + 2 {
                self.offsets.push(self.offsets[i] + part(i).len());
            }
        }
        let offsets = &self.offsets;
        let len = offsets[count + 2];
        if len < 16 * BLOCK {
            *self = Self::default();
            let mut hash = xxhash_rust::xxh3::Xxh3::new();
            for i in 0..count + 2 {
                hash.update(part(i));
            }
            publish.take().unwrap()();
            return hash.digest();
        }
        let mut read = block_reader(offsets, part);
        let full_blocks = (len - 1) / BLOCK;
        let blocks = full_blocks.min(CACHED_BLOCKS);
        let sums = &mut self.sums;
        sums.resize_with(blocks.div_ceil(TILE), Vec::new);
        if let Some(i) = stable {
            for (start, end) in [
                (0, prefix.len()),
                (offsets[i + 1], offsets[i + 2]),
                (len - suffix.len(), len),
            ] {
                for b in start / BLOCK..end.div_ceil(BLOCK).min(blocks) {
                    sums[b / TILE][b % TILE] = read(b * BLOCK, BLOCK, 0);
                }
            }
        } else {
            let first = reusable.min(blocks);
            for b in 0..prefix.len().div_ceil(BLOCK).min(first) {
                sums[b / TILE][b % TILE] = read(b * BLOCK, BLOCK, 0);
            }
            // A truncation can land exactly on a tile boundary.
            if let Some(last) = sums.last_mut() {
                last.truncate((blocks - 1) % TILE + 1);
            }
            if let Some((snapshot, exec)) = parallel.filter(|_| blocks - first >= TILE) {
                let offsets: Arc<[usize]> = Arc::from(offsets.as_slice());
                let mut jobs = Vec::with_capacity(sums.len() - first / TILE);
                for (index, tile) in sums.iter_mut().enumerate().skip(first / TILE) {
                    let mut owned = std::mem::take(tile);
                    let offsets = offsets.clone();
                    let snapshot = snapshot.clone();
                    // Let queued output copies run before the next tile.
                    jobs.push(exec.start_background(move || {
                        let mut read =
                            block_reader(&offsets, |i| snapshot.part(i).unwrap().as_bytes());
                        fill_tile(&mut owned, index, first, blocks, &mut read);
                        (index, owned)
                    }));
                }
                publish.take().unwrap()();
                flow::ordered(jobs, |(i, tile)| sums[i] = tile);
            } else {
                for (index, tile) in sums.iter_mut().enumerate().skip(first / TILE) {
                    fill_tile(tile, index, first, blocks, &mut read);
                }
            }
        }
        if let Some(publish) = publish {
            publish();
        }
        let mut acc = INITIAL;
        for block in sums
            .iter()
            .flatten()
            .copied()
            .chain((blocks..full_blocks).map(|b| read(b * BLOCK, BLOCK, 0)))
        {
            for i in 0..8 {
                let v = acc[i].wrapping_add(block[i]);
                acc[i] = (v ^ (v >> 47) ^ word(&SECRET, 128 + i * 8)).wrapping_mul(0x9e3779b1);
            }
        }
        let start = full_blocks * BLOCK;
        let tail = read(start, (len - start - 1) / 64 * 64, 0);
        let last = read(len - 64, 64, 121);
        for i in 0..8 {
            acc[i] = acc[i].wrapping_add(tail[i]).wrapping_add(last[i]);
        }
        let mut result = (len as u64).wrapping_mul(INITIAL[1]);
        for i in (0..8).step_by(2) {
            let low = acc[i] ^ word(&SECRET, 11 + i * 8);
            let high = acc[i + 1] ^ word(&SECRET, 19 + i * 8);
            let product = u128::from(low) * u128::from(high);
            result = result.wrapping_add(product as u64 ^ (product >> 64) as u64);
        }
        result = (result ^ (result >> 37)).wrapping_mul(0x165667919e3779f9);
        result ^ (result >> 32)
    }
}

fn fill_tile(
    tile: &mut Vec<Lanes>,
    index: usize,
    first: usize,
    blocks: usize,
    read: &mut impl FnMut(usize, usize, usize) -> Lanes,
) {
    let start = index * TILE;
    tile.truncate(first.saturating_sub(start));
    let range = start.max(first)..(start + TILE).min(blocks);
    tile.reserve_exact(range.len());
    tile.extend(range.map(|b| read(b * BLOCK, BLOCK, 0)));
}

fn block_reader<'a, 'b>(
    offsets: &'b [usize],
    part: impl Fn(usize) -> &'a [u8] + 'b,
) -> impl FnMut(usize, usize, usize) -> Lanes + 'b
where
    'a: 'b,
{
    // Byte ranges may split UTF-8, and a block may span several pages.
    let mut scratch = [0u8; BLOCK];
    // The same page normally supplies many consecutive blocks. Retain
    // its borrowed bytes for this tile, including the last page of a split.
    let mut cursor = 0;
    let mut current = part(0);
    move |start: usize, size: usize, secret_start: usize| {
        if offsets[cursor] > start || offsets[cursor + 1] <= start {
            cursor = offsets.partition_point(|&o| o <= start) - 1;
            current = part(cursor);
        }
        let first = &current[start - offsets[cursor]..];
        if first.len() >= size {
            return contribution(&first[..size], secret_start);
        }
        scratch[..first.len()].copy_from_slice(first);
        let mut filled = first.len();
        while filled < size {
            cursor += 1;
            current = part(cursor);
            let n = current.len().min(size - filled);
            scratch[filled..filled + n].copy_from_slice(&current[..n]);
            filled += n;
        }
        contribution(&scratch[..size], secret_start)
    }
}

#[inline]
fn word(bytes: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap())
}

fn contribution(bytes: &[u8], secret_start: usize) -> Lanes {
    let mut sums = [0u64; 8];
    for (s, stripe) in bytes.as_chunks::<64>().0.iter().enumerate() {
        let off = secret_start + 8 * s;
        let key = &SECRET[off..off + 64];
        for i in 0..8 {
            let x = word(stripe, i * 8);
            let keyed = x ^ word(key, i * 8);
            sums[i ^ 1] = sums[i ^ 1].wrapping_add(x);
            sums[i] = sums[i].wrapping_add((keyed & 0xffff_ffff) * (keyed >> 32));
        }
    }
    sums
}

// XXH3 standard initial lanes and default secret (xxHash specification).
const INITIAL: Lanes = [
    0xc2b2ae3d,
    0x9e3779b185ebca87,
    0xc2b2ae3d27d4eb4f,
    0x165667b19e3779f9,
    0x85ebca77c2b2ae63,
    0x85ebca77,
    0x27d4eb2f165667c5,
    0x9e3779b1,
];
const SECRET: [u8; 192] = [
    0xb8, 0xfe, 0x6c, 0x39, 0x23, 0xa4, 0x4b, 0xbe, 0x7c, 0x01, 0x81, 0x2c, 0xf7, 0x21, 0xad, 0x1c,
    0xde, 0xd4, 0x6d, 0xe9, 0x83, 0x90, 0x97, 0xdb, 0x72, 0x40, 0xa4, 0xa4, 0xb7, 0xb3, 0x67, 0x1f,
    0xcb, 0x79, 0xe6, 0x4e, 0xcc, 0xc0, 0xe5, 0x78, 0x82, 0x5a, 0xd0, 0x7d, 0xcc, 0xff, 0x72, 0x21,
    0xb8, 0x08, 0x46, 0x74, 0xf7, 0x43, 0x24, 0x8e, 0xe0, 0x35, 0x90, 0xe6, 0x81, 0x3a, 0x26, 0x4c,
    0x3c, 0x28, 0x52, 0xbb, 0x91, 0xc3, 0x00, 0xcb, 0x88, 0xd0, 0x65, 0x8b, 0x1b, 0x53, 0x2e, 0xa3,
    0x71, 0x64, 0x48, 0x97, 0xa2, 0x0d, 0xf9, 0x4e, 0x38, 0x19, 0xef, 0x46, 0xa9, 0xde, 0xac, 0xd8,
    0xa8, 0xfa, 0x76, 0x3f, 0xe3, 0x9c, 0x34, 0x3f, 0xf9, 0xdc, 0xbb, 0xc7, 0xc7, 0x0b, 0x4f, 0x1d,
    0x8a, 0x51, 0xe0, 0x4b, 0xcd, 0xb4, 0x59, 0x31, 0xc8, 0x9f, 0x7e, 0xc9, 0xd9, 0x78, 0x73, 0x64,
    0xea, 0xc5, 0xac, 0x83, 0x34, 0xd3, 0xeb, 0xc3, 0xc5, 0x81, 0xa0, 0xff, 0xfa, 0x13, 0x63, 0xeb,
    0x17, 0x0d, 0xdd, 0x51, 0xb7, 0xf0, 0xda, 0x49, 0xd3, 0x16, 0x55, 0x26, 0x29, 0xd4, 0x68, 0x9e,
    0x2b, 0x16, 0xbe, 0x58, 0x7d, 0x47, 0xa1, 0xfc, 0x8f, 0xf8, 0xb8, 0xd1, 0x7a, 0xd0, 0x31, 0xce,
    0x45, 0xcb, 0x3a, 0x8f, 0x95, 0x16, 0x04, 0x28, 0xaf, 0xd7, 0xfb, 0xca, 0xbb, 0x4b, 0x40, 0x7e,
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resize_reuses_unshifted_blocks_without_reading_their_pages() {
        let mut cache = BlockHash::default();
        let mut pages = vec!["x".repeat(4096); 64];
        cache.digest("a", pages.len(), |i| &pages[i], "", None);
        for width in [1, 4096, 1025, 0, 8192] {
            pages[60] = "y".repeat(width);
            let digest = cache.digest(
                "b",
                pages.len(),
                |i| {
                    assert!(i == 0 || i >= 59);
                    &pages[i]
                },
                "",
                Some(60),
            );
            let full = format!("b{}", pages.concat());
            assert_eq!(digest, xxhash_rust::xxh3::xxh3_64(full.as_bytes()));
        }
    }

    #[test]
    fn crossing_the_contribution_budget_reuses_the_cached_prefix() {
        let mut hash = BlockHash::default();
        let mut pages = vec!["x".repeat(128 * BLOCK); 128];
        for (index, size) in [(127, 126), (127, 129), (32, 128), (127, 127)] {
            pages[index] = "y".repeat(size * BLOCK);
            let changed = (!hash.offsets.is_empty()).then_some(index);
            let digest = hash.digest(
                "a",
                pages.len(),
                |i| {
                    if changed.is_some() {
                        assert!(i == 0 || i == 127 || index.abs_diff(i) <= 1);
                    }
                    &pages[i]
                },
                "b",
                changed,
            );
            let expected = format!("a{}b", pages.concat());
            assert_eq!(digest, xxhash_rust::xxh3::xxh3_64(expected.as_bytes()));
            assert!(hash.sums.len() * TILE <= 16 * 1024);
        }
    }

    #[test]
    fn sparse_digest_skips_distant_pages_and_matches_full_hash() {
        let mut hash = BlockHash::default();
        let mut pages = vec!["01234567".repeat(512); 128];
        for (prefix, changed) in [
            ("first", None),
            ("other", Some(60)),
            ("again", Some(0)),
            ("final", Some(127)),
        ] {
            if let Some(i) = changed {
                pages[i] = "🦀".repeat(1024);
            }
            let got = hash.digest(
                prefix,
                pages.len(),
                |i| {
                    if let Some(dirty) = changed {
                        assert!(i == 0 || i == 127 || i.abs_diff(dirty) <= 1);
                    }
                    &pages[i]
                },
                "!",
                changed,
            );
            let bytes = format!("{prefix}{}!", pages.concat());
            assert_eq!(got, xxhash_rust::xxh3::xxh3_64(bytes.as_bytes()));
        }
    }

    #[test]
    fn exact_block_lengths_and_short_tails_match_full_hash() {
        let mut hash = BlockHash::default();
        for n in [
            0, 240, 241, 16383, 16384, 16385, 16447, 16448, 16449, 17408, 17409,
        ] {
            let page = "ab".repeat(n);
            let page = &page[..n];
            assert_eq!(
                hash.digest("", 1, |_| page, "", Some(0)),
                xxhash_rust::xxh3::xxh3_64(page.as_bytes())
            );
        }
    }

    #[test]
    fn fragmented_hash_matches_original_at_stripe_and_block_boundaries() {
        let mut hash = BlockHash::default();
        let mut pages = [
            "🦀".repeat(4096),
            String::new(),
            "x".repeat(3500),
            "end".into(),
        ];
        for len in [0, 1, 63, 64, 65, 1023, 1024, 1025, 4095, 4096] {
            pages[2] = "x".repeat(len);
            for (prefix, i) in [("header", 2), ("edited", 0), ("second", 3), ("", 1)] {
                let n = pages[i].len();
                pages[i] = "a".repeat(n);
                let whole = format!("{prefix}{}!", pages.concat());
                let got = hash.digest(prefix, pages.len(), |i| &pages[i], "!", Some(i));
                assert_eq!(got, xxhash_rust::xxh3::xxh3_64(whole.as_bytes()));
            }
        }
    }
}
