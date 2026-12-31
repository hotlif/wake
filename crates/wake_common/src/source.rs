//! 源文件与换行偏移表：热路径只用字节 [`Span`]，行列号在此按需二分还原（DESIGN §4.1）。

use crate::span::Span;

/// 1 基的行列位置（用于诊断显示）。`column` 以 **字符**（非字节）计。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineCol {
    pub line: u32,
    pub column: u32,
}

/// Advance a zero-based JS source position without materializing a line index.
/// The point between CR and LF belongs to the preceding line. When a segment
/// ends in CR, pass whether the next segment begins with LF.
pub fn advance_ecma_utf16(
    (mut line, mut column): (u32, u32),
    segment: &str,
    followed_by_lf: bool,
) -> (u32, u32) {
    for (byte, ch) in segment.char_indices() {
        if ecma_line_break(segment, byte, ch, followed_by_lf) {
            line += 1;
            column = 0;
        } else {
            column += ch.len_utf16() as u32;
        }
    }
    (line, column)
}

#[inline]
fn ecma_line_break(source: &str, byte: usize, ch: char, followed_by_lf: bool) -> bool {
    match ch {
        '\n' | '\u{2028}' | '\u{2029}' => true,
        '\r' => source
            .as_bytes()
            .get(byte + 1)
            .map_or(!followed_by_lf, |&b| b != b'\n'),
        _ => false,
    }
}

/// The source borrow ties the index to a single immutable ECMAScript snapshot.
/// A parser needs no owned copy or file name to report JSX locations.
pub struct EcmaPositions<'s> {
    src: &'s str,
    index: PositionIndex,
}

impl<'s> EcmaPositions<'s> {
    pub fn new(src: &'s str) -> Self {
        Self {
            src,
            index: PositionIndex::ecmascript(src),
        }
    }

    /// Byte offset of the current ECMAScript line, including CRLF as one break.
    pub fn line_start_at(&self, offset: u32) -> u32 {
        self.index.starts[self.index.line(offset)]
    }

    /// Zero-based line and UTF-16 column.
    pub fn location0_utf16(&self, offset: u32) -> (u32, u32) {
        self.index.location0_utf16(self.src, offset)
    }
}

#[derive(Default)]
struct PositionIndex {
    starts: Vec<u32>,
    // Most files never need this. Build once on the first long-line query.
    checkpoints: std::sync::OnceLock<Vec<Checkpoint>>,
}

const STRIDE: usize = 128;

#[derive(Clone, Copy, Default)]
struct Checkpoint {
    byte: u32,
    utf16: u32,
    scalars: u32,
}

impl PositionIndex {
    fn ecmascript(src: &str) -> Self {
        let mut starts = vec![0];
        for (byte, ch) in src.char_indices() {
            if ecma_line_break(src, byte, ch, false) {
                starts.push((byte + ch.len_utf8()) as u32);
            }
        }
        Self {
            starts,
            ..Self::default()
        }
    }

    fn line(&self, offset: u32) -> usize {
        self.starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1)
    }

    fn range(&self, src: &str, line: usize) -> std::ops::Range<usize> {
        self.starts[line] as usize..self.starts.get(line + 1).map_or(src.len(), |&n| n as usize)
    }

    // Short lines cost at most STRIDE bytes to decode. Long ASCII lines
    // need no storage. Every other long line gets an entry at its start
    // and at UTF-8 boundaries roughly STRIDE bytes apart.
    fn checkpoints(&self, src: &str) -> &[Checkpoint] {
        self.checkpoints.get_or_init(|| {
            let mut entries = Vec::new();
            for line in 0..self.starts.len() {
                let range = self.range(src, line);
                if range.len() <= STRIDE || src[range.clone()].is_ascii() {
                    continue;
                }
                let mut point = Checkpoint {
                    byte: range.start as u32,
                    ..Checkpoint::default()
                };
                entries.push(point);
                for (pos, ch) in src[range.clone()].char_indices() {
                    let byte = range.start + pos;
                    if byte - point.byte as usize + ch.len_utf8() > STRIDE {
                        point.byte = byte as u32;
                        entries.push(point);
                    }
                    point.scalars += 1;
                    point.utf16 += ch.len_utf16() as u32;
                }
            }
            entries
        })
    }

    /// Return the cumulative columns and only the remaining bytes to decode.
    fn prefix<'s>(&self, src: &'s str, line: usize, offset: usize) -> (Checkpoint, &'s str) {
        let start = self.starts[line] as usize;
        if offset - start <= STRIDE {
            return (Checkpoint::default(), &src[start..offset]);
        }
        let points = self.checkpoints(src);
        let end = points.partition_point(|point| point.byte as usize <= offset);
        if let Some(&point) = points[..end].last().filter(|p| p.byte >= self.starts[line]) {
            return (point, &src[point.byte as usize..offset]);
        }
        let column = (offset - start) as u32;
        (
            Checkpoint {
                byte: offset as u32,
                utf16: column,
                scalars: column,
            },
            "",
        )
    }

    fn location0_utf16(&self, src: &str, offset: u32) -> (u32, u32) {
        let offset = src.floor_char_boundary(offset as usize);
        let line = self.line(offset as u32);
        let (base, tail) = self.prefix(src, line, offset);
        (line as u32, base.utf16 + tail.encode_utf16().count() as u32)
    }
}

/// 源文件与该版本对应的位置索引。
///
/// `index.starts[i]` 是第 `i`（0 基）行首字节偏移；`index.starts[0] == 0`。
pub struct SourceFile {
    name: String,
    src: String,
    index: PositionIndex,
    ecmascript_lines: bool,
}

impl SourceFile {
    pub fn new(name: impl Into<String>, src: impl Into<String>) -> SourceFile {
        let name = name.into();
        let src = src.into();
        let line_starts = compute_line_starts(&src);
        SourceFile {
            name,
            src,
            index: PositionIndex {
                starts: line_starts,
                ..PositionIndex::default()
            },
            ecmascript_lines: false,
        }
    }

    /// Source snapshot for ECMAScript diagnostics. Recognizes LF, CRLF, CR, U+2028 and U+2029.
    /// Ordinary `new` retains its existing LF line model for other languages and protocols.
    pub fn new_ecmascript(name: impl Into<String>, src: impl Into<String>) -> SourceFile {
        let src = src.into();
        SourceFile {
            name: name.into(),
            index: PositionIndex::ecmascript(&src),
            src,
            ecmascript_lines: true,
        }
    }

    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[inline]
    pub fn src(&self) -> &str {
        &self.src
    }

    #[inline]
    pub fn len(&self) -> u32 {
        self.src.len() as u32
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.src.is_empty()
    }

    /// 行数（至少 1）。
    #[inline]
    pub fn line_count(&self) -> u32 {
        self.index.starts.len() as u32
    }

    /// 字节偏移 → 0 基行号。二分查找，O(log n)。
    fn line_index(&self, offset: u32) -> usize {
        self.index.line(offset)
    }

    /// 字节偏移 → 1 基行列（column 按字符计）。越界 offset 被夹取到文件末尾。
    pub fn location(&self, offset: u32) -> LineCol {
        let offset = self.src.floor_char_boundary(offset as usize);
        let line_idx = self.line_index(offset as u32);
        let (base, tail) = self.index.prefix(&self.src, line_idx, offset);
        let column = base.scalars + tail.chars().count() as u32 + 1;
        LineCol {
            line: line_idx as u32 + 1,
            column,
        }
    }

    /// 字节偏移 → **0 基行 + 0 基 UTF-16 列**（Source Map V3 的坐标口径）。
    ///
    /// 与 [`SourceFile::location`] 的区别：后者是给人看的诊断坐标（1 基、按 Unicode 字符计），
    /// 而 sourcemap 规范要求 0 基且列按 **UTF-16 码元**计——BMP 外字符（emoji、部分 CJK 扩展）
    /// 占 2 个码元，若按字符计会与浏览器的解码结果差位。
    pub fn location0_utf16(&self, offset: u32) -> (u32, u32) {
        self.index.location0_utf16(&self.src, offset)
    }

    /// Zero-based UTF-16 line/column to a byte offset, clamped to the selected line.
    ///
    /// This is the inverse needed by LSP incremental edits. A column that falls in the middle of a
    /// surrogate pair is clamped to the start of that scalar value rather than splitting UTF-8.
    pub fn offset0_utf16(&self, line: u32, column: u32) -> u32 {
        let line_index = (line as usize).min(self.index.starts.len().saturating_sub(1));
        let range = self.index.range(&self.src, line_index);
        let line_end = range.end;
        let mut units = 0;
        let mut offset = range.start;
        if range.len() > STRIDE {
            let points = self.index.checkpoints(&self.src);
            let end = points.partition_point(|p| {
                (p.byte as usize) < range.start
                    || ((p.byte as usize) < line_end && p.utf16 <= column)
            });
            let Some(point) = points[..end]
                .last()
                .filter(|p| (p.byte as usize) >= range.start)
            else {
                return range.start as u32 + column.min(range.len() as u32);
            };
            offset = point.byte as usize;
            units = point.utf16;
        }
        for ch in self.src[offset..line_end].chars() {
            let next = units + ch.len_utf16() as u32;
            if next > column {
                break;
            }
            units = next;
            offset += ch.len_utf8();
        }
        offset.min(line_end) as u32
    }

    /// 取某一行（0 基）的文本，不含行尾换行符。
    pub fn line_text(&self, line_index: usize) -> &str {
        let start = self.index.starts[line_index] as usize;
        let end = if line_index + 1 < self.index.starts.len() {
            self.index.starts[line_index + 1] as usize
        } else {
            self.src.len()
        };
        if self.ecmascript_lines {
            self.src[start..end].trim_end_matches(['\n', '\r', '\u{2028}', '\u{2029}'])
        } else {
            self.src[start..end].trim_end_matches(['\n', '\r'])
        }
    }

    /// 某一行（0 基）行首的字节偏移。
    #[inline]
    pub fn line_start(&self, line_index: usize) -> u32 {
        self.index.starts[line_index]
    }

    /// 取一个 span 覆盖的行区间（0 基，闭区间）。
    pub fn line_range(&self, span: Span) -> (usize, usize) {
        let lo = self.line_index(span.lo);
        let hi = self.line_index(span.hi.max(span.lo).min(self.len()));
        (lo, hi)
    }
}

fn compute_line_starts(src: &str) -> Vec<u32> {
    let mut starts = Vec::with_capacity(src.len() / 32 + 1);
    starts.push(0);
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i as u32 + 1);
        }
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ecma_line_starts_use_byte_offsets_and_treat_crlf_as_one_break() {
        let src = "😀a\r\nβ\r日\n😀\u{2028}x\u{2029}a\r";
        let index = EcmaPositions::new(src);
        let mut start = 0;
        for (byte, ch) in src.char_indices() {
            assert_eq!(index.line_start_at(byte as u32), start);
            if ecma_line_break(src, byte, ch, false) {
                start = (byte + ch.len_utf8()) as u32;
            }
        }
        assert_eq!(index.line_start_at(src.len() as u32), start);
    }

    #[test]
    fn streaming_and_indexed_coordinates_agree_at_every_byte_boundary() {
        let src = "😀a\r\nβ\r日\n😀\u{2028}x\u{2029}a\r";
        let index = EcmaPositions::new(src);
        let mut pos = (0, 0);
        for (byte, ch) in src.char_indices() {
            let end = byte + ch.len_utf8();
            pos = advance_ecma_utf16(pos, &src[byte..end], src[end..].starts_with('\n'));
            assert_eq!(index.location0_utf16(end as u32), pos);
        }
        assert_eq!(pos, (6, 0));
    }

    #[test]
    fn indexed_long_lines_match_scalar_and_utf16_reference() {
        let lines = [
            "abc😀中".repeat(127),
            "x".repeat(2048),
            "🦀".repeat(256),
            format!("{}é", "a".repeat(127)),
            "a😀b".to_string(),
            "".to_string(),
        ];
        let endings = ["\r", "\r\n", "\n", "\u{2028}", "\u{2029}", ""];
        let src = lines
            .iter()
            .zip(endings)
            .map(|(s, end)| format!("{s}{end}"))
            .collect::<String>();
        let file = SourceFile::new_ecmascript("input.tsx", &src);
        let borrowed = EcmaPositions::new(&src);
        let mut start = 0;
        assert_eq!(file.line_count() as usize, lines.len());
        for (line, (text, end)) in lines.iter().zip(endings).enumerate() {
            assert_eq!(file.line_text(line), text);
            let mut column = 0;
            for (idx, (byte, ch)) in text.char_indices().enumerate() {
                let offset = (start + byte) as u32;
                let expected = (line as u32, column);
                assert_eq!(file.location0_utf16(offset), expected);
                assert_eq!(borrowed.location0_utf16(offset), expected);
                assert_eq!(file.location(offset).column, idx as u32 + 1);
                assert_eq!(file.offset0_utf16(line as u32, column), offset);
                if ch.len_utf16() == 2 {
                    assert_eq!(file.offset0_utf16(line as u32, column + 1), offset);
                }
                column += ch.len_utf16() as u32;
            }
            assert_eq!(
                file.location0_utf16((start + text.len()) as u32),
                (line as u32, column)
            );
            start += text.len() + end.len();
        }
        // Generic diagnostics keep the LF-only protocol.
        assert_eq!(SourceFile::new("input.txt", &src).line_count(), 3);
        assert_eq!(borrowed.location0_utf16(u32::MAX), (5, 0));
    }

    #[test]
    fn indexed_columns_bound_repeated_single_line_work() {
        for count in [1024, 2048, 4096] {
            let src = "😀<i/>".repeat(count);
            let positions = EcmaPositions::new(&src);
            let mut rescanned = 0;
            let mut baseline = 0;
            for i in (0..count).rev() {
                let offset = i * 8 + 4;
                let (_, suffix) = positions.index.prefix(&src, 0, offset);
                assert!(suffix.len() <= STRIDE);
                rescanned += suffix.len();
                baseline += offset;
                assert_eq!(
                    positions.location0_utf16(offset as u32),
                    (0, (i * 6 + 2) as u32)
                );
            }
            assert_eq!(baseline, 4 * count * count);
            assert!(positions.index.checkpoints(&src).len() <= src.len() / (STRIDE - 3) + 1);
            assert!(rescanned <= STRIDE * count);
            let ascii = "<i/>".repeat(count);
            let positions = EcmaPositions::new(&ascii);
            assert!(positions.index.checkpoints(&ascii).is_empty());
            assert!(positions.index.prefix(&ascii, 0, ascii.len()).1.is_empty());
        }
    }

    #[test]
    fn single_line() {
        let sf = SourceFile::new("a.js", "let x = 1;");
        assert_eq!(sf.line_count(), 1);
        assert_eq!(sf.location(0), LineCol { line: 1, column: 1 });
        assert_eq!(sf.location(4), LineCol { line: 1, column: 5 });
    }

    #[test]
    fn multi_line() {
        let sf = SourceFile::new("a.js", "aa\nbbb\ncccc");
        assert_eq!(sf.line_count(), 3);
        // 'b' 起始于偏移 3
        assert_eq!(sf.location(3), LineCol { line: 2, column: 1 });
        assert_eq!(sf.location(5), LineCol { line: 2, column: 3 });
        // 'c' 起始于偏移 7
        assert_eq!(sf.location(7), LineCol { line: 3, column: 1 });
        assert_eq!(sf.line_text(1), "bbb");
        assert_eq!(sf.line_text(2), "cccc");
    }

    #[test]
    fn unicode_column_counts_chars() {
        // "héllo"：é 是 2 字节；'l' 在字节 3，但列应为 3（字符计）
        let sf = SourceFile::new("a.js", "héllo");
        let l = sf.location(3); // 'l' 的字节偏移
        assert_eq!(l, LineCol { line: 1, column: 3 });
    }

    #[test]
    fn crlf_line_text_trimmed() {
        let sf = SourceFile::new("a.js", "x\r\ny");
        assert_eq!(sf.line_text(0), "x");
        assert_eq!(sf.line_text(1), "y");
    }

    #[test]
    fn location0_utf16_is_zero_based() {
        let sf = SourceFile::new("a.js", "aa\nbbb");
        // location 是 1 基，location0_utf16 是 0 基
        assert_eq!(sf.location(0), LineCol { line: 1, column: 1 });
        assert_eq!(sf.location0_utf16(0), (0, 0));
        // 'b' 起始于偏移 3 → 第 2 行（0 基 1）第 1 列（0 基 0）
        assert_eq!(sf.location0_utf16(3), (1, 0));
        assert_eq!(sf.location0_utf16(5), (1, 2));
    }

    #[test]
    fn location0_utf16_counts_code_units_not_chars() {
        // "é" 是 1 个字符 / 1 个 UTF-16 码元 / 2 字节
        let sf = SourceFile::new("a.js", "héllo");
        assert_eq!(sf.location0_utf16(3), (0, 2)); // 'l' 前有 h,é = 2 码元

        // "𝒳"（U+1D4B3）是 1 个字符 / **2 个 UTF-16 码元** / 4 字节。
        // location 按字符计得 1，location0_utf16 须得 2——这正是浏览器的口径。
        let sf2 = SourceFile::new("a.js", "𝒳x");
        assert_eq!(sf2.location(4).column, 2); // 1 基字符列
        assert_eq!(sf2.location0_utf16(4), (0, 2)); // 0 基 UTF-16 列
        assert_eq!(sf2.offset0_utf16(0, 2), 4);
        assert_eq!(sf2.offset0_utf16(0, 1), 0);
    }

    #[test]
    fn offset0_utf16_clamps_lines_and_columns() {
        let sf = SourceFile::new("a.js", "ab\r\n中文");
        assert_eq!(sf.offset0_utf16(0, 1), 1);
        assert_eq!(sf.offset0_utf16(0, 99), 4);
        assert_eq!(sf.offset0_utf16(1, 1), 7);
        assert_eq!(sf.offset0_utf16(99, 99), sf.len());
    }

    #[test]
    fn span_line_range() {
        let sf = SourceFile::new("a.js", "l1\nl2\nl3\nl4");
        // 覆盖 l2..l3
        let span = Span::new(3, 8);
        assert_eq!(sf.line_range(span), (1, 2));
    }
}
