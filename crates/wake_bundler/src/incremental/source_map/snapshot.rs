//! One immutable map snapshot per chunk. Alignment is local to an emitted
//! fragment. The V3 name table, source order, coordinates and VLQ differences
//! belong to the complete layout and can only be reused after checking them.
use super::{
    BodyPlacement, FxHashMap, Mapping, ModuleMappings, advance_generated_position, align_fragment,
    dev, generated_positions, map_source_name, path_to_slash, serialize_map,
};
use crate::OutputChunk;
use crate::incremental::{
    DeferredChunk, FactoryPage, IncrementalBundler, ModuleRec, ModuleTable, ParsedModule,
    factory_pages,
};
mod pages;
use pages::Layout;
use std::cell::OnceCell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use wake_common::Interner;
use wake_ecma_codegen::sourcemap::json_string;

/// Source maps belonging to a single HTTP publication. Clones share both
/// immutable input pages and the first completed serialization of each chunk.
#[derive(Clone, Default)]
pub struct DeferredSourceMaps(Arc<FxHashMap<u32, Arc<Chunk>>>);

impl DeferredSourceMaps {
    pub fn contains(&self, id: u32) -> bool {
        self.0.contains_key(&id)
    }

    pub fn is_materialized(&self, id: u32) -> bool {
        self.0
            .get(&id)
            .is_some_and(|chunk| chunk.json.get().is_some())
    }

    pub fn materialized_bytes(&self) -> usize {
        self.materialized().map(|text| text.capacity()).sum()
    }

    pub(crate) fn materialized(&self) -> impl Iterator<Item = &Arc<String>> {
        self.0.values().filter_map(|chunk| chunk.json.get())
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        self.0
            .values()
            .map(|chunk| chunk.snapshot_bytes())
            .sum::<usize>()
            .saturating_add(self.materialized_bytes())
    }

    pub(crate) fn readers(&self) -> impl Iterator<Item = MapReader> + '_ {
        let shared = Arc::strong_count(&self.0) > 1;
        self.0.values().filter_map(move |chunk| {
            if !shared
                && !chunk
                    .json
                    .get()
                    .is_some_and(|text| Arc::strong_count(text) > 1)
            {
                return None;
            }
            // Register before sampling: a concurrent first read either sees
            // the ticket or completed before our sample.
            let ticket = chunk.ticket.get_or_init(Default::default).clone();
            if let Some(json) = chunk.json.get() {
                ticket.get_or_init(|| Arc::downgrade(json));
            }
            Some(MapReader {
                snapshot: if shared {
                    Arc::downgrade(chunk)
                } else {
                    Weak::new()
                },
                ticket,
            })
        })
    }

    /// No filesystem or compiler access. A concurrent reader waits only for
    /// the first reader of this chunk, never for a new watch generation.
    pub fn get(&self, id: u32) -> Option<Arc<String>> {
        let chunk = self.0.get(&id)?;
        let text = chunk.json.get_or_init(|| {
            let start = std::env::var_os("WAKE_TIMING").map(|_| std::time::Instant::now());
            let json = chunk.render();
            if let Some(start) = start {
                eprintln!(
                    "[wake-source-map] chunk={id} json_bytes={} first_request_ns={}",
                    json.len(),
                    start.elapsed().as_nanos()
                );
            }
            Arc::new(json)
        });
        if let Some(ticket) = chunk.ticket.get() {
            ticket.get_or_init(|| Arc::downgrade(text));
        }
        Some(Arc::clone(text))
    }
}

// Only weak links to input and output. A JSON reader can outlive the
// snapshot, even if its first request arrives after publication retirement.
type Ticket = Arc<OnceLock<Weak<String>>>;
pub(crate) struct MapReader {
    snapshot: Weak<Chunk>,
    ticket: Ticket,
}
impl MapReader {
    pub(crate) fn bytes(&self) -> usize {
        self.snapshot
            .upgrade()
            .map_or(0, |chunk| chunk.snapshot_bytes())
            + self
                .ticket
                .get()
                .and_then(Weak::upgrade)
                .map_or(0, |text| text.capacity())
    }
}

pub(super) struct Source {
    pub name: String,
    pub content: Arc<str>,
    pub parsed: Option<Arc<ParsedModule>>,
}

impl Source {
    fn capture(module: &ModuleRec, bundler: &IncrementalBundler, base: Option<&Path>) -> Self {
        let name = if bundler.jsx.dev
            && let Some(root) = bundler.project_root.as_deref()
        {
            let relative = map_source_name(&module.path, Some(root));
            if module.path.is_absolute() && relative == path_to_slash(&module.path) {
                let external = map_source_name(&module.path, base);
                format!("wake-workspace:///{}", external.trim_start_matches('/'))
            } else {
                relative
            }
        } else {
            map_source_name(&module.path, base)
        };
        let content = match &module.parsed {
            Some(parsed) => parsed.source.clone(),
            None => bundler
                .engine
                .enter(|| module.tracked_content().read().as_ref().clone()),
        };
        let parsed = dev::debug_input(module, &name, bundler);
        Self {
            name,
            content,
            parsed,
        }
    }

    fn same_coordinates(&self, old: &Self) -> bool {
        // A changed JSX tree may alter event or scope metadata independently
        // of token coordinates. Rebuild conservatively even for equal widths.
        if self.name != old.name
            || !match (&self.parsed, &old.parsed) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
        {
            return false;
        }
        Arc::ptr_eq(&self.content, &old.content)
            || (self.content.len() == old.content.len()
                && self.content.bytes().zip(old.content.bytes()).all(|(a, b)| {
                    a == b
                        || (a.is_ascii()
                            && b.is_ascii()
                            && !matches!(a, b'\n' | b'\r')
                            && !matches!(b, b'\n' | b'\r'))
                }))
    }
}

pub(super) struct Fragment {
    pub facts: Arc<ModuleMappings>,
    original: Arc<String>,
    emitted: String,
    ignored: bool,
    aligned: OnceLock<Vec<Mapping>>,
}

impl Fragment {
    pub fn local(&self) -> &[Mapping] {
        self.aligned.get_or_init(|| {
            align_fragment(&self.original, &self.emitted, &self.facts, self.ignored)
        })
    }

    fn matches(
        &self,
        original: &Arc<String>,
        facts: &Arc<ModuleMappings>,
        emitted: &str,
        ignored: bool,
    ) -> bool {
        self.ignored == ignored
            && self.emitted == emitted
            && (Arc::ptr_eq(&self.original, original) || self.original == *original)
            && (Arc::ptr_eq(&self.facts, facts)
                || (self.facts.mappings == facts.mappings && self.facts.names == facts.names))
    }
}

pub(super) struct Placement {
    pub id: u32,
    pub start: (u32, u32),
    pub end: (u32, u32),
    source: Option<Source>,
    pub fragment: Option<Arc<Fragment>>,
}

impl Placement {
    // With no factory page there is no shared page identity to check.
    // Reuse only if the source bytes, debug inputs and aligned fragment
    // survived, including a source-only change erased from the output.
    fn identical(&self, old: &Self) -> bool {
        let (Some(source), Some(previous)) = (&self.source, &old.source) else {
            return false;
        };
        let (Some(fragment), Some(prior)) = (&self.fragment, &old.fragment) else {
            return false;
        };
        Arc::ptr_eq(fragment, prior)
            && (Arc::ptr_eq(&source.content, &previous.content)
                || source.content == previous.content)
            && self.same_layout(old)
    }

    fn same_layout(&self, old: &Self) -> bool {
        self.id == old.id
            && self.start == old.start
            && self.end == old.end
            && match (&self.source, &old.source) {
                (Some(a), Some(b)) => a.same_coordinates(b),
                (None, None) => true,
                _ => false,
            }
            && match (&self.fragment, &old.fragment) {
                (Some(a), Some(b)) => {
                    Arc::ptr_eq(a, b) || (a.local() == b.local() && a.facts.names == b.facts.names)
                }
                (None, None) => true,
                _ => false,
            }
    }
}

struct Page {
    factory: Option<Weak<FactoryPage>>,
    // Equal coordinates can outlive a source-content revision. The token
    // identifies only that layout, without keeping any old page alive.
    layout_id: Arc<()>,
    rows: Vec<Placement>,
    ordered: bool,
    independent: bool,
    needs_interner: bool,
    encoded: OnceLock<String>,
    inputs: OnceLock<usize>,
}

impl Page {
    fn unchanged(&self, factory: &Arc<FactoryPage>, edits: &[u32]) -> bool {
        // Factory identity proves the emitted text and placement order, but
        // erased TypeScript and comments may change only sourcesContent.
        if !self.ordered
            || self.rows.is_empty()
            || !self
                .factory
                .as_ref()
                .is_some_and(|old| old.as_ptr() == Arc::as_ptr(factory))
        {
            return false;
        }
        edits
            .get(edits.partition_point(|id| *id < self.rows[0].id))
            .is_none_or(|id| *id > self.rows.last().unwrap().id)
    }

    fn content(&self) -> &str {
        self.encoded.get_or_init(|| {
            let mut json = String::new();
            for row in &self.rows {
                if let Some(source) = &row.source {
                    append_source(&mut json, source);
                }
            }
            json
        })
    }
}

fn append_source(out: &mut String, source: &Source) {
    if !out.is_empty() {
        out.push(',');
    }
    json_string(out, &source.content);
}

pub(super) struct Chunk {
    pub file: String,
    pages: Vec<Arc<Page>>,
    bases: Vec<u32>,
    dev: bool,
    interner: Option<Arc<Interner>>,
    base: Option<PathBuf>,
    project_root: Option<PathBuf>,
    minify: bool,
    // This cell owns encoded data only, never the old Chunk or a history
    // chain. A request may use data already produced by a concurrent reader.
    previous: Option<Arc<OnceLock<Layout>>>,
    layout: Arc<OnceLock<Layout>>,
    // If another reader still owns the same layout's JSON, its mappings
    // already form a contiguous slice. Never pin that output for reuse.
    previous_json: Option<Weak<String>>,
    json: OnceLock<Arc<String>>,
    ticket: OnceLock<Ticket>,
}

impl Chunk {
    // Logical payload. Shared pages may occur in several publications.
    // Never instantiate strings or align coordinates solely for accounting.
    fn snapshot_bytes(&self) -> usize {
        let pages = self
            .pages
            .iter()
            .map(|p| {
                let inputs = p.inputs.get_or_init(|| {
                    size_of::<Page>()
                        + p.rows.capacity() * size_of::<Placement>()
                        + p.rows
                            .iter()
                            .map(|row| {
                                row.source
                                    .as_ref()
                                    .map_or(0, |s| s.content.len() + s.name.capacity())
                                    + row.fragment.as_ref().map_or(0, |f| {
                                        f.original.capacity()
                                            + f.emitted.capacity()
                                            + f.facts.mappings.capacity() * size_of::<Mapping>()
                                            + f.facts.names.capacity() * size_of::<String>()
                                            + f.facts
                                                .names
                                                .iter()
                                                .map(String::capacity)
                                                .sum::<usize>()
                                            + f.aligned
                                                .get()
                                                .map_or(0, |v| v.capacity() * size_of::<Mapping>())
                                    })
                            })
                            .sum::<usize>()
                });
                *inputs + p.encoded.get().map_or(0, String::capacity)
            })
            .sum::<usize>();
        size_of::<Self>()
            + pages
            + self.bases.capacity() * size_of::<u32>()
            + self.layout.get().map_or(0, Layout::estimated_bytes)
            + self
                .previous
                .as_ref()
                .and_then(|prev| prev.get())
                .map_or(0, Layout::estimated_bytes)
    }

    pub fn placements(&self) -> impl Iterator<Item = (u32, &Placement)> {
        self.bases
            .iter()
            .zip(&self.pages)
            .flat_map(|(&base, page)| page.rows.iter().map(move |row| (base, row)))
    }

    fn sources(&self) -> Vec<(u32, &Source)> {
        let mut sources: Vec<_> = self
            .placements()
            .filter_map(|(_, row)| row.source.as_ref().map(|s| (row.id, s)))
            .collect();
        sources.sort_unstable_by_key(|(id, _)| *id);
        sources.dedup_by_key(|(id, _)| *id);
        sources
    }

    fn encode(&self, write: impl FnOnce(&mut String, Range<usize>, &[&Source])) -> String {
        let indexed = self.sources();
        let mut map = self.merge_bundle_map(&indexed);
        let sources: Vec<_> = indexed.into_iter().map(|(_, source)| source).collect();
        let debug = if self.dev {
            dev::annotate(&mut map, &sources, self.interner.as_deref())
        } else {
            dev::DebugInfo::default()
        };
        serialize_map(&map, &sources, &debug, |out, file| {
            write(out, file, &sources)
        })
    }

    fn render(&self) -> String {
        let layout = self.layout.get_or_init(|| Layout::build(self));
        let mut last = None;
        // A paged layout has already validated ordering across page edges.
        let ordered = layout.is_paged()
            || self.pages.iter().all(|page| {
                if page.rows.is_empty() {
                    return true;
                }
                let valid = page.ordered && last.is_none_or(|id| id < page.rows[0].id);
                last = Some(page.rows.last().unwrap().id);
                valid
            });
        if !ordered {
            let mut sorted = String::new();
            for (_, source) in self.sources() {
                append_source(&mut sorted, source);
            }
            return layout.render(&self.file, &[&sorted], None);
        }
        let mut content = Vec::with_capacity(self.pages.len());
        for page in &self.pages {
            let text = page.content();
            if !text.is_empty() {
                content.push(text);
            }
        }
        let previous = self.previous_json.as_ref().and_then(Weak::upgrade);
        layout.render(
            &self.file,
            &content,
            previous.as_ref().map(|json| json.as_str()),
        )
    }
}

pub(in crate::incremental) struct MapPass<'a> {
    previous: Option<DeferredSourceMaps>,
    next: Option<FxHashMap<u32, Arc<Chunk>>>,
    facts: &'a FxHashMap<u32, Arc<ModuleMappings>>,
    bodies: &'a [(u32, Arc<String>)],
    by_id: OnceCell<FxHashMap<u32, &'a Arc<String>>>,
    lazy: bool,
    edits: Option<&'a [u32]>,
}

impl<'a> MapPass<'a> {
    pub(in crate::incremental) fn new(
        previous: Option<DeferredSourceMaps>,
        facts: &'a FxHashMap<u32, Arc<ModuleMappings>>,
        bodies: &'a [(u32, Arc<String>)],
        retain: bool,
        lazy: bool,
        edits: Option<&'a [u32]>,
    ) -> Self {
        Self {
            previous,
            next: retain.then(FxHashMap::default),
            facts,
            bodies,
            by_id: OnceCell::new(),
            lazy,
            edits,
        }
    }

    // Dense static generations need no index. All other chunks share the
    // same lookup table, constructed only on the first out-of-order access.
    fn body(&self, id: u32) -> Option<&Arc<String>> {
        if let Some((key, body)) = self.bodies.get(id as usize)
            && *key == id
        {
            return Some(body);
        }
        self.by_id
            .get_or_init(|| self.bodies.iter().map(|(id, body)| (*id, body)).collect())
            .get(&id)
            .copied()
    }

    pub(in crate::incremental) fn finish(self) -> Option<DeferredSourceMaps> {
        self.next.map(|maps| DeferredSourceMaps(Arc::new(maps)))
    }

    pub(in crate::incremental) fn attach_source_map(
        &mut self,
        output: &mut OutputChunk,
        placements: &[BodyPlacement],
        modules: &ModuleTable,
        bundler: &IncrementalBundler,
        base: Option<&Path>,
        pending: Option<&DeferredChunk>,
    ) {
        let previous = self
            .previous
            .as_ref()
            .and_then(|maps| maps.0.get(&output.chunk_id))
            .filter(|old| {
                old.base.as_deref() == base
                    && old.project_root == bundler.project_root
                    && old.minify == bundler.minify
                    && old.dev == bundler.jsx.dev
                    && old
                        .interner
                        .as_ref()
                        .is_none_or(|it| Arc::ptr_eq(it, &bundler.interner))
            });
        let mut same_layout = previous.is_some();
        let mut same_sources = previous.is_some();
        let positions = if pending.is_none() {
            generated_positions(&output.code, placements)
        } else {
            Vec::new()
        };
        let ordinary = placements
            .chunks(64)
            .zip(positions.chunks(64))
            .map(|(items, positions)| (None, 0, items, positions, output.code.as_str()));
        // Use the original page metadata directly. A sparse edit must not
        // flatten all body placements or copy unmodified generated text.
        let paged = pending
            .into_iter()
            .flat_map(DeferredChunk::map_pages)
            .map(|(line, page)| {
                (
                    Some(page),
                    line,
                    page.placements.as_slice(),
                    page.positions.as_slice(),
                    page.text.as_str(),
                )
            });
        let mut jobs = Vec::new();
        let mut pages = Vec::new();
        let mut bases = Vec::new();
        for (index, (factory, line, items, positions, text)) in ordinary.chain(paged).enumerate() {
            bases.push(line);
            let prior = previous.and_then(|old| old.pages.get(index));
            if let (Some(old), Some(factory), Some(edits)) = (prior, factory, self.edits)
                && old.unchanged(factory, edits)
            {
                pages.push(old.clone());
                continue;
            }
            let same_count = prior.is_some_and(|old| old.rows.len() == items.len());
            let mut reuse_page = factory.is_none() && same_count;
            let mut same_page_layout = same_count;
            same_sources &= same_count;
            let mut rows = Vec::with_capacity(items.len());
            for (i, (item, &start)) in items.iter().zip(positions).enumerate() {
                let id = item.module_id;
                let emitted = &text[item.generated_offset..item.generated_offset + item.len];
                let old = prior
                    .and_then(|page| page.rows.get(i))
                    .filter(|row| row.id == id);
                let source = modules
                    .get(&id)
                    .map(|module| Source::capture(module, bundler, base));
                let fragment = (|| {
                    let source = source.as_ref()?;
                    let facts = self.facts.get(&id)?;
                    let original = self.body(id)?;
                    let ignored = bundler.jsx.dev && dev::internal(&source.name);
                    if let Some(previous) = old.and_then(|row| row.fragment.as_ref())
                        && previous.matches(original, facts, emitted, ignored)
                    {
                        return Some(previous.clone());
                    }
                    let fragment = Arc::new(Fragment {
                        facts: facts.clone(),
                        original: original.clone(),
                        emitted: emitted.to_owned(),
                        ignored,
                        aligned: OnceLock::new(),
                    });
                    jobs.push(fragment.clone());
                    Some(fragment)
                })();
                let row = Placement {
                    id,
                    start,
                    end: advance_generated_position(start, emitted),
                    source,
                    fragment,
                };
                same_sources &= old.is_some_and(|prior| {
                    row.source.as_ref().map(|s| &s.name) == prior.source.as_ref().map(|s| &s.name)
                });
                if reuse_page && !old.is_some_and(|old| row.identical(old)) {
                    reuse_page = false;
                }
                if !reuse_page && same_page_layout && !old.is_some_and(|old| row.same_layout(old)) {
                    same_page_layout = false;
                }
                rows.push(row);
            }
            same_layout &= same_page_layout;
            if reuse_page && let Some(old) = prior {
                pages.push(old.clone());
                continue;
            }
            let ordered = rows.windows(2).all(|w| w[0].id < w[1].id);
            // Plain scripts and JSX event stops need no atom lookup after
            // publication. Scope reconstruction is the only remaining user.
            let needs_interner = rows.iter().any(|row| {
                row.source
                    .as_ref()
                    .and_then(|s| s.parsed.as_deref())
                    .is_some_and(dev::has_aot_bindings)
            });
            let independent = ordered
                && !needs_interner
                && rows
                    .iter()
                    .all(|row| row.source.is_some() && row.start <= row.end)
                && rows.windows(2).all(|w| w[0].end <= w[1].start);
            pages.push(Arc::new(Page {
                factory: factory.map(Arc::downgrade),
                layout_id: prior
                    .filter(|_| same_page_layout)
                    .map(|old| old.layout_id.clone())
                    .unwrap_or_else(|| Arc::new(())),
                rows,
                ordered,
                independent,
                needs_interner,
                encoded: OnceLock::new(),
                inputs: OnceLock::new(),
            }));
        }
        align_jobs(jobs, bundler);
        let previous = previous.filter(|old| old.pages.len() == pages.len());
        let previous_layout = previous.filter(|old| same_layout && old.bases == bases);
        let interner = pages
            .iter()
            .any(|page| page.needs_interner)
            .then(|| bundler.interner.clone());
        let chunk = Chunk {
            file: output.file_name.clone(),
            pages,
            bases,
            dev: bundler.jsx.dev,
            interner,
            base: base.map(Path::to_owned),
            project_root: bundler.project_root.clone(),
            minify: bundler.minify,
            previous: previous
                .filter(|_| same_sources && previous_layout.is_none())
                .map(|old| old.layout.clone()),
            layout: previous_layout
                .map(|old| old.layout.clone())
                .unwrap_or_default(),
            previous_json: previous_layout.and_then(|old| old.json.get().map(Arc::downgrade)),
            json: OnceLock::new(),
            ticket: OnceLock::new(),
        };
        if let Some(next) = &mut self.next {
            if !self.lazy {
                output.source_map = Some(chunk.render());
            }
            next.insert(output.chunk_id, Arc::new(chunk));
        } else {
            // No cache or second copy of serialized sources on a one-shot build.
            output.source_map = Some(chunk.encode(|out, _, sources| {
                for (i, source) in sources.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    json_string(out, &source.content);
                }
            }));
        }
    }
}

fn align_jobs(jobs: Vec<Arc<Fragment>>, bundler: &IncrementalBundler) {
    let workers = bundler.exec.num_threads();
    if workers < 2 || jobs.len() < 256 {
        for job in jobs {
            job.local();
        }
        return;
    }
    let size = factory_pages::batch_size(jobs.len(), workers, 64);
    let mut jobs = jobs.into_iter();
    bundler.exec.fan_out(|submit| {
        while jobs.len() > 0 {
            let batch: Vec<_> = jobs.by_ref().take(size).collect();
            submit(move || {
                for job in batch {
                    job.local();
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildOptions, BuildRequest, BuildSession};
    use wake_common::MemoryFileSystem;

    fn canonical_map(chunk: &Chunk) -> String {
        chunk.encode(|out, _, sources| {
            for (index, source) in sources.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                json_string(out, &source.content);
            }
        })
    }

    #[test]
    fn page_boundaries_preserve_name_deltas_and_utf16_after_edits() {
        let fs = Arc::new(MemoryFileSystem::default());
        let mut entry = String::new();
        for id in 0..192 {
            entry.push_str(&format!("import './m{id}.js';"));
            fs.insert(
                format!("m{id}.js"),
                format!("const n{id} = {id}; console.log(n{id});"),
            );
        }
        fs.insert("app.js", entry);
        let mut options = BuildOptions {
            source_map: true,
            ..Default::default()
        };
        options.jsx.development = true;
        let req = BuildRequest::new("app.js");
        let mut session = BuildSession::new(fs.clone(), options.clone());
        // Change the last source in page zero. The first source in page one
        // needs a new delta when n62 moves. Then change the global name table.
        for source in [
            "const n62 = 62; console.log(n62);",
            "const n62 = 622; console.log(n62);",
            "const n62 = '😀';\r\nconsole.log(n62);",
            "const n62 = 1;\u{2028}console.log(n62);",
            "const renamed = 2;\u{2029}console.log(renamed);",
            "console.log(62);",
            "const n62 = 62; console.log(n62);",
        ] {
            fs.insert("m62.js", source);
            session.invalidate_paths(&["m62.js".into()], false);
            let (out, _, maps) = session.build_for_dev_server_lazy(req.clone());
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            let chunk = &maps.0[&0];
            assert!(chunk.independent_pages());
            assert!(chunk.dev && chunk.interner.is_none());
            let actual = maps.get(0).unwrap();
            assert!(chunk.layout.get().unwrap().estimated_bytes() > 0);
            assert_eq!(*actual, canonical_map(chunk));
            let mut cold = BuildSession::new(fs.clone(), options.clone());
            let reference = cold.build_for_dev_server_shared(req.clone()).0;
            assert_eq!(Some(actual.as_ref()), reference.entry().source_map.as_ref());
        }
    }

    #[test]
    fn audit_lazy_maps_keep_unrequested_split_sources_and_switch_to_eager() {
        let fs = Arc::new(MemoryFileSystem::from_files([
            ("main.js", "import './dep.js'; import('./lazy.ts');"),
            ("dep.js", "console.log(0)"),
            ("lazy.ts", "const n: number = 1; console.log(n);"),
        ]));
        let mut options = BuildOptions {
            source_map: true,
            code_splitting: true,
            module_hot: true,
            tree_shaking: true,
            ..Default::default()
        };
        options.jsx.development = true;
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let entry = BuildRequest::new("main.js");
        let reference = || {
            BuildSession::new(fs.clone(), options.clone())
                .build_for_dev_server_shared(entry.clone())
                .0
        };
        let first = reference();
        assert_eq!(first.chunks.len(), 2, "{:?}", first.diagnostics);
        let (out, _, old) = session.build_for_dev_server_lazy(entry.clone());
        for chunk in &out.chunks {
            assert!(chunk.source_map.is_none());
            assert!(old.contains(chunk.chunk_id));
            assert!(!old.is_materialized(chunk.chunk_id));
        }

        fs.insert("lazy.ts", "// 😀\r\nconst n: number = 2; console.log(n);");
        session.invalidate_paths(&["lazy.ts".into()], false);
        let (out, _, next) = session.build_for_dev_server_lazy(entry.clone());
        let expected = reference();
        let lazy = out.chunks.iter().find(|c| !c.is_entry).unwrap().chunk_id;
        let current = next.get(lazy).unwrap();
        assert!(!next.is_materialized(out.entry().chunk_id));
        assert!(!old.is_materialized(lazy));
        assert!(Arc::ptr_eq(&current, &next.get(lazy).unwrap()));
        let eager = session.build_for_dev_server_shared(entry).0;
        drop(session);
        for (actual, chunk) in eager.chunks.iter().zip(&expected.chunks) {
            assert_eq!(actual.source_map, chunk.source_map);
            assert_eq!(
                next.get(chunk.chunk_id).as_deref(),
                chunk.source_map.as_ref()
            );
        }
        // The original request can arrive after the entire session is gone.
        for chunk in &first.chunks {
            assert_eq!(
                old.get(chunk.chunk_id).as_deref(),
                chunk.source_map.as_ref()
            );
        }
        assert_ne!(old.get(lazy).unwrap(), current);
    }

    #[test]
    fn audit_unpaged_maps_reuse_only_identical_source_pages() {
        let fs = Arc::new(MemoryFileSystem::default());
        let mut entry = String::new();
        for i in 0..160 {
            entry.push_str(&format!("import './m{i}.js';"));
            fs.insert(format!("m{i}.js"), format!("console.log('{i}');"));
        }
        fs.insert("app.js", entry);
        fs.insert("m0.js", "/*a*/ console.log('0');");
        let options = BuildOptions {
            source_map: true,
            code_splitting: true,
            ..Default::default()
        };
        let req = BuildRequest::new("app.js");
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let (_, deferred, before) = session.build_for_dev_server_lazy(req.clone());
        assert!(deferred.is_none());
        let first = before.get(0).unwrap();
        // The erased comment keeps source positions but needs a JSON escape.
        fs.insert("m0.js", "/*\"*/ console.log('x');");
        session.invalidate_paths(&["m0.js".into()], false);
        let (_, _, after) = session.build_for_dev_server_lazy(req.clone());
        let pages = &after.0[&0].pages;
        assert!(pages.len() >= 2);
        assert_eq!(
            pages
                .iter()
                .zip(&before.0[&0].pages)
                .filter(|(a, b)| !Arc::ptr_eq(a, b))
                .count(),
            1
        );
        let actual = after.get(0).unwrap();
        assert_eq!(first.len() + 1, actual.len());
        assert!(
            after.0[&0]
                .previous_json
                .as_ref()
                .unwrap()
                .upgrade()
                .is_some()
        );
        let mut clean = BuildSession::new(fs.clone(), options);
        let expected = clean.build_for_dev_server_shared(req.clone()).0;
        assert_eq!(
            actual.as_ref(),
            expected.entry().source_map.as_ref().unwrap()
        );

        // Drop both readers before the next first read. The old JSON must
        // be collectible, and the paged path must produce the same suffix.
        fs.insert("m0.js", "/*a*/ console.log('0');");
        session.invalidate_paths(&["m0.js".into()], false);
        let restored = session.build_for_dev_server_lazy(req).2;
        drop(actual);
        drop(after);
        assert!(
            restored.0[&0]
                .previous_json
                .as_ref()
                .unwrap()
                .upgrade()
                .is_none()
        );
        assert_eq!(restored.get(0).unwrap(), first);
    }

    #[test]
    fn restored_edits_do_not_accumulate_vlq_work_on_the_next_width_change() {
        let fs = Arc::new(MemoryFileSystem::default());
        let mut entry = String::new();
        for id in 0..512 {
            entry.push_str(&format!("import './m{id}.js';"));
            fs.insert(format!("m{id}.js"), "console.log('a');");
        }
        fs.insert("app.js", entry);
        let mut options = BuildOptions {
            source_map: true,
            module_hot: true,
            tree_shaking: true,
            code_splitting: true,
            css_in_js: true,
            ..Default::default()
        };
        options.jsx.development = true;
        let req = BuildRequest::new("app.js");
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let warm = session
            .build_for_dev_server_lazy(req.clone())
            .2
            .get(0)
            .unwrap();
        // Every edit replaces the source page, even when the contents return
        // to their initial value. Drop every previous snapshot immediately.
        for id in (0..512).step_by(64) {
            let path = PathBuf::from(format!("m{id}.js"));
            for c in ["b", "a"] {
                fs.insert(&path, format!("console.log('{c}');"));
                session.invalidate_paths(std::slice::from_ref(&path), false);
                let maps = session.build_for_dev_server_lazy(req.clone()).2;
                super::super::RESOLVED_SOURCES.set(0);
                let actual = maps.get(0).unwrap();
                assert_eq!(super::super::RESOLVED_SOURCES.get(), 0);
                assert_eq!(actual == warm, c == "a");
            }
        }
        fs.insert("m0.js", "console.log('bb');");
        session.invalidate_paths(&["m0.js".into()], false);
        let maps = session.build_for_dev_server_lazy(req.clone()).2;
        super::super::RESOLVED_SOURCES.set(0);
        let actual = maps.get(0).unwrap();
        let resolved = super::super::RESOLVED_SOURCES.get();
        assert_eq!(resolved, 64, "only the first page has new delta inputs");
        assert_eq!(*actual, canonical_map(&maps.0[&0]));
        let mut cold = BuildSession::new(fs, options);
        assert_eq!(
            actual,
            cold.build_for_dev_server_lazy(req).2.get(0).unwrap()
        );
    }

    #[test]
    fn audit_equal_width_edit_reuses_vlq_layout_and_unedited_source_pages() {
        let fs = Arc::new(MemoryFileSystem::default());
        let mut entry = String::new();
        for i in 0..1024 {
            entry.push_str(&format!("import './m{i}.js';"));
            fs.insert(format!("m{i}.js"), format!("console.log('{i}');"));
        }
        fs.insert("app.js", entry);
        let mut options = BuildOptions {
            source_map: true,
            module_hot: true,
            tree_shaking: true,
            code_splitting: true,
            css_in_js: true,
            ..Default::default()
        };
        options.jsx.development = true;
        let req = BuildRequest::new("app.js");
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let (_, before, old) = session.build_for_dev_server_lazy(req.clone());
        let before = before.unwrap();
        let first = old.get(0).unwrap();
        assert!(!before.is_materialized());
        fs.insert("m0.js", "console.log('x');");
        session.invalidate_paths(&["m0.js".into()], false);
        let (_, after, next) = session.build_for_dev_server_lazy(req.clone());
        let previous = &old.0[&0];
        let current = &next.0[&0];
        assert!(Arc::ptr_eq(&current.layout, &previous.layout));
        assert_eq!(
            current
                .pages
                .iter()
                .zip(&previous.pages)
                .filter(|(a, b)| !Arc::ptr_eq(a, b))
                .count(),
            1
        );
        assert!(!next.is_materialized(0));
        let json = next.get(0).unwrap();
        assert!(!after.unwrap().is_materialized());
        assert_ne!(first, json);
        let mut reference = BuildSession::new(fs.clone(), options.clone());
        let expected = reference.build_for_dev_server_shared(req.clone()).0;
        assert_eq!(json.as_ref(), expected.entry().source_map.as_ref().unwrap());

        // The following pages all move, but only the changed page owns new
        // module inputs. Rebase the old pages without modifying old maps.
        fs.insert("m0.js", "console.log('😀');\r\nconsole.log('new line');");
        session.invalidate_paths(&["m0.js".into()], false);
        let (_, _, shifted) = session.build_for_dev_server_lazy(req.clone());
        let moved = &shifted.0[&0];
        assert!(!Arc::ptr_eq(&moved.layout, &current.layout));
        assert!(
            moved
                .pages
                .iter()
                .zip(&current.pages)
                .skip(1)
                .all(|(a, b)| Arc::ptr_eq(a, b))
        );
        let mut cold = BuildSession::new(fs, options);
        let expected = cold.build_for_dev_server_shared(req.clone()).0;
        super::super::RESOLVED_SOURCES.set(0);
        let shifted_json = shifted.get(0).unwrap();
        assert!(
            super::super::RESOLVED_SOURCES.get() <= 128,
            "a local width or line change should resolve at most two pages, got {}",
            super::super::RESOLVED_SOURCES.get()
        );
        assert_eq!(
            Some(shifted_json.as_ref()),
            expected.entry().source_map.as_ref()
        );
        assert!(Arc::ptr_eq(&next.get(0).unwrap(), &json));
        assert_eq!(*shifted_json, canonical_map(moved));

        // A file publication uses its hashed file name even when the rest of
        // the encoded map can be reused from the HTTP publication.
        let expected_file = cold.build_current(req.clone());
        let file = session.build_current(req.clone());
        assert_eq!(file.entry().source_map, expected_file.entry().source_map);
        let (http, _, lazy_again) = session.build_for_dev_server_lazy(req);
        assert!(http.entry().source_map.is_none());
        assert_eq!(lazy_again.get(0).unwrap(), shifted_json);
    }
}
