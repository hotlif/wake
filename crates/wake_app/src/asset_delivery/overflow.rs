//! Enforce the per-script registration limit without dropping shard edges.
use super::*;

// Reverse lookup is local to a table that the route already needs. Runs
// share a start RouteID and an offset into a byte array of selectors.
fn reverse_index(entries: &BTreeMap<u32, u8>) -> Option<Vec<u8>> {
    let mut slots = Vec::new();
    let mut runs = Vec::new();
    let mut last = None;
    for (&id, &slot) in entries {
        if let Some(prev) = last
            && (id - prev) / 2 <= 6
        {
            slots.resize(slots.len() + ((id - prev) / 2) as usize - 1, 0);
        } else {
            runs.extend_from_slice(&id.to_le_bytes());
            word(&mut runs, slots.len());
        }
        slots.push(slot);
        if slots.len() + runs.len() + 4 > LIMIT {
            return None;
        }
        last = Some(id);
    }
    let count = runs.len() / 6;
    let size = slots.len();
    slots.extend(runs);
    word(&mut slots, size);
    word(&mut slots, count);
    Some(slots)
}

pub(super) fn limit_hints(
    targets: &[BTreeSet<u32>],
    callers: &mut [CallerHints],
    schedule: &mut Schedule,
    shards: &BTreeMap<u32, Shard>,
) -> Result<(), WakeError> {
    let mut indexes = BTreeMap::<u32, BTreeMap<u32, u8>>::new();
    let mut available = BTreeMap::new();
    for (ids, hints) in targets.iter().zip(callers) {
        if fits(hints.sparse.len()) || hints.matrix.as_ref().is_some_and(|data| fits(data.len())) {
            continue;
        }
        let rows = ids
            .iter()
            .filter_map(|id| schedule.local.get(id).map(|deps| (*id, deps.as_slice())))
            .collect::<Vec<_>>();
        let mut columns = BTreeMap::<u32, BTreeMap<u32, u8>>::new();
        for &(route, deps) in &rows {
            for &dep in deps {
                columns
                    .entry(dep >> 8)
                    .or_default()
                    .insert(route, dep as u8);
            }
        }
        // Changing a width leaves the descriptor's varint length intact:
        // only the low six bits change. Count the bit savings first and
        // construct just one matrix even for callers with huge fan-out.
        let mut remote = BTreeSet::new();
        let (layout, header, mut bits) = layout(&rows, &remote);
        let limit = hints.matrix.as_ref().unwrap_or(&hints.sparse).len();
        let mut candidates = columns
            .into_iter()
            .map(|(shard, entries)| {
                let col = &layout[&shard];
                (col.width() as usize * col.count, shard, entries)
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|(gain, id, _)| (std::cmp::Reverse(*gain), *id));
        let mut pending = Vec::new();
        for (gain, shard, entries) in candidates {
            if gain == 0 {
                break;
            }
            let capacity = match available.entry(shard) {
                std::collections::btree_map::Entry::Occupied(size) => *size.get(),
                std::collections::btree_map::Entry::Vacant(size) => {
                    *size.insert(LIMIT - serialize(shard, &shards[&shard])?.len())
                }
            };
            let mut merged = indexes.get(&shard).cloned().unwrap_or_default();
            merged.extend(entries);
            let Some(index) = reverse_index(&merged).filter(|data| data.len() <= capacity) else {
                continue;
            };
            remote.insert(shard);
            bits -= gain;
            pending.push((shard, merged, index));
            if fits(header.len() + bits.div_ceil(8)) {
                break;
            }
        }
        if !pending.is_empty()
            && let Some(data) = packed(&rows, limit, &remote)
        {
            hints.matrix = Some(data);
            for (shard, merged, index) in pending {
                indexes.insert(shard, merged);
                schedule.reverse.insert(shard, index);
            }
        }
    }
    Ok(())
}

pub(super) fn registration(hints: String, embedded: &mut BTreeMap<String, String>) -> String {
    if CALL_PREFIX.len() + hints.len() + CALL_SUFFIX.len() <= CALLER_LIMIT {
        format!("{CALL_PREFIX}{hints}{CALL_SUFFIX}")
    } else {
        // Exact membership alone can exceed a fixed number of bits.
        // Keep the irreducible stream in the already required HTML.
        let key = hex(&hash(hints.as_bytes()));
        embedded.insert(key.clone(), hints);
        format!("__wake__.routes(document.getElementById('wake-{key}').content);\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_counts_wrapper_padding_and_deduplicates_exact_overflow() {
        let mut embedded = BTreeMap::new();
        let max = (CALLER_LIMIT - CALL_PREFIX.len() - CALL_SUFFIX.len()) / 4 * 3;
        assert!(fits(max));
        assert!(!fits(max + 1));
        let inline = registration(STANDARD.encode(vec![0; max]), &mut embedded);
        assert!(inline.len() <= CALLER_LIMIT && embedded.is_empty());
        let data = STANDARD.encode(vec![1; max + 1]);
        let first = registration(data.clone(), &mut embedded);
        assert_eq!(first, registration(data.clone(), &mut embedded));
        assert!(first.len() <= CALLER_LIMIT);
        assert_eq!(embedded.values().collect::<Vec<_>>(), [&data]);
    }

    #[test]
    fn full_tables_never_overflow_or_discard_exact_membership() {
        let mut schedule = Schedule::default();
        let mut shards = BTreeMap::new();
        for shard in 17..33u32 {
            let mut records: Shard = (0..128)
                .map(|slot| {
                    (
                        (shard << 8) + slot * 2,
                        Record {
                            name: String::new(),
                            id: [0; 8],
                            version: [0; 16],
                            deps: vec![],
                        },
                    )
                })
                .collect();
            let room = LIMIT - serialize(shard, &records).unwrap().len();
            records.values_mut().next().unwrap().name = "a".repeat(room);
            shards.insert(shard, records);
        }
        for i in 0..500u32 {
            schedule.local.insert(
                65536 + i * 2,
                (17..33)
                    .map(|s| (s << 8) + (if s == 18 { i / 128 } else { (s * i) % 128 }) * 2)
                    .collect(),
            );
        }
        let targets = schedule.local.keys().copied().collect::<BTreeSet<_>>();
        let mut callers = [caller_hints(targets.iter().copied(), &schedule)];
        let before = callers[0].matrix.clone().unwrap();
        assert!(!fits(before.len()));
        limit_hints(&[targets], &mut callers, &mut schedule, &shards).unwrap();
        assert!(schedule.reverse.is_empty());
        assert_eq!(callers[0].matrix.as_ref(), Some(&before));
        let mut embedded = BTreeMap::new();
        let [caller] = callers;
        assert!(registration(caller.encode(true), &mut embedded).len() <= CALLER_LIMIT);
        assert_eq!(
            STANDARD.decode(embedded.values().next().unwrap()).unwrap(),
            before
        );
    }
}
