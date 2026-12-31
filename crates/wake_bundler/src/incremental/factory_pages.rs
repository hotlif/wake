//! Immutable runs of HMR factories. The cache budget bounds what survives
//! without a reader. A publication can span more pages: borrow its overflow
//! while it exists and reconstruct only missing runs after it expires.
use super::{
    BodyPlacement, Executor, GeneratedModuleRuntimeNames, append_factory, append_token_input,
};
use crate::hot::DEFAULT_NAMES;
use std::sync::{Arc, OnceLock, Weak};
use wake_common::{FxHashMap, FxHashSet};

const PAGE_SIZE: usize = 64;
#[cfg(test)]
thread_local! {
    static RENDERED_PAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CHECKED_PAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
const MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;

// The two String fields are part of the eager API. Keep modest headroom
// in both so a small growth doesn't relocate an entire multi-MiB artifact.
fn headroom(len: usize) -> usize {
    (len / 64).clamp(1024, 64 * 1024)
}

fn eager_copy(text: &str) -> String {
    #[cfg(feature = "stage-profile")]
    crate::work::copied_bytes(text.len());

    let mut copy = String::with_capacity(text.len() + headroom(text.len()));
    copy.push_str(text);
    copy
}

type Inputs = Vec<(u32, Arc<String>)>;
type Names = FxHashMap<u32, GeneratedModuleRuntimeNames>;
type Previous = Vec<Option<Arc<FactoryPage>>>;

#[derive(Clone, Copy)]
pub(super) struct Wrappers<'a> {
    pub names: &'a Names,
    pub async_ids: &'a Arc<FxHashSet<u32>>,
}

impl Wrappers<'_> {
    // Only copy the exceptions that a worker will actually emit.
    fn select(self, ids: impl Iterator<Item = u32>) -> (Names, Arc<FxHashSet<u32>>) {
        let mut names = Names::default();
        if !self.names.is_empty() {
            for id in ids {
                if let Some(name) = self.names.get(&id)
                    && !name.is_canonical()
                {
                    names.insert(id, name.clone());
                }
            }
        }
        (names, Arc::clone(self.async_ids))
    }
}

// A weak handle keeps only the allocation header and inline fields alive.
// Never charge the buffers of an independently owned output as cache bytes.
const PAGE_HEADER: usize = size_of::<FactoryPage>() + 2 * size_of::<usize>();

#[derive(Clone, Default)]
pub(super) struct PageDirectory {
    pub(super) retained: Previous,
    borrowed: Vec<(usize, Weak<FactoryPage>)>,
}

impl PageDirectory {
    pub(super) fn capture(pages: Vec<Arc<FactoryPage>>) -> Self {
        // Reserve space for all slots up front. An unusually large page must
        // not prevent later small runs from fitting in the remaining space.
        let slot = size_of::<Option<Arc<FactoryPage>>>()
            + size_of::<(usize, Weak<FactoryPage>)>()
            + PAGE_HEADER;
        let limit = pages.len().min(MAX_CACHED_BYTES / slot);
        let mut remaining = MAX_CACHED_BYTES - limit * slot;
        let mut retained = Vec::with_capacity(limit);
        let mut borrowed = Vec::new();
        for (i, page) in pages.into_iter().take(limit).enumerate() {
            if let Some(left) = remaining.checked_sub(page.bytes()) {
                remaining = left;
                retained.push(Some(page));
            } else {
                if Arc::strong_count(&page) > 1 {
                    if borrowed.is_empty() {
                        borrowed.reserve_exact(limit - i);
                    }
                    borrowed.push((i, Arc::downgrade(&page)));
                }
                retained.push(None);
            }
        }
        Self { retained, borrowed }
    }

    pub(super) fn open(mut self) -> Previous {
        for (index, page) in self.borrowed {
            self.retained[index] = page.upgrade();
        }
        self.retained
    }
}

pub(super) struct FactoryPage {
    // The control block prevents address reuse even after a body expires.
    // Old HTTP responses must not pin the unindented module strings.
    inputs: Vec<Weak<String>>,
    asynchronous: Vec<u32>,
    pub(super) text: String,
    pub(super) placements: Vec<BodyPlacement>,
    pub(super) token_input: String,
    pub(super) positions: Vec<(u32, u32)>,
    lines: u32,
}

// Each factory and the bootstrap end at a full newline. Preserve the
// byte-counting fast path for outputs without CR, LS or PS.
fn line_breaks(text: &str) -> u32 {
    if text.as_bytes().contains(&b'\r') || text.as_bytes().contains(&0xe2) {
        wake_common::source::advance_ecma_utf16((0, 0), text, false).0
    } else {
        text.bytes().filter(|&b| b == b'\n').count() as u32
    }
}

const MIN_WRAPPER: usize = "0: function(, , ) {\n},\n".len();

fn parameter_bytes(n: &GeneratedModuleRuntimeNames) -> usize {
    n.module.len() + n.exports.len() + n.require.len()
}

// Count only mandatory bytes. Both the wrapper and token contain at
// least one digit for the module ID. Indentation never shortens a line,
// even when a CRLF pair is replaced with LF and two spaces.
fn minimum_page_bytes(group: &[(u32, Arc<String>)], names: &Names) -> usize {
    const FIXED: usize = std::mem::size_of::<BodyPlacement>()
        + std::mem::size_of::<(u32, u32)>()
        + MIN_WRAPPER
        + "#0:00000000".len();
    if names.is_empty() {
        return group.len() * (FIXED + parameter_bytes(&DEFAULT_NAMES))
            + group.iter().map(|(_, body)| body.len()).sum::<usize>();
    }
    group
        .iter()
        .map(|(id, body)| {
            FIXED + parameter_bytes(names.get(id).unwrap_or(&DEFAULT_NAMES)) + body.len()
        })
        .sum()
}

// Mirror append_factory_body, including CRLF normalization. Only measure
// runs large enough for geometric String growth to exceed the page budget.
fn indented_len(body: &str) -> usize {
    body.lines().map(|line| line.len() + 3).sum()
}

fn text_capacity(group: &[(u32, Arc<String>)], wrappers: Wrappers<'_>) -> usize {
    let estimate = group.iter().map(|(_, body)| body.len() + 80).sum();
    if estimate < MAX_CACHED_BYTES / 4 {
        return estimate;
    }
    group
        .iter()
        .map(|(id, body)| {
            MIN_WRAPPER
                + id.checked_ilog10().unwrap_or(0) as usize
                + parameter_bytes(wrappers.names.get(id).unwrap_or(&DEFAULT_NAMES))
                + usize::from(wrappers.async_ids.contains(id)) * "async ".len()
                + indented_len(body)
        })
        .sum()
}

impl FactoryPage {
    fn render(group: &[(u32, Arc<String>)], wrappers: Wrappers<'_>) -> Arc<Self> {
        #[cfg(test)]
        RENDERED_PAGES.set(RENDERED_PAGES.get() + 1);
        let mut text = String::with_capacity(text_capacity(group, wrappers));
        let mut placements = Vec::with_capacity(group.len());
        let mut token_input = String::with_capacity(group.len() * 16);
        let mut positions = Vec::with_capacity(group.len());
        let mut lines = 0;
        // Capabilities affect the bootstrap, rebuilt separately. Only the three
        // parameter spellings appear in append_factory's wrapper.
        let mut canonical = true;
        let mut asynchronous = Vec::new();
        for (id, body) in group {
            let runtime = wrappers.names.get(id);
            canonical &= runtime.is_none_or(GeneratedModuleRuntimeNames::is_canonical);
            let is_async = wrappers.async_ids.contains(id);
            if is_async {
                asynchronous.push(*id);
            }
            // Each factory has one header line, one line per emitted body
            // line and a closing line. Every body starts in column zero.
            positions.push((lines + 1, 0));
            let start = text.len();
            append_factory(
                &mut text,
                *id,
                id,
                body,
                is_async,
                runtime.unwrap_or(&DEFAULT_NAMES),
                Some(&mut placements),
            );
            lines += line_breaks(&text[start..]);
            append_token_input(&mut token_input, *id, body);
        }
        #[cfg(feature = "stage-profile")]
        crate::work::factory_bytes(text.len());
        Arc::new(Self {
            asynchronous,
            inputs: if canonical {
                group.iter().map(|(_, body)| Arc::downgrade(body)).collect()
            } else {
                Vec::new()
            },
            text,
            placements,
            token_input,
            positions,
            lines,
        })
    }

    fn same_async(&self, ids: &FxHashSet<u32>) -> bool {
        if ids.is_empty() {
            return self.asynchronous.is_empty();
        }
        self.placements
            .iter()
            .map(|p| p.module_id)
            .filter(|id| ids.contains(id))
            .eq(self.asynchronous.iter().copied())
    }

    fn matches(
        &self,
        group: &[(u32, Arc<String>)],
        wrappers: Wrappers<'_>,
        changed: Option<usize>,
    ) -> bool {
        self.inputs.len() == group.len()
            && self.same_async(wrappers.async_ids)
            && group.iter().enumerate().all(|(i, (id, body))| {
                self.placements[i].module_id == *id
                    && (Some(i) == changed || self.inputs[i].as_ptr() == Arc::as_ptr(body))
                    && wrappers
                        .names
                        .get(id)
                        .is_none_or(GeneratedModuleRuntimeNames::is_canonical)
            })
    }

    /// A dense, canonical edit retains the wrappers and all unedited bodies.
    /// Allocate fresh buffers so readers can continue using the old generation.
    fn replace_one(
        &self,
        group: &[(u32, Arc<String>)],
        wrappers: Wrappers<'_>,
        index: usize,
    ) -> Option<Arc<Self>> {
        let (id, body) = group.get(index)?;
        if !self.matches(group, wrappers, Some(index)) {
            return None;
        }
        // The placement excludes both wrapper lines. Only this body needs
        // indentation, line counting and a new content digest.
        let start = self.placements[index].generated_offset;
        let old_end = start + self.placements[index].len;
        let base_len = self.text.len() - self.placements[index].len;
        let capacity = if base_len + body.len() >= MAX_CACHED_BYTES / 4 {
            base_len + indented_len(body)
        } else {
            self.text.len().max(base_len + body.len() + 3)
        };
        let mut text = String::with_capacity(capacity);
        text.push_str(&self.text[..start]);
        super::append_factory_body(&mut text, body);
        let end = text.len();
        let lines = line_breaks(&text[start..]);
        text.push_str(&self.text[old_end..]);

        let mut placements = self.placements.clone();
        placements[index].len = end - start;
        for p in &mut placements[index + 1..] {
            p.generated_offset = p.generated_offset - old_end + end;
        }
        let mut positions = self.positions.clone();
        let header = positions.get(index + 1).map_or(self.lines, |p| p.0 - 1);
        let next_header = positions[index].0 + lines + 1;
        for p in &mut positions[index + 1..] {
            p.0 = p.0 - header + next_header;
        }
        // Token records start with '#' and contain only an ID and a hex digest.
        let mut records = self.token_input.match_indices('#');
        let offset = records.nth(index)?.0;
        let tail = records.next().map_or(self.token_input.len(), |p| p.0);
        let mut token_input = String::with_capacity(self.token_input.len());
        token_input.push_str(&self.token_input[..offset]);
        append_token_input(&mut token_input, *id, body);
        token_input.push_str(&self.token_input[tail..]);
        #[cfg(feature = "stage-profile")]
        {
            crate::work::factory_bytes(end - start);
            crate::work::copied_bytes(self.text.len() - self.placements[index].len);
        }
        Some(Arc::new(Self {
            asynchronous: self.asynchronous.clone(),
            inputs: group.iter().map(|(_, body)| Arc::downgrade(body)).collect(),
            text,
            placements,
            token_input,
            positions,
            lines: self.lines - header + next_header,
        }))
    }

    // Only compact newly rendered pages. Active HTTP readers may still own
    // earlier generations. Preserve weak identities for non-dense validation.
    fn compact(page: &mut Arc<Self>) {
        if let Some(page) = Arc::get_mut(page) {
            page.text.shrink_to_fit();
            page.token_input.shrink_to_fit();
        }
    }

    fn bytes(&self) -> usize {
        self.text.capacity()
            + self.token_input.capacity()
            + self.placements.capacity() * std::mem::size_of::<BodyPlacement>()
            + self.inputs.capacity() * size_of::<Weak<String>>()
            + self.inputs.len() * (size_of::<String>() + 2 * size_of::<usize>())
            + self.asynchronous.capacity() * size_of::<u32>()
            + self.positions.capacity() * std::mem::size_of::<(u32, u32)>()
    }
}

// Aim for a few jobs per worker, and keep small edits on the calling thread.
pub(super) fn batch_size(count: usize, workers: usize, minimum: usize) -> usize {
    if workers <= 1 || count < minimum * 2 {
        return count.max(1);
    }
    count.div_ceil(workers.saturating_mul(4)).max(minimum)
}

// Both digests belong to the same retained dense layout. A skipped
// publication must not leave a stale filename cache for the next edit.
#[derive(Clone, Default)]
pub(super) struct DensePages {
    output_bytes: usize,
    asynchronous: Option<Arc<FxHashSet<u32>>>,
    changed: Option<usize>,
    // Only replace_one proves that all other bytes in the page are unchanged.
    changed_body: Option<usize>,
    pub(super) resized: bool,
    publication: Option<Arc<()>>,
    token_hash: super::block_hash::BlockHash,
    file_hash: super::block_hash::BlockHash,
}

impl DensePages {
    pub(super) fn refresh(
        &mut self,
        mut pages: Previous,
        bodies: &[(u32, Arc<String>)],
        wrappers: Wrappers<'_>,
        exec: &Executor,
        edits: Option<&[u32]>,
    ) -> Vec<Arc<FactoryPage>> {
        // A changed async leaf can change unedited wrappers. Check the
        // identity of the immutable set, not all its members on every edit.
        let edits = edits.filter(|_| {
            self.output_bytes != 0
                && pages.len() == bodies.len().div_ceil(PAGE_SIZE)
                && self.asynchronous.as_ref().is_some_and(|old| {
                    Arc::ptr_eq(old, wrappers.async_ids)
                        || (old.is_empty() && wrappers.async_ids.is_empty())
                })
        });
        let first = edits
            .and_then(|ids| ids.first())
            .map_or(0, |id| *id as usize / PAGE_SIZE);
        self.changed = None;
        self.changed_body = None;
        self.resized = false;
        if let Some(ids) = edits
            && ids.len() <= PAGE_SIZE
            && ids
                .last()
                .is_some_and(|id| *id as usize / PAGE_SIZE == first)
            && pages.iter().all(Option::is_some)
        {
            let start = first * PAGE_SIZE;
            let group = &bodies[start..bodies.len().min(start + PAGE_SIZE)];
            #[cfg(test)]
            CHECKED_PAGES.set(CHECKED_PAGES.get() + 1);
            if pages.len() == 1 && minimum_page_bytes(group, wrappers.names) > MAX_CACHED_BYTES {
                *self = Self::default();
                return Vec::new();
            }
            let old = pages[first].as_ref().unwrap();
            let mut page = match ids {
                [id] => {
                    let index = *id as usize % PAGE_SIZE;
                    old.replace_one(group, wrappers, index)
                        .inspect(|_| self.changed_body = Some(index))
                }
                _ => None,
            }
            .unwrap_or_else(|| FactoryPage::render(group, wrappers));
            self.output_bytes -= old.bytes();
            if page.bytes() > MAX_CACHED_BYTES.saturating_sub(self.output_bytes) {
                FactoryPage::compact(&mut page);
            }
            self.resized = page.text.len() != old.text.len();
            self.output_bytes += page.bytes();
            pages[first] = Some(page);
            self.changed = Some(first);
            return pages.into_iter().map(Option::unwrap).collect();
        }
        let pages = prepare(&pages, bodies, wrappers, exec, edits);
        self.output_bytes = pages.iter().map(|page| page.bytes()).sum();
        if pages.is_empty() {
            *self = Self::default();
        } else if edits.is_none() {
            self.asynchronous = Some(Arc::clone(wrappers.async_ids));
        }
        pages
    }

    pub(super) fn token(&mut self, entry: &std::path::Path, pages: &[Arc<FactoryPage>]) -> String {
        let digest = self.token_hash.digest(
            &super::path_to_slash(entry),
            pages.len(),
            |i| &pages[i].token_input,
            "",
            self.changed,
        );
        format!("__wake_{:08x}__", digest as u32)
    }

    pub(super) fn reset_filename(&mut self) {
        self.file_hash = Default::default();
        self.publication = None;
    }

    pub(super) fn begin_reflow(&mut self, pending: &mut DeferredChunk) {
        // During reflow the hash still describes the preceding generation.
        // Its changed page starts at the same offset when the prefix fits.
        self.mark_publication(pending);
    }

    pub(super) fn publish_resized(
        &mut self,
        session: &mut SessionChunks<'_>,
        pending: Arc<DeferredChunk>,
        chunks: &mut [crate::OutputChunk],
        exec: &Executor,
    ) -> Option<String> {
        let mut bundle = None;
        let digest = self
            .file_hash
            .publish_digest(&pending, self.changed, exec, || {
                bundle = session.publish(pending.clone(), chunks, exec);
            }) as u32;
        let entry = chunks.iter_mut().find(|c| c.is_entry).expect("dense entry");
        entry.file_name = format!("{}.{digest:08x}.js", entry.name);
        bundle
    }

    pub(super) fn hash_entry(&mut self, pending: &mut DeferredChunk) {
        pending.digest = Some(self.file_hash.digest(
            &pending.prefix,
            pending.pages.len(),
            |i| &pending.pages[i].text,
            &pending.suffix,
            self.changed,
        ) as u32);
        self.mark_publication(pending);
    }

    fn mark_publication(&mut self, pending: &mut DeferredChunk) {
        // A page index is meaningful only for the exact preceding publication.
        // Keep its identity without retaining an old snapshot or its buffers.
        let current = Arc::new(());
        let prior = self.publication.replace(current.clone());
        pending.publication = Some(current);
        if let (Some(prior), Some(page)) = (prior, self.changed)
            && let Some((start, suffix)) = self.file_hash.patch_offsets(page)
        {
            pending.patch_site = Some(PatchSite {
                prior,
                page,
                body: self.changed_body,
                start,
                suffix,
            });
        }
    }
}

// The caller has the exact previous chunk plan. Translate global BFS IDs to
// local ordinals only for edited modules. A changed plan, asynchronous edge,
// missing run or batch spanning several runs takes the validated path below.
pub(super) fn refresh_chunk(
    pages: &mut Previous,
    modules: &[u32],
    bodies: &[(u32, Arc<String>)],
    wrappers: Wrappers<'_>,
    edits: &[u32],
) -> Option<Vec<Arc<FactoryPage>>> {
    if !wrappers.async_ids.is_empty()
        || pages.len() != modules.len().div_ceil(PAGE_SIZE)
        || pages
            .iter()
            .any(|p| p.as_ref().is_none_or(|p| !p.asynchronous.is_empty()))
        || edits.len() > PAGE_SIZE
    {
        return None;
    }
    let mut dirty = edits.iter().filter_map(|id| modules.binary_search(id).ok());
    if let Some(first) = dirty.next() {
        let page = first / PAGE_SIZE;
        let last = dirty.next_back();
        if last.is_some_and(|i| i / PAGE_SIZE != page) {
            return None;
        }
        let start = page * PAGE_SIZE;
        let group: Inputs = modules[start..modules.len().min(start + PAGE_SIZE)]
            .iter()
            .map(|&id| bodies[id as usize].clone())
            .collect();
        #[cfg(test)]
        CHECKED_PAGES.set(CHECKED_PAGES.get() + 1);
        let old = pages[page].as_ref()?;
        let mut replacement = match last {
            None => old.replace_one(&group, wrappers, first - start),
            Some(_) => None,
        }
        .unwrap_or_else(|| FactoryPage::render(&group, wrappers));
        FactoryPage::compact(&mut replacement);
        pages[page] = Some(replacement);
    }
    Some(
        std::mem::take(pages)
            .into_iter()
            .map(Option::unwrap)
            .collect(),
    )
}

pub(super) fn prepare(
    previous: &[Option<Arc<FactoryPage>>],
    bodies: &[(u32, Arc<String>)],
    wrappers: Wrappers<'_>,
    exec: &Executor,
    dense_edits: Option<&[u32]>,
) -> Vec<Arc<FactoryPage>> {
    // With only one oversized run there are no neighbouring pages to
    // salvage. Use the direct emitter without constructing a scratch wrapper.
    if bodies.len() <= PAGE_SIZE && minimum_page_bytes(bodies, wrappers.names) > MAX_CACHED_BYTES {
        return Vec::new();
    }
    let mut pages = Vec::with_capacity(bodies.len().div_ceil(PAGE_SIZE));
    let mut misses = Vec::new();
    // Only a complete, unchanged dense layout can supply ordered edit IDs.
    // All other callers validate the ordered inputs and wrapper names as usual.
    let mut edits = dense_edits.unwrap_or_default().iter().copied().peekable();
    for (index, group) in bodies.chunks(PAGE_SIZE).enumerate() {
        let touched = edits
            .peek()
            .is_some_and(|&id| id as usize / PAGE_SIZE == index);
        while edits
            .next_if(|&id| id as usize / PAGE_SIZE == index)
            .is_some()
        {}
        let hit = previous.get(index).and_then(Option::as_ref).filter(|old| {
            if dense_edits.is_some() && !touched && old.inputs.len() == group.len() {
                return true;
            }
            #[cfg(test)]
            CHECKED_PAGES.set(CHECKED_PAGES.get() + 1);
            old.matches(group, wrappers, None)
        });
        if hit.is_none() {
            misses.push((index, group));
        }
        pages.push(hit.cloned());
    }
    let batch = batch_size(misses.len(), exec.num_threads(), 4);
    if batch >= misses.len() {
        for (i, group) in misses {
            pages[i] = Some(FactoryPage::render(group, wrappers));
        }
    } else {
        let rendered = exec.fan_out(|submit| {
            for part in misses.chunks(batch) {
                let (names, async_ids) = wrappers.select(
                    part.iter()
                        .flat_map(|(_, group)| group.iter().map(|(id, _)| *id)),
                );
                let work: Vec<_> = part
                    .iter()
                    .map(|&(index, group)| (index, group.to_vec()))
                    .collect();
                submit(move || {
                    let wrappers = Wrappers {
                        names: &names,
                        async_ids: &async_ids,
                    };
                    work.into_iter()
                        .map(|(index, group)| (index, FactoryPage::render(&group, wrappers)))
                        .collect::<Vec<_>>()
                });
            }
        });
        for (i, page) in rendered.into_iter().flatten() {
            pages[i] = Some(page);
        }
    }
    let mut pages: Vec<_> = pages.into_iter().map(Option::unwrap).collect();
    if pages.iter().map(|page| page.bytes()).sum::<usize>() > MAX_CACHED_BYTES {
        for page in &mut pages {
            FactoryPage::compact(page);
        }
    }
    pages
}

// A build token changes every async wrapper, even for an unedited sibling.
// Retain only the factory text and relative placements, never the wrapper.
#[derive(Default, Clone)]
pub(super) struct SplitFactories {
    pub(super) chunks: FxHashMap<u32, Arc<FactoryPage>>,
    lazy_hash: super::block_hash::BlockHash,
    hashed_pages: Vec<Weak<FactoryPage>>,
    tokens: Vec<String>,
}

impl SplitFactories {
    // The bootstrap token can change even when this chunk is untouched.
    // Tie the digest proof to the last *hashed* publication, independently
    // of directory eviction, bypassed builds and chunk reordering.
    pub(super) fn hash_lazy(&mut self, pending: &mut DeferredChunk) {
        let pages = &pending.pages;
        let changed =
            if self.hashed_pages.len() == pages.len() {
                let mut dirty = self.hashed_pages.iter().zip(pages).enumerate().filter_map(
                    |(i, (prior, page))| (prior.as_ptr() != Arc::as_ptr(page)).then_some(i),
                );
                let first = dirty.next().unwrap_or(0);
                dirty.next().is_none().then_some(first)
            } else {
                None
            };
        pending.digest = Some(self.lazy_hash.digest(
            &pending.prefix,
            pages.len(),
            |i| &pages[i].text,
            &pending.suffix,
            changed,
        ) as u32);
        self.hashed_pages = pages.iter().map(Arc::downgrade).collect();
    }

    pub(super) fn update(
        &mut self,
        graph: &super::ChunkGraph,
        bodies: &[(u32, Arc<String>)],
        wrappers: Wrappers<'_>,
        paged: Option<u32>,
        edits: Option<&[u32]>,
        exec: &Executor,
    ) {
        if paged.is_none_or(|id| id == 0) {
            self.lazy_hash = Default::default();
            self.hashed_pages = Vec::new();
        }
        let dirty: wake_common::FxHashSet<_> = edits
            .unwrap_or_default()
            .iter()
            .filter_map(|id| graph.module_chunk.get(id).copied())
            .collect();
        self.chunks.retain(|id, page| {
            edits.is_some()
                && Some(*id) != paged
                && !dirty.contains(id)
                && page.same_async(wrappers.async_ids)
        });
        // Render only independent misses. Workers own all inputs, and the
        // driver installs results in graph order after the join.
        let mut remaining = MAX_CACHED_BYTES
            .saturating_sub(self.chunks.values().map(|p| PAGE_HEADER + p.bytes()).sum());
        let pages = exec.fan_out(|submit| {
            for plan in &graph.chunks {
                if Some(plan.id) == paged || self.chunks.contains_key(&plan.id) {
                    continue;
                }
                let estimate: usize = plan
                    .modules
                    .iter()
                    .map(|&id| bodies[id as usize].1.len() + 128)
                    .sum();
                let Some(left) = remaining.checked_sub(estimate) else {
                    continue;
                };
                remaining = left;
                let (names, async_ids) = wrappers.select(plan.modules.iter().copied());
                let group: Inputs = plan
                    .modules
                    .iter()
                    .map(|&id| bodies[id as usize].clone())
                    .collect();
                let id = plan.id;
                submit(move || {
                    (
                        id,
                        FactoryPage::render(
                            &group,
                            Wrappers {
                                names: &names,
                                async_ids: &async_ids,
                            },
                        ),
                    )
                });
            }
        });
        let mut used: usize = self.chunks.values().map(|p| PAGE_HEADER + p.bytes()).sum();
        for (id, page) in pages {
            let charge = PAGE_HEADER + page.bytes();
            if used + charge <= MAX_CACHED_BYTES {
                used += charge;
                self.chunks.insert(id, page);
            }
        }

        // Token order is global BFS order, not chunk order.
        let refresh = |group: &[(u32, Arc<String>)]| {
            let mut token = String::with_capacity(group.len() * 16);
            for (id, body) in group {
                append_token_input(&mut token, *id, body);
            }
            token
        };
        if let Some(edits) = edits
            && self.tokens.len() == bodies.len().div_ceil(PAGE_SIZE)
        {
            let mut last = None;
            for &id in edits {
                let page = id as usize / PAGE_SIZE;
                if last != Some(page) {
                    let start = page * PAGE_SIZE;
                    self.tokens[page] =
                        refresh(&bodies[start..(start + PAGE_SIZE).min(bodies.len())]);
                    last = Some(page);
                }
            }
        } else {
            self.tokens = bodies.chunks(PAGE_SIZE).map(refresh).collect();
        }
    }

    pub(super) fn token(&self, entry: &std::path::Path) -> String {
        super::token_from_parts(entry, self.tokens.iter().map(String::as_str))
    }
}
pub(super) fn placements(pages: &[Arc<FactoryPage>]) -> Vec<BodyPlacement> {
    let mut offsets = Vec::with_capacity(pages.len() * PAGE_SIZE);
    let mut base = 0;
    for page in pages {
        offsets.extend(page.placements.iter().map(|p| BodyPlacement {
            module_id: p.module_id,
            generated_offset: base + p.generated_offset,
            len: p.len,
        }));
        base += page.text.len();
    }
    offsets
}

/// The layout is immutable, but a retained session can move its previous
/// eager buffers into this generation after all fallible planning has finished.
pub(crate) struct SessionChunks<'a> {
    pub defer: bool,
    pub http: bool,
    pub lazy_maps: bool,
    pub previous: Option<(&'a Arc<DeferredChunk>, &'a mut crate::BuildOutput)>,
    pub layout: Option<Arc<DeferredChunk>>,
}

impl SessionChunks<'_> {
    // The session only lends us a previous output when no reader pins it.
    // Directory publication owns one contiguous entry and no bundle copy.
    pub(super) fn publish_file(&mut self, pending: DeferredChunk) -> String {
        let code = match self.previous.take() {
            Some((old, output)) if old.id == pending.id => {
                let text = std::mem::take(&mut output.chunks[output.entry_chunk].code);
                pending.patch(old, text)
            }
            _ => pending.render(),
        };
        self.layout = Some(Arc::new(pending));
        code
    }

    pub(super) fn publish(
        &mut self,
        pending: Arc<DeferredChunk>,
        chunks: &mut [crate::OutputChunk],
        exec: &Executor,
    ) -> Option<String> {
        self.layout = Some(pending.clone());
        if self.defer {
            return None;
        }
        let chunk = chunks
            .iter_mut()
            .find(|c| c.chunk_id == pending.id)
            .expect("paged output chunk");
        let prior = self.previous.take().and_then(|(old, output)| {
            if old.id != pending.id {
                return None;
            }
            let previous = output
                .chunks
                .iter_mut()
                .find(|c| c.chunk_id == old.id && c.is_entry == chunk.is_entry)?;
            let code = std::mem::take(&mut previous.code);
            let bundle = chunk.is_entry.then(|| std::mem::take(&mut output.bundle));
            Some((old.clone(), code, bundle))
        });
        if let Some((old, code, bundle)) = prior {
            if let Some(bundle) = bundle {
                // One page comparison serves both owned strings. The total size
                // of the previous build is unrelated to the cost of a sparse edit.
                let changes = pending.equal_width_changes(&old);
                if let Some(changes) = changes {
                    let mut code = code;
                    let mut bundle = bundle;
                    for (offset, part) in changes {
                        let end = offset + part.len();
                        code.replace_range(offset..end, part);
                        bundle.replace_range(offset..end, part);
                    }
                    chunk.code = code;
                    return Some(bundle);
                }
                if exec.num_threads() > 1 && code.len() >= 256 * 1024 {
                    let jobs = [code, bundle].map(|text| {
                        let old = old.clone();
                        let pending = pending.clone();
                        move || pending.patch(&old, text)
                    });
                    let mut strings = exec.fan_out(|submit| jobs.into_iter().for_each(submit));
                    let bundle = strings.pop();
                    chunk.code = strings.pop().unwrap();
                    return bundle;
                }
                chunk.code = pending.patch(&old, code);
                return Some(pending.patch(&old, bundle));
            }
            chunk.code = pending.patch(&old, code);
        } else {
            chunk.code = pending.render();
            if chunk.is_entry {
                return Some(eager_copy(&chunk.code));
            }
        }
        None
    }
}

/// A development chunk whose generation is frozen, even if a later edit
/// arrives before the first HTTP request.
pub struct DeferredChunk {
    id: u32,
    pub(super) dense_ids: bool,
    digest: Option<u32>,
    publication: Option<Arc<()>>,
    patch_site: Option<PatchSite>,
    prefix: String,
    pages: Vec<Arc<FactoryPage>>,
    suffix: String,
    code: OnceLock<String>,
}

struct PatchSite {
    prior: Arc<()>,
    page: usize,
    body: Option<usize>,
    start: usize,
    suffix: usize,
}

impl DeferredChunk {
    pub(super) fn new(
        id: u32,
        mut wrapper: String,
        offset: usize,
        pages: &[Arc<FactoryPage>],
    ) -> Self {
        let suffix = wrapper.split_off(offset);
        debug_assert!(wrapper.ends_with('\n'));
        Self {
            id,
            dense_ids: false,
            digest: None,
            publication: None,
            patch_site: None,
            prefix: wrapper,
            suffix,
            pages: pages.to_vec(),
            code: OnceLock::new(),
        }
    }

    pub(super) fn pages(&self) -> &[Arc<FactoryPage>] {
        &self.pages
    }

    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn is_materialized(&self) -> bool {
        self.code.get().is_some()
    }

    /// Read a single immutable fragment without materializing this snapshot.
    pub fn part(&self, index: usize) -> Option<&str> {
        match index {
            0 => Some(&self.prefix),
            n if n == self.pages.len() + 1 => Some(&self.suffix),
            n => self.pages.get(n - 1).map(|p| p.text.as_str()),
        }
    }

    /// Exact response length, including the surrounding runtime.
    pub fn byte_len(&self) -> usize {
        self.parts().map(str::len).sum()
    }

    /// Upper bound on this generation's page storage, including weak input
    /// control blocks. Pages shared across snapshots may be counted twice.
    pub(crate) fn estimated_bytes(&self) -> usize {
        size_of::<Self>()
            + 2 * size_of::<usize>()
            + self.prefix.capacity()
            + self.suffix.capacity()
            + self.pages.capacity() * size_of::<Arc<FactoryPage>>()
            + self
                .pages
                .iter()
                .map(|p| PAGE_HEADER + p.bytes())
                .sum::<usize>()
            + self.code.get().map_or(0, String::capacity)
    }

    /// Stream to a file or other writer owned by an I/O task.
    pub fn write_to(&self, mut writer: impl std::io::Write) -> std::io::Result<()> {
        for part in self.parts() {
            writer.write_all(part.as_bytes())?;
        }
        Ok(())
    }

    fn parts(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.prefix.as_str())
            .chain(self.pages.iter().map(|p| p.text.as_str()))
            .chain(std::iter::once(self.suffix.as_str()))
    }

    pub(crate) fn eager_bundle(code: &str) -> String {
        eager_copy(code)
    }

    pub fn code(&self) -> &str {
        self.code.get_or_init(|| self.render())
    }

    // A dev session can switch back to eager output. Reuse a materialized
    // buffer when no HTTP snapshot owns it, otherwise leave that snapshot intact.
    pub(crate) fn eager_code(this: &mut Arc<Self>) -> String {
        if let Some(unique) = Arc::get_mut(this) {
            return unique.code.take().unwrap_or_else(|| unique.render());
        }
        this.code
            .get()
            .map(|code| eager_copy(code))
            .unwrap_or_else(|| this.render())
    }

    fn render(&self) -> String {
        let size = self.byte_len();
        #[cfg(feature = "stage-profile")]
        crate::work::assembled_bytes(size);

        let mut text = String::with_capacity(size + headroom(size));
        for part in self.parts() {
            text.push_str(part);
        }
        text
    }

    // Complete the proof before touching either buffer. Width changes or
    // sufficiently large writes use the parallel reflow path below.
    fn equal_width_changes(&self, old: &Self) -> Option<Vec<(usize, &str)>> {
        if self.pages.len() != old.pages.len() {
            return None;
        }
        if let Some(site) = &self.patch_site
            && old
                .publication
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, &site.prior))
        {
            let before = &old.pages[site.page].text;
            let after = &self.pages[site.page].text;
            if self.prefix.len() != old.prefix.len()
                || self.suffix.len() != old.suffix.len()
                || before.len() != after.len()
            {
                return None;
            }
            // The previous publication is exact and this page did not resize.
            // A single body splice therefore has identical UTF-8 boundaries in both.
            let (start, patch) = if let Some(index) = site.body {
                let body = &self.pages[site.page].placements[index];
                let offset = body.generated_offset;
                (site.start + offset, &after[offset..offset + body.len])
            } else {
                (site.start, after.as_str())
            };
            if self.prefix.len() + patch.len() + self.suffix.len() > 128 * 1024 {
                return None;
            }
            return Some(vec![
                (0, &self.prefix),
                (start, patch),
                (site.suffix, &self.suffix),
            ]);
        }
        let mut changes = Vec::new();
        let mut offset = 0;
        let mut remaining = 128 * 1024usize;
        for (index, (before, after)) in old.parts().zip(self.parts()).enumerate() {
            let shared = index > 0
                && index <= self.pages.len()
                && Arc::ptr_eq(&old.pages[index - 1], &self.pages[index - 1]);
            if !shared && before != after {
                if before.len() != after.len() {
                    return None;
                }
                remaining = remaining.checked_sub(after.len())?;
                changes.push((offset, after));
            }
            offset += before.len();
        }
        Some(changes)
    }

    // One session owns both eager strings. Every page boundary is a UTF-8
    // boundary. Equal-width edits can be scattered without moving the tail.
    // Coalesce width changes so even a wide update moves the suffix once.
    fn patch(&self, old: &Self, mut text: String) -> String {
        if self.pages.len() != old.pages.len() {
            return self.render();
        }
        // One certified changed page. Patch wrappers before moving the
        // suffix so both ranges still refer to the old buffer. Unrelated
        // generations and resized wrappers use the general diff below.
        if let Some(site) = &self.patch_site
            && old
                .publication
                .as_ref()
                .is_some_and(|id| Arc::ptr_eq(id, &site.prior))
            && self.prefix.len() == old.prefix.len()
            && self.suffix.len() == old.suffix.len()
        {
            let before = &old.pages[site.page].text;
            let after = &self.pages[site.page].text;
            let growth = after.len().saturating_sub(before.len());
            if growth > text.capacity() - text.len() {
                text.reserve_exact(growth + headroom(text.len() + growth));
            }
            let end = text.len() - self.suffix.len();
            text.replace_range(end.., &self.suffix);
            text.replace_range(..self.prefix.len(), &self.prefix);
            text.replace_range(site.start..site.start + before.len(), after);
            return text;
        }
        let mut offset = 0;
        let mut resized = None;
        for (index, (before, after)) in old.parts().zip(self.parts()).enumerate() {
            let end = offset + before.len();
            let shared = index > 0
                && index <= self.pages.len()
                && Arc::ptr_eq(&old.pages[index - 1], &self.pages[index - 1]);
            if !shared && before != after {
                if before.len() == after.len() {
                    text.replace_range(offset..end, after);
                } else {
                    let range = resized.get_or_insert((index, offset, index, end));
                    range.2 = index;
                    range.3 = end;
                }
            }
            offset = end;
        }
        debug_assert_eq!(offset, text.len());
        if let Some((first, start, last, end)) = resized {
            // Grow in bounded increments, only when the current slack runs out.
            let width: usize = self
                .parts()
                .skip(first)
                .take(last - first + 1)
                .map(str::len)
                .sum();
            let growth = width.saturating_sub(end - start);
            if growth > text.capacity() - text.len() {
                text.reserve_exact(growth + headroom(text.len() + growth));
            }
            if first == last {
                text.replace_range(start..end, self.parts().nth(first).unwrap());
            } else {
                // Multiple page offsets moved. Refill the tail in the existing
                // allocation instead of concatenating a second large string.
                text.truncate(start);
                for part in self.parts().skip(first) {
                    text.push_str(part);
                }
            }
        }
        text
    }

    pub(super) fn filename(&self, name: &str, hashed: bool) -> String {
        if !hashed {
            return format!("{name}.js");
        }
        if let Some(digest) = self.digest {
            return format!("{name}.{digest:08x}.js");
        }
        let mut hash = xxhash_rust::xxh3::Xxh3::new();
        for part in self.parts() {
            hash.update(part.as_bytes());
        }
        format!("{name}.{:08x}.js", hash.digest() as u32)
    }

    // The positions in a published factory remain page-local. A preceding
    // edit can shift the line base without changing any of these positions.
    pub(super) fn map_pages(&self) -> impl Iterator<Item = (u32, &Arc<FactoryPage>)> {
        let mut line = line_breaks(&self.prefix);
        self.pages().iter().map(move |page| {
            let base = line;
            line += page.lines;
            (base, page)
        })
    }

    #[cfg(test)]
    fn fragments(&self) -> impl Iterator<Item = ((u32, u32), &str)> {
        self.map_pages().flat_map(|(base, page)| {
            page.placements
                .iter()
                .zip(&page.positions)
                .map(move |(p, (row, col))| {
                    let start = p.generated_offset;
                    ((base + row, *col), &page.text[start..start + p.len])
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sync(names: &Names) -> Wrappers<'_> {
        static EMPTY: std::sync::LazyLock<Arc<FxHashSet<u32>>> =
            std::sync::LazyLock::new(Arc::default);
        Wrappers {
            names,
            async_ids: &EMPTY,
        }
    }

    fn restore(pages: Vec<Arc<FactoryPage>>) -> Previous {
        let directory = PageDirectory::capture(pages);
        let charge = directory.retained.capacity()
            * (PAGE_HEADER + size_of::<Option<Arc<FactoryPage>>>())
            + directory.borrowed.capacity() * size_of::<(usize, Weak<FactoryPage>)>()
            + directory
                .retained
                .iter()
                .flatten()
                .map(|p| p.bytes())
                .sum::<usize>();
        assert!(charge <= MAX_CACHED_BYTES);
        directory.open()
    }

    #[test]
    fn publication_survives_an_edit_that_exceeds_the_cache_budget() {
        let exec = Executor::new(1);
        let names = Names::default();
        let mut dense = DensePages::default();
        let mut bodies: Inputs = (0..(4 * PAGE_SIZE) as u32)
            .map(|id| (id, Arc::new("x".repeat(64 * 1024 - 192))))
            .collect();
        let old = dense.refresh(vec![], &bodies, sync(&names), &exec, None);
        assert_eq!(old.len(), 4);
        let snapshot = DeferredChunk::new(0, "entry\n尾".into(), 6, &old);
        let before = snapshot.byte_len();
        assert!(before < MAX_CACHED_BYTES);
        bodies[0].1 = Arc::new("y".repeat(128 * 1024 - 192));
        RENDERED_PAGES.set(0);
        let next = dense.refresh(restore(old), &bodies, sync(&names), &exec, Some(&[0]));
        assert_eq!(next.len(), 4);
        assert!(RENDERED_PAGES.get() <= 1);
        assert!(Arc::ptr_eq(&snapshot.pages[1], &next[1]));
        let edited = DeferredChunk::new(0, "entry\n尾".into(), 6, &next);
        assert_eq!(edited.byte_len(), before + 64 * 1024);
        assert!(edited.byte_len() > MAX_CACHED_BYTES);
        assert_eq!(snapshot.byte_len(), before);
        assert!(!snapshot.is_materialized());
        let cold = prepare(&[], &bodies, sync(&names), &exec, None);
        assert_eq!(cold.len(), next.len());
        for (expected, actual) in cold.iter().zip(&next) {
            assert_eq!(actual.text, expected.text);
            assert_eq!(actual.token_input, expected.token_input);
            assert_eq!(actual.positions, expected.positions);
        }
        drop(cold);
        let directory = PageDirectory::capture(next);
        assert_eq!(directory.borrowed.len(), 1);
        assert!(directory.clone().open().iter().all(Option::is_some));
        drop(snapshot);
        drop(edited);
        let reopened = directory.open();
        assert_eq!(reopened.iter().filter(|p| p.is_none()).count(), 1);
        RENDERED_PAGES.set(0);
        let recovered = dense.refresh(reopened, &bodies, sync(&names), &exec, Some(&[]));
        assert_eq!(RENDERED_PAGES.get(), 1);
        assert_eq!(recovered.len(), 4);
    }

    #[test]
    fn oversized_body_keeps_adjacent_pages_and_uses_one_exact_output_buffer() {
        let exec = Executor::new(1);
        let names = Names::default();
        let mut dense = DensePages::default();
        let mut bodies: Inputs = (0..=PAGE_SIZE as u32)
            .map(|id| (id, Arc::new("run();".into())))
            .collect();
        let mut long = "x".repeat(MAX_CACHED_BYTES);
        long.push_str("\r\nα\nβ\n");
        bodies[0].1 = Arc::new(long);
        let pages = dense.refresh(Vec::new(), &bodies, sync(&names), &exec, None);
        assert_eq!(pages.len(), 2);
        let output = DeferredChunk::new(0, "\n".into(), 1, &pages);
        assert_eq!(pages[0].text.capacity(), pages[0].text.len());
        let directory = PageDirectory::capture(pages);
        assert_eq!(directory.borrowed.len(), 1);
        assert!(directory.retained[1].is_some());
        bodies[PAGE_SIZE].1 = Arc::new("changed();".into());
        let next = dense.refresh(
            directory.open(),
            &bodies,
            sync(&names),
            &exec,
            Some(&[PAGE_SIZE as u32]),
        );
        assert!(Arc::ptr_eq(&output.pages[0], &next[0]));
        assert_ne!(output.pages[1].text, next[1].text);
        assert!(!output.is_materialized());
    }

    #[test]
    fn over_budget_run_does_not_displace_small_siblings_or_pin_inputs() {
        let exec = Executor::new(1);
        let names = Names::default();
        let long = Arc::new("x".repeat(MAX_CACHED_BYTES / PAGE_SIZE));
        let mut bodies: Inputs = (0..PAGE_SIZE as u32).map(|id| (id, long.clone())).collect();
        bodies.push((PAGE_SIZE as u32, Arc::new("tail();".into())));
        let pages = prepare(&[], &bodies, sync(&names), &exec, None);
        assert_eq!(pages.len(), 2);
        let output = DeferredChunk::new(0, "\n".into(), 1, &pages);
        let directory = PageDirectory::capture(pages);
        assert!(directory.retained[0].is_none());
        assert!(directory.retained[1].is_some());
        let prior = directory.open();
        assert!(Arc::ptr_eq(prior[0].as_ref().unwrap(), &output.pages[0]));
        drop(bodies);
        assert_eq!(Arc::strong_count(&long), 1);
        assert!(!output.is_materialized());
    }

    #[test]
    fn propagated_async_changes_invalidate_even_unedited_wrappers() {
        let exec = Executor::new(2);
        let names = Names::default();
        let mut dense = DensePages::default();
        let bodies: Inputs = (0..640).map(|id| (id, Arc::new("run();".into()))).collect();
        let old_ids = Arc::new(FxHashSet::from_iter([1, 635]));
        let new_ids = Arc::new(FxHashSet::from_iter([2, 635]));
        let before = Wrappers {
            names: &names,
            async_ids: &old_ids,
        };
        let after = Wrappers {
            names: &names,
            async_ids: &new_ids,
        };
        let old = dense.refresh(vec![], &bodies, before, &exec, None);
        assert!(old[0].text.contains("1: async function"));
        let new = dense.refresh(restore(old.clone()), &bodies, after, &exec, Some(&[635]));
        assert!(new[0].text.contains("1: function"));
        assert!(new[0].text.contains("2: async function"));
        assert!(Arc::ptr_eq(&old[1], &new[1]));
        assert!(dense.changed.is_none());
    }

    #[test]
    fn audit_lazy_edits_validate_only_one_run_and_keep_filenames_exact() {
        use crate::{BuildOptions, BuildRequest, BuildSession};
        let fs = Arc::new(wake_common::MemoryFileSystem::default());
        fs.insert("root.js", "import('./app.js');");
        let mut app = String::new();
        for id in 0..1024 {
            app.push_str(&format!("import './f{id}.js';"));
            fs.insert(format!("f{id}.js"), format!("console.log({id});"));
        }
        fs.insert("app.js", app);
        let options = BuildOptions {
            module_hot: true,
            code_splitting: true,
            tree_shaking: true,
            ..BuildOptions::default()
        };
        let req = BuildRequest::new("root.js");
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let (_, first) = session.build_for_dev(req.clone());
        let first = first.unwrap();
        assert_ne!(first.id(), 0);
        for (source, sparse) in [
            ("console.log(1010);", true),
            ("console.log(1011);", true),
            ("await Promise.resolve(2);", false),
            ("console.log('again');", false),
            ("console.log('after');", true),
        ] {
            fs.insert("f19.js", source);
            session.invalidate_paths(&["f19.js".into()], false);
            CHECKED_PAGES.set(0);
            let (output, pending) = session.build_for_dev(req.clone());
            if sparse {
                assert_eq!(CHECKED_PAGES.get(), 1);
            }
            let pending = pending.unwrap();
            let clean = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
            let expected = clean
                .chunks
                .iter()
                .find(|c| c.chunk_id == pending.id())
                .unwrap();
            let current = output
                .chunks
                .iter()
                .find(|c| c.chunk_id == pending.id())
                .unwrap();
            assert_eq!(current.file_name, expected.file_name);
            assert_eq!(pending.code(), expected.code);
            assert_eq!(output.entry().code, clean.entry().code);
        }
        assert!(first.code().contains("console.log(19)"));
    }

    #[test]
    fn compact_lazy_pages_reuse_untouched_runs_without_dense_edits() {
        let exec = Executor::new(1);
        let names = Names::default();
        let mut bodies: Inputs = (0..192)
            .map(|id| (id * 7 + 42, Arc::new(format!("run({id});"))))
            .collect();
        let mut pages = prepare(&[], &bodies, sync(&names), &exec, None);
        for page in &mut pages {
            FactoryPage::compact(page);
        }
        bodies[65].1 = Arc::new("changed();".to_owned());
        RENDERED_PAGES.set(0);
        let next = prepare(&restore(pages.clone()), &bodies, sync(&names), &exec, None);
        assert_eq!(RENDERED_PAGES.get(), 1);
        assert!(Arc::ptr_eq(&pages[0], &next[0]));
        assert!(Arc::ptr_eq(&pages[2], &next[2]));
        assert!(next[1].text.contains("changed();"));
    }

    #[test]
    fn oversized_page_is_rejected_before_rendering_the_wrapper() {
        let exec = Executor::new(1);
        let tables = std::mem::size_of::<BodyPlacement>() + std::mem::size_of::<(u32, u32)>();
        let bodies = [(0, Arc::new("x".repeat(MAX_CACHED_BYTES - tables - 48)))];
        RENDERED_PAGES.set(0);
        let pages = prepare(&[], &bodies, sync(&Names::default()), &exec, None);
        assert!(pages.is_empty());
        assert_eq!(RENDERED_PAGES.get(), 0);
    }

    #[test]
    fn minimum_page_charge_fits_compact_text_with_short_names_and_crlf() {
        let mut runtime = GeneratedModuleRuntimeNames::canonical();
        runtime.require = "r".into();
        runtime.module = "m".into();
        runtime.exports = "e".into();
        let names = Names::from_iter([(0, runtime)]);
        let group = vec![
            (0, Arc::new(String::new())),
            (12, Arc::new("α\r\nβ".into())),
        ];
        for names in [&names, &Names::default()] {
            let mut page = FactoryPage::render(&group, sync(names));
            FactoryPage::compact(&mut page);
            assert!(minimum_page_bytes(&group, names) <= page.bytes());
        }
    }

    #[test]
    fn compact_pages_validate_names_per_run() {
        let exec = Executor::new(2);
        let names = Names::default();
        let bodies: Inputs = (0..192)
            .map(|id| (id, Arc::new(format!("run({id});"))))
            .collect();
        let mut pages = prepare(&[], &bodies, sync(&names), &exec, None);
        for page in &mut pages {
            FactoryPage::compact(page);
        }
        let mut runtime = GeneratedModuleRuntimeNames::canonical();
        runtime.require = "custom".into();
        let names = Names::from_iter([(0, runtime)]);
        let next = prepare(
            &restore(pages.clone()),
            &bodies,
            sync(&names),
            &exec,
            Some(&[0, 191]),
        );
        assert!(Arc::ptr_eq(&pages[1], &next[1]));
        assert!(next[0].text.contains("custom"));
        let full = prepare(&[], &bodies, sync(&names), &exec, None);
        for (edited, cold) in next.iter().zip(full.iter()) {
            assert_eq!(edited.text, cold.text);
            assert_eq!(edited.token_input, cold.token_input);
        }
    }

    #[test]
    fn resized_page_splices_the_previous_publication_without_scanning_siblings() {
        let mut dense = DensePages::default();
        let mut pages: Vec<_> = (0..5)
            .map(|i| {
                FactoryPage::render(&[(i, Arc::new("x".repeat(8192)))], sync(&Names::default()))
            })
            .collect();
        let mut old = DeferredChunk::new(0, "a\n尾".into(), 2, &pages);
        dense.hash_entry(&mut old);
        let exec = Executor::new(2);
        for (index, body) in [(0, "λ"), (3, "more"), (0, "東京"), (4, "end")] {
            let stale = old.render();
            pages[index] = FactoryPage::render(
                &[(index as u32, Arc::new(body.into()))],
                sync(&Names::default()),
            );
            dense.changed = Some(index);
            let mut new = DeferredChunk::new(0, "b\n新".into(), 2, &pages);
            dense.begin_reflow(&mut new);
            assert!(new.patch_site.is_some());
            let new = Arc::new(new);
            let hash = dense
                .file_hash
                .publish_digest(&new, dense.changed, &exec, || {});
            assert_eq!(hash, xxhash_rust::xxh3::xxh3_64(new.render().as_bytes()));
            assert_eq!(new.patch(&old, stale), new.render());
            old = Arc::try_unwrap(new).ok().unwrap();
        }
    }
    #[test]
    fn compact_pages_keep_publication_and_rebuild_only_dirty_runs() {
        let exec = Executor::new(2);
        let mut bodies: Inputs = (0..50000)
            .map(|id| (id, Arc::new("x".repeat(195))))
            .collect();
        let names = Names::default();
        let mut dense = DensePages::default();
        let pages = dense.refresh(Vec::new(), &bodies, sync(&names), &exec, None);
        assert_eq!(pages.len(), bodies.len().div_ceil(PAGE_SIZE));
        assert_eq!(
            dense.output_bytes,
            pages.iter().map(|p| p.bytes()).sum::<usize>()
        );
        let old = pages.clone();
        bodies[0].1 = Arc::new("a".repeat(195));
        let next = dense.refresh(restore(pages), &bodies, sync(&names), &exec, Some(&[0]));
        assert_eq!(next.len(), old.len());
        assert!(Arc::ptr_eq(&old[1], &next[1]));
        assert_ne!(old[0].text, next[0].text);
        let expected = FactoryPage::render(&bodies[..PAGE_SIZE], sync(&names));
        assert_eq!(next[0].text, expected.text);
        assert_eq!(next[0].token_input, expected.token_input);
    }

    #[test]
    fn one_factory_edit_matches_render_including_offsets_and_token_bytes() {
        let names = Names::default();
        let original: Inputs = (0..64)
            .map(|i| (i, Arc::new(format!("let a={i};\nlet b='🚀';\r\n"))))
            .collect();
        let old = FactoryPage::render(&original, sync(&names));
        let snapshot = old.text.clone();
        for index in [0, 1, 31, 63] {
            for replacement in [
                "",
                "let c=2;",
                "let x=0;\r\n/*🚀\u{2028}\r*/\nlet y=1;\u{2029}",
            ] {
                let mut group = original.clone();
                group[index].1 = Arc::new(replacement.to_owned());
                let next = old.replace_one(&group, sync(&names), index).unwrap();
                let full = FactoryPage::render(&group, sync(&names));
                assert_eq!(next.text, full.text);
                assert_eq!(next.lines, full.lines);
                assert_eq!(next.positions, full.positions);
                assert_eq!(next.token_input, full.token_input);
                let offsets = |p: &FactoryPage| {
                    p.placements
                        .iter()
                        .map(|x| (x.module_id, x.generated_offset, x.len))
                        .collect::<Vec<_>>()
                };
                assert_eq!(offsets(&next), offsets(&full));
                assert_eq!(snapshot, old.text);
                let mut renamed = GeneratedModuleRuntimeNames::canonical();
                renamed.require = "other".into();
                assert!(
                    old.replace_one(&group, sync(&Names::from_iter([(0, renamed)])), index)
                        .is_none()
                );
                group[(index + 1) % 64].1 = Arc::new("other();".to_string());
                assert!(old.replace_one(&group, sync(&names), index).is_none());
            }
        }
    }

    #[test]
    fn a08_deferred_fragment_positions_match_materialized_js() {
        let page = FactoryPage::render(
            &[
                (
                    0,
                    Arc::new("let a=1;\r\n\r\n\u{2028}\u{2029}\rlet b=2;".into()),
                ),
                (1, Arc::new("let c = '𝒳';".into())),
            ],
            sync(&Names::default()),
        );
        let prefix = "/*\r\u{2028}*/\n";
        let chunk = DeferredChunk::new(0, prefix.into(), prefix.len(), &[page]);
        let program = chunk.render();
        let expected = wake_common::source::EcmaPositions::new(&program);
        for (actual, body) in chunk.fragments() {
            let offset = program.find(body).unwrap() as u32;
            assert_eq!(actual, expected.location0_utf16(offset));
        }
        assert!(!chunk.is_materialized());
    }

    #[test]
    fn parallel_hash_reuses_and_truncates_tiles_in_byte_order() {
        let mut digest = super::super::block_hash::BlockHash::default();
        let exec = Executor::new(4);
        let page =
            |id, n| FactoryPage::render(&[(id, Arc::new("界".repeat(n)))], sync(&Names::default()));
        let mut pages: Vec<_> = (0..18).map(|id| page(id, 42000)).collect();
        for (rev, (index, size)) in [
            (0, 42000),
            (0, 40000),
            (6, 10),
            (6, 500000),
            (6, 1),
            (16, 40000),
            (17, 41000),
            (0, 42000),
        ]
        .into_iter()
        .enumerate()
        {
            pages[index] = page(index as u32, size);
            let pending = Arc::new(DeferredChunk::new(0, format!("{rev}\n尾"), 2, &pages));
            let mut calls = 0;
            let actual = digest.publish_digest(&pending, Some(index), &exec, || calls += 1);
            assert_eq!(calls, 1);
            let mut bytes = vec![];
            pending.write_to(&mut bytes).unwrap();
            assert_eq!(bytes.len(), pending.byte_len());
            assert!(!pending.is_materialized());
            assert_eq!(actual, xxhash_rust::xxh3::xxh3_64(&bytes));
        }
    }

    #[test]
    fn indexed_edits_patch_only_proven_equal_width_bodies() {
        let exec = Executor::new(1);
        let names = Names::default();
        let mut dense = DensePages::default();
        let mut bodies: Inputs = (0..256)
            .map(|id| (id, Arc::new("log('你好');".to_owned())))
            .collect();
        let mut pages = dense.refresh(vec![], &bodies, sync(&names), &exec, None);
        let publish = |dense: &mut DensePages, pages: &[Arc<FactoryPage>], tag: &str| {
            let mut pending = DeferredChunk::new(0, format!("{tag}\n尾"), tag.len() + 1, pages);
            dense.hash_entry(&mut pending);
            pending
        };
        let mut old = publish(&mut dense, &pages, "a");
        for (ids, replacement, tag) in [
            (&[63][..], "log('🙂ab');", "b"),
            (&[64][..], "log('世界');", "c"),
            (&[65, 66][..], "log('甲乙');", "d"),
            (&[127, 128][..], "log('丙丁');", "e"),
            (&[255][..], "log('尾行已增长');", "f"),
            (&[255][..], "log('更新已完成');", "g"),
        ] {
            for &id in ids {
                bodies[id as usize].1 = Arc::new(replacement.to_owned());
            }
            pages = dense.refresh(restore(pages), &bodies, sync(&names), &exec, Some(ids));
            let next = publish(&mut dense, &pages, tag);
            let mut patched = old.render();
            if let Some(changes) = next.equal_width_changes(&old) {
                if ids.len() == 1 {
                    let body = format!("  {replacement}\n");
                    assert!(changes.iter().any(|(_, text)| *text == body));
                    assert!(
                        changes.iter().map(|(_, text)| text.len()).sum::<usize>()
                            <= next.prefix.len() + body.len() + next.suffix.len()
                    );
                }
                for (offset, text) in changes {
                    patched.replace_range(offset..offset + text.len(), text);
                }
            } else {
                assert_ne!(old.byte_len(), next.byte_len());
                patched = next.patch(&old, patched);
            }
            assert_eq!(patched, next.render());
            old = next;
        }
    }

    #[test]
    fn indexed_patch_requires_the_immediate_predecessor() {
        let mut dense = DensePages::default();
        let mut pages: Vec<_> = (0..5)
            .map(|id| {
                FactoryPage::render(&[(id, Arc::new("a".repeat(8192)))], sync(&Names::default()))
            })
            .collect();
        let publish = |dense: &mut DensePages, pages: &[Arc<FactoryPage>], label: &str| {
            let mut pending =
                DeferredChunk::new(0, format!("{label}\n{label}"), label.len() + 1, pages);
            dense.hash_entry(&mut pending);
            pending
        };
        let a = publish(&mut dense, &pages, "a");
        let mut last = &a;
        let mut snapshots = vec![];
        for (i, label) in [(1, "b"), (3, "c")] {
            pages[i] = FactoryPage::render(
                &[(i as u32, Arc::new(label.repeat(8192)))],
                sync(&Names::default()),
            );
            dense.changed = Some(i);
            let next = publish(&mut dense, &pages, label);
            assert!(next.patch_site.is_some());
            for old in [&a, last] {
                let mut text = old.render();
                for (offset, part) in next.equal_width_changes(old).unwrap() {
                    text.replace_range(offset..offset + part.len(), part);
                }
                assert_eq!(text, next.render());
            }
            snapshots.push(next);
            last = snapshots.last().unwrap();
        }
    }

    #[test]
    fn token_blocks_follow_edits_across_group_boundaries() {
        let exec = Executor::new(2);
        let mut bodies: Inputs = (0..2177)
            .map(|id| (id, Arc::new(format!("use_{id}();"))))
            .collect();
        let mut dense = DensePages::default();
        let names = Names::default();
        let mut pages = dense.refresh(vec![], &bodies, sync(&names), &exec, None);
        let entry = std::path::Path::new("main.js");
        for id in [2176, 2048, 1023, 1024, 0, 2050] {
            let expected = super::super::build_token(entry, &bodies, &[]);
            assert_eq!(dense.token(entry, &pages), expected);
            let prefix = format!("{expected}\n");
            let mut pending = DeferredChunk::new(0, format!("{prefix}end"), prefix.len(), &pages);
            dense.hash_entry(&mut pending);
            assert_eq!(
                pending.filename("entry", true),
                super::super::chunk_filename("entry", &pending.render(), true, false)
            );
            bodies[id as usize].1 = Arc::new(format!("log('编辑{id}')"));
            pages = dense.refresh(restore(pages), &bodies, sync(&names), &exec, Some(&[id]));
            assert_eq!(
                dense.output_bytes,
                pages.iter().map(|page| page.bytes()).sum::<usize>()
            );
        }
        let renamed = std::path::Path::new("other.js");
        assert_eq!(
            dense.token(renamed, &pages),
            super::super::build_token(renamed, &bodies, &[])
        );
    }

    #[test]
    fn sparse_updates_prove_utf8_width_before_patching_both_buffers() {
        let page = |text: &str| {
            FactoryPage::render(&[(0, Arc::new(text.into()))], sync(&Names::default()))
        };
        let shared = page("unchanged");
        let chunk =
            |text: &str| DeferredChunk::new(0, "a\nb".into(), 2, &[shared.clone(), page(text)]);
        let old = chunk("你好");
        let new = chunk("世界");
        let changes = new.equal_width_changes(&old).unwrap();
        assert_eq!(changes.len(), 1);
        let mut patched = old.render();
        for (offset, part) in changes {
            patched.replace_range(offset..offset + part.len(), part);
        }
        assert_eq!(patched, new.render());
        assert_eq!(
            new.filename("entry", true),
            super::super::chunk_filename("entry", &patched, true, false)
        );
        assert!(chunk("🌱").equal_width_changes(&old).is_none());
        assert_eq!(old.code(), old.render());
    }

    #[test]
    fn eager_handoff_reuses_unique_text_and_preserves_shared_snapshots() {
        let mut chunk = Arc::new(DeferredChunk::new(0, "a\nb".into(), 2, &[]));
        let snapshot = chunk.clone();
        assert_eq!(DeferredChunk::eager_code(&mut chunk), "a\nb");
        assert!(!snapshot.is_materialized());
        let original = snapshot.code().as_ptr();
        assert_eq!(DeferredChunk::eager_code(&mut chunk), snapshot.code());
        drop(snapshot);
        let owned = DeferredChunk::eager_code(&mut chunk);
        assert_eq!(owned.as_ptr(), original);
        assert_eq!(owned, "a\nb");
    }

    #[test]
    fn factory_reuse_depends_on_parameter_spelling_not_bootstrap_flags() {
        let exec = Executor::new(2);
        let bodies = vec![(1, Arc::new("console.log(1);".to_owned()))];
        let mut names = Names::default();
        let original = prepare(&[], &bodies, sync(&names), &exec, None);
        let mut runtime = GeneratedModuleRuntimeNames::canonical();
        runtime.capabilities.meta_url = true;
        names.insert(1, runtime);
        let changed = prepare(
            &restore(original.clone()),
            &bodies,
            sync(&names),
            &exec,
            None,
        );
        assert!(Arc::ptr_eq(&original[0], &changed[0]));
        names.get_mut(&1).unwrap().require = "renamed".into();
        let renamed = prepare(
            &restore(changed.clone()),
            &bodies,
            sync(&names),
            &exec,
            None,
        );
        assert!(renamed[0].text.contains("renamed"));
        assert!(!Arc::ptr_eq(&changed[0], &renamed[0]));
    }
}
