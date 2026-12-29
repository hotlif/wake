//! WKM3 wire addresses. The application linker repeats the same layout on
//! final chunks. Graph ids and factory ids remain private to the bundler.
use crate::ChunkKind;
use std::collections::BTreeMap;

pub fn asset_routes<'a>(
    chunks: impl Iterator<Item = (u32, &'a str, ChunkKind, usize)>,
) -> BTreeMap<u32, u32> {
    let mut buckets = [Vec::new(), Vec::new()];
    for (id, name, kind, degree) in chunks {
        if kind == ChunkKind::Initial {
            continue;
        }
        let key = xxhash_rust::xxh3::xxh3_64(name.as_bytes());
        // Two 30-byte records, both names, selector offsets, group and
        // worst-case varints. Budget before emission, irrespective of minify.
        buckets[usize::from(kind == ChunkKind::Shared)].push((
            key,
            id,
            112 + 2 * name.len() + 5 * degree,
        ));
    }
    let mut routes = BTreeMap::new();
    for (bucket, mut nodes) in buckets.into_iter().enumerate() {
        nodes.sort_unstable();
        partition(&mut nodes, 1, 0, bucket as u32, &mut routes);
    }
    routes
}

fn partition(
    nodes: &mut [(u64, u32, usize)],
    prefix: u32,
    depth: u32,
    bucket: u32,
    out: &mut BTreeMap<u32, u32>,
) {
    if nodes.len() > 1 && nodes.iter().map(|n| n.2).sum::<usize>() > 8192 && depth < 22 {
        let split = nodes.partition_point(|n| n.0 & (1 << (63 - depth)) == 0);
        // Repeated prefix collisions should not create long single-child paths.
        let mid = if split == 0 || split == nodes.len() {
            nodes.len() / 2
        } else {
            split
        };
        let (left, right) = nodes.split_at_mut(mid);
        partition(left, prefix * 2, depth + 1, bucket, out);
        partition(right, prefix * 2 + 1, depth + 1, bucket, out);
    } else {
        // Low byte indexes a pair of JS/CSS selectors. Prefix has a leading
        // sentinel bit, so expanding one leaf cannot alias its siblings.
        for (slot, &(_, id, _)) in nodes.iter().enumerate() {
            let address = if slot < 128 {
                ((prefix * 2 + bucket) << 8) | (slot as u32 * 2)
            } else {
                0
            };
            out.insert(id, address);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses_are_order_independent_and_split_locally() {
        let names = (0..300).map(|n| format!("page{n}")).collect::<Vec<_>>();
        let nodes = names
            .iter()
            .enumerate()
            .map(|(i, name)| (i as u32, name.as_str(), ChunkKind::Async, 1))
            .collect::<Vec<_>>();
        let routes = asset_routes(nodes.iter().copied());
        assert_eq!(routes, asset_routes(nodes.iter().copied().rev()));
        let mut distinct = std::collections::BTreeSet::new();
        for &id in routes.values() {
            assert!(id > 0 && id & 0x101 == 0 && distinct.insert(id));
        }
        let changed = asset_routes(
            nodes
                .iter()
                .copied()
                .map(|(i, name, kind, n)| (i, name, kind, if i == 0 { 1600 } else { n })),
        );
        assert_ne!(routes[&0] >> 8, changed[&0] >> 8);
        for (&key, &id) in &routes {
            if id >> 8 != routes[&0] >> 8 {
                assert_eq!(changed[&key], id);
            }
        }
    }
}
