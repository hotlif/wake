use super::{BodyPlacement, path_to_slash};
use std::path::Path;
#[cfg(test)]
use std::sync::Arc;
mod dev;
mod snapshot;
pub use snapshot::DeferredSourceMaps;
pub(super) use snapshot::MapPass;
pub(crate) use snapshot::MapReader;
use snapshot::{Chunk, Source};

use wake_common::{FxHashMap, source::advance_ecma_utf16};
use wake_ecma_codegen::{Mapping, ModuleMappings, SourceMap};

/// 模块路径 → SourceMap `sources` 条目名。
///
/// 三步规整（对齐 esbuild/Vite 的产出）：① 去掉 Windows 的 `\\?\` 扩展长度前缀——它会
/// 泄漏成 `//?/C:/…` 且让 DevTools 无法定位；② 尽量取相对 `cwd` 的路径，避免把构建机的
/// 目录结构写死进 map；③ 统一用正斜杠（sourcemap 规范的路径分隔符）。
pub(crate) fn map_source_name(path: &Path, cwd: Option<&Path>) -> String {
    /// 先转成 SourceMap 使用的 `/`，再去掉 Windows verbatim 前缀。
    ///
    /// 这里刻意不借助 [`Path::components`]：在 Unix 上，`C:\foo` 的反斜杠只是普通字符，
    /// 用宿主路径语义处理其它平台的路径会导致相对化结果随 CI runner 改变。
    fn normalize(p: &Path) -> String {
        path_to_slash(p)
    }

    /// 仅在完整路径段边界上相对化，避免 `/proj` 误匹配 `/project`。
    fn strip_base<'a>(path: &'a str, base: &str) -> Option<&'a str> {
        let base = if base == "/" {
            base
        } else {
            base.trim_end_matches('/')
        };
        if base.is_empty() {
            return None;
        }
        if path == base {
            return Some("");
        }
        if base == "/" {
            return path.strip_prefix('/');
        }
        path.strip_prefix(base)?.strip_prefix('/')
    }

    let clean = normalize(path);
    cwd.map(normalize)
        .and_then(|base| strip_base(&clean, &base).map(str::to_string))
        .unwrap_or(clean)
}

/// 序列化 [`SourceMap`] 为 V3 JSON：把各映射的**源字节偏移**换算为 0 基行 + UTF-16 列。
///
/// 按源文件批量计算坐标，避免压成一行的依赖被每条映射从行首重新扫描。
/// 缺源文本时保持已有的 (0, 0) 回退。
fn serialize_map(
    sm: &SourceMap,
    sources: &[&Source],
    debug: &dev::DebugInfo,
    write_sources: impl FnOnce(&mut String, std::ops::Range<usize>),
) -> String {
    let _progress = wake_common::progress::step("sourcemap-serialize", || {
        sm.file.clone().unwrap_or_default()
    });
    let locations = source_locations(sm, sources);
    sm.to_debug_json_with_sources(
        &debug.ignored,
        &debug.scopes,
        &debug.ranges,
        |src_index, offset| {
            locations
                .get(src_index as usize)
                .and_then(|locations| locations.get(&offset))
                .copied()
                .unwrap_or((0, 0))
        },
        write_sources,
    )
}

#[cfg(test)]
thread_local! {
    static RESOLVED_SOURCES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn source_locations(sm: &SourceMap, sources: &[&Source]) -> Vec<FxHashMap<u32, (u32, u32)>> {
    #[cfg(test)]
    RESOLVED_SOURCES.set(RESOLVED_SOURCES.get() + sources.len());
    let mut offsets = vec![Vec::new(); sm.sources.len()];
    for mapping in &sm.mappings {
        if !mapping.is_unmapped
            && let Some(requested) = offsets.get_mut(mapping.src_index as usize)
        {
            requested.push(mapping.src_offset);
        }
    }
    sources
        .iter()
        .zip(offsets)
        .map(|(input, mut requested)| {
            let mut locations = FxHashMap::default();
            let source = &input.content;
            requested.sort_unstable();
            requested.dedup();
            let mut byte = 0;
            let mut position = (0, 0);
            for offset in requested {
                let target = source.floor_char_boundary(offset as usize);
                position = advance_segment(position, source, byte, target);
                byte = target;
                locations.insert(offset, position);
            }
            locations
        })
        .collect()
}

#[cfg(test)]
mod source_map_serialization_tests {
    use super::*;

    #[test]
    fn a08_utf16_positions_handle_all_ecmascript_line_endings() {
        let code = "a\rb\nc\r\nd\u{2028}e\u{2029}𝒳+f";
        let placements = ["f", "\nd", "a", "c", "d", "e", "𝒳", "b"].map(|label| BodyPlacement {
            module_id: 0,
            generated_offset: code.find(label).unwrap(),
            len: label.len(),
        });
        assert_eq!(
            generated_positions(code, &placements),
            [
                (5, 3),
                (2, 2),
                (0, 0),
                (2, 0),
                (3, 0),
                (4, 0),
                (5, 0),
                (1, 0)
            ]
        );
        assert_eq!(advance_generated_position((2, 9), code), (7, 4));
        let tokens = generated_tokens(code);
        assert_eq!(
            tokens
                .iter()
                .map(|t| (t.text, t.line, t.col))
                .collect::<Vec<_>>(),
            [
                ("a", 0, 0),
                ("b", 1, 0),
                ("c", 2, 0),
                ("d", 3, 0),
                ("e", 4, 0),
                ("𝒳", 5, 0),
                ("+", 5, 2),
                ("f", 5, 3)
            ]
        );
    }

    #[test]
    fn source_coordinates_preserve_unicode_crlf_reordering_and_clamping() {
        let source = format!(
            "{}𝒳中文\r\n{}😀\n\rA\u{2028}𝒳\u{2029}终",
            "x;".repeat(4_000),
            "y;".repeat(2_000)
        );
        let mut offsets = source
            .char_indices()
            .map(|(offset, _)| offset as u32)
            .collect::<Vec<_>>();
        offsets.extend([source.len() as u32, source.len() as u32 + 10, 0]);
        offsets.reverse();
        let mut sm = SourceMap::new();
        sm.add_source("input.js", Some(source.clone()));
        sm.add_source("missing.js", None);
        let final_line = offsets.len() as u32;
        for (index, offset) in offsets.into_iter().enumerate() {
            sm.mappings.push(Mapping {
                gen_line: index as u32,
                gen_col: 0,
                src_index: 0,
                src_offset: offset,
                name_index: None,
                is_unmapped: false,
            });
        }
        sm.mappings.push(Mapping {
            gen_line: final_line,
            gen_col: 0,
            src_index: 1,
            src_offset: 15,
            name_index: None,
            is_unmapped: false,
        });
        sm.mappings.push(Mapping::unmapped(final_line + 1, 0));
        let input = Source {
            name: "input.js".into(),
            content: Arc::from(source.as_str()),
            parsed: None,
        };
        let file = wake_common::source::EcmaPositions::new(&source);
        let reference = sm.to_json(|index, offset| {
            if index == 0 {
                file.location0_utf16(offset)
            } else {
                (0, 0)
            }
        });
        let actual = serialize_map(&sm, &[&input], &Default::default(), |out, _| {
            wake_ecma_codegen::sourcemap::json_string(out, &source);
            out.push_str(",null");
        });
        assert_eq!(actual, reference);
    }
}

#[derive(Clone, Copy, Debug)]
struct GeneratedToken<'a> {
    text: &'a str,
    line: u32,
    col: u32,
}

/// Tokenize generated JavaScript just far enough to align codegen output through bundler-owned
/// textual rewrites. This is not a parser: quoted literals are kept whole, identifier/number runs
/// are grouped, and punctuation is a single token. The alignment is deliberately conservative.
fn generated_tokens(code: &str) -> Vec<GeneratedToken<'_>> {
    fn is_word(c: char) -> bool {
        c == '_' || c == '$' || c.is_alphanumeric() || (!c.is_ascii() && !c.is_whitespace())
    }

    let mut tokens = Vec::new();
    let mut byte = 0;
    let mut position = (0, 0);
    while byte < code.len() {
        let ch = code[byte..].chars().next().expect("valid UTF-8 suffix");
        if ch.is_whitespace() {
            let end = byte + ch.len_utf8();
            position = advance_segment(position, code, byte, end);
            byte = end;
            continue;
        }

        let start = byte;
        let (start_line, start_col) = position;
        let end = if is_word(ch) {
            let mut end = byte + ch.len_utf8();
            let rest_start = end;
            for (relative, next) in code[rest_start..].char_indices() {
                if !is_word(next) {
                    break;
                }
                end = rest_start + relative + next.len_utf8();
            }
            end
        } else if matches!(ch, '\'' | '"' | '`') {
            let quote = ch;
            let mut escaped = false;
            let mut end = byte + ch.len_utf8();
            for next in code[end..].chars() {
                end += next.len_utf8();
                if escaped {
                    escaped = false;
                } else if next == '\\' {
                    escaped = true;
                } else if next == quote {
                    break;
                }
            }
            end
        } else {
            byte + ch.len_utf8()
        };

        let text = &code[start..end];
        tokens.push(GeneratedToken {
            text,
            line: start_line,
            col: start_col,
        });
        position = advance_segment(position, code, start, end);
        byte = end;
    }
    tokens
}

/// Patience-style token alignment. A segment is mapped wholesale when it is identical; otherwise
/// only tokens unique on both sides become anchors and recursion proves the gaps independently.
/// Ambiguous repeated/deleted text is left unmapped rather than guessed.
fn align_generated_tokens(
    old: &[GeneratedToken<'_>],
    new: &[GeneratedToken<'_>],
) -> Vec<Option<usize>> {
    fn recurse(
        old: &[GeneratedToken<'_>],
        new: &[GeneratedToken<'_>],
        old_range: std::ops::Range<usize>,
        new_range: std::ops::Range<usize>,
        aligned: &mut [Option<usize>],
    ) {
        if old_range.is_empty() || new_range.is_empty() {
            return;
        }
        if old_range.len() == new_range.len()
            && old[old_range.clone()]
                .iter()
                .zip(&new[new_range.clone()])
                .all(|(left, right)| left.text == right.text)
        {
            for (old_index, new_index) in old_range.zip(new_range) {
                aligned[old_index] = Some(new_index);
            }
            return;
        }

        let mut old_counts: FxHashMap<&str, (usize, usize)> = FxHashMap::default();
        for index in old_range.clone() {
            let entry = old_counts.entry(old[index].text).or_insert((0, index));
            entry.0 += 1;
            entry.1 = index;
        }
        let mut new_counts: FxHashMap<&str, (usize, usize)> = FxHashMap::default();
        for index in new_range.clone() {
            let entry = new_counts.entry(new[index].text).or_insert((0, index));
            entry.0 += 1;
            entry.1 = index;
        }

        let mut anchors = Vec::new();
        let mut last_new = None;
        for old_index in old_range.clone() {
            let text = old[old_index].text;
            let Some(&(1, new_index)) = new_counts.get(text) else {
                continue;
            };
            if old_counts.get(text).is_some_and(|entry| entry.0 == 1)
                && last_new.is_none_or(|last| new_index > last)
            {
                anchors.push((old_index, new_index));
                last_new = Some(new_index);
            }
        }
        if anchors.is_empty() {
            return;
        }

        let mut old_start = old_range.start;
        let mut new_start = new_range.start;
        for (old_anchor, new_anchor) in anchors {
            recurse(
                old,
                new,
                old_start..old_anchor,
                new_start..new_anchor,
                aligned,
            );
            aligned[old_anchor] = Some(new_anchor);
            old_start = old_anchor + 1;
            new_start = new_anchor + 1;
        }
        recurse(
            old,
            new,
            old_start..old_range.end,
            new_start..new_range.end,
            aligned,
        );
    }

    let mut aligned = vec![None; old.len()];
    recurse(old, new, 0..old.len(), 0..new.len(), &mut aligned);
    aligned
}

fn generated_positions(code: &str, placements: &[BodyPlacement]) -> Vec<(u32, u32)> {
    let mut order: Vec<usize> = (0..placements.len()).collect();
    order.sort_unstable_by_key(|index| placements[*index].generated_offset);
    let mut positions = vec![(0, 0); placements.len()];
    let mut byte = 0usize;
    let mut position = (0, 0);
    for index in order {
        let target = placements[index].generated_offset.min(code.len());
        position = advance_segment(position, code, byte, target);
        byte = target;
        positions[index] = position;
    }
    positions
}

// Scan consecutive byte intervals only once. A placement can split CR from
// LF, so the last CR of an interval must use the next byte as lookahead.
#[inline]
fn advance_segment(position: (u32, u32), code: &str, start: usize, end: usize) -> (u32, u32) {
    advance_ecma_utf16(
        position,
        &code[start..end],
        code.as_bytes().get(end) == Some(&b'\n'),
    )
}

fn advance_generated_position(position: (u32, u32), generated: &str) -> (u32, u32) {
    advance_ecma_utf16(position, generated, false)
}

struct MappingTokenIndex {
    first_by_position: FxHashMap<(u32, u32), usize>,
}

impl MappingTokenIndex {
    fn new(tokens: &[GeneratedToken<'_>]) -> Self {
        let mut first_by_position = FxHashMap::default();
        for (index, token) in tokens.iter().enumerate() {
            first_by_position
                .entry((token.line, token.col))
                .or_insert(index);
        }
        Self { first_by_position }
    }

    fn find(&self, mapping: &Mapping) -> Option<usize> {
        let exact = self
            .first_by_position
            .get(&(mapping.gen_line, mapping.gen_col))
            .copied();
        // `push` can insert one separator after `mark` to prevent token merging. Preserve the
        // old linear search's first-match semantics even for duplicate or non-canonical token
        // slices by selecting the lower index across the exact and one-column positions.
        let next = mapping.gen_col.checked_add(1).and_then(|column| {
            self.first_by_position
                .get(&(mapping.gen_line, column))
                .copied()
        });
        match (exact, next) {
            (Some(left), Some(right)) => Some(left.min(right)),
            (Some(index), None) | (None, Some(index)) => Some(index),
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod mapping_token_index_tests {
    use super::*;

    fn mapping(line: u32, col: u32) -> Mapping {
        Mapping::unmapped(line, col)
    }

    #[test]
    fn position_index_matches_exact_and_one_column_fallback() {
        let tokens = generated_tokens("alpha + beta");
        let index = MappingTokenIndex::new(&tokens);

        assert_eq!(index.find(&mapping(0, 0)), Some(0));
        assert_eq!(index.find(&mapping(0, 5)), Some(1));
    }

    #[test]
    fn position_index_retains_the_first_duplicate_position() {
        let tokens = [
            GeneratedToken {
                text: "fallback-first",
                line: 2,
                col: 8,
            },
            GeneratedToken {
                text: "exact-first",
                line: 2,
                col: 7,
            },
            GeneratedToken {
                text: "exact-duplicate",
                line: 2,
                col: 7,
            },
        ];
        let index = MappingTokenIndex::new(&tokens);

        assert_eq!(index.find(&mapping(2, 7)), Some(0));
        assert_eq!(index.find(&mapping(2, 6)), Some(1));
    }

    #[test]
    fn position_index_uses_utf16_columns_and_rejects_misses() {
        let tokens = generated_tokens("😀 x");
        let index = MappingTokenIndex::new(&tokens);

        assert_eq!(tokens[1].text, "x");
        assert_eq!(tokens[1].col, 3);
        assert_eq!(index.find(&mapping(0, 2)), Some(1));
        assert_eq!(index.find(&mapping(0, 1)), None);
        assert_eq!(index.find(&mapping(1, 3)), None);
    }

    #[test]
    fn position_index_is_equivalent_to_linear_first_match() {
        let tokens = [
            GeneratedToken {
                text: "later-line",
                line: 3,
                col: 2,
            },
            GeneratedToken {
                text: "fallback-before-exact",
                line: 1,
                col: 5,
            },
            GeneratedToken {
                text: "exact",
                line: 1,
                col: 4,
            },
            GeneratedToken {
                text: "exact-duplicate",
                line: 1,
                col: 4,
            },
            GeneratedToken {
                text: "origin",
                line: 0,
                col: 0,
            },
        ];
        let index = MappingTokenIndex::new(&tokens);

        for line in 0..=4 {
            for col in 0..=8 {
                let mapping = mapping(line, col);
                let linear = tokens.iter().position(|token| {
                    token.line == mapping.gen_line
                        && (token.col == mapping.gen_col
                            || mapping
                                .gen_col
                                .checked_add(1)
                                .is_some_and(|next| token.col == next))
                });
                assert_eq!(
                    index.find(&mapping),
                    linear,
                    "indexed lookup changed linear first-match semantics at ({line}, {col})"
                );
            }
        }
    }
}

fn align_fragment(
    original: &str,
    emitted: &str,
    mm: &ModuleMappings,
    ignored: bool,
) -> Vec<Mapping> {
    #[cfg(test)]
    super::MAP_ALIGNMENTS.set(super::MAP_ALIGNMENTS.get() + 1);
    let original_tokens = generated_tokens(original);
    let emitted_tokens = generated_tokens(emitted);
    let aligned = align_generated_tokens(&original_tokens, &emitted_tokens);
    let index = MappingTokenIndex::new(&original_tokens);
    mm.mappings
        .iter()
        .filter_map(|m| {
            if ignored && m.is_unmapped {
                return None;
            }
            let token = emitted_tokens[aligned[index.find(m)?]?];
            Some(Mapping {
                gen_line: token.line,
                gen_col: token.col,
                ..*m
            })
        })
        .collect()
}

impl Chunk {
    // Source indices use sorted module IDs. Generated mappings and first-use
    // name indices follow placement order, even after a chunk has been split.
    fn merge_bundle_map(&self, sources: &[(u32, &Source)]) -> SourceMap {
        let _progress = wake_common::progress::step("sourcemap-merge", || self.file.clone());
        merge_placements(&self.file, sources, self.placements(), true)
    }
}

fn merge_placements<'a>(
    file: &str,
    sources: &[(u32, &Source)],
    placements: impl Iterator<Item = (u32, &'a snapshot::Placement)>,
    initial_fence: bool,
) -> SourceMap {
    let mut sm = SourceMap {
        file: Some(file.to_owned()),
        ..SourceMap::new()
    };
    let mut name_indices: FxHashMap<String, u32> = FxHashMap::default();
    let mut src_index = FxHashMap::default();
    for &(id, source) in sources {
        src_index.insert(id, sm.sources.len() as u32);
        sm.sources.push(source.name.clone());
    }
    // Wrapper code has no source association. Fence each island even
    // when token alignment drops every local source anchor.
    if initial_fence {
        sm.mappings.push(Mapping::unmapped(0, 0));
    }
    for (line, placement) in placements {
        let (base_line, base_col) = (line + placement.start.0, placement.start.1);
        let (end_line, end_col) = (line + placement.end.0, placement.end.1);
        sm.mappings.push(Mapping::unmapped(base_line, base_col));
        let (Some(fragment), Some(&si)) = (&placement.fragment, src_index.get(&placement.id))
        else {
            sm.mappings.push(Mapping::unmapped(end_line, end_col));
            continue;
        };
        let mm = &fragment.facts;
        let local = fragment.local();
        for m in local {
            let gen_line = base_line + m.gen_line;
            let gen_col = if m.gen_line == 0 {
                base_col + m.gen_col
            } else {
                m.gen_col
            };
            if m.is_unmapped {
                sm.mappings.push(Mapping::unmapped(gen_line, gen_col));
            } else {
                let name_index = m
                    .name_index
                    .and_then(|index| mm.names.get(index as usize))
                    .map(|name| {
                        if let Some(index) = name_indices.get(name) {
                            *index
                        } else {
                            let index = sm.names.len() as u32;
                            sm.names.push(name.clone());
                            name_indices.insert(name.clone(), index);
                            index
                        }
                    });
                sm.mappings.push(Mapping {
                    gen_line,
                    gen_col,
                    src_index: si,
                    src_offset: m.src_offset,
                    name_index,
                    is_unmapped: false,
                });
            }
        }
        sm.mappings.push(Mapping::unmapped(end_line, end_col));
    }
    sm.mappings.sort_by_key(|m| (m.gen_line, m.gen_col));
    let mut deduplicated: Vec<Mapping> = Vec::with_capacity(sm.mappings.len());
    for mapping in sm.mappings.drain(..) {
        if let Some(previous) = deduplicated.last_mut()
            && previous.gen_line == mapping.gen_line
            && previous.gen_col == mapping.gen_col
        {
            // Stable insertion order models ownership boundaries: a module mapping replaces its
            // leading wrapper fence, while the trailing fence replaces a mapping at body end.
            // For two source anchors, retain the richer named segment as before.
            if previous.is_unmapped != mapping.is_unmapped
                || (!mapping.is_unmapped
                    && previous.name_index.is_none()
                    && mapping.name_index.is_some())
            {
                *previous = mapping;
            }
        } else {
            deduplicated.push(mapping);
        }
    }
    sm.mappings = deduplicated;
    sm
}
