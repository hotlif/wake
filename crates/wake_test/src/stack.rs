use super::normalize_path;
use std::path::Path;

use wake_common::SourceFile;
use wake_js_runtime::CompiledCommonJsGraphScript;
use wake_test_contract::TestLocation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GeneratedScriptLine {
    utf16_start: usize,
    utf16_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StackFramePosition {
    source: String,
    line: usize,
    column: usize,
}

pub(super) struct GraphSourceMapper<'a> {
    root: &'a Path,
    suite_path: &'a Path,
    compiled: &'a CompiledCommonJsGraphScript,
    script_identity: NormalizedScriptSource,
    generated_lines: Vec<GeneratedScriptLine>,
}

#[derive(Clone, Copy)]
enum StackAnchorBias {
    /// Use the active source-map segment. When V8 reports the synthetic call parenthesis, fall
    /// back only to the preceding owned anchor on that same generated line.
    Active,
    /// Attribute a matcher invocation to its received expression. V8 reports method calls at the
    /// matcher property (for example `toBe`); Wake assertion diagnostics own the immediately
    /// preceding user expression instead.
    Previous,
}

impl<'a> GraphSourceMapper<'a> {
    pub(super) fn new(
        root: &'a Path,
        suite_path: &'a Path,
        compiled: &'a CompiledCommonJsGraphScript,
    ) -> Self {
        Self {
            root,
            suite_path,
            compiled,
            script_identity: normalize_stack_source(compiled.source_url())
                .expect("Wake graph script paths are valid UTF-8 source identities"),
            generated_lines: generated_script_lines(compiled.script()),
        }
    }

    pub(super) fn map_stack(&self, stack: &str) -> Option<TestLocation> {
        self.map_stack_with_bias(stack, StackAnchorBias::Active)
    }

    pub(super) fn map_stack_before_current_anchor(&self, stack: &str) -> Option<TestLocation> {
        self.map_stack_with_bias(stack, StackAnchorBias::Previous)
    }

    fn map_stack_with_bias(
        &self,
        stack: &str,
        anchor_bias: StackAnchorBias,
    ) -> Option<TestLocation> {
        let mut best = None;
        for (frame_index, frame) in stack.lines().enumerate() {
            let Some(frame) = parse_stack_frame(frame) else {
                continue;
            };
            let Some(frame_source) = normalize_stack_source(&frame.source) else {
                continue;
            };
            if !same_stack_source(&frame_source, &self.script_identity) {
                continue;
            }
            let Some(absolute_offset) = self.generated_offset(frame.line, frame.column) else {
                continue;
            };
            let Some((priority, location)) =
                self.map_generated_offset(absolute_offset, anchor_bias)
            else {
                continue;
            };
            let replace = best.as_ref().is_none_or(|(best_priority, best_index, _)| {
                (priority, frame_index) < (*best_priority, *best_index)
            });
            if replace {
                best = Some((priority, frame_index, location));
            }
        }
        best.map(|(_, _, location)| location)
    }

    fn generated_offset(&self, line: usize, column: usize) -> Option<usize> {
        let line = self.generated_lines.get(line.checked_sub(1)?)?;
        let column = column.checked_sub(1)?;
        let offset = line.utf16_start.checked_add(column)?;
        (offset < line.utf16_end).then_some(offset)
    }

    fn map_generated_offset(
        &self,
        absolute_offset: usize,
        anchor_bias: StackAnchorBias,
    ) -> Option<(u8, TestLocation)> {
        self.compiled
            .modules()
            .iter()
            .filter(|module| !module.is_synthetic())
            .find_map(|module| {
                let body = module.body();
                if absolute_offset < body.utf16_start || absolute_offset >= body.utf16_end {
                    return None;
                }
                let local_offset = absolute_offset - body.utf16_start;
                let generated_line = self
                    .generated_lines
                    .partition_point(|line| line.utf16_start <= absolute_offset)
                    .checked_sub(1)?;
                let body_line = self
                    .generated_lines
                    .partition_point(|line| line.utf16_start <= body.utf16_start)
                    .checked_sub(1)?;
                let local_line = u32::try_from(generated_line.checked_sub(body_line)?).ok()?;
                let mut preceding = module.source_mappings().iter().rev().filter(|mapping| {
                    mapping.generated_line() == local_line
                        && mapping.generated_utf16_offset() <= local_offset
                });
                let nearest_anchor = preceding
                    .next()
                    .map(|mapping| mapping.original_byte_offset());
                let original_byte = match anchor_bias {
                    StackAnchorBias::Active => module
                        .original_byte_offset_for_body_utf16_offset(local_offset)
                        .or(nearest_anchor)?,
                    // Skip the matcher property's current anchor. Restricting candidates to the
                    // same generated line prevents this stack-only blame policy from crossing a
                    // source-map fence into an earlier statement.
                    StackAnchorBias::Previous => preceding
                        .next()
                        .map_or(nearest_anchor?, |mapping| mapping.original_byte_offset()),
                };
                let original_byte = usize::try_from(original_byte).ok()?;
                if original_byte > module.original_source().len()
                    || !module.original_source().is_char_boundary(original_byte)
                {
                    return None;
                }
                let source = SourceFile::new(
                    normalize_path(module.source_path()),
                    module.original_source(),
                );
                let (line, column) = source.location0_utf16(u32::try_from(original_byte).ok()?);
                let line = usize::try_from(line).ok()?.checked_add(1)?;
                let column = usize::try_from(column).ok()?.checked_add(1)?;
                let path = module
                    .source_path()
                    .strip_prefix(self.root)
                    .map_or_else(|_| normalize_path(module.source_path()), normalize_path);
                Some((
                    self.module_priority(module.source_path()),
                    TestLocation {
                        path,
                        line,
                        column,
                        end_line: None,
                        end_column: None,
                    },
                ))
            })
    }

    fn module_priority(&self, source_path: &Path) -> u8 {
        if same_path_identity(source_path, self.suite_path) {
            0
        } else if source_path
            .components()
            .any(|component| component.as_os_str() == "node_modules")
        {
            3
        } else if source_path.strip_prefix(self.root).is_ok() {
            1
        } else {
            2
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NormalizedScriptSource {
    value: String,
    windows: bool,
}

fn normalize_stack_source(source: &str) -> Option<NormalizedScriptSource> {
    let source = source.trim();
    if source.is_empty() {
        return None;
    }
    let is_file_url = source
        .get(.."file://".len())
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"));
    let mut value = if is_file_url {
        percent_decode_utf8(&source["file://".len()..])?
    } else {
        source.to_string()
    }
    .replace('\\', "/");

    if is_file_url {
        if value
            .get(.."localhost".len())
            .is_some_and(|host| host.eq_ignore_ascii_case("localhost"))
            && value
                .as_bytes()
                .get("localhost".len())
                .is_some_and(|separator| *separator == b'/')
        {
            value = value["localhost".len()..].to_string();
        } else if !value.starts_with('/') && !is_windows_drive_path(&value) {
            value = format!("//{value}");
        }
    }

    if value.strip_prefix('/').is_some_and(is_windows_drive_path) {
        value.remove(0);
    }
    if value
        .get(.."//?/UNC/".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("//?/UNC/"))
    {
        value = format!("//{}", &value["//?/UNC/".len()..]);
    } else if value.starts_with("//?/") {
        value = value["//?/".len()..].to_string();
    }
    let windows = is_windows_drive_path(&value) || value.starts_with("//");
    Some(NormalizedScriptSource { value, windows })
}

fn same_stack_source(left: &NormalizedScriptSource, right: &NormalizedScriptSource) -> bool {
    if left.windows && right.windows {
        left.value.eq_ignore_ascii_case(&right.value)
    } else {
        left.value == right.value
    }
}

fn same_path_identity(left: &Path, right: &Path) -> bool {
    let left = normalize_stack_source(&normalize_path(left));
    let right = normalize_stack_source(&normalize_path(right));
    matches!((left, right), (Some(left), Some(right)) if same_stack_source(&left, &right))
}

fn is_windows_drive_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

fn percent_decode_utf8(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex_value(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn parse_stack_frame(frame: &str) -> Option<StackFramePosition> {
    let payload = frame.trim().strip_prefix("at ")?.trim();
    let (location, wrapped) = payload
        .strip_suffix(')')
        .map_or((payload, false), |location| (location, true));
    let (location, column) = location.rsplit_once(':')?;
    let column = parse_positive_decimal(column)?;
    let (source, line) = location.rsplit_once(':')?;
    let line = parse_positive_decimal(line)?;
    let source = if wrapped {
        source.split_once(" (")?.1
    } else {
        source.strip_prefix("async ").unwrap_or(source)
    }
    .trim();
    (!source.is_empty()).then(|| StackFramePosition {
        source: source.to_string(),
        line,
        column,
    })
}

fn parse_positive_decimal(value: &str) -> Option<usize> {
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse::<usize>().ok())
        .flatten()
        .filter(|value| *value > 0)
}

fn generated_script_lines(script: &str) -> Vec<GeneratedScriptLine> {
    let mut lines = Vec::new();
    let mut line_start = 0_usize;
    let mut utf16_offset = 0_usize;
    let mut previous_was_carriage_return = false;
    for character in script.chars() {
        if character == '\n' {
            let line_end = utf16_offset.saturating_sub(usize::from(previous_was_carriage_return));
            lines.push(GeneratedScriptLine {
                utf16_start: line_start,
                utf16_end: line_end,
            });
            utf16_offset += 1;
            line_start = utf16_offset;
            previous_was_carriage_return = false;
        } else {
            utf16_offset += character.len_utf16();
            previous_was_carriage_return = character == '\r';
        }
    }
    lines.push(GeneratedScriptLine {
        utf16_start: line_start,
        utf16_end: utf16_offset,
    });
    lines
}

#[cfg(test)]
mod tests;
