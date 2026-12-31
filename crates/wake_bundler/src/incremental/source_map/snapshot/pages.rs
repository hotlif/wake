//! Cached source map runs start on fresh generated lines. A preceding edit
//! can move a run by any number of lines without changing the bytes in it.
//! Source, original position and name deltas still flow from run to run.
use super::super::{merge_placements, source_locations};
use super::{Chunk, dev};
use std::ops::Range;
use std::sync::Arc;
use wake_common::FxHashMap;
use wake_ecma_codegen::{SourceMap, sourcemap::MappingDeltas};

struct Header {
    json: String,
    file: Range<usize>,
    content: usize,
    mappings: usize,
    name_count: usize,
}

pub(super) struct Layout {
    bytes: std::sync::OnceLock<usize>,
    header: Arc<Header>,
    runs: Vec<(usize, Arc<Run>)>,
    // Everything after the source contents is invariant across this layout,
    // even when escaping changes the byte count of a source or the file name.
    suffix_bytes: usize,
}

struct Run {
    layout_id: Arc<()>,
    // First-use order, including names on anchors replaced by a fence.
    names: Vec<String>,
    indices: Vec<u32>,
    incoming: MappingDeltas,
    outgoing: MappingDeltas,
    encoded: String,
}

impl Layout {
    /// Logical size of this encoding. A neighboring snapshot may still
    /// share its immutable header and any number of unchanged page runs.
    pub(super) fn estimated_bytes(&self) -> usize {
        *self.bytes.get_or_init(|| {
            size_of::<Self>()
                + size_of::<Header>()
                + self.header.json.capacity()
                + self.runs.capacity() * size_of::<(usize, Arc<Run>)>()
                + self
                    .runs
                    .iter()
                    .map(|(_, run)| {
                        size_of::<Run>()
                            + run.encoded.capacity()
                            + run.indices.capacity() * size_of::<u32>()
                            + run.names.capacity() * size_of::<String>()
                            + run.names.iter().map(String::capacity).sum::<usize>()
                    })
                    .sum::<usize>()
        })
    }

    pub(super) fn build(chunk: &Chunk) -> Self {
        // AOT scopes and overlapping placements have chunk-wide ordering
        // requirements. Preserve the canonical whole-chunk encoder for them.
        if chunk.pages.len() > 1 && chunk.independent_pages() {
            if let Some(old) = chunk.previous.as_ref().and_then(|old| old.get())
                && old.runs.len() == chunk.pages.len()
                && let Some(layout) = chunk.encode_pages(Some(old))
            {
                return layout;
            }
            if let Some(layout) = chunk.encode_pages(None) {
                return layout;
            }
        }
        let mut content = 0;
        let mut file = 0..0;
        let json = chunk.encode(|out, span, _| {
            content = out.len();
            file = span;
        });
        let mappings = json.len();
        Layout {
            suffix_bytes: mappings - content,
            bytes: Default::default(),
            header: Arc::new(Header {
                json,
                file,
                content,
                mappings,
                name_count: 0,
            }),
            runs: Vec::new(),
        }
    }

    pub(super) fn is_paged(&self) -> bool {
        !self.runs.is_empty()
    }

    pub(super) fn render(&self, file: &str, content: &[&str], previous: Option<&str>) -> String {
        let header = &self.header;
        let total = header.content - header.file.len()
            + file.len()
            + 2
            + content.iter().map(|s| s.len()).sum::<usize>()
            + content.len().saturating_sub(1)
            + self.suffix_bytes;
        let mut out = String::with_capacity(total);
        out.push_str(&header.json[..header.file.start]);
        wake_ecma_codegen::sourcemap::json_string(&mut out, file);
        out.push_str(&header.json[header.file.end..header.content]);
        for (index, page) in content.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(page);
        }
        if let Some(previous) = previous {
            out.push_str(&previous[previous.len() - self.suffix_bytes..]);
            return out;
        }
        out.push_str(&header.json[header.content..header.mappings]);
        for (gap, run) in &self.runs {
            out.extend(std::iter::repeat_n(';', *gap));
            out.push_str(&run.encoded);
        }
        out.push_str(&header.json[header.mappings..]);
        out
    }
}

impl Chunk {
    pub(super) fn independent_pages(&self) -> bool {
        let mut last_id = None;
        let mut last_line = 0;
        for (&base, page) in self.bases.iter().zip(&self.pages) {
            let (Some(first), Some(last)) = (page.rows.first(), page.rows.last()) else {
                return false;
            };
            if !page.independent
                || last_id.is_some_and(|id| id >= first.id)
                || base + first.start.0 <= last_line
            {
                return false;
            }
            last_id = Some(last.id);
            last_line = base + last.end.0;
        }
        true
    }

    // Previous metadata can only be supplied when every page kept the same
    // source sequence. Validate the name sequence separately before reusing it.
    fn encode_pages(&self, old: Option<&Layout>) -> Option<Layout> {
        let mut runs = Vec::with_capacity(self.pages.len());
        let mut state = MappingDeltas::default();
        let mut mapping_bytes = 0;
        let mut index = 0u32;
        let mut end = 0;
        let mut header = SourceMap::new();
        let mut ignored = Vec::new();
        let mut names = FxHashMap::default();
        for (i, (&base, page)) in self.bases.iter().zip(&self.pages).enumerate() {
            let start = base + page.rows[0].start.0;
            let gap = (start - end) as usize;
            end = base + page.rows.last()?.end.0;
            let first = index;
            index += page.rows.len() as u32;
            let prior = old.map(|old| &old.runs[i].1);
            if let Some(previous) = prior
                && Arc::ptr_eq(&previous.layout_id, &page.layout_id)
                && previous.incoming == state
            {
                state = previous.outgoing;
                mapping_bytes += gap + previous.encoded.len();
                runs.push((gap, previous.clone()));
                continue;
            }

            let sources: Vec<_> = page
                .rows
                .iter()
                .map(|r| (r.id, r.source.as_ref().unwrap()))
                .collect();
            let mut map =
                merge_placements("", &sources, page.rows.iter().map(|row| (base, row)), false);
            let inputs: Vec<_> = sources.into_iter().map(|(_, source)| source).collect();
            if self.dev {
                let debug = dev::annotate(&mut map, &inputs, self.interner.as_deref());
                if !debug.scopes.is_empty() {
                    return None;
                }
                if prior.is_none() {
                    ignored.extend(debug.ignored.into_iter().map(|id| first as usize + id));
                }
                if !map.mappings.is_sorted_by_key(|m| (m.gen_line, m.gen_col)) {
                    map.mappings.sort_by_key(|m| (m.gen_line, m.gen_col));
                }
            }
            let locations = source_locations(&map, &inputs);
            let indices = if let Some(previous) = prior {
                if previous.names != map.names {
                    return None;
                }
                previous.indices.clone()
            } else {
                header.sources.append(&mut map.sources);
                map.names
                    .iter()
                    .map(|name| {
                        *names.entry(name.clone()).or_insert_with(|| {
                            let id = header.names.len() as u32;
                            header.names.push(name.clone());
                            id
                        })
                    })
                    .collect()
            };
            let incoming = state;
            for m in &mut map.mappings {
                m.gen_line = m.gen_line.checked_sub(start)?;
                if !m.is_unmapped {
                    m.src_index += first;
                    m.name_index = m.name_index.map(|n| indices[n as usize]);
                }
            }
            let mut encoded = String::with_capacity(map.mappings.len() * 8);
            let name_count = old.map_or(header.names.len(), |layout| layout.header.name_count);
            state.encode(
                &mut encoded,
                &map.mappings,
                name_count,
                &mut |src, offset| locations[(src - first) as usize][&offset],
            );
            mapping_bytes += gap + encoded.len();
            runs.push((
                gap,
                Arc::new(Run {
                    layout_id: page.layout_id.clone(),
                    names: map.names,
                    indices,
                    incoming,
                    outgoing: state,
                    encoded,
                }),
            ));
        }
        let header = if let Some(old) = old {
            old.header.clone()
        } else {
            header.file = Some(self.file.clone());
            let mut content = 0;
            let mut file = 0..0;
            let mut mappings = 0;
            let json = header.to_debug_json_parts(
                &ignored,
                &[],
                &[],
                |out, span| {
                    content = out.len();
                    file = span;
                },
                |out| {
                    // The unmapped fence before the first factory is at (0,0).
                    out.push('A');
                    mappings = out.len();
                },
            );
            Arc::new(Header {
                json,
                file,
                content,
                mappings,
                name_count: header.names.len(),
            })
        };
        Some(Layout {
            suffix_bytes: header.json.len() - header.content + mapping_bytes,
            header,
            runs,
            bytes: Default::default(),
        })
    }
}
