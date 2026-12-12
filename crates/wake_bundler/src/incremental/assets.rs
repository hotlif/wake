use std::collections::BTreeMap;

use wake_common::{Diagnostic, FxHashMap};

use super::{BuildOutput, OutputAsset, portable};

/// Keep the first asset for a name and merge its owners only when bytes match.
pub(super) fn finish_assets(
    output: &mut BuildOutput,
    style_assets: Vec<OutputAsset>,
    collected_assets: Vec<(u32, String, Vec<u8>)>,
    layout: Option<&portable::Layout>,
) {
    let mut assets: Vec<OutputAsset> = style_assets;
    assets.append(&mut output.assets);
    let mut asset_indexes: FxHashMap<String, usize> = FxHashMap::default();
    for (owner_module_id, name, bytes) in collected_assets {
        if let Some(index) = asset_indexes.get(&name).copied() {
            let asset = &mut assets[index];
            if asset.bytes != bytes {
                output.diagnostics.push(
                    Diagnostic::error(format!("different bytes for asset {name}"))
                        .with_code("WAKE_OUTPUT_COLLISION"),
                );
                continue;
            }
            asset.owner_module_ids.push(owner_module_id);
        } else {
            asset_indexes.insert(name.clone(), assets.len());
            assets.push(OutputAsset {
                file_name: name,
                bytes,
                is_css: false,
                owner_module_ids: vec![owner_module_id],
                unscoped_css_owner_module_ids: Vec::new(),
            });
        }
    }
    for asset in &mut assets {
        asset.owner_module_ids.sort_unstable();
        asset.owner_module_ids.dedup();
    }
    if let Some(layout) = layout {
        assets.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        output
            .chunks
            .sort_by_key(|chunk| (!chunk.is_entry, &layout.chunks[&chunk.chunk_id]));
        output.entry_chunk = 0;
        let mut urls = BTreeMap::new();
        for (name, bytes) in output
            .chunks
            .iter()
            .map(|c| (&c.file_name, c.code.as_bytes()))
            .chain(assets.iter().map(|a| (&a.file_name, a.bytes.as_slice())))
        {
            if let Some(previous) = urls.insert(name, bytes)
                && previous != bytes
            {
                output.diagnostics.push(
                    Diagnostic::error(format!("different bytes for {name}"))
                        .with_code("WAKE_OUTPUT_COLLISION"),
                );
            }
        }
    }
    output.assets = assets;
}
