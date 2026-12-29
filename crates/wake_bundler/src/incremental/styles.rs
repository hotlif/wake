mod dedup;
mod packing;

use super::{OutputAsset, hash8, portable};
use crate::chunk::{ChunkGraph, ModuleEdges};
use crate::incremental::ModuleTable;
use crate::loader::{is_css_module_path, is_css_path};
use std::collections::BTreeMap;

use wake_common::{FxHashMap, FxHashSet};

/// 从 entry 出发的**依赖后序**编号（模块 id → 序号），即 ESM 的求值顺序：依赖先于消费方，
/// 同一模块的多个依赖按源码中的出现顺序。
///
/// 供 prod CSS 聚合排序用——层叠顺序必须与 dev 的 `<style>` 注入顺序（模块求值序）一致。
/// 深度优先按静态 `deps` 原序展开。动态 import 并不参与入口求值；把它先遍历会让 lazy
/// 子图提前占据 shared module 的 `seen` 槽位，从而颠倒 entry CSS 的 cascade 顺序。
fn css_emission_order(
    edges: &FxHashMap<u32, ModuleEdges>,
    entry_id: u32,
    portable_ids: Option<&portable::Ids>,
) -> FxHashMap<u32, u32> {
    fn visit_static_postorder(
        root: u32,
        edges: &FxHashMap<u32, ModuleEdges>,
        seen: &mut FxHashSet<u32>,
        order: &mut FxHashMap<u32, u32>,
        next: &mut u32,
    ) {
        if !seen.insert(root) {
            return;
        }
        let mut stack: Vec<(u32, usize)> = vec![(root, 0)];
        while let Some((id, dependency_index)) = stack.pop() {
            let Some(module_edges) = edges.get(&id) else {
                order.insert(id, *next);
                *next += 1;
                continue;
            };
            if dependency_index < module_edges.static_targets.len() {
                stack.push((id, dependency_index + 1));
                let child = module_edges.static_targets[dependency_index];
                if seen.insert(child) {
                    stack.push((child, 0));
                }
            } else {
                order.insert(id, *next);
                *next += 1;
            }
        }
    }

    let mut order: FxHashMap<u32, u32> = FxHashMap::default();
    let mut seen: FxHashSet<u32> = FxHashSet::default();
    let mut next = 0u32;
    if edges.contains_key(&entry_id) {
        visit_static_postorder(entry_id, edges, &mut seen, &mut order, &mut next);
    }

    // Visit actual lazy roots before their dependencies. Traversal ids can differ
    // across clean builds and restored sessions, so use portable root ids there.
    let remaining = if let Some(keys) = portable_ids {
        let mut roots = edges
            .values()
            .flat_map(|e| e.dyn_targets.iter().copied())
            .collect::<Vec<_>>();
        roots.sort_unstable_by_key(|id| &keys[id]);
        roots.dedup();
        roots
    } else {
        let mut ids = edges.keys().copied().collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    };
    for id in remaining {
        if !seen.contains(&id) {
            visit_static_postorder(id, edges, &mut seen, &mut order, &mut next);
        }
    }
    order
}

pub(super) fn sort_styles(
    edges: &FxHashMap<u32, ModuleEdges>,
    entry_id: u32,
    styles: &mut [(u32, String)],
    portable_ids: Option<&portable::Ids>,
) {
    if !styles.is_empty() {
        let order = css_emission_order(edges, entry_id, portable_ids);
        styles.sort_by_key(|(id, _)| (order.get(id).copied().unwrap_or(u32::MAX), *id));
    }
}

#[derive(Default)]
struct Sheet {
    css: String,
    owners: Vec<u32>,
    unscoped: Vec<u32>,
    chunks: Vec<u32>,
}

/// Turn extracted module styles into chunk-owned artifacts. The global dependency postorder is
/// preserved inside every chunk; cross-chunk order follows the JavaScript chunk dependency DAG,
/// which the runtime resolves before loading the dependent chunk's own styles.
pub(super) fn build_style_artifacts(
    modules: &ModuleTable,
    chunk_graph: Option<&ChunkGraph>,
    collected_css: &[(u32, String)],
    local_classes: Option<&FxHashMap<u32, std::sync::Arc<Vec<String>>>>,
    minify: bool,
    stable_assets: bool,
) -> (Vec<OutputAsset>, BTreeMap<u32, Vec<String>>) {
    if collected_css.is_empty() {
        return (Vec::new(), BTreeMap::new());
    }
    let _progress = wake_common::progress::step("css-artifacts", String::new);

    let mut sheets = BTreeMap::<u32, Sheet>::new();
    let mut seen = FxHashSet::default();
    let mut previous = FxHashMap::default();
    for (module_id, text) in collected_css {
        // ESM module identity already accounts for aliases and query variants.
        // A module can also contribute distinct generated style payloads.
        if local_classes.is_some() && !seen.insert((*module_id, text.as_str())) {
            continue;
        }
        let id = chunk_graph
            .and_then(|graph| graph.module_chunk.get(module_id).copied())
            .unwrap_or(0);
        let sheet = sheets.entry(id).or_default();
        let duplicate = local_classes.is_some()
            && previous.insert(id, text.as_str()) == Some(text.as_str())
            && dedup::adjacent(text);
        if !duplicate {
            sheet.css.push_str(text);
            if !text.ends_with('\n') {
                sheet.css.push('\n');
            }
        }
        sheet.owners.push(*module_id);
        if modules
            .get(module_id)
            .is_some_and(|module| is_css_path(&module.path) && !is_css_module_path(&module.path))
        {
            sheet.unscoped.push(*module_id);
        }
    }
    for (&id, sheet) in &mut sheets {
        sheet.chunks.push(id);
        if minify {
            sheet.css = wake_css::minify(&sheet.css);
        }
        if local_classes.is_some() {
            wake_css::deduplicate_rules(&mut sheet.css);
        }
    }
    if let (Some(graph), Some(local_classes)) = (chunk_graph, local_classes) {
        packing::pack(graph, &mut sheets, local_classes);
        dedup::reuse(&mut sheets);
    }
    let mut assets = Vec::with_capacity(sheets.len());
    let mut files = BTreeMap::new();
    let mut shared_digests = FxHashMap::<String, usize>::default();
    for (
        chunk_id,
        Sheet {
            css,
            owners: mut owner_module_ids,
            unscoped: mut unscoped_css_owner_module_ids,
            chunks,
        },
    ) in sheets
    {
        // Entry CSS keeps the stable `styles.<hash>.css` public contract even when the
        // JavaScript graph is split and its source entry has a project-specific stem.
        let chunk_name = if chunk_id == 0 {
            "styles"
        } else {
            chunk_graph
                .and_then(|graph| graph.chunks.get(chunk_id as usize))
                .map(|chunk| chunk.name.as_str())
                .unwrap_or("styles")
        };
        // Shared chunk ordinals change when a JS-only dependency is added.
        // Equal bytes kept for separate cascade positions must still get distinct URLs.
        let shared = local_classes.is_some()
            && chunk_graph.is_some_and(|graph| {
                graph.chunks[chunk_id as usize].kind == crate::ChunkKind::Shared
            });
        let digest = if stable_assets || shared {
            crate::loader::digest128(css.as_bytes())
        } else {
            hash8(&css)
        };
        let file_name = if shared {
            let occurrence = shared_digests.entry(digest.clone()).or_default();
            *occurrence += 1;
            if *occurrence == 1 {
                format!("shared.{digest}.css")
            } else {
                format!("shared_{occurrence}.{digest}.css")
            }
        } else {
            format!("{chunk_name}.{digest}.css")
        };
        for id in chunks {
            files.insert(id, vec![file_name.clone()]);
        }
        owner_module_ids.sort_unstable();
        owner_module_ids.dedup();
        unscoped_css_owner_module_ids.sort_unstable();
        unscoped_css_owner_module_ids.dedup();
        assets.push(OutputAsset {
            file_name,
            bytes: css.into_bytes(),
            is_css: true,
            owner_module_ids,
            unscoped_css_owner_module_ids,
        });
    }
    (assets, files)
}
