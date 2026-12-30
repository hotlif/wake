//! Link the browser's split registrations after their final bytes are known.
//! See engineering/ASSET-DELIVERY.md for the WKM3 wire contract.
use super::{BuildOutput, WakeError};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::digest::{Context, SHA256, digest};
use std::collections::{BTreeMap, BTreeSet};
use wake_bundler::{OutputAsset, OutputChunk};

const HEADER: usize = 48;
const LIMIT: usize = 16 * 1024;
const INLINE: usize = 4096;
mod overflow;
pub(super) mod public;
use overflow::{limit_hints, registration};
const CALLER_LIMIT: usize = 2048;
const CALL_PREFIX: &str = "__wake__.routes(\"";
const CALL_SUFFIX: &str = "\");\n";
fn fits(bytes: usize) -> bool {
    4 * bytes.div_ceil(3) + CALL_PREFIX.len() + CALL_SUFFIX.len() <= CALLER_LIMIT
}
const SLOT: &str = "/*WAKE_PLAN*/null";

fn error(text: &str) -> WakeError {
    WakeError::new("WAKE_DELIVERY", text)
}
fn hash(bytes: &[u8]) -> [u8; 16] {
    digest(&SHA256, bytes).as_ref()[..16].try_into().unwrap()
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn word(bytes: &mut Vec<u8>, n: usize) {
    bytes.extend(u16::try_from(n).unwrap().to_le_bytes())
}
fn asset(file_name: String, bytes: Vec<u8>) -> OutputAsset {
    OutputAsset {
        file_name,
        bytes,
        is_css: false,
        owner_module_ids: vec![],
        unscoped_css_owner_module_ids: vec![],
    }
}
pub(super) fn startup_url(output: &BuildOutput, file: &str) -> String {
    let bytes = if file == output.entry().file_name {
        output.entry().code.as_bytes()
    } else {
        &output
            .assets
            .iter()
            .find(|a| a.file_name == file)
            .unwrap()
            .bytes
    };
    format!("{file}?wake={}", hex(&hash(bytes)))
}

struct Record {
    name: String,
    id: [u8; 8],
    version: [u8; 16],
    deps: Vec<u32>,
}
type Shard = BTreeMap<u32, Record>;

fn path(shard: u32) -> String {
    format!("assets/chunks/{:02}/0{:x}", shard % 2 + 1, shard / 2)
}

fn varint(mut v: u32, out: &mut Vec<u8>) {
    while v >= 128 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
}

// Preserve CSS order: range and bitmap are legal only for increasing addresses.
fn encode_group(ids: &[u32]) -> Vec<u8> {
    let mut bytes = vec![0];
    varint(ids.len() as u32, &mut bytes);
    for &v in ids {
        varint(v, &mut bytes);
    }
    if ids.len() >= 2 && ids.windows(2).all(|p| p[1] > p[0]) {
        let first = ids[0];
        let span = ids[ids.len() - 1] - first;
        let step = ids[1] - first;
        let mut alt = Vec::new();
        if ids.windows(2).all(|p| p[1] - p[0] == step) {
            alt.push(1);
            for v in [ids.len() as u32, first, step] {
                varint(v, &mut alt);
            }
        } else if span as usize / 8 < bytes.len() {
            alt.push(2);
            varint(first, &mut alt);
            varint(span, &mut alt);
            let base = alt.len();
            alt.resize(base + span as usize / 8 + 1, 0);
            for &id in ids {
                let bit = id - first;
                alt[base + bit as usize / 8] |= 1 << (bit % 8);
            }
        }
        if !alt.is_empty() && alt.len() < bytes.len() {
            return alt;
        }
    }
    bytes
}

fn serialize(shard: u32, records: &Shard) -> Result<Vec<u8>, WakeError> {
    let slots = (records.keys().next_back().unwrap() % 256 + 1) as usize;
    let groups_at = HEADER + 30 * records.len() + 4 * slots;
    let mut groups = Vec::new();
    let mut offsets = BTreeMap::new();
    for record in records.values() {
        offsets.entry(&record.deps).or_insert_with(|| {
            let start = groups_at + groups.len();
            groups.extend(encode_group(&record.deps));
            start
        });
    }
    let names_at = groups_at + groups.len();
    let size = names_at + records.values().map(|r| r.name.len()).sum::<usize>();
    if size > LIMIT {
        return Err(error(
            "WKM3 shard exceeds 16 KiB after dependency compression",
        ));
    }
    let mut out = vec![0; 16];
    out.extend(b"WKM3");
    out.extend(shard.to_le_bytes());
    for n in [records.len(), slots, groups_at, names_at] {
        word(&mut out, n);
    }
    out.resize(HEADER, 0);
    let mut selectors = vec![0u8; 4 * slots];
    let mut names = Vec::new();
    for (&route, r) in records {
        let pos = (route % 256) as usize * 4;
        selectors[pos..pos + 2].copy_from_slice(&(out.len() as u16).to_le_bytes());
        selectors[pos + 2..pos + 4].copy_from_slice(&(offsets[&r.deps] as u16).to_le_bytes());
        out.extend(r.id);
        out.extend(r.version);
        word(&mut out, names_at + names.len());
        word(&mut out, r.name.len());
        word(&mut out, (route & 1) as usize);
        names.extend_from_slice(r.name.as_bytes());
    }
    out.extend(selectors);
    out.extend(groups);
    out.extend(names);
    debug_assert_eq!(out.len(), size);
    Ok(out)
}

// Share uniform shard hints globally. Heterogeneous routes travel with
// their importers, so opening a nested route needs no discovery request.
#[derive(Default)]
struct Schedule {
    groups: Vec<Vec<u32>>,
    hints: BTreeMap<i64, usize>,
    local: BTreeMap<u32, Vec<u32>>,
    hot: Vec<(u32, usize)>,
    direct: Vec<u32>,
    reverse: BTreeMap<u32, Vec<u8>>,
}

fn schedule(shards: &BTreeMap<u32, Shard>, budget: usize) -> Schedule {
    let mut result = Schedule::default();
    let mut remaining = budget.min(2048);
    let mut universal: Option<usize> = None;
    let mut uniform = true;
    let mut frequency = BTreeMap::<u32, usize>::new();
    for (&shard, records) in shards {
        let mut entries = Vec::new();
        for &root in records.keys().filter(|id| **id % 2 == 0) {
            let mut seen = BTreeSet::new();
            let mut todo = vec![root];
            while let Some(id) = todo.pop() {
                if seen.insert(id) {
                    todo.extend(shards[&(id >> 8)][&id].deps.iter().copied());
                }
            }
            let external = seen
                .into_iter()
                .filter(|id| id >> 8 != shard)
                .collect::<Vec<_>>();
            for id in &external {
                *frequency.entry(*id).or_default() += 1;
            }
            entries.push((root, external));
        }
        let common = entries
            .first()
            .map(|e| &e.1)
            .filter(|ids| !ids.is_empty() && entries.iter().all(|e| e.1 == **ids));
        let group = common.and_then(|ids| {
            let index = result
                .groups
                .iter()
                .position(|g| g == ids)
                .unwrap_or(result.groups.len());
            let cost = 20
                + if index == result.groups.len() {
                    serde_json::to_vec(ids).unwrap().len() + 1
                } else {
                    0
                };
            if cost > remaining {
                return None;
            }
            remaining -= cost;
            if index == result.groups.len() {
                result.groups.push(ids.clone());
            }
            result.hints.insert(-(shard as i64), index);
            Some(index)
        });
        if shard % 2 == 0 {
            // Compare dependencies, not budget decisions. A globally common
            // group must stay O(1) even after the per-shard keys fill up.
            if let Some(index) = universal {
                uniform &= common == Some(&result.groups[index]);
            } else {
                uniform &= group.is_some();
                universal = group;
            }
        }
        if group.is_none() {
            for (id, mut ids) in entries {
                if ids.is_empty() {
                    continue;
                }
                // One required selector starts each remote table. Its direct
                // edges and the root's table remain authoritative.
                ids.dedup_by_key(|v| *v >> 8);
                result.local.insert(id, ids);
            }
        }
    }
    if uniform && let Some(index) = universal {
        result.hints.retain(|key, _| key % 2 != 0);
        result.local.retain(|id, _| id & 256 != 0);
        result.hints.insert(0, index);
    }
    let mut hot = frequency
        .into_iter()
        .filter(|(_, n)| *n >= 3)
        .collect::<Vec<_>>();
    hot.sort_by_key(|&(id, n)| (std::cmp::Reverse(n), id));
    result.hot = hot;
    result
}

// Columns are external shards. Every row is sorted and contains at most
// one selector per shard. Missing cells cost one bit, never a false request.
#[derive(Default)]
struct Column {
    count: usize,
    slots: u8,
}
impl Column {
    fn shift(&self) -> u32 {
        u32::from(self.slots & 1 == 0)
    }
    fn width(&self) -> u32 {
        8 - (self.slots >> self.shift()).leading_zeros()
    }
}

fn layout(
    rows: &[(u32, &[u32])],
    remote: &BTreeSet<u32>,
) -> (BTreeMap<u32, Column>, Vec<u8>, usize) {
    let mut columns = BTreeMap::<u32, Column>::new();
    let mut runs = Vec::<(u32, u32)>::new();
    for &(id, ids) in rows {
        if let Some((start, count)) = runs.last_mut()
            && id - *start == *count * 2
        {
            *count += 1;
        } else {
            runs.push((id, 1));
        }
        for &dep in ids {
            let col = columns.entry(dep >> 8).or_default();
            col.slots |= dep as u8;
            col.count += 1;
        }
    }
    // A sparse stream always begins with a nonzero route delta.
    let mut bytes = vec![0];
    varint(columns.len() as u32, &mut bytes);
    let mut bits = 0usize;
    for (&shard, col) in &columns {
        let optional = col.count != rows.len();
        // Width 9 is reserved for a selector in the target table.
        let width = if remote.contains(&shard) {
            9
        } else {
            col.width()
        };
        let descriptor = (shard << 6) | (width << 2) | (u32::from(optional) << 1) | col.shift();
        varint(descriptor, &mut bytes);
        if width != 9 {
            bits += width as usize * col.count;
        }
        if optional {
            bits += rows.len();
        }
    }
    varint(runs.len() as u32, &mut bytes);
    for (start, len) in runs {
        varint(start, &mut bytes);
        varint(len, &mut bytes);
    }
    (columns, bytes, bits)
}

fn packed(rows: &[(u32, &[u32])], limit: usize, remote: &BTreeSet<u32>) -> Option<Vec<u8>> {
    let (columns, mut bytes, bits) = layout(rows, remote);
    // Reject expensive sparse matrices before visiting their empty cells.
    if bytes.len() + bits.div_ceil(8) >= limit {
        return None;
    }
    let mut bit = bytes.len() * 8;
    bytes.resize(bytes.len() + bits.div_ceil(8), 0);
    for &(_, ids) in rows {
        let mut deps = ids.iter().copied().peekable();
        for (&shard, col) in &columns {
            let found = deps.next_if(|id| id >> 8 == shard);
            if col.count != rows.len() {
                bytes[bit / 8] |= u8::from(found.is_some()) << (bit % 8);
                bit += 1;
            }
            if let Some(id) = found
                && col.width() > 0
                && !remote.contains(&shard)
            {
                let value = ((id as u8 >> col.shift()) as u16) << (bit % 8);
                bytes[bit / 8] |= value as u8;
                if value > 255 {
                    bytes[bit / 8 + 1] |= (value >> 8) as u8;
                }
                bit += col.width() as usize;
            }
        }
        debug_assert!(deps.next().is_none());
    }
    debug_assert_eq!(bit.div_ceil(8), bytes.len());
    Some(bytes)
}

// JS addresses are even. An even delta implies a single selector. An odd
// delta carries a length, with zero referencing a previous group in this
// caller. No group can depend on another chunk's registration order.
#[derive(Default)]
struct CallerHints {
    sparse: Vec<u8>,
    matrix: Option<Vec<u8>>,
}
impl CallerHints {
    fn saving(&self) -> usize {
        self.matrix.as_ref().map_or(0, |v| {
            4 * (self.sparse.len().div_ceil(3) - v.len().div_ceil(3))
        })
    }
    fn encode(self, packed: bool) -> String {
        STANDARD.encode(if packed {
            self.matrix.unwrap_or(self.sparse)
        } else {
            self.sparse
        })
    }
}
fn caller_hints(targets: impl Iterator<Item = u32>, schedule: &Schedule) -> CallerHints {
    if schedule.local.is_empty() {
        return CallerHints::default();
    }
    let rows = targets
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|id| schedule.local.get(&id).map(|deps| (id, deps.as_slice())))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return CallerHints::default();
    }
    let mut bytes = Vec::new();
    let mut prev = 0;
    let mut groups = BTreeMap::new();
    for &(id, ids) in &rows {
        varint((id - prev) | u32::from(ids.len() > 1), &mut bytes);
        prev = id;
        if ids.len() > 1 {
            if let Some(&origin) = groups.get(ids) {
                varint(0, &mut bytes);
                varint(origin, &mut bytes);
                continue;
            }
            groups.insert(ids, id);
            varint(ids.len() as u32, &mut bytes);
        }
        for &dep in ids {
            varint(dep, &mut bytes);
        }
    }
    CallerHints {
        matrix: packed(&rows, bytes.len(), &BTreeSet::new()),
        sparse: bytes,
    }
}

fn plan_for(
    shards: &BTreeMap<u32, Shard>,
    start: BTreeMap<u32, Vec<String>>,
    schedule: Schedule,
) -> serde_json::Value {
    let Schedule {
        groups,
        hints,
        hot,
        direct,
        ..
    } = schedule;
    let mut warm = Vec::new();
    let mut cold = BTreeMap::new();
    let mut spare = 512usize;
    // Shared assets get first choice. Use spare hint budget for direct imports
    // in source order, including only CSS owned by the requested route.
    let direct = direct
        .into_iter()
        .filter(|id| shards.get(&(id >> 8)).is_some_and(|s| s.contains_key(id)))
        .flat_map(|id| {
            [id, id + 1].into_iter().filter(move |&candidate| {
                candidate == id || shards[&(id >> 8)][&id].deps.contains(&candidate)
            })
        });
    for (id, shared) in hot
        .into_iter()
        .map(|(id, _)| (id, true))
        .chain(direct.map(|id| (id, false)))
    {
        if spare < 80 {
            break;
        }
        if cold.contains_key(&id) {
            continue;
        }
        let shard = id >> 8;
        if shared && warm.len() < 2 && !warm.contains(&shard) {
            warm.push(shard);
        }
        let r = &shards[&shard][&id];
        let url = format!(
            "{}/{}/{}?wake={}",
            path(shard),
            hex(&r.id),
            r.name,
            hex(&r.version)
        );
        if url.is_ascii() && !url.contains(' ') && url.len() + 20 <= spare {
            spare -= url.len() + 20;
            cold.insert(id, url);
        }
    }
    serde_json::json!({"start":start,"hints":hints,"groups":groups,"warm":warm,"cold":cold})
}
// Postorder preserves cascade order. Nested dynamic edges are separate roots.
fn closure<'a>(root: &'a OutputChunk, graph: &BTreeMap<&str, &'a OutputChunk>) -> Vec<&'a str> {
    let mut stack = vec![(root, false)];
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    while let Some((chunk, done)) = stack.pop() {
        if done {
            for css in &chunk.styles {
                if seen.insert(css.as_str()) {
                    files.push(css.as_str());
                }
            }
            files.push(chunk.file_name.as_str());
        } else if seen.insert(chunk.file_name.as_str()) {
            stack.push((chunk, true));
            for dep in chunk.imports.iter().rev() {
                stack.push((graph[dep.as_str()], false));
            }
        }
    }
    files
}

fn emit_tables(
    shards: &BTreeMap<u32, Shard>,
    start: BTreeMap<u32, Vec<String>>,
    schedule: Schedule,
    assets: &mut Vec<OutputAsset>,
) -> Result<String, WakeError> {
    let mut schedule = schedule;
    let reverse = std::mem::take(&mut schedule.reverse);
    let mut plan = plan_for(shards, start, schedule);
    // Startup URLs are required even if a very large virtual entry uses
    // the full budget. Always shed optional hints first.
    if plan.to_string().len() + 100 > INLINE {
        plan["warm"] = serde_json::json!([]);
        plan["cold"] = serde_json::json!({});
    }
    let mut tables = BTreeMap::new();
    for (&id, records) in shards {
        let mut table = serialize(id, records)?;
        if let Some(index) = reverse.get(&id) {
            if table.len() + index.len() > LIMIT {
                return Err(error("WKM3 reverse index overflow"));
            }
            table.extend_from_slice(index);
        }
        tables.insert(id, table);
    }
    let mut budget = LIMIT;
    let warm = plan["warm"].as_array_mut().unwrap();
    warm.retain(|key| {
        let len = tables[&(key.as_u64().unwrap() as u32)].len();
        if len > budget {
            return false;
        }
        budget -= len;
        true
    });
    // Pin shared shards first. Spend at most a quarter of the remaining
    // version slots on bounded groups. Odd moduli spread both JS bucket parities.
    let mut ids = tables.keys().copied().collect::<Vec<_>>();
    ids.sort_by_key(|id| {
        (
            !warm.contains(&serde_json::Value::from(*id)),
            id % 2 == 0,
            *id,
        )
    });
    let mut versions = BTreeMap::new();
    let capacity = INLINE.saturating_sub(plan.to_string().len() + 100) / 46;
    let groups = if ids.len() <= capacity {
        0
    } else {
        (capacity / 8).min(8) * 2 + 1
    };
    let pins = capacity.saturating_sub(groups.saturating_sub(1));
    let mut releases = (0..groups)
        .map(|_| Context::new(&SHA256))
        .collect::<Vec<_>>();
    for (i, id) in ids.into_iter().enumerate() {
        let bytes = tables.get_mut(&id).unwrap();
        let version = hash(&bytes[16..]);
        if i < pins {
            bytes[..16].copy_from_slice(&version);
            versions.insert(id, hex(&version));
        } else {
            releases[id as usize % groups].update(&version);
        }
    }
    let snapshots = releases
        .into_iter()
        .map(Context::finish)
        .collect::<Vec<_>>();
    for (id, mut bytes) in tables {
        if !versions.contains_key(&id) {
            bytes[32..48].copy_from_slice(&snapshots[id as usize % groups].as_ref()[..16]);
            let version = hash(&bytes[16..]);
            bytes[..16].copy_from_slice(&version);
        }
        assets.push(asset(format!("{}/m.bin", path(id)), bytes));
    }
    plan["versions"] = serde_json::json!(versions);
    plan["release"] = snapshots
        .iter()
        .map(|d| hex(&d.as_ref()[..16]))
        .collect::<Vec<_>>()
        .into();
    Ok(plan.to_string())
}

pub(super) fn link(
    output: &mut BuildOutput,
    virtual_entry: bool,
    worker: bool,
    cache_bytes: u64,
    linked: &mut [wake_bundler::LinkedModule],
) -> Result<String, WakeError> {
    let graph: BTreeMap<_, _> = output
        .chunks
        .iter()
        .map(|c| (c.file_name.as_str(), c))
        .collect();
    let entry = output.entry();
    if output.chunks.len() > 1 && !entry.code.contains(SLOT) {
        return Err(error("missing browser plan slot"));
    }
    let mut startup = BTreeSet::from([entry.file_name.as_str()]);
    let mut styles = entry.styles.clone();
    startup.extend(entry.styles.iter().map(String::as_str));
    let routes = wake_bundler::asset_routes(
        output
            .chunks
            .iter()
            .map(|c| (c.chunk_id, c.name.as_str(), c.kind, c.imports.len())),
    );
    if routes.values().any(|r| *r == 0) {
        return Err(error("WKM3 selector capacity exceeded"));
    }
    let mut roots = BTreeMap::new();
    if virtual_entry {
        for target in &entry.dynamic_imports {
            let root = graph[target.as_str()];
            let files = closure(root, &graph);
            startup.extend(files.iter().copied());
            roots.insert(routes[&root.chunk_id], files);
        }
    }
    let mut renamed = BTreeMap::new();
    let mut shards = BTreeMap::<u32, Shard>::new();
    let mut css_routes = BTreeMap::new();
    let mut identities = BTreeSet::new();
    let mut start_urls = BTreeMap::new();
    let mut owners = BTreeMap::new();
    let mut shared_number = 0;
    for chunk in &output.chunks {
        for css in &chunk.styles {
            if !startup.contains(css.as_str()) {
                css_routes
                    .entry(css.as_str())
                    .or_insert_with(|| routes[&chunk.chunk_id] + 1);
            }
            owners
                .entry(css.as_str())
                .and_modify(|owner| *owner = None)
                .or_insert(Some(chunk));
        }
    }
    let js = output
        .chunks
        .iter()
        .map(|c| (&c.file_name, format!("{}.js", c.name), c.code.as_bytes()));
    let css = output.assets.iter().filter(|a| a.is_css).map(|a| {
        let stem = a.file_name.trim_end_matches(".css");
        let base = stem
            .rsplit_once('.')
            .filter(|(_, h)| h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .map_or(stem, |(name, _)| name);
        let owner = owners.get(a.file_name.as_str()).copied().flatten();
        let name = if stem.rsplit_once('.').is_some_and(|(_, h)| h.len() == 32) {
            if let Some(chunk) = owner {
                format!("{}.css", chunk.name)
            } else {
                shared_number += 1;
                format!("shared_group_{shared_number}.css")
            }
        } else {
            format!("{base}.css")
        };
        (&a.file_name, name, a.bytes.as_slice())
    });
    for (old, name, bytes) in js.chain(css) {
        if name.contains(['/', '\\', '?', '#', '%', '"', '<', '>', '&'])
            || name.chars().any(char::is_control)
        {
            return Err(error("unsupported browser asset name"));
        }
        let id: [u8; 8] = hash(name.as_bytes())[..8].try_into().unwrap();
        if !identities.insert(id) {
            return Err(error("duplicate logical asset identity"));
        }
        let version = hash(bytes);
        if startup.contains(old.as_str()) {
            let file = format!("assets/startup/{name}");
            start_urls.insert(old.as_str(), format!("{file}?wake={}", hex(&version)));
            renamed.insert(old.clone(), file);
        } else {
            let (route, deps) = if old.ends_with(".css") {
                (
                    *css_routes
                        .get(old.as_str())
                        .ok_or_else(|| error("missing stylesheet owner"))?,
                    Vec::new(),
                )
            } else {
                let c = graph[old.as_str()];
                let deps = c
                    .imports
                    .iter()
                    .filter(|f| !startup.contains(f.as_str()))
                    .map(|f| routes[&graph[f.as_str()].chunk_id])
                    .chain(
                        c.styles
                            .iter()
                            .filter_map(|f| css_routes.get(f.as_str()).copied()),
                    )
                    .collect();
                (routes[&c.chunk_id], deps)
            };
            let shard = route >> 8;
            renamed.insert(
                old.clone(),
                format!("{}/{}/{}", path(shard), hex(&id), name),
            );
            if shards
                .entry(shard)
                .or_default()
                .insert(
                    route,
                    Record {
                        name,
                        id,
                        version,
                        deps,
                    },
                )
                .is_some()
            {
                return Err(error("duplicate WKM3 selector"));
            }
        }
    }
    let mut start = BTreeMap::new();
    for (cid, files) in roots {
        let mut urls = Vec::new();
        for file in files {
            if file.ends_with(".css") {
                if !styles.iter().any(|s| s == file) {
                    styles.push(file.to_string());
                }
            } else {
                urls.push(start_urls[file].clone());
            }
        }
        start.insert(cid, urls);
    }
    // Reserve room for mandatory startup URLs, fields and the snapshot.
    let budget = INLINE.saturating_sub(serde_json::to_vec(&start).unwrap().len() + 256);
    let mut schedule = schedule(&shards, budget);
    // Leave space for individual shard pins. Don't trade them for optional preloads.
    if shards.len() * 46 + 612 + serde_json::to_vec(&start).unwrap().len() + 2048 <= INLINE {
        // Virtual entries load the actual application as a startup chunk.
        schedule.direct = output
            .chunks
            .iter()
            .filter(|chunk| startup.contains(chunk.file_name.as_str()))
            .flat_map(|chunk| &chunk.dynamic_imports)
            .map(|target| routes[&graph[target.as_str()].chunk_id])
            .collect();
    }
    let targets = output
        .chunks
        .iter()
        .map(|chunk| {
            chunk
                .dynamic_imports
                .iter()
                .map(|target| routes[&graph[target.as_str()].chunk_id])
                .collect::<BTreeSet<_>>()
        })
        .collect::<Vec<_>>();
    let mut callers = targets
        .iter()
        .map(|ids| caller_hints(ids.iter().copied(), &schedule))
        .collect::<Vec<_>>();
    limit_hints(&targets, &mut callers, &mut schedule, &shards)?;
    let has_reverse = !schedule.reverse.is_empty();
    // Include the decoder in the byte comparison. A handful of small
    // callers should never pay for a second codec that saves less than it costs.
    let saving = callers.iter().map(CallerHints::saving).sum::<usize>();
    let sparse = callers
        .iter()
        .any(|data| !data.sparse.is_empty() && data.matrix.is_none());
    let packed = callers
        .iter()
        .any(|c| !fits(c.sparse.len()) && c.matrix.is_some())
        || saving > 0
            && saving + wake_bundler::route_decoder(false, true).len()
                > wake_bundler::route_decoder(true, sparse).len();
    let decoder = wake_bundler::route_decoder(
        packed,
        sparse || (!packed && callers.iter().any(|v| !v.sparse.is_empty())),
    );
    let mut embedded = BTreeMap::new();
    for (chunk, hints) in output.chunks.iter_mut().zip(callers) {
        let hints = hints.encode(packed);
        if hints.is_empty() {
            continue;
        }
        let pos = chunk
            .code
            .find("__wake__.register({\n")
            .ok_or_else(|| error("missing browser registration"))?;
        let registration = registration(hints, &mut embedded);
        chunk.code.insert_str(pos, &registration);
        let digest = hash(chunk.code.as_bytes());
        if let Some(file) = renamed
            .get(&chunk.file_name)
            .filter(|s| s.starts_with("assets/startup/"))
        {
            for url in start.values_mut().flatten() {
                if url.split_once('?').is_some_and(|(path, _)| path == file) {
                    *url = format!("{file}?wake={}", hex(&digest));
                }
            }
        } else {
            let id = routes[&chunk.chunk_id];
            shards
                .get_mut(&(id >> 8))
                .unwrap()
                .get_mut(&id)
                .unwrap()
                .version = digest;
        }
    }
    let mut plan = emit_tables(&shards, start, schedule, &mut output.assets)?;
    if !decoder.is_empty() {
        plan.push_str(";\n");
        plan.push_str(decoder.trim_end_matches(';'));
    }
    if has_reverse {
        plan.push_str(";\n");
        plan.push_str(wake_bundler::reverse_lookup());
    }
    let split_build = output.chunks.len() > 1;
    let entry = &mut output.chunks[output.entry_chunk];
    entry.styles = styles;
    if split_build {
        entry.code = entry.code.replacen(SLOT, &plan, 1);
    }
    if worker {
        entry
            .code
            .push_str(include_str!("asset_delivery/register.js"));
    }
    output.bundle.clone_from(&entry.code);
    // Docs resolves route preloads by module after final chunk naming.
    for module in linked {
        if let Some(file) = renamed.get(&module.file) {
            module.file.clone_from(file);
        }
    }
    for chunk in &mut output.chunks {
        chunk.file_name = renamed[&chunk.file_name].clone();
        for file in chunk
            .imports
            .iter_mut()
            .chain(&mut chunk.dynamic_imports)
            .chain(&mut chunk.styles)
        {
            *file = renamed[file].clone();
        }
    }
    for a in &mut output.assets {
        if a.is_css {
            a.file_name = renamed[&a.file_name].clone();
        }
    }
    if worker {
        output.assets.push(asset(
            "wake-sw.js".into(),
            format!(
                "const MAX_CACHE_BYTES = {cache_bytes};\n{}\n{}",
                include_str!("asset_delivery/worker.js"),
                include_str!("asset_delivery/cache.js"),
            )
            .into_bytes(),
        ));
    }
    Ok(embedded
        .into_iter()
        .map(|(key, data)| {
            format!("<meta id=\"wake-{key}\" name=\"wake-routes\" content=\"{data}\">\n")
        })
        .collect())
}
pub(super) fn version(bytes: &[u8]) -> String {
    hex(&hash(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_groups_preserve_cascade_and_share_offsets() {
        assert_eq!(encode_group(&[514, 512]), [0, 2, 130, 4, 128, 4]);
        assert_eq!(encode_group(&[512, 514, 516, 518]), [1, 4, 128, 4, 2]);
        assert_eq!(
            encode_group(&[512, 513, 515, 519, 520]),
            [2, 128, 4, 8, 139, 1]
        );
        let records = [512, 514]
            .into_iter()
            .map(|route| {
                (
                    route,
                    Record {
                        name: format!("{route}.js"),
                        id: [0; 8],
                        version: [0; 16],
                        deps: vec![768, 769],
                    },
                )
            })
            .collect();
        let table = serialize(2, &records).unwrap();
        let base = HEADER + 60;
        assert_eq!(table[base + 2..base + 4], table[base + 10..base + 12]);
        assert_eq!(table[base + 4..base + 8], [0; 4]);
    }

    #[test]
    fn long_tail_snapshot_is_bounded_and_independent_of_hot_edits() {
        let mut shards = BTreeMap::new();
        for id in 128..256 {
            shards.insert(
                id,
                Shard::from([(
                    id << 8,
                    Record {
                        name: format!("{id}.js"),
                        id: (id as u64).to_le_bytes(),
                        version: [0; 16],
                        deps: vec![],
                    },
                )]),
            );
        }
        let build = |shards: &BTreeMap<u32, Shard>| {
            let mut assets = Vec::new();
            let raw =
                emit_tables(shards, BTreeMap::new(), schedule(shards, 2048), &mut assets).unwrap();
            assert!(raw.len() <= INLINE);
            let plan: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(assets.len(), 128);
            for file in assets {
                let bytes = file.bytes;
                let id = u32::from_le_bytes(bytes[20..24].try_into().unwrap());
                assert_eq!(hash(&bytes[16..]), bytes[..16]);
                if let Some(pin) = plan["versions"][id.to_string()].as_str() {
                    assert_eq!(pin, hex(&bytes[..16]));
                    assert_eq!(bytes[32..48], [0; 16]);
                } else {
                    let groups = plan["release"].as_array().unwrap();
                    assert!(groups.len() > 1 && groups.len() <= 17);
                    assert_eq!(groups[id as usize % groups.len()], hex(&bytes[32..48]));
                }
            }
            plan
        };
        let first = build(&shards);
        shards
            .get_mut(&129)
            .unwrap()
            .get_mut(&(129 << 8))
            .unwrap()
            .version = [1; 16];
        let hot = build(&shards);
        assert_eq!(hot["release"], first["release"]);
        assert_ne!(hot["versions"], first["versions"]);
        shards
            .get_mut(&254)
            .unwrap()
            .get_mut(&(254 << 8))
            .unwrap()
            .version = [2; 16];
        let tail = build(&shards);
        let groups = hot["release"].as_array().unwrap();
        let changed = groups
            .iter()
            .enumerate()
            .filter(|(i, v)| **v != tail["release"][*i])
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        assert_eq!(changed, [254 % groups.len()]);
        assert_eq!(hot["versions"], tail["versions"]);
    }

    #[test]
    fn overflow_groups_preserve_every_shard_and_only_reference_local_targets() {
        let mut shards = BTreeMap::new();
        let record = |deps: Vec<u32>| Record {
            name: String::new(),
            id: [0; 8],
            version: [0; 16],
            deps,
        };
        let deps: Vec<_> = (128..228).map(|id| id << 8).collect();
        for &id in &deps {
            shards.insert(id >> 8, Shard::from([(id, record(vec![]))]));
        }
        shards.insert(
            2,
            Shard::from([(512, record(deps.clone())), (514, record(deps.clone()))]),
        );
        let schedule = schedule(&shards, 0);
        assert_eq!(schedule.local[&512], deps);
        let first = STANDARD
            .decode(caller_hints([512].into_iter(), &schedule).encode(false))
            .unwrap();
        let other = STANDARD
            .decode(caller_hints([514].into_iter(), &schedule).encode(false))
            .unwrap();
        assert_eq!(first.len(), other.len());
        assert_eq!(first[2], 100);
        let all = STANDARD
            .decode(caller_hints([514, 512, 514].into_iter(), &schedule).encode(false))
            .unwrap();
        assert_eq!(&all[first.len()..], &[3, 0, 128, 4]);
    }

    #[test]
    fn uniform_routes_stay_constant_after_shard_keys_exhaust_budget() {
        let record = |deps: Vec<u32>| Record {
            name: String::new(),
            id: [0; 8],
            version: [0; 16],
            deps,
        };
        let mut shards = BTreeMap::from([(3, Shard::from([(768, record(vec![]))]))]);
        for id in (256..512).step_by(2) {
            shards.insert(id, Shard::from([(id << 8, record(vec![768]))]));
        }
        let schedule = schedule(&shards, 2048);
        assert_eq!(schedule.hints, BTreeMap::from([(0, 0)]));
        assert!(schedule.local.is_empty());
    }

    #[test]
    fn dense_caller_hints_share_the_shard_ids_and_pack_selectors() {
        let mut plan = Schedule::default();
        for i in 0..320 {
            let ids = (17..33)
                .step_by(2)
                .enumerate()
                .map(|(j, shard)| (shard << 8) | (((i >> j) % 32) * 2))
                .collect();
            plan.local.insert(4096 + i * 2, ids);
        }
        let encoded = caller_hints(plan.local.keys().copied(), &plan).encode(true);
        assert!(
            encoded.len() <= 2200,
            "packed caller was {} bytes",
            encoded.len()
        );
        assert_eq!(
            encoded,
            caller_hints(plan.local.keys().rev().copied(), &plan).encode(true)
        );
    }

    #[test]
    fn caller_codecs_round_trip_unaligned_css_and_high_addresses() {
        use std::process::Command;
        let mut plan = Schedule::default();
        for i in 0..64 {
            // Constant zero-width, JS-only, optional CSS, full-width and
            // highest possible shard. Two runs exercise random row access.
            let mut row = vec![3 << 8, (5 << 8) + 2 * (i % 15)];
            if i % 3 != 0 {
                row.push((7 << 8) + 2 * i + 1);
            }
            row.push(0xffff_ff00 + (i * 11) % 256);
            plan.local.insert(
                if i < 32 {
                    512 + 2 * i
                } else {
                    0xffff_ff80 + 2 * i
                },
                row,
            );
        }
        let data = caller_hints(plan.local.keys().copied(), &plan);
        assert!(data.matrix.is_some());
        let sparse = STANDARD.encode(&data.sparse);
        let packed = data.encode(true);
        let expected = serde_json::to_string(&plan.local).unwrap();
        for (matrix, deltas) in [(true, false), (false, true), (true, true)] {
            let js = format!(
                r#"
                const __wake__={{plan:{{hints:{{}}}}}};
                {decoder}
                const expected={expected};
                function check(encoded,lazy){{
                    __wake__.routes(encoded);
                    for(const id of Object.keys(expected).reverse()){{
                        const row=__wake__.plan.hints[id];
                        require("node:assert/strict").deepStrictEqual(lazy?row(+id):row,expected[id]);
                    }}
                }}
                if({matrix})check("{packed}",true);
                if({deltas})check("{sparse}",false);
            "#,
                decoder = wake_bundler::route_decoder(matrix, deltas)
            );
            let result = match Command::new("node").args(["-e", &js]).output() {
                Ok(out) => out,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(e) => panic!("{e}"),
            };
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
}
