use super::{OnceLock, js_braced};
use regex::Regex;
use std::collections::BTreeSet;

pub(super) fn render_code_block(language: Option<&str>, meta: Option<&str>, code: &str) -> String {
    let language = normalize_code_language(language.unwrap_or("text"));
    let line_count = code.lines().count().max(1);
    let highlighted_lines = code_highlighted_lines(meta, line_count);
    let content = render_highlighted_code_lines(code, &language, &highlighted_lines);
    let title = code_title(meta)
        .map(|title| format!(" title={}", js_braced(&title)))
        .unwrap_or_default();
    format!(
        "<CodeBlock language={} code={}{title}>{content}</CodeBlock>",
        js_braced(&language),
        js_braced(code)
    )
}

pub(super) fn render_highlighted_code_lines(
    code: &str,
    language: &str,
    highlighted_lines: &BTreeSet<usize>,
) -> String {
    let lines = highlight_code(code, language);
    let mut content = String::new();
    for (index, line) in lines.iter().enumerate() {
        let number = index + 1;
        let class = if highlighted_lines.contains(&number) {
            "code-line is-highlighted"
        } else {
            "code-line"
        };
        content.push_str(&format!(
            "<span className=\"{class}\" data-line={{{number}}}>{line}</span>"
        ));
    }
    content
}

pub(super) fn normalize_code_language(language: &str) -> String {
    match language.trim().to_ascii_lowercase().as_str() {
        "js" => "javascript",
        "ts" => "typescript",
        "sh" | "shell" | "zsh" => "bash",
        "ps1" | "pwsh" => "powershell",
        "rs" => "rust",
        "py" => "python",
        "md" => "markdown",
        "yml" => "yaml",
        "htm" | "xml" => "html",
        "" => "text",
        value => value,
    }
    .to_string()
}

pub(super) fn highlight_code(code: &str, language: &str) -> Vec<String> {
    let mut lines = vec![String::new()];
    if !supports_code_highlighting(language) {
        push_code_segment(&mut lines, None, code);
        return lines;
    }
    let pattern = code_token_pattern(language);
    let mut cursor = 0;
    for matched in pattern.find_iter(code) {
        push_code_segment(&mut lines, None, &code[cursor..matched.start()]);
        let kind = classify_code_token(
            language,
            code,
            matched.start(),
            matched.end(),
            matched.as_str(),
        );
        push_code_segment(&mut lines, kind, matched.as_str());
        cursor = matched.end();
    }
    push_code_segment(&mut lines, None, &code[cursor..]);
    lines
}

fn push_code_segment(lines: &mut Vec<String>, kind: Option<&str>, value: &str) {
    for (index, part) in value.split('\n').enumerate() {
        if index > 0 {
            lines.push(String::new());
        }
        let part = part.strip_suffix('\r').unwrap_or(part);
        if part.is_empty() {
            continue;
        }
        let rendered = js_braced(part);
        if let Some(kind) = kind {
            lines.last_mut().expect("one code line").push_str(&format!(
                "<span className=\"syntax-{kind}\">{rendered}</span>"
            ));
        } else {
            lines.last_mut().expect("one code line").push_str(&rendered);
        }
    }
}

fn supports_code_highlighting(language: &str) -> bool {
    matches!(
        language,
        "javascript"
            | "typescript"
            | "jsx"
            | "tsx"
            | "rust"
            | "bash"
            | "python"
            | "powershell"
            | "sql"
            | "json"
            | "jsonc"
            | "toml"
            | "yaml"
            | "css"
            | "scss"
            | "html"
            | "mdx"
            | "markdown"
            | "c"
            | "cpp"
            | "java"
            | "go"
    )
}

fn code_token_pattern(language: &str) -> &'static Regex {
    static DEFAULT: OnceLock<Regex> = OnceLock::new();
    static HASH_COMMENT: OnceLock<Regex> = OnceLock::new();
    static MARKUP_COMMENT: OnceLock<Regex> = OnceLock::new();
    static SQL_COMMENT: OnceLock<Regex> = OnceLock::new();
    let (cache, extra_comment, template_literal) =
        if matches!(language, "bash" | "powershell" | "python" | "toml" | "yaml") {
            (&HASH_COMMENT, r"|#[^\n]*", r"|`(?:\\.|[^`\\])*`")
        } else if matches!(language, "html" | "mdx" | "markdown") {
            (&MARKUP_COMMENT, r"|(?s:<!--.*?-->)", "")
        } else if language == "sql" {
            (&SQL_COMMENT, r"|--[^\n]*", r"|`(?:\\.|[^`\\])*`")
        } else {
            (&DEFAULT, "", r"|`(?:\\.|[^`\\])*`")
        };
    cache.get_or_init(|| {
        Regex::new(&format!(
            r#"(?s:/\*.*?\*/)|//[^\n]*{extra_comment}|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'{template_literal}|#[0-9A-Fa-f]{{3,8}}\b|\b(?:0x[0-9A-Fa-f]+|\d+(?:\.\d+)?)\b|[A-Za-z_$][A-Za-z0-9_$-]*|[{{}}()\[\];,.<>:=+\-*/%!&|?~^@]+"#
        ))
        .expect("valid code token regex")
    })
}

fn classify_code_token<'a>(
    language: &str,
    code: &str,
    start: usize,
    end: usize,
    token: &'a str,
) -> Option<&'a str> {
    let hash_comments = matches!(language, "bash" | "powershell" | "python" | "toml" | "yaml");
    if token.starts_with("//")
        || token.starts_with("/*")
        || token.starts_with("<!--")
        || (language == "sql" && token.starts_with("--"))
        || (hash_comments && token.starts_with('#'))
    {
        return Some("comment");
    }
    let next = code[end..].chars().find(|value| !value.is_whitespace());
    let previous = code[..start]
        .chars()
        .rev()
        .find(|value| !value.is_whitespace());
    if token.starts_with('"') || token.starts_with(char::from(39u8)) || token.starts_with('`') {
        return Some(if next == Some(':') {
            "property"
        } else {
            "string"
        });
    }
    if token.starts_with('#')
        || token
            .chars()
            .next()
            .is_some_and(|value| value.is_ascii_digit())
    {
        return Some("number");
    }
    if token
        .chars()
        .next()
        .is_some_and(|value| value.is_ascii_alphabetic() || matches!(value, '_' | '$'))
    {
        if is_code_literal(token) {
            return Some("literal");
        }
        if is_code_keyword(language, token) {
            return Some("keyword");
        }
        if is_builtin_type(token) || token.chars().next().is_some_and(char::is_uppercase) {
            return Some("type");
        }
        if token.starts_with('$') {
            return Some("variable");
        }
        if next == Some('(') {
            return Some("function");
        }
        if previous == Some('.')
            || next == Some(':')
            || (matches!(
                language,
                "html" | "mdx" | "json" | "jsonc" | "toml" | "yaml" | "css" | "scss"
            ) && next == Some('='))
        {
            return Some("property");
        }
        return None;
    }
    if token.chars().any(|value| "=+-*/%!&|?~^<>".contains(value)) {
        Some("operator")
    } else {
        Some("punctuation")
    }
}

fn is_code_literal(value: &str) -> bool {
    matches!(
        value,
        "true" | "false" | "null" | "undefined" | "None" | "Some" | "Ok" | "Err"
    )
}

fn is_builtin_type(value: &str) -> bool {
    matches!(
        value,
        "any"
            | "boolean"
            | "never"
            | "number"
            | "object"
            | "string"
            | "symbol"
            | "unknown"
            | "void"
            | "bool"
            | "char"
            | "str"
            | "String"
            | "usize"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "f32"
            | "f64"
    )
}

fn is_code_keyword(language: &str, value: &str) -> bool {
    match language {
        "javascript" | "typescript" | "jsx" | "tsx" | "mdx" => matches!(
            value,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "declare"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "get"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "infer"
                | "instanceof"
                | "interface"
                | "is"
                | "keyof"
                | "let"
                | "namespace"
                | "new"
                | "of"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "satisfies"
                | "set"
                | "static"
                | "super"
                | "switch"
                | "throw"
                | "try"
                | "type"
                | "typeof"
                | "var"
                | "while"
                | "with"
                | "yield"
        ),
        "rust" => matches!(
            value,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "Self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        "bash" => matches!(
            value,
            "case"
                | "do"
                | "done"
                | "elif"
                | "else"
                | "esac"
                | "fi"
                | "for"
                | "function"
                | "if"
                | "in"
                | "select"
                | "then"
                | "time"
                | "until"
                | "while"
        ),
        "python" => matches!(
            value,
            "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "while"
                | "with"
                | "yield"
        ),
        "powershell" => matches!(
            value.to_ascii_lowercase().as_str(),
            "begin"
                | "break"
                | "catch"
                | "class"
                | "continue"
                | "data"
                | "do"
                | "dynamicparam"
                | "else"
                | "elseif"
                | "end"
                | "enum"
                | "filter"
                | "finally"
                | "for"
                | "foreach"
                | "from"
                | "function"
                | "if"
                | "in"
                | "param"
                | "process"
                | "return"
                | "switch"
                | "throw"
                | "trap"
                | "try"
                | "until"
                | "using"
                | "while"
        ),
        "sql" => matches!(
            value.to_ascii_lowercase().as_str(),
            "alter"
                | "and"
                | "as"
                | "asc"
                | "begin"
                | "by"
                | "case"
                | "create"
                | "delete"
                | "desc"
                | "distinct"
                | "drop"
                | "else"
                | "end"
                | "from"
                | "group"
                | "having"
                | "in"
                | "insert"
                | "into"
                | "is"
                | "join"
                | "limit"
                | "not"
                | "null"
                | "on"
                | "or"
                | "order"
                | "select"
                | "set"
                | "table"
                | "then"
                | "union"
                | "update"
                | "values"
                | "when"
                | "where"
        ),
        "c" | "cpp" | "java" | "go" => matches!(
            value,
            "break"
                | "case"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "do"
                | "else"
                | "extends"
                | "final"
                | "for"
                | "func"
                | "goto"
                | "if"
                | "implements"
                | "import"
                | "interface"
                | "new"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "static"
                | "struct"
                | "switch"
                | "throw"
                | "throws"
                | "try"
                | "typedef"
                | "var"
                | "while"
        ),
        _ => false,
    }
}

pub(super) fn code_highlighted_lines(meta: Option<&str>, maximum: usize) -> BTreeSet<usize> {
    let mut lines = BTreeSet::new();
    let Some(meta) = meta else {
        return lines;
    };
    let pattern = Regex::new(r"\{([0-9,\-\s]+)\}").expect("valid line metadata regex");
    let Some(captures) = pattern.captures(meta) else {
        return lines;
    };
    for part in captures[1].split(',').map(str::trim) {
        if let Some((start, end)) = part.split_once('-') {
            if let (Ok(start), Ok(end)) =
                (start.trim().parse::<usize>(), end.trim().parse::<usize>())
            {
                let start = start.max(1).min(maximum);
                let end = end.max(1).min(maximum);
                if start <= end {
                    lines.extend(start..=end);
                }
            }
        } else if let Ok(line) = part.parse::<usize>()
            && (1..=maximum).contains(&line)
        {
            lines.insert(line);
        }
    }
    lines
}

fn code_title(meta: Option<&str>) -> Option<String> {
    let meta = meta?;
    let double = Regex::new(r#"title\s*=\s*"([^"]+)""#).expect("valid title regex");
    if let Some(captures) = double.captures(meta) {
        return Some(captures[1].to_string());
    }
    let single = Regex::new(r"title\s*=\s*'([^']+)'").expect("valid title regex");
    single
        .captures(meta)
        .map(|captures| captures[1].to_string())
}
