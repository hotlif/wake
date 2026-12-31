//! Retain the emitter's exact factories only for development builds with hot updates.
use std::sync::Arc;
use wake_common::{FxHashMap, FxHashSet};
use wake_ecma_codegen::GeneratedModuleRuntimeNames;

// The HMR table stores only deviations from the default wrapper.
pub(crate) static DEFAULT_NAMES: std::sync::LazyLock<GeneratedModuleRuntimeNames> =
    std::sync::LazyLock::new(GeneratedModuleRuntimeNames::canonical);

// Snapshots outlive a build (and may belong to different session forks).
// Only copy the pages that intersect this generation's sorted edits.
type Bodies = Vec<(u32, Arc<String>)>;

#[derive(Clone, Default)]
pub(crate) struct BodyPages(Vec<Arc<Bodies>>);

impl BodyPages {
    pub(crate) fn from_full(bodies: Bodies) -> Self {
        Self(vec![Arc::new(bodies)])
    }

    pub(crate) fn update(&mut self, bodies: &[(u32, Arc<String>)], edits: Option<&[u32]>) {
        const WIDTH: usize = 128;
        if let Some(ids) = edits {
            let mut last = None;
            for &id in ids {
                let page = id as usize / WIDTH;
                if last != Some(page) {
                    let start = page * WIDTH;
                    self.0[page] =
                        Arc::new(bodies[start..(start + WIDTH).min(bodies.len())].to_vec());
                    last = Some(page);
                }
            }
        } else {
            self.0 = bodies
                .chunks(WIDTH)
                .map(|chunk| Arc::new(chunk.to_vec()))
                .collect();
        }
    }

    fn candidates<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = &'a (u32, Arc<String>)> {
        // Linked snapshots share pages at the same offset. Unpaged fallback
        // builds have distinct allocations and therefore compare every body.
        self.0
            .iter()
            .enumerate()
            .filter(move |(i, page)| other.0.get(*i).is_none_or(|old| !Arc::ptr_eq(page, old)))
            .flat_map(|(_, page)| page.iter())
    }

    fn len(&self) -> usize {
        self.0.iter().map(|page| page.len()).sum()
    }
}

pub struct HotSnapshot {
    pub token: String,
    graph: (u64, u64),
    asynchronous: Arc<FxHashSet<u32>>,
    direct_await: Arc<FxHashSet<u32>>,
    components: Arc<str>,
    bodies: BodyPages,
    names: Arc<FxHashMap<u32, GeneratedModuleRuntimeNames>>,
}

impl HotSnapshot {
    pub(crate) fn new(
        token: String,
        graph: (u64, u64),
        bodies: BodyPages,
        names: Arc<FxHashMap<u32, GeneratedModuleRuntimeNames>>,
        asynchronous: Arc<FxHashSet<u32>>,
        direct_await: Arc<FxHashSet<u32>>,
        components: Arc<str>,
    ) -> Self {
        Self {
            token,
            graph,
            asynchronous,
            direct_await,
            components,
            bodies,
            names,
        }
    }

    /// A changed graph or runtime contract requires a fresh bootstrap. Never
    /// parse generated JS to rediscover boundaries or user-shadowed parameters.
    pub fn replacement(&self, old: &Self) -> Option<(u32, String)> {
        if self.graph != old.graph
            || self.token == old.token
            || (!Arc::ptr_eq(&self.asynchronous, &old.asynchronous)
                && self.asynchronous != old.asynchronous)
            || (!Arc::ptr_eq(&self.direct_await, &old.direct_await)
                && self.direct_await != old.direct_await)
            || (!Arc::ptr_eq(&self.components, &old.components)
                && self.components != old.components)
            || (!Arc::ptr_eq(&self.names, &old.names) && self.names != old.names)
            || self.bodies.len() != old.bodies.len()
        {
            return None;
        }
        let mut changed = None;
        for ((id, body), (old_id, prior)) in self
            .bodies
            .candidates(&old.bodies)
            .zip(old.bodies.candidates(&self.bodies))
        {
            if id != old_id {
                return None;
            }
            if !Arc::ptr_eq(body, prior) && body != prior && changed.replace((*id, body)).is_some()
            {
                return None;
            }
        }
        let (id, body) = changed?;
        // A component can await already evaluated imports. Do not replay
        // user-authored top-level await or the guarded polyfill entry itself.
        if self.direct_await.contains(&id) {
            return None;
        }
        let prefix = if self.asynchronous.contains(&id) {
            "async "
        } else {
            ""
        };
        let names = self.names.get(&id).unwrap_or(&DEFAULT_NAMES);
        let factory = format!(
            "{prefix}function({}, {}, {}) {{\n{}\n}}",
            names.module, names.exports, names.require, body
        );
        Some((id, factory))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildOptions, BuildRequest, BuildSession};
    use wake_common::MemoryFileSystem;

    #[test]
    fn component_table_follows_the_current_graph_and_preserves_old_snapshots() {
        let fs = Arc::new(MemoryFileSystem::from_files([
            ("index.js", "import './button.jsx';"),
            ("button.jsx", "console.log('button');"),
            ("plain.js", "console.log('plain');"),
        ]));
        let options = BuildOptions {
            module_hot: true,
            code_splitting: true,
            tree_shaking: true,
            ..Default::default()
        };
        let req = BuildRequest::new("index.js");
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let first = session.build_current(req.clone());
        let old = first.hot.as_ref().unwrap();
        assert_eq!(old.components.as_ref(), "  var hotComponents = {1:1};\n");
        assert!(first.bundle.contains(old.components.as_ref()));

        fs.insert("index.js", "import './plain.js';");
        session.invalidate_paths(&["index.js".into()], false);
        let changed = session.build_current(req.clone());
        let next = changed.hot.as_ref().unwrap();
        assert_eq!(next.components.as_ref(), "  var hotComponents = {};\n");
        assert!(next.replacement(old).is_none());
        assert_eq!(
            changed.bundle,
            BuildSession::new(fs, options).build_current(req).bundle
        );
        assert_eq!(old.components.as_ref(), "  var hotComponents = {1:1};\n");
    }

    #[test]
    fn unchanged_runtime_bindings_share_storage_across_edits() {
        let fs = Arc::new(MemoryFileSystem::new());
        let mut entry = String::new();
        for i in 0..1024 {
            let path = format!("m{i}.js");
            entry.push_str(&format!("import './{path}';"));
            fs.insert(path, format!("import './shared.js';console.log({i});"));
        }
        fs.insert("shared.js", "console.log(1);");
        fs.insert("index.js", entry);
        let mut session = BuildSession::new(
            fs.clone(),
            BuildOptions {
                module_hot: true,
                code_splitting: true,
                tree_shaking: true,
                ..Default::default()
            },
        );
        let req = BuildRequest::new("index.js");
        let first = session.build_current_ref(req.clone()).hot.clone().unwrap();
        fs.insert("shared.js", "console.log(2);");
        session.invalidate_paths(&["shared.js".into()], false);
        let next = session.build_current_ref(req.clone()).hot.clone().unwrap();
        assert!(next.replacement(&first).is_some());
        assert!(!first.names.is_empty());
        assert!(Arc::ptr_eq(&first.names, &next.names));
        fs.insert("shared.js", "console.log(import.meta.url);");
        session.invalidate_paths(&["shared.js".into()], false);
        let changed = session.build_current_ref(req).hot.clone().unwrap();
        assert!(!Arc::ptr_eq(&next.names, &changed.names));
        assert!(changed.replacement(&next).is_none());
        assert!(next.replacement(&first).is_some());
    }
}
