use super::*;

#[test]
fn stack_frames_parse_windows_file_urls_async_frames_and_unicode() {
    assert_eq!(
        parse_stack_frame(r"    at async load (C:\Wake Project\src\🦀.test.tsx:12:34)"),
        Some(StackFramePosition {
            source: r"C:\Wake Project\src\🦀.test.tsx".to_string(),
            line: 12,
            column: 34,
        })
    );
    assert_eq!(
        parse_stack_frame("    at async file:///C:/Wake%20Project/src/%F0%9F%A6%80.test.tsx:12:34"),
        Some(StackFramePosition {
            source: "file:///C:/Wake%20Project/src/%F0%9F%A6%80.test.tsx".to_string(),
            line: 12,
            column: 34,
        })
    );
    let windows = normalize_stack_source(r"//?/C:\Wake Project\src\🦀.test.tsx").unwrap();
    let file_url =
        normalize_stack_source("file:///C:/Wake%20Project/src/%F0%9F%A6%80.test.tsx").unwrap();
    assert!(same_stack_source(&windows, &file_url));

    let stack = "Error: boom\n    at dependency (file:///C:/Wake/dependency.js:9:2)\n    at async file:///C:/Wake/suite.test.ts:4:9";
    let frames = stack
        .lines()
        .filter_map(parse_stack_frame)
        .collect::<Vec<_>>();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[1].line, 4);
    assert_eq!(frames[1].column, 9);
    assert!(parse_stack_frame("Error: at C:/Wake/suite.test.ts:4:9").is_none());
    assert!(parse_stack_frame("    at C:/Wake/suite.test.ts:0:9").is_none());
    assert!(parse_stack_frame("    at C:/Wake/suite.test.ts:4:0").is_none());
    assert!(normalize_stack_source("file:///C:/Wake/%GG.ts").is_none());
}

#[test]
fn generated_stack_columns_are_strict_utf16_coordinates() {
    let lines = generated_script_lines("a🦀b\r\nnext");
    assert_eq!(
        lines,
        vec![
            GeneratedScriptLine {
                utf16_start: 0,
                utf16_end: 4,
            },
            GeneratedScriptLine {
                utf16_start: 6,
                utf16_end: 10,
            },
        ]
    );
}
