use super::{
    DemoControl, DemoInfo, DocsError, DocsMode, relativize_api_sources, slash_path, title_case,
};
use regex::Regex;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Default)]
struct StaticDemoMeta {
    title: Option<String>,
    group: Option<String>,
    component: Option<String>,
    order: i32,
}

pub(super) fn compile_demos(
    root: &Path,
    source_dir: &Path,
    files: &[PathBuf],
    docs_mode: DocsMode,
) -> Result<Vec<DemoInfo>, DocsError> {
    let mut demos = Vec::new();
    for path in files {
        let source = fs::read_to_string(path)
            .map_err(|error| DocsError::Io(path.clone(), error.to_string()))?;
        let relative = path.strip_prefix(root).map_err(|_| {
            DocsError::InvalidConfig(format!("demo {} is outside project root", path.display()))
        })?;
        let source_relative = path.strip_prefix(source_dir).map_err(|_| {
            DocsError::InvalidConfig(format!(
                "demo {} is outside docs source_dir",
                path.display()
            ))
        })?;
        let id = slash_path(relative);
        let source_module = slash_path(relative.with_extension("source.tsx"));
        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("Demo")
            .trim_end_matches(".demo");
        let static_meta = extract_static_demo_meta(&source);
        let (derived_group, derived_component) = derive_demo_location(source_relative, stem);
        let mut warnings = Vec::new();
        if docs_mode == DocsMode::Components
            && static_demo_args(&source).is_some_and(|value| !is_json_literal(value))
        {
            warnings.push(format!(
                "{id}: meta.args contains a dynamic or non-JSON value; it will be ignored"
            ));
        }
        let controls = if docs_mode == DocsMode::Components {
            match wake_tsdoc::extract_demo_props(path) {
                Ok(Some(mut api)) => {
                    relativize_api_sources(root, &mut api);
                    warnings.extend(
                        api.warnings
                            .iter()
                            .map(|warning| format!("{id}: {warning}")),
                    );
                    api.props.iter().map(control_from_prop).collect()
                }
                Ok(None) => Vec::new(),
                Err(error) => {
                    warnings.push(format!("{id}: cannot infer demo props: {error}"));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        demos.push(DemoInfo {
            id: id.clone(),
            title: static_meta.title.unwrap_or_else(|| title_case(stem)),
            group: static_meta.group.unwrap_or(derived_group),
            component: static_meta.component.unwrap_or(derived_component),
            order: static_meta.order,
            controls,
            warnings,
            source,
            source_module,
            import_path: format!("@@wake/docs-project/{id}"),
        });
    }
    demos.sort_by(|left, right| {
        left.group
            .to_ascii_lowercase()
            .cmp(&right.group.to_ascii_lowercase())
            .then_with(|| {
                left.component
                    .to_ascii_lowercase()
                    .cmp(&right.component.to_ascii_lowercase())
            })
            .then_with(|| left.order.cmp(&right.order))
            .then_with(|| left.title.cmp(&right.title))
    });
    Ok(demos)
}

fn derive_demo_location(relative: &Path, stem: &str) -> (String, String) {
    let mut directories = relative
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|component| match component {
            Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .filter(|value| !value.eq_ignore_ascii_case("demos"))
        .map(title_case)
        .collect::<Vec<_>>();
    let component = directories.pop().unwrap_or_else(|| title_case(stem));
    let group = if directories.is_empty() {
        "Other".to_string()
    } else {
        directories.join(" / ")
    };
    (group, component)
}

fn extract_static_demo_meta(source: &str) -> StaticDemoMeta {
    let Some(body) = static_demo_meta_body(source) else {
        return StaticDemoMeta::default();
    };
    StaticDemoMeta {
        title: static_demo_string(body, "title"),
        group: static_demo_string(body, "group"),
        component: static_demo_string(body, "component"),
        order: static_demo_i32(body, "order").unwrap_or_default(),
    }
}

fn static_demo_meta_body(source: &str) -> Option<&str> {
    let pattern = Regex::new(r"(?s)export\s+const\s+meta\s*=\s*\{").expect("valid demo meta regex");
    let found = pattern.find(source)?;
    let open = found.end() - 1;
    let close = find_js_matching(source, open, '{', '}')?;
    Some(&source[open + 1..close])
}

fn static_demo_property<'a>(source: &'a str, key: &str) -> Option<&'a str> {
    let bytes = source.as_bytes();
    let mut start = 0usize;
    let mut offset = 0usize;
    let mut depths = [0usize; 3];
    let mut quote = None;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;

    while offset < bytes.len() {
        let byte = bytes[offset];
        let next = bytes.get(offset + 1).copied();
        if line_comment {
            line_comment = byte != b'\n';
            offset += 1;
            continue;
        }
        if block_comment {
            if byte == b'*' && next == Some(b'/') {
                block_comment = false;
                offset += 2;
            } else {
                offset += 1;
            }
            continue;
        }
        if let Some(active) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == active {
                quote = None;
            }
            offset += 1;
            continue;
        }

        match (byte, next) {
            (b'/', Some(b'/')) => {
                line_comment = true;
                offset += 2;
                continue;
            }
            (b'/', Some(b'*')) => {
                block_comment = true;
                offset += 2;
                continue;
            }
            _ => {}
        }
        match byte {
            b'"' | b'\'' | b'`' => quote = Some(byte),
            b'{' => depths[0] += 1,
            b'}' => depths[0] = depths[0].saturating_sub(1),
            b'[' => depths[1] += 1,
            b']' => depths[1] = depths[1].saturating_sub(1),
            b'(' => depths[2] += 1,
            b')' => depths[2] = depths[2].saturating_sub(1),
            b',' if depths == [0, 0, 0] => {
                if let Some(value) = static_demo_entry(&source[start..offset], key) {
                    return Some(value);
                }
                start = offset + 1;
            }
            _ => {}
        }
        offset += 1;
    }
    static_demo_entry(&source[start..], key)
}

fn static_demo_entry<'a>(entry: &'a str, key: &str) -> Option<&'a str> {
    let mut entry = entry.trim_start();
    loop {
        if let Some(comment) = entry.strip_prefix("//") {
            entry = comment.split_once('\n')?.1.trim_start();
        } else if let Some(comment) = entry.strip_prefix("/*") {
            entry = comment.split_once("*/")?.1.trim_start();
        } else {
            break;
        }
    }
    entry
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix(':')
        .map(str::trim)
}

fn static_demo_string(source: &str, key: &str) -> Option<String> {
    let value = static_demo_property(source, key)?;
    if value.starts_with('"') && value.ends_with('"') {
        serde_json::from_str(value).ok()
    } else if value.starts_with('\'') && value.ends_with('\'') && value.len() >= 2 {
        Some(
            value[1..value.len() - 1]
                .replace("\\'", "'")
                .replace("\\\\", "\\"),
        )
    } else {
        None
    }
}

fn static_demo_i32(source: &str, key: &str) -> Option<i32> {
    static_demo_property(source, key)?.parse().ok()
}

fn static_demo_args(source: &str) -> Option<&str> {
    let body = static_demo_meta_body(source)?;
    static_demo_property(body, "args")
}

fn is_json_literal(source: &str) -> bool {
    let mut parser = JsonLiteralParser { source, offset: 0 };
    parser.value() && {
        parser.trivia();
        parser.offset == source.len()
    }
}

struct JsonLiteralParser<'a> {
    source: &'a str,
    offset: usize,
}

impl JsonLiteralParser<'_> {
    fn value(&mut self) -> bool {
        self.trivia();
        match self.peek() {
            Some('{') => self.object(),
            Some('[') => self.array(),
            Some('"' | '\'') => self.string(),
            Some('-' | '0'..='9') => self.number(),
            Some(_) => ["true", "false", "null"]
                .into_iter()
                .any(|keyword| self.keyword(keyword)),
            None => false,
        }
    }

    fn object(&mut self) -> bool {
        self.bump();
        self.trivia();
        if self.consume('}') {
            return true;
        }
        loop {
            self.trivia();
            if matches!(self.peek(), Some('"' | '\'')) {
                if !self.string() {
                    return false;
                }
            } else if !self.identifier() {
                return false;
            }
            self.trivia();
            if !self.consume(':') || !self.value() {
                return false;
            }
            self.trivia();
            if self.consume('}') {
                return true;
            }
            if !self.consume(',') {
                return false;
            }
            self.trivia();
            if self.consume('}') {
                return true;
            }
        }
    }

    fn array(&mut self) -> bool {
        self.bump();
        self.trivia();
        if self.consume(']') {
            return true;
        }
        loop {
            if !self.value() {
                return false;
            }
            self.trivia();
            if self.consume(']') {
                return true;
            }
            if !self.consume(',') {
                return false;
            }
            self.trivia();
            if self.consume(']') {
                return true;
            }
        }
    }

    fn string(&mut self) -> bool {
        let Some(quote @ ('"' | '\'')) = self.bump() else {
            return false;
        };
        let mut escaped = false;
        while let Some(character) = self.bump() {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == quote {
                return true;
            }
        }
        false
    }

    fn number(&mut self) -> bool {
        let start = self.offset;
        while self.peek().is_some_and(|character| {
            character.is_ascii_digit() || matches!(character, '-' | '+' | '.' | 'e' | 'E')
        }) {
            self.bump();
        }
        self.source[start..self.offset].parse::<f64>().is_ok()
    }

    fn keyword(&mut self, keyword: &str) -> bool {
        if self.source[self.offset..].starts_with(keyword) {
            self.offset += keyword.len();
            true
        } else {
            false
        }
    }

    fn identifier(&mut self) -> bool {
        let Some(first) = self.peek() else {
            return false;
        };
        if !first.is_ascii_alphabetic() && !matches!(first, '_' | '$') {
            return false;
        }
        self.bump();
        while self.peek().is_some_and(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '$')
        }) {
            self.bump();
        }
        true
    }

    fn trivia(&mut self) {
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.bump();
            }
            if self.source[self.offset..].starts_with("//") {
                self.offset += 2;
                while self.peek().is_some_and(|character| character != '\n') {
                    self.bump();
                }
            } else if self.source[self.offset..].starts_with("/*") {
                let Some(end) = self.source[self.offset + 2..].find("*/") else {
                    self.offset = self.source.len();
                    return;
                };
                self.offset += end + 4;
            } else {
                return;
            }
        }
    }

    fn consume(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn peek(&self) -> Option<char> {
        self.source[self.offset..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.offset += character.len_utf8();
        Some(character)
    }
}
fn find_js_matching(source: &str, open: usize, open_char: char, close_char: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (offset, character) in source[open..].char_indices() {
        if let Some(active) = quote {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == active {
                quote = None;
            }
            continue;
        }
        if matches!(character, '\'' | '"') || character == '\u{60}' {
            quote = Some(character);
        } else if character == open_char {
            depth += 1;
        } else if character == close_char {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(open + offset);
            }
        }
    }
    None
}
fn control_from_prop(prop: &wake_tsdoc::ApiProp) -> DemoControl {
    let type_text = prop.type_text.trim();
    let options = literal_union_options(type_text);
    let kind = if !options.is_empty() {
        "select"
    } else if type_text == "boolean" {
        "boolean"
    } else if type_text == "string" {
        "string"
    } else if type_text == "number" {
        "number"
    } else if type_text.starts_with('{')
        || type_text.starts_with('[')
        || type_text.ends_with("[]")
        || type_text.starts_with("Array<")
        || type_text.starts_with("ReadonlyArray<")
        || type_text.starts_with("Record<")
    {
        "json"
    } else {
        "readonly"
    };
    DemoControl {
        name: prop.name.clone(),
        type_text: prop.type_text.clone(),
        kind: kind.to_string(),
        required: prop.required,
        description: prop.description.clone(),
        default_value: prop
            .default_value
            .as_deref()
            .and_then(parse_static_json_value),
        deprecated: prop.deprecated.clone(),
        options,
    }
}

fn literal_union_options(type_text: &str) -> Vec<serde_json::Value> {
    let parts = type_text.split('|').map(str::trim).collect::<Vec<_>>();
    if parts.len() < 2 {
        return Vec::new();
    }
    let literal_parts = parts
        .iter()
        .copied()
        .filter(|part| *part != "undefined" && *part != "null")
        .collect::<Vec<_>>();
    let options = literal_parts
        .iter()
        .filter_map(|part| parse_static_json_value(part))
        .collect::<Vec<_>>();
    if options.len() == literal_parts.len() {
        options
    } else {
        Vec::new()
    }
}

fn parse_static_json_value(value: &str) -> Option<serde_json::Value> {
    let value = value.trim();
    if value == "undefined" {
        return None;
    }
    if value.starts_with('\'') && value.ends_with('\'') && value.len() >= 2 {
        return Some(serde_json::Value::String(
            value[1..value.len() - 1]
                .replace("\\'", "'")
                .replace("\\\\", "\\"),
        ));
    }
    serde_json::from_str(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_metadata_only_reads_top_level_overrides() {
        let source = r#"
            export const meta = {
                args: { group: "Nested", component: "Nested", order: 99 },
                // Only these top-level values describe the catalog entry.
                group: "Actions",
                component: "Button",
                order: 3,
            };
        "#;

        let meta = extract_static_demo_meta(source);
        assert_eq!(meta.group.as_deref(), Some("Actions"));
        assert_eq!(meta.component.as_deref(), Some("Button"));
        assert_eq!(meta.order, 3);
        assert_eq!(
            static_demo_args(source),
            Some(r#"{ group: "Nested", component: "Nested", order: 99 }"#)
        );
    }
}
