use super::OutputChunk;
use super::{BodyPlacement, path_to_slash};
use crate::incremental::ModuleTable;
use std::path::Path;
use std::sync::Arc;
mod dev;

use wake_common::{FxHashMap, source::advance_ecma_utf16};
use wake_ecma_codegen::{Mapping, ModuleMappings, SourceMap};

/// Only module-local positions survive a generation. The exact original and
/// rewritten bytes, map facts and ignore mode all participate in reuse.
pub(super) type Fragments = FxHashMap<u32, Arc<Fragment>>;

pub(super) struct Fragment {
    facts: Arc<ModuleMappings>,
    original: Arc<String>,
    emitted: String,
    ignored: bool,
    local: Vec<Mapping>,
}

pub(super) struct MapPass<'a> {
    previous: Option<Arc<Fragments>>,
    next: Option<Fragments>,
    facts: &'a FxHashMap<u32, Arc<ModuleMappings>>,
    bodies: &'a [(u32, Arc<String>)],
}

impl<'a> MapPass<'a> {
    pub(super) fn new(
        previous: Option<Arc<Fragments>>,
        facts: &'a FxHashMap<u32, Arc<ModuleMappings>>,
        bodies: &'a [(u32, Arc<String>)],
        retain: bool,
    ) -> Self {
        Self {
            previous,
            next: retain.then(Fragments::default),
            facts,
            bodies,
        }
    }

    // Align only new module-local fragments on workers. The final source and
    // name indices, fences and rebased coordinates still follow chunk order.
    fn prepare_pages(
        &mut self,
        chunk: &super::DeferredChunk,
        sources: &FxHashMap<u32, (String, Option<String>)>,
        bundler: &super::IncrementalBundler,
    ) {
        let Some(next) = &mut self.next else { return };
        let workers = bundler.exec.num_threads();
        if workers < 2 {
            return;
        }
        let dirty: Vec<_> = self
            .bodies
            .iter()
            .filter_map(|(id, body)| {
                let facts = self.facts.get(id)?;
                if self
                    .previous
                    .as_ref()
                    .and_then(|old| old.get(id))
                    .is_some_and(|prior| {
                        Arc::ptr_eq(&prior.facts, facts) && Arc::ptr_eq(&prior.original, body)
                    })
                {
                    return None;
                }
                let (name, _) = sources.get(id)?;
                Some((*id, (body, facts, bundler.jsx.dev && dev::internal(name))))
            })
            .collect();
        if dirty.len() < 256 {
            return;
        }
        let dirty: FxHashMap<_, _> = dirty.into_iter().collect();
        let mut jobs = Vec::with_capacity(dirty.len());
        for page in chunk.pages() {
            for p in &page.placements {
                if let Some(&(body, facts, ignored)) = dirty.get(&p.module_id) {
                    jobs.push((
                        p.module_id,
                        body.clone(),
                        facts.clone(),
                        ignored,
                        page.clone(),
                        p.generated_offset,
                        p.len,
                    ));
                }
            }
        }
        let size = super::factory_pages::batch_size(jobs.len(), workers, 64);
        let mut jobs = jobs.into_iter();
        let batches = bundler.exec.fan_out(|submit| {
            while jobs.len() > 0 {
                let batch: Vec<_> = jobs.by_ref().take(size).collect();
                submit(move || {
                    batch
                        .into_iter()
                        .map(|(id, original, facts, ignored, page, start, len)| {
                            let emitted = &page.text[start..start + len];
                            let local = align_fragment(&original, emitted, &facts, ignored);
                            (
                                id,
                                Arc::new(Fragment {
                                    original,
                                    facts,
                                    ignored,
                                    emitted: emitted.to_owned(),
                                    local,
                                }),
                            )
                        })
                        .collect::<Vec<_>>()
                });
            }
        });
        next.extend(batches.into_iter().flatten());
    }

    pub(super) fn finish(self) -> Option<Arc<Fragments>> {
        self.next.map(Arc::new)
    }

    /// Both single and split chunks use the final emitted positions. A cache hit may
    /// skip parsing, in which case the content cell still owns the original source.
    pub(super) fn attach_source_map(
        &mut self,
        chunk: &mut OutputChunk,
        placements: &[BodyPlacement],
        modules: &ModuleTable,
        bundler: &super::IncrementalBundler,
        base: Option<&Path>,
        pending: Option<&super::DeferredChunk>,
    ) {
        let mut sources = FxHashMap::default();
        for placement in placements {
            let id = placement.module_id;
            let Some(module) = modules.get(&id) else {
                continue;
            };
            sources.entry(id).or_insert_with(|| {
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
                    Some(parsed) => parsed.source.to_string(),
                    None => bundler
                        .engine
                        .enter(|| module.tracked_content().read().to_string()),
                };
                (name, Some(content))
            });
        }
        if let Some(chunk) = pending {
            self.prepare_pages(chunk, &sources, bundler);
        }
        let mut map = self.merge_bundle_map(
            &chunk.code,
            placements,
            &sources,
            Some(chunk.file_name.clone()),
            bundler.jsx.dev,
            pending,
        );
        let debug = if bundler.jsx.dev {
            dev::annotate(&mut map, modules, &sources, bundler)
        } else {
            Default::default()
        };
        chunk.source_map = Some(serialize_map(&map, &sources, &debug));
    }
}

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
    sources: &FxHashMap<u32, (String, Option<String>)>,
    debug: &dev::DebugInfo,
) -> String {
    let _progress = wake_common::progress::step("sourcemap-serialize", || {
        sm.file.clone().unwrap_or_default()
    });
    let by_name: FxHashMap<&str, &str> = sources
        .values()
        .filter_map(|(n, c)| c.as_deref().map(|c| (n.as_str(), c)))
        .collect();
    let mut offsets = vec![Vec::new(); sm.sources.len()];
    for mapping in &sm.mappings {
        if !mapping.is_unmapped
            && let Some(requested) = offsets.get_mut(mapping.src_index as usize)
        {
            requested.push(mapping.src_offset);
        }
    }
    let locations: Vec<FxHashMap<u32, (u32, u32)>> = sm
        .sources
        .iter()
        .zip(offsets)
        .map(|(name, mut requested)| {
            let mut locations = FxHashMap::default();
            let Some(source) = by_name.get(name.as_str()) else {
                return locations;
            };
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
        .collect();
    sm.to_debug_json(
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
    )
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
        let sources = FxHashMap::from_iter([(0, ("input.js".into(), Some(source.clone())))]);
        let file = wake_common::source::EcmaPositions::new(&source);
        let reference = sm.to_json(|index, offset| {
            if index == 0 {
                file.location0_utf16(offset)
            } else {
                (0, 0)
            }
        });
        assert_eq!(serialize_map(&sm, &sources, &Default::default()), reference);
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

impl MapPass<'_> {
    /// Merge module-local mappings into a final bundle map. Each placement carries the exact emitted
    /// fragment and final byte position. Local mappings survive only when token alignment proves that
    /// the corresponding generated token remains present and in order after bundler rewrites.
    fn merge_bundle_map(
        &mut self,
        bundle: &str,
        body_placements: &[BodyPlacement],
        sources: &FxHashMap<u32, (String, Option<String>)>,
        file: Option<String>,
        development: bool,
        pending: Option<&super::DeferredChunk>,
    ) -> SourceMap {
        let _progress =
            wake_common::progress::step("sourcemap-merge", || file.clone().unwrap_or_default());
        let mut sm = SourceMap {
            file,
            ..SourceMap::new()
        };
        let mut name_indices: FxHashMap<String, u32> = FxHashMap::default();
        // 源文件按模块 id 升序登记，保证产物稳定（同输入 → 同 map）。
        let mut ids: Vec<u32> = body_placements
            .iter()
            .map(|placement| placement.module_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let mut src_index: FxHashMap<u32, u32> = FxHashMap::default();
        for id in &ids {
            if let Some((name, content)) = sources.get(id) {
                let idx = sm.add_source(name.clone(), content.clone());
                src_index.insert(*id, idx);
            }
        }
        let body_of: FxHashMap<u32, _> = self.bodies.iter().map(|(id, body)| (*id, body)).collect();
        let base_positions = pending
            .is_none()
            .then(|| generated_positions(bundle, body_placements));
        let mut fragments = pending.map(|chunk| chunk.fragments());
        // Everything before the first module body is bundler-owned wrapper code. A one-field segment
        // at the file origin prevents that prologue from inheriting a source association.
        sm.mappings.push(Mapping::unmapped(0, 0));
        for (placement_index, placement) in body_placements.iter().enumerate() {
            let id = placement.module_id;
            let ((base_line, base_col), emitted) = if let Some(parts) = &mut fragments {
                parts.next().expect("one fragment per factory")
            } else {
                let start = placement.generated_offset;
                (
                    base_positions.as_ref().unwrap()[placement_index],
                    &bundle[start..start + placement.len],
                )
            };
            // Each placement is an island of module-owned code inside wrapper/concat glue. Fence both
            // edges even when token alignment later drops every local source anchor.
            sm.mappings.push(Mapping::unmapped(base_line, base_col));
            let (Some(mm), Some(&si), Some(&original)) =
                (self.facts.get(&id), src_index.get(&id), body_of.get(&id))
            else {
                let (end_line, end_col) =
                    advance_generated_position((base_line, base_col), emitted);
                sm.mappings.push(Mapping::unmapped(end_line, end_col));
                continue;
            };
            // Chrome skips a function only when its entire generated range is ignored.
            // Keep the placement fences but don't punch holes at every synthetic comma.
            let ignored = development && dev::internal(&sm.sources[si as usize]);
            let scratch;
            let local = if let Some(next) = &mut self.next {
                let prior = next
                    .get(&id)
                    .or_else(|| self.previous.as_ref().and_then(|old| old.get(&id)))
                    .filter(|item| {
                        item.ignored == ignored
                            && item.emitted == emitted
                            && (Arc::ptr_eq(&item.original, original) || item.original == *original)
                            && (Arc::ptr_eq(&item.facts, mm)
                                || (item.facts.mappings == mm.mappings
                                    && item.facts.names == mm.names))
                    });
                let fragment = prior.cloned().unwrap_or_else(|| {
                    Arc::new(Fragment {
                        facts: Arc::clone(mm),
                        original: Arc::clone(original),
                        emitted: emitted.to_owned(),
                        ignored,
                        local: align_fragment(original, emitted, mm, ignored),
                    })
                });
                next.insert(id, fragment);
                &next[&id].local
            } else {
                scratch = align_fragment(original, emitted, mm, ignored);
                &scratch
            };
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
            let (end_line, end_col) = advance_generated_position((base_line, base_col), emitted);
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
}
