//! Build one release index and optionally emit per-chunk binding files.
//! Runtime bytes are independent of all release data.
use super::{
    BTreeMap, BTreeSet, BodyPlacement, FxHashMap, ModuleEdges, ModuleRequestKind, portable::Layout,
};
use crate::incremental::ModuleTable;
use crate::{
    BrowserDelivery, BrowserStartup, OutputAsset, OutputChunk,
    loader::{base64, digest128, join_public_path},
};
use serde_json::json;
use sha2::{Digest, Sha256};

fn sri(bytes: &[u8]) -> String {
    format!("sha256-{}", base64(&Sha256::digest(bytes)))
}

pub(super) struct Delivery {
    pub startup: BrowserStartup,
    pub assets: Vec<OutputAsset>,
    pub prelude: String,
    policy: BrowserDelivery,
}

impl Delivery {
    fn script(&mut self, kind: &str, code: String) -> String {
        let file = format!("{kind}.{}.js", digest128(code.as_bytes()));
        self.assets.push(OutputAsset {
            file_name: file.clone(),
            bytes: code.into_bytes(),
            is_css: false,
            owner_module_ids: Vec::new(),
            unscoped_css_owner_module_ids: Vec::new(),
        });
        file
    }

    pub(super) fn finish(&mut self, entry: &OutputChunk) {
        if self.policy.integrity {
            self.startup
                .integrity
                .insert(entry.file_name.clone(), sri(entry.code.as_bytes()));
        }
    }
}

pub(super) struct Plan<'a> {
    policy: BrowserDelivery,
    css: BTreeMap<String, String>,
    pub layout: &'a Layout,
    commonjs: BTreeSet<&'a str>,
    bindings: BTreeMap<&'a str, Vec<(&'a str, Option<&'a str>)>>,
    expected: BTreeMap<&'a str, (String, Vec<&'a str>)>,
}

impl<'a> Plan<'a> {
    pub(super) fn new(
        modules: &ModuleTable,
        edges: &FxHashMap<u32, ModuleEdges>,
        layout: &'a Layout,
        policy: BrowserDelivery,
        styles: &[OutputAsset],
    ) -> Self {
        let mut commonjs = BTreeSet::new();
        let mut bindings = BTreeMap::new();
        for (&id, edge) in edges {
            let mut slots = Vec::with_capacity(edge.requests.len());
            for dep in &edge.requests {
                let target = dep.module_id;
                let key = layout.ids[&target].as_str();
                let module = &modules[&target];
                if dep.request.kind == ModuleRequestKind::Require
                    && !module.block_info.is_some_and(|info| info.is_esm)
                    && !matches!(
                        module.path.extension().and_then(|ext| ext.to_str()),
                        Some("mjs" | "mts")
                    )
                {
                    commonjs.insert(key);
                }
                let chunk = layout.graph.module_chunk[&target];
                let lazy = (dep.request.kind == ModuleRequestKind::DynamicImport
                    && chunk != 0
                    && chunk != layout.graph.module_chunk[&id])
                    .then(|| layout.chunks[&chunk].as_str());
                slots.push((key, lazy));
            }
            if !slots.is_empty() {
                bindings.insert(layout.ids[&id].as_str(), slots);
            }
        }
        Self {
            policy,
            css: styles
                .iter()
                .filter(|_| policy.integrity)
                .map(|a| (a.file_name.clone(), sri(&a.bytes)))
                .collect(),
            layout,
            commonjs,
            bindings,
            expected: BTreeMap::new(),
        }
    }

    pub(super) fn render_chunk(
        &mut self,
        id: u32,
        entries: &str,
        placements: &[BodyPlacement],
    ) -> (String, usize) {
        let tag = digest128(entries.as_bytes());
        let key = self.layout.chunks[&id].as_str();
        let mut out = format!(
            "(function () {{\n\"use strict\";\nif (document.currentScript && document.currentScript.__wake_register__) \
             document.currentScript.__wake_register__(2, \"{key}\", \"{tag}\", {{\n"
        );
        self.expected.insert(
            key,
            (
                tag,
                placements
                    .iter()
                    .map(|p| self.layout.ids[&p.module_id].as_str())
                    .collect(),
            ),
        );
        let offset = out.len();
        out.push_str(entries);
        out.push_str("}, [\"slots\"]);\n})();\n");
        (out, offset)
    }

    pub(super) fn delivery(
        &self,
        chunks: &[OutputChunk],
        public_path: &str,
        entry_styles: &[String],
    ) -> Delivery {
        let graph = &self.layout.graph;
        let keys = &self.layout.chunks;
        let mut initial = BTreeSet::from([0]);
        if self.policy.virtual_entry {
            let mut pending = graph
                .chunk_dynamic_deps
                .get(&0)
                .cloned()
                .unwrap_or_default();
            while let Some(id) = pending.pop() {
                if initial.insert(id) {
                    pending.extend(graph.chunk_deps.get(&id).into_iter().flatten().copied());
                }
            }
        }

        let cross_origin = if self.policy.credentials {
            Some("use-credentials")
        } else if self.policy.integrity || public_path.starts_with('/') || public_path.contains(':')
        {
            Some("anonymous")
        } else {
            // A relative file:// launch cannot request CORS. Use the same
            // request mode for the HTML hint and its consuming element.
            None
        };
        let mut out = Delivery {
            policy: self.policy,
            startup: BrowserStartup {
                cross_origin,
                ..Default::default()
            },
            prelude: String::new(),
            assets: Vec::new(),
        };
        // No application data, filenames, or release identity in this file.
        let runtime = format!(
            "(function(s){{if(s&&s.__wake_start__)s.__wake_start__(1,2,[\"slots\",\"layers\"],function(p,n,e){{return ({})({},p,n,e)}})}})(document.currentScript);\n",
            include_str!("isolated_chunks.js"),
            super::interop_star_helper("interopStar", false)
        );
        let integrity = |script: &str| self.policy.integrity.then(|| sri(script.as_bytes()));
        let runtime_sri = integrity(&runtime);
        let runtime = out.script("runtime", runtime);
        out.startup.runtime = runtime.clone();
        if let Some(hash) = &runtime_sri {
            out.startup.integrity.insert(runtime.clone(), hash.clone());
        }

        // Every binding and factory set is owned by exactly one file, including
        // shared groups reached through multiple roots. Only direct edges live
        // in the index so all layer addresses can be discovered in one round.
        let mut records = BTreeMap::new();
        let mut layers = BTreeMap::new();
        let mut deps = BTreeMap::new();
        let mut startup_files = BTreeSet::new();
        let mut entry_slots = BTreeMap::new();
        let mut entry_cjs = Vec::new();
        for plan in &graph.chunks {
            let mut slots = BTreeMap::new();
            let mut cjs = Vec::new();
            for id in &plan.modules {
                let key = self.layout.ids[id].as_str();
                if let Some(targets) = self.bindings.get(key) {
                    slots.insert(key, targets);
                }
                if self.commonjs.contains(key) {
                    cjs.push(key);
                }
            }
            if plan.id == 0 {
                entry_slots = slots;
                entry_cjs = cjs;
                if self.policy.integrity {
                    for file in entry_styles {
                        out.startup
                            .integrity
                            .insert(file.clone(), self.css[file].clone());
                    }
                }
                continue;
            }
            let key = &keys[&plan.id];
            if let Some(children) = graph.chunk_deps.get(&plan.id) {
                deps.insert(
                    key,
                    children
                        .iter()
                        .map(|child| &keys[child])
                        .collect::<Vec<_>>(),
                );
            }
            // Non-entry chunks have already been emitted and ordered by plan.
            let chunk = &chunks[(plan.id - 1) as usize];
            debug_assert_eq!(chunk.chunk_id, plan.id);
            let mut hashes = BTreeMap::new();
            if let Some(hash) = integrity(&chunk.code) {
                hashes.insert(&chunk.file_name, hash);
                for file in &chunk.styles {
                    hashes.insert(file, self.css[file].clone());
                }
            }
            let record = json!({
                "file":chunk.file_name,"styles":chunk.styles,"expected":self.expected[key.as_str()],
                "slots":slots,"cjs":cjs,"hashes":hashes
            });
            if initial.contains(&plan.id) {
                startup_files.insert(chunk.file_name.clone());
                startup_files.extend(chunk.styles.iter().cloned());
                out.startup
                    .integrity
                    .extend(hashes.into_iter().map(|(k, v)| (k.clone(), v)));
            } else if self.policy.layered {
                let tag = digest128(record.to_string().as_bytes());
                let code = format!(
                    "(function(s){{if(s&&s.__wake_map__)s.__wake_map__(2,\"{key}\",\"{tag}\",{record})}})(document.currentScript);\n"
                );
                let hash = integrity(&code);
                let name = out.script("bindings", code);
                layers.insert(key, json!([name, tag, hash]));
                out.startup.layers.push(name);
                continue;
            }
            records.insert(key, record);
        }
        out.startup.layers.sort();
        out.startup.preloads = startup_files.into_iter().collect();
        let needs = if layers.is_empty() {
            vec!["slots"]
        } else {
            vec!["slots", "layers"]
        };
        let config = json!({
            "runtime":runtime,"hash":runtime_sri,"protocol":2,"needs":needs,
            "path":join_public_path(public_path,""), "cors":cross_origin,
            "records":records,"index":{"deps":deps,"layers":layers},"slots":entry_slots,"cjs":entry_cjs,
        });
        out.prelude = format!(
            "({})({config}, function(__wake__) {{\n\"use strict\";\nvar g = typeof globalThis !== \"undefined\" ? globalThis : window;\nvar __wake_require__ = __wake__.require;\n",
            include_str!("bootstrap.js")
        );
        out
    }
}
