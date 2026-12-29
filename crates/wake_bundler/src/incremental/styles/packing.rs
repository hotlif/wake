//! Combine adjacent leaf styles in runtime dependency order. The JS graph stays intact.
//! Each contributing chunk references the same URL, deduplicated by the style loader.
use super::{ChunkGraph, Sheet};
use crate::ChunkKind;
use std::collections::BTreeMap;
use wake_common::{FxHashMap, FxHashSet, Span};
use wake_css::syntax::{CssSyntaxItemKind as Item, CssSyntaxKind as Kind, CssSyntaxTree};

const SMALL: usize = 8 * 1024;
const MIN_TARGET: usize = 16 * 1024;
const MAX_TARGET: usize = 32 * 1024;
const MAX_PACK: usize = 64 * 1024;
const EXTRA_PER_ROOT: usize = 16 * 1024;
const REQUEST_GOAL: usize = 3;

// CSS Modules may contain :global and Crab CSS can emit globalStyle or keyframes.
// Only accept flat rules targeting generated classes, never a global selector list.
fn local_rules(sheet: &Sheet, classes: &FxHashMap<u32, std::sync::Arc<Vec<String>>>) -> bool {
    let names: FxHashSet<&str> = sheet
        .owners
        .iter()
        .filter_map(|id| classes.get(id))
        .flat_map(|names| names.iter().map(String::as_str))
        .collect();
    if names.is_empty() {
        return false;
    }
    let css = &sheet.css;
    let tree = CssSyntaxTree::parse(css, Span::new(0, css.len() as u32));
    tree.errors.is_empty()
        && !tree.items.is_empty()
        && tree.items.iter().all(|rule| {
            if !matches!(rule.kind, Item::QualifiedRule)
                || rule.block(&tree.nodes).is_none()
                || !rule
                    .children
                    .iter()
                    .all(|child| matches!(child.kind, Item::Declaration(_)))
            {
                return false;
            }
            // Functions such as :is() keep their own comma tokens in child nodes.
            rule.nodes(&tree.nodes).split(|n| matches!(n.kind, Kind::Comma)).all(|part| {
                let mut selector = part.iter().skip_while(|n|n.is_trivia()).map(|n| &n.kind);
                matches!((selector.next(), selector.next()),
                    (Some(Kind::Delim('.')), Some(Kind::Ident(name))) if names.contains(name.as_str()))
            })
        })
}

#[derive(Default)]
struct Route {
    requests: usize,
    remaining: usize,
    extra: usize,
}

// Keep the decision local to avoid reshuffling unrelated packs when another
// route changes. Only routes that need every member can drive a larger pack.
fn should_join(
    bytes: usize,
    size: usize,
    original: &FxHashMap<u32, usize>,
    roots: &[u32],
    routes: &FxHashMap<u32, Route>,
) -> bool {
    let total = bytes + size;
    if total > MAX_PACK {
        return false;
    }
    let mut common = 0;
    let mut union = original.len();
    let mut pressure = 0;
    let mut remaining = 0;
    for root in roots {
        match original.get(root) {
            None => {
                if routes[root].extra + bytes > EXTRA_PER_ROOT {
                    return false;
                }
                union += 1;
            }
            Some(&used) if used == bytes => {
                common += 1;
                pressure = pressure.max(routes[root].requests);
                remaining = remaining.max(routes[root].remaining);
            }
            _ => {}
        }
    }
    if common == 0
        || original
            .keys()
            .any(|r| roots.binary_search(r).is_err() && routes[r].extra + size > EXTRA_PER_ROOT)
    {
        return false;
    }

    let small = bytes.min(size) < SMALL;
    let busy = pressure > REQUEST_GOAL;
    // Avoid invalidating a large cached sheet for a sparsely shared sibling.
    // Above the sweet spot, only absorb a small fragment under high pressure.
    if total > MAX_TARGET {
        return busy && small && common * 4 >= union * 3 && remaining < MIN_TARGET;
    }
    // Leave enough for the next pack when the remaining run can fill one.
    if bytes >= MIN_TARGET
        && bytes + remaining > MAX_TARGET
        && remaining >= MIN_TARGET
        && remaining - size < MIN_TARGET
    {
        return false;
    }
    if bytes >= MIN_TARGET || size >= MIN_TARGET {
        return common * 2 >= union && (small || busy);
    }
    small || busy || (total >= MIN_TARGET && common * 2 >= union)
}

pub(super) fn pack(
    graph: &ChunkGraph,
    sheets: &mut BTreeMap<u32, Sheet>,
    classes: &FxHashMap<u32, std::sync::Arc<Vec<String>>>,
) {
    let mut routes = FxHashMap::<u32, Route>::default();
    let mut shared = Vec::new();
    for (&id, sheet) in sheets.iter() {
        let chunk = &graph.chunks[id as usize];
        if chunk.kind == ChunkKind::Shared {
            shared.push(id);
            for &root in &chunk.roots {
                let route = routes.entry(root).or_default();
                route.requests += 1;
                route.remaining += sheet.css.len();
            }
        }
    }
    if shared.len() < 2 {
        return;
    }
    // A group must benefit at least one common route. Each other route pays
    // only for siblings it did not originally request, across ALL groups.
    let mut group = None;
    let mut original = FxHashMap::<u32, usize>::default();
    for id in shared {
        let sheet = &sheets[&id];
        let size = sheet.css.len();
        let roots = &graph.chunks[id as usize].roots;
        let eligible = !(size == 0
            || size >= MAX_PACK
            || !sheet.unscoped.is_empty()
            || graph
                .chunk_deps
                .get(&id)
                .is_some_and(|deps| !deps.is_empty())
            || !local_rules(sheet, classes));
        let merge = group.filter(|&first| {
            eligible && should_join(sheets[&first].css.len(), size, &original, roots, &routes)
        });
        for r in roots {
            routes.get_mut(r).unwrap().remaining -= size;
        }
        if !eligible {
            group = None;
            continue;
        }
        if let Some(first) = merge {
            let part = sheets.remove(&id).unwrap();
            let dest = sheets.get_mut(&first).unwrap();
            for r in original.keys() {
                if roots.binary_search(r).is_err() {
                    routes.get_mut(r).unwrap().extra += size;
                }
            }
            for &r in roots {
                let route = routes.get_mut(&r).unwrap();
                if original.contains_key(&r) {
                    route.requests -= 1;
                } else {
                    route.extra += dest.css.len();
                }
                *original.entry(r).or_default() += size;
            }
            dest.css.push_str(&part.css);
            dest.owners.extend(part.owners);
            dest.chunks.push(id);
        } else {
            group = Some(id);
            original.clear();
            original.extend(roots.iter().map(|&r| (r, size)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_requires_high_overlap_pressure_and_a_short_tail() {
        let original = (0..4).map(|r| (r, 60 * 1024)).collect();
        let mut routes: FxHashMap<_, _> = (0..4)
            .map(|r| {
                (
                    r,
                    Route {
                        requests: 4,
                        remaining: 4096,
                        extra: 0,
                    },
                )
            })
            .collect();
        let join = |size, roots: &[u32], routes: &FxHashMap<_, _>| {
            should_join(60 * 1024, size, &original, roots, routes)
        };
        assert!(join(4096, &[0, 1, 2], &routes));
        assert!(!join(4097, &[0, 1, 2], &routes));
        assert!(!join(4096, &[0, 1], &routes));
        routes.get_mut(&0).unwrap().remaining = MIN_TARGET;
        assert!(!join(4096, &[0, 1, 2], &routes));
        for r in routes.values_mut() {
            r.remaining = 4096;
            r.requests = 3;
        }
        assert!(!join(4096, &[0, 1, 2], &routes));
    }

    #[test]
    fn extra_bytes_are_charged_across_packs_on_both_sides() {
        let original = [(0, 8192), (1, 8192)].into_iter().collect();
        let mut routes: FxHashMap<_, _> = (0..3)
            .map(|r| {
                (
                    r,
                    Route {
                        requests: 5,
                        remaining: 8192,
                        extra: 8192,
                    },
                )
            })
            .collect();
        let join = |routes: &FxHashMap<_, _>| should_join(8192, 8192, &original, &[0, 2], routes);
        assert!(join(&routes));
        for r in [1, 2] {
            routes.get_mut(&r).unwrap().extra += 1;
            assert!(!join(&routes));
            routes.get_mut(&r).unwrap().extra -= 1;
        }
    }
}
