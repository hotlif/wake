//! A repeated stylesheet is also a cascade position. Only remove positions
//! that cannot restore a declaration overridden by a different lazy sheet.
use super::{BTreeMap, FxHashMap, FxHashSet, Sheet};
use wake_common::Span;
use wake_css::syntax::{CssSyntaxItemKind as Item, CssSyntaxTree};

fn properties(css: &str) -> Option<FxHashSet<String>> {
    let tree = CssSyntaxTree::parse(css, Span::new(0, css.len() as u32));
    if !tree.errors.is_empty() || tree.items.is_empty() {
        return None;
    }
    let mut names = FxHashSet::default();
    for rule in &tree.items {
        if !matches!(rule.kind, Item::QualifiedRule) || !rule.block(&tree.nodes)?.closed {
            return None;
        }
        for child in &rule.children {
            let Item::Declaration(decl) = &child.kind else {
                return None;
            };
            names.insert(decl.name.to_ascii_lowercase());
        }
    }
    Some(names)
}

pub(super) fn adjacent(css: &str) -> bool {
    properties(css).is_some()
}

// Only prove independence for properties that cannot be set by a shorthand.
// Unknown properties and logical/physical aliases stay at their original sites.
fn independent(name: &str) -> bool {
    matches!(
        name,
        "color"
            | "opacity"
            | "display"
            | "visibility"
            | "z-index"
            | "position"
            | "pointer-events"
            | "box-sizing"
    )
}

pub(super) fn reuse(sheets: &mut BTreeMap<u32, Sheet>) {
    if sheets.len() < 2 {
        return;
    }
    // Hash collisions are resolved by full text equality, never by filename digest.
    let mut first = FxHashMap::<&str, u32>::default();
    let mut aliases = Vec::new();
    for (&id, sheet) in sheets.iter() {
        let owner = *first.entry(&sheet.css).or_insert(id);
        if owner != id {
            aliases.push((owner, id));
        }
    }
    if aliases.is_empty() {
        return;
    }
    // The entry is always first. Only asynchronously activated sheets can
    // intervene between two loads, regardless of the navigation order.
    let mut writers = FxHashMap::<String, usize>::default();
    let mut candidates = FxHashMap::default();
    let repeated: FxHashSet<_> = aliases.iter().map(|&(owner, _)| owner).collect();
    let mut lazy_count = 0;
    for (css, id) in first {
        if id == 0 && !repeated.contains(&id) {
            continue;
        }
        let Some(names) = properties(css) else { return };
        if id != 0 {
            lazy_count += 1;
            for name in &names {
                *writers.entry(name.clone()).or_default() += 1;
            }
        }
        if repeated.contains(&id) {
            candidates.insert(id, names);
        }
    }
    candidates.retain(|&owner, names| {
        let own = usize::from(owner != 0);
        // With no other lazy text even shorthand declarations cannot conflict.
        lazy_count == own
            || (!writers.contains_key("all")
                && names.iter().all(|name| {
                    independent(name) && writers.get(name).copied().unwrap_or(0) == own
                }))
    });
    for (owner, id) in aliases {
        if !candidates.contains_key(&owner) {
            continue;
        }
        let other = sheets.remove(&id).unwrap();
        let sheet = sheets.get_mut(&owner).unwrap();
        sheet.owners.extend(other.owners);
        sheet.unscoped.extend(other.unscoped);
        // HTML installs entry CSS. Lazy chunks share the runtime's URL promise.
        if owner != 0 {
            sheet.chunks.extend(other.chunks);
        }
    }
}
