use super::{TestError, normalize_path, stable_id};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use std::io::Write;
use wake_js_runtime::CompiledCommonJsGraphScript;
use wake_test_contract::{
    CoverageFile, CoverageMetric, CoverageMetrics, CoverageResult, TestArtifact,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct OriginalCoverageRange {
    pub(super) start_byte: u32,
    pub(super) end_byte: u32,
}

#[derive(Debug, Clone)]
pub(super) struct NormalizedCoverageFile {
    pub(super) path: String,
    pub(super) source: String,
    pub(super) lines: BTreeMap<u32, bool>,
    pub(super) functions: BTreeMap<OriginalCoverageRange, bool>,
    pub(super) blocks: BTreeMap<OriginalCoverageRange, bool>,
    /// Effective V8 coverage at each original source-map anchor for this one execution.
    ///
    /// V8 omits a nested range when its count equals its parent. The aggregate layer uses this map
    /// only when an identity is absent from this execution's explicit function/block ranges.
    pub(super) range_anchor_hits: BTreeMap<u32, bool>,
}

#[derive(Debug, Clone)]
pub(super) struct CoverageReportFile {
    path: String,
    source: String,
    lines: BTreeMap<u32, bool>,
    functions: BTreeMap<OriginalCoverageRange, bool>,
    blocks: BTreeMap<OriginalCoverageRange, bool>,
}

pub(super) struct AggregatedCoverage {
    pub(super) result: CoverageResult,
    pub(super) report_files: Vec<CoverageReportFile>,
}

pub(super) fn normalize_coverage(
    root: &Path,
    suite_path: &Path,
    compiled: &CompiledCommonJsGraphScript,
    raw: Option<&serde_json::Value>,
) -> Vec<NormalizedCoverageFile> {
    #[derive(Clone, Copy)]
    struct Range {
        start: usize,
        end: usize,
        count: u64,
    }

    fn covered_at(offset: usize, ranges: &[Range]) -> bool {
        ranges
            .iter()
            .filter(|range| range.start <= offset && offset < range.end)
            .min_by_key(|range| range.end.saturating_sub(range.start))
            .is_some_and(|range| range.count > 0)
    }

    fn original_line_starts(source: &str) -> Vec<usize> {
        let mut starts = vec![0];
        starts.extend(
            source
                .bytes()
                .enumerate()
                .filter_map(|(offset, byte)| (byte == b'\n').then_some(offset + 1)),
        );
        starts
    }

    fn original_line(source: &str, line_starts: &[usize], byte_offset: u32) -> Option<u32> {
        let byte_offset = byte_offset as usize;
        if byte_offset >= source.len() || !source.is_char_boundary(byte_offset) {
            return None;
        }
        u32::try_from(line_starts.partition_point(|line_start| *line_start <= byte_offset)).ok()
    }

    fn mapped_original_byte(
        module: &wake_js_runtime::CommonJsModuleScriptLayout,
        absolute_utf16_offset: usize,
    ) -> Option<u32> {
        let body = module.body();
        if absolute_utf16_offset < body.utf16_start || absolute_utf16_offset >= body.utf16_end {
            return None;
        }
        let local_offset = absolute_utf16_offset - body.utf16_start;
        module.original_byte_offset_for_body_utf16_offset(local_offset)
    }

    fn mapped_original_range(
        module: &wake_js_runtime::CommonJsModuleScriptLayout,
        range: Range,
    ) -> Option<OriginalCoverageRange> {
        let body = module.body();
        if range.start >= range.end || range.start < body.utf16_start || range.end > body.utf16_end
        {
            return None;
        }
        let local_start = range.start - body.utf16_start;
        let local_end = range.end - body.utf16_start;
        let mappings = module.source_mappings();
        let first_inside =
            mappings.partition_point(|mapping| mapping.generated_utf16_offset() < local_start);
        let first_inside = mappings
            .get(first_inside)
            .filter(|mapping| mapping.generated_utf16_offset() < local_end)
            .map(|mapping| mapping.original_byte_offset());
        let last_inside = mappings
            .partition_point(|mapping| mapping.generated_utf16_offset() < local_end)
            .checked_sub(1)
            .and_then(|index| mappings.get(index))
            .filter(|mapping| mapping.generated_utf16_offset() >= local_start)
            .map(|mapping| mapping.original_byte_offset());

        // Precise-coverage ranges include braces, whitespace and other generated punctuation at
        // their boundaries. Typed codegen deliberately fences those positions as unmapped, so a
        // range remains source-owned when it contains source anchors even if either boundary is a
        // fence. Prefer the ordinary source-map floor lookup and use the first/last in-range
        // anchors only for fenced endpoints.
        let start_byte = mapped_original_byte(module, range.start).or(first_inside)?;
        let end_byte = mapped_original_byte(module, range.end - 1).or(last_inside)?;
        Some(OriginalCoverageRange {
            start_byte: start_byte.min(end_byte),
            end_byte: start_byte.max(end_byte),
        })
    }

    fn mapped_original_function_range(
        module: &wake_js_runtime::CommonJsModuleScriptLayout,
        range: Range,
    ) -> Option<OriginalCoverageRange> {
        let body = module.body();
        let local_start = range.start.checked_sub(body.utf16_start)?;
        // Only an emitter-owned function boundary can introduce a source function. Generated
        // CommonJS getters and module/decorator wrappers intentionally have no exact anchor; a
        // floor lookup would otherwise inherit the preceding source token and count them as
        // extra user functions.
        module
            .source_mappings()
            .binary_search_by_key(&local_start, |mapping| mapping.generated_utf16_offset())
            .ok()?;
        mapped_original_range(module, range)
    }

    let Some(raw) = raw else {
        return Vec::new();
    };
    let Some(script) = raw
        .get("result")
        .and_then(serde_json::Value::as_array)
        .and_then(|scripts| {
            scripts.iter().find(|script| {
                script.get("url").and_then(serde_json::Value::as_str) == Some(compiled.source_url())
            })
        })
    else {
        return Vec::new();
    };
    let functions = script
        .get("functions")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let function_ranges = functions
        .iter()
        .filter_map(|function| {
            let ranges = function.get("ranges")?.as_array()?;
            let parsed = ranges
                .iter()
                .filter_map(|range| {
                    Some(Range {
                        start: usize::try_from(range.get("startOffset")?.as_u64()?).ok()?,
                        end: usize::try_from(range.get("endOffset")?.as_u64()?).ok()?,
                        count: range.get("count")?.as_u64()?,
                    })
                })
                .collect::<Vec<_>>();
            (!parsed.is_empty()).then_some(parsed)
        })
        .collect::<Vec<_>>();
    let all_ranges = function_ranges
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>();

    compiled
        .modules()
        .iter()
        .filter_map(|module| {
            if module.is_synthetic() {
                return None;
            }
            let source = module.source_path();
            if source == suite_path
                || source
                    .components()
                    .any(|component| component.as_os_str() == "node_modules")
            {
                return None;
            }
            let path = source.strip_prefix(root).ok()?;
            let body = module.body();
            let line_starts = original_line_starts(module.original_source());
            let mut lines = BTreeMap::<u32, bool>::new();
            let mut range_anchor_hits = BTreeMap::<u32, bool>::new();
            for mapping in module.source_mappings() {
                let absolute_offset = body
                    .utf16_start
                    .saturating_add(mapping.generated_utf16_offset());
                if absolute_offset >= body.utf16_end {
                    continue;
                }
                let Some(line) = original_line(
                    module.original_source(),
                    &line_starts,
                    mapping.original_byte_offset(),
                ) else {
                    continue;
                };
                let covered = covered_at(absolute_offset, &all_ranges);
                lines
                    .entry(line)
                    .and_modify(|line_covered| *line_covered |= covered)
                    .or_insert(covered);
                range_anchor_hits
                    .entry(mapping.original_byte_offset())
                    // One source position can be emitted more than once (for example an export
                    // binding). It is a conservative range anchor only when every generated copy
                    // is covered; explicit V8 ranges remain authoritative when present.
                    .and_modify(|anchor_covered| *anchor_covered &= covered)
                    .or_insert(covered);
            }
            let mut functions = BTreeMap::<OriginalCoverageRange, bool>::new();
            let mut blocks = BTreeMap::<OriginalCoverageRange, bool>::new();
            for ranges in &function_ranges {
                if let Some(range) = ranges.first().copied()
                    && let Some(identity) = mapped_original_function_range(module, range)
                {
                    functions
                        .entry(identity)
                        .and_modify(|covered| *covered |= range.count > 0)
                        .or_insert(range.count > 0);
                }
                for range in ranges.iter().skip(1).copied() {
                    if let Some(identity) = mapped_original_range(module, range) {
                        blocks
                            .entry(identity)
                            .and_modify(|covered| *covered |= range.count > 0)
                            .or_insert(range.count > 0);
                    }
                }
            }
            Some(NormalizedCoverageFile {
                path: normalize_path(path),
                source: module.original_source().to_string(),
                lines,
                functions,
                blocks,
                range_anchor_hits,
            })
        })
        .collect()
}

pub(super) fn aggregate_coverage(files: Vec<NormalizedCoverageFile>) -> AggregatedCoverage {
    #[derive(Clone, Copy)]
    enum RangeKind {
        Function,
        Block,
    }

    fn metric(covered: usize, total: usize) -> CoverageMetric {
        CoverageMetric {
            covered,
            total,
            percent: if total == 0 {
                100.0
            } else {
                covered as f64 * 100.0 / total as f64
            },
        }
    }

    fn ranges(
        execution: &NormalizedCoverageFile,
        kind: RangeKind,
    ) -> &BTreeMap<OriginalCoverageRange, bool> {
        match kind {
            RangeKind::Function => &execution.functions,
            RangeKind::Block => &execution.blocks,
        }
    }

    fn range_hits(
        executions: &[NormalizedCoverageFile],
        kind: RangeKind,
    ) -> BTreeMap<OriginalCoverageRange, bool> {
        let identities = executions
            .iter()
            .flat_map(|execution| ranges(execution, kind).keys().copied())
            .collect::<BTreeSet<_>>();
        identities
            .into_iter()
            .map(|identity| {
                let covered = executions.iter().any(|execution| {
                    // An explicit range is authoritative, including `count == 0`. Only a
                    // missing range may inherit the effective source-anchor coverage because
                    // V8 elides nested ranges whose count matches their parent.
                    ranges(execution, kind)
                        .get(&identity)
                        .copied()
                        .unwrap_or_else(|| {
                            execution
                                .range_anchor_hits
                                .range(identity.start_byte..=identity.end_byte)
                                .any(|(_, covered)| *covered)
                        })
                });
                (identity, covered)
            })
            .collect()
    }

    let mut grouped = BTreeMap::<String, Vec<NormalizedCoverageFile>>::new();
    for file in files {
        grouped.entry(file.path.clone()).or_default().push(file);
    }
    let mut files = Vec::with_capacity(grouped.len());
    let mut report_files = Vec::with_capacity(grouped.len());
    for (path, executions) in grouped {
        let mut lines = BTreeMap::<u32, bool>::new();
        for execution in &executions {
            for (line, covered) in &execution.lines {
                lines
                    .entry(*line)
                    .and_modify(|was_covered| *was_covered |= *covered)
                    .or_insert(*covered);
            }
        }
        let functions = range_hits(&executions, RangeKind::Function);
        let blocks = range_hits(&executions, RangeKind::Block);
        let source = executions
            .first()
            .map(|execution| execution.source.clone())
            .unwrap_or_default();
        debug_assert!(
            executions
                .iter()
                .all(|execution| execution.source == source)
        );
        files.push(CoverageFile {
            path: path.clone(),
            metrics: CoverageMetrics {
                lines: metric(
                    lines.values().filter(|covered| **covered).count(),
                    lines.len(),
                ),
                functions: metric(
                    functions.values().filter(|covered| **covered).count(),
                    functions.len(),
                ),
                blocks: metric(
                    blocks.values().filter(|covered| **covered).count(),
                    blocks.len(),
                ),
            },
        });
        report_files.push(CoverageReportFile {
            path,
            source,
            lines,
            functions,
            blocks,
        });
    }
    let mut summary = CoverageMetrics::default();
    for file in &files {
        summary.lines.covered += file.metrics.lines.covered;
        summary.lines.total += file.metrics.lines.total;
        summary.functions.covered += file.metrics.functions.covered;
        summary.functions.total += file.metrics.functions.total;
        summary.blocks.covered += file.metrics.blocks.covered;
        summary.blocks.total += file.metrics.blocks.total;
    }
    for metric in [
        &mut summary.lines,
        &mut summary.functions,
        &mut summary.blocks,
    ] {
        metric.percent = if metric.total == 0 {
            100.0
        } else {
            metric.covered as f64 * 100.0 / metric.total as f64
        };
    }
    AggregatedCoverage {
        result: CoverageResult {
            summary,
            files,
            report_artifact_ids: Vec::new(),
        },
        report_files,
    }
}

pub(super) fn write_coverage_reports(
    root: &Path,
    project: Option<&str>,
    reporters: &[wake_config::TestCoverageReporter],
    coverage: &CoverageResult,
    report_files: &[CoverageReportFile],
) -> Result<Vec<TestArtifact>, TestError> {
    let mut directory = root.join("coverage");
    if let Some(project) = project {
        directory.push(stable_id("project", project));
    }
    let mut artifacts = Vec::new();
    for reporter in reporters {
        let (kind, path, contents) = match reporter {
            wake_config::TestCoverageReporter::Text => (
                "coverage-text",
                directory.join("coverage.txt"),
                coverage_text_report(coverage).into_bytes(),
            ),
            wake_config::TestCoverageReporter::Json => (
                "coverage-json",
                directory.join("wake-coverage.json"),
                serde_json::to_vec_pretty(coverage).expect("coverage is serializable"),
            ),
            wake_config::TestCoverageReporter::Lcov => (
                "coverage-lcov",
                directory.join("lcov.info"),
                coverage_lcov_report(report_files).into_bytes(),
            ),
            wake_config::TestCoverageReporter::Html => (
                "coverage-html",
                directory.join("index.html"),
                coverage_html_report(coverage, report_files).into_bytes(),
            ),
        };
        atomic_report_write(&path, &contents)?;
        let id = stable_id("artifact", &normalize_path(&path));
        artifacts.push(TestArtifact {
            id,
            kind: kind.to_string(),
            path: normalize_path(&path),
            suite_id: None,
            test_id: None,
            metadata: project
                .map(|name| {
                    BTreeMap::from([("project".into(), serde_json::Value::String(name.into()))])
                })
                .unwrap_or_default(),
        });
    }
    Ok(artifacts)
}

fn coverage_text_report(coverage: &CoverageResult) -> String {
    fn metric(metric: &CoverageMetric) -> String {
        format!(
            "{:.2}% ({}/{})",
            metric.percent, metric.covered, metric.total
        )
    }

    let mut output = String::from("Wake coverage\nFile\tLines\tFunctions\tBlocks\n");
    output.push_str(&format!(
        "All files\t{}\t{}\t{}\n",
        metric(&coverage.summary.lines),
        metric(&coverage.summary.functions),
        metric(&coverage.summary.blocks),
    ));
    for file in &coverage.files {
        output.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            file.path,
            metric(&file.metrics.lines),
            metric(&file.metrics.functions),
            metric(&file.metrics.blocks),
        ));
    }
    output
}

fn coverage_source_line(source: &str, byte_offset: u32) -> u32 {
    let offset = usize::try_from(byte_offset)
        .unwrap_or(usize::MAX)
        .min(source.len());
    u32::try_from(
        source.as_bytes()[..offset]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count(),
    )
    .unwrap_or(u32::MAX)
    .saturating_add(1)
}

fn coverage_lcov_report(files: &[CoverageReportFile]) -> String {
    let mut output = String::new();
    for file in files {
        output.push_str("TN:Wake Test\n");
        output.push_str(&format!("SF:{}\n", file.path));
        for (index, (range, covered)) in file.functions.iter().enumerate() {
            let name = format!("wake_fn_{index}");
            let line = coverage_source_line(&file.source, range.start_byte);
            output.push_str(&format!("FN:{line},{name}\n"));
            output.push_str(&format!("FNDA:{},{name}\n", usize::from(*covered)));
        }
        output.push_str(&format!("FNF:{}\n", file.functions.len()));
        output.push_str(&format!(
            "FNH:{}\n",
            file.functions.values().filter(|covered| **covered).count()
        ));
        for (index, (range, covered)) in file.blocks.iter().enumerate() {
            let line = coverage_source_line(&file.source, range.start_byte);
            output.push_str(&format!(
                "BRDA:{line},{index},0,{}\n",
                usize::from(*covered)
            ));
        }
        output.push_str(&format!("BRF:{}\n", file.blocks.len()));
        output.push_str(&format!(
            "BRH:{}\n",
            file.blocks.values().filter(|covered| **covered).count()
        ));
        for (line, covered) in &file.lines {
            output.push_str(&format!("DA:{line},{}\n", usize::from(*covered)));
        }
        output.push_str(&format!("LF:{}\n", file.lines.len()));
        output.push_str(&format!(
            "LH:{}\n",
            file.lines.values().filter(|covered| **covered).count()
        ));
        output.push_str("end_of_record\n");
    }
    output
}

fn coverage_html_report(coverage: &CoverageResult, files: &[CoverageReportFile]) -> String {
    let summary_rows = coverage
        .files
        .iter()
        .map(|file| {
            format!(
                "<tr><td><a href=\"#{}\">{}</a></td><td>{:.2}%</td><td>{:.2}%</td><td>{:.2}%</td></tr>",
                stable_id("coverage-file", &file.path),
                html_escape(&file.path),
                file.metrics.lines.percent,
                file.metrics.functions.percent,
                file.metrics.blocks.percent,
            )
        })
        .collect::<String>();
    let source_sections = files
        .iter()
        .map(|file| {
            let source = file
                .source
                .split('\n')
                .enumerate()
                .map(|(index, source)| {
                    let line = u32::try_from(index).unwrap_or(u32::MAX).saturating_add(1);
                    let class = match file.lines.get(&line) {
                        Some(true) => "covered",
                        Some(false) => "uncovered",
                        None => "neutral",
                    };
                    format!(
                        "<span class=\"line {class}\"><b>{line:>5}</b> {}</span>",
                        html_escape(source)
                    )
                })
                .collect::<String>();
            format!(
                "<section id=\"{}\"><h2>{}</h2><pre>{source}</pre></section>",
                stable_id("coverage-file", &file.path),
                html_escape(&file.path),
            )
        })
        .collect::<String>();
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Wake coverage</title><style>body{{font:14px system-ui;margin:2rem;color:#18212f}}table{{border-collapse:collapse}}th,td{{padding:.45rem .8rem;border:1px solid #ccd2da;text-align:right}}th:first-child,td:first-child{{text-align:left}}pre{{overflow:auto;border:1px solid #ccd2da;background:#f7f8fa}}.line{{display:block;padding:0 .6rem}}.line b{{display:inline-block;color:#667085;font-weight:400}}.covered{{background:#e9f8ee}}.uncovered{{background:#ffecec}}.neutral{{background:#f7f8fa}}</style></head><body><h1>Wake coverage</h1><table><thead><tr><th>File</th><th>Lines</th><th>Functions</th><th>Blocks</th></tr></thead><tbody>{summary_rows}</tbody></table>{source_sections}</body></html>"
    )
}

fn atomic_report_write(path: &Path, contents: &[u8]) -> Result<(), TestError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        TestError::new(
            "WAKE_TEST_COVERAGE",
            format!("could not create coverage directory: {error}"),
        )
        .at(parent)
    })?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".wake-coverage-")
        .tempfile_in(parent)
        .map_err(|error| TestError::new("WAKE_TEST_COVERAGE", error.to_string()).at(path))?;
    temporary
        .write_all(contents)
        .and_then(|()| temporary.flush())
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| TestError::new("WAKE_TEST_COVERAGE", error.to_string()).at(path))?;
    temporary
        .persist(path)
        .map_err(|error| TestError::new("WAKE_TEST_COVERAGE", error.error.to_string()).at(path))?;
    Ok(())
}

pub(super) fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
