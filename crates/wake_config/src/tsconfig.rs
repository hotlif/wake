//! Limited JSONC compiler settings shared by build and dev.
use super::{ConfigError, TypeScript};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wake_common::{JsxMode, ScriptOptions, fs::normalize};

#[derive(Deserialize)]
#[serde(untagged)]
enum Bases {
    One(String),
    Many(Vec<String>),
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Project {
    extends: Option<Bases>,
    #[serde(skip)]
    inherited_configs: Vec<PathBuf>,
    files: Option<Vec<PathBuf>>,
    include: Option<Vec<PathBuf>>,
    exclude: Option<Vec<PathBuf>>,
    compiler_options: serde_json::Map<String, serde_json::Value>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Options {
    paths: BTreeMap<String, Vec<String>>,
    no_check: bool,
    erasable_syntax_only: bool,
    strict: bool,
    no_implicit_any: Option<bool>,
    strict_null_checks: Option<bool>,
    jsx: Option<String>,
    jsx_import_source: Option<String>,
    jsx_factory: Option<String>,
    jsx_fragment_factory: Option<String>,
}

pub fn load(root: &Path) -> Result<TypeScript, ConfigError> {
    let path = root.join("tsconfig.json");
    let mut merged = Project::default();
    let mut paths_root = root.to_path_buf();
    read_project(&path, &mut Vec::new(), &mut merged, &mut paths_root)?;
    resolve(merged, &paths_root).map_err(|message| ConfigError::Parse(path, message))
}

// Merge explicit keys only. Applying defaults before inheritance would lose false overrides.
fn read_project(
    path: &Path,
    stack: &mut Vec<PathBuf>,
    merged: &mut Project,
    paths_root: &mut PathBuf,
) -> Result<(), ConfigError> {
    let input = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if stack.is_empty() && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(ConfigError::Io(path.into(), e.to_string())),
    };
    let project = decode(&input).map_err(|e| ConfigError::Parse(path.into(), e))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    if let Some(bases) = project.extends {
        if stack.iter().any(|p| p == path) || stack.len() >= 64 {
            return Err(ConfigError::Parse(
                path.into(),
                "cyclic or too deep tsconfig extends".into(),
            ));
        }
        stack.push(path.into());
        let names = match bases {
            Bases::One(s) => vec![s],
            Bases::Many(v) => v,
        };
        for name in names {
            let mut base = normalize(&dir.join(&name));
            if !name.starts_with('.') && !Path::new(&name).is_absolute() {
                base = dir
                    .ancestors()
                    .map(|d| d.join("node_modules").join(&name))
                    .find(|p| p.exists() || p.with_extension("json").is_file())
                    .ok_or_else(|| {
                        ConfigError::Parse(
                            path.into(),
                            format!("cannot resolve tsconfig base {name}"),
                        )
                    })?;
            }
            if base.is_dir() {
                base.push("tsconfig.json");
            } else if !base.is_file() && base.extension().is_none_or(|ext| ext != "json") {
                base.as_mut_os_string().push(".json");
            }
            if merged.inherited_configs.len() >= 1024 {
                return Err(ConfigError::Parse(
                    path.into(),
                    "too many extended configurations".into(),
                ));
            }
            merged.inherited_configs.push(base.clone());
            read_project(&base, stack, merged, paths_root)?;
        }
        stack.pop();
    }
    // Child file lists replace the entire inherited list, including explicit [].
    for (list, target) in [
        (project.files, &mut merged.files),
        (project.include, &mut merged.include),
        (project.exclude, &mut merged.exclude),
    ] {
        if let Some(items) = list {
            *target = Some(items.into_iter().map(|p| normalize(&dir.join(p))).collect());
        }
    }
    if project.compiler_options.contains_key("paths") {
        *paths_root = dir.to_path_buf();
    }
    merged.compiler_options.extend(project.compiler_options);
    Ok(())
}

fn decode(input: &str) -> Result<Project, String> {
    serde_json::from_slice(&jsonc(input)?).map_err(|e| e.to_string())
}

#[cfg(test)]
fn parse(input: &str) -> Result<TypeScript, String> {
    resolve(decode(input)?, Path::new("."))
}

fn resolve(project: Project, dir: &Path) -> Result<TypeScript, String> {
    let options: Options =
        serde_json::from_value(serde_json::Value::Object(project.compiler_options))
            .map_err(|e| e.to_string())?;
    let mut paths = Vec::new();
    for (pattern, targets) in options.paths {
        if let Some(prefix) = pattern.strip_suffix("/*")
            && !prefix.is_empty()
            && !prefix.contains('*')
            && let [target] = targets.as_slice()
            && let Some(folder) = target.strip_suffix("/*")
            && !folder.contains('*')
        {
            paths.push((prefix.to_owned(), normalize(&dir.join(folder))));
        }
    }
    let (jsx, development) = match options
        .jsx
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None => (JsxMode::Automatic, None),
        Some("react-jsx") => (JsxMode::Automatic, Some(false)),
        Some("react-jsxdev") => (JsxMode::Automatic, Some(true)),
        Some("react") => (JsxMode::Classic, Some(false)),
        Some("preserve" | "react-native") => (JsxMode::Preserve, Some(false)),
        Some(other) => return Err(format!("unsupported compilerOptions.jsx '{other}'")),
    };
    let jsx_import_source = options.jsx_import_source.unwrap_or_else(|| {
        if options.jsx.is_some() {
            "react".into()
        } else {
            "@crab-dev/aot-dom".into()
        }
    });
    if jsx_import_source.trim().is_empty() || jsx_import_source.trim() != jsx_import_source {
        return Err("invalid compilerOptions.jsxImportSource".into());
    }
    for name in [&options.jsx_factory, &options.jsx_fragment_factory]
        .into_iter()
        .flatten()
    {
        if !name.split('.').all(|part| {
            !part.is_empty()
                && part.chars().enumerate().all(|(i, c)| {
                    matches!(c, '_' | '$') || c.is_alphabetic() || (i > 0 && c.is_ascii_digit())
                })
        }) {
            return Err(format!("invalid JSX factory name '{name}'"));
        }
    }
    Ok(TypeScript {
        inherited_configs: project.inherited_configs,
        files: project.files.unwrap_or_default(),
        include: project.include.unwrap_or_default(),
        exclude: project.exclude.unwrap_or_default(),
        paths,
        jsx_import_source,
        script: ScriptOptions {
            jsx,
            development,
            no_check: options.no_check,
            erasable_syntax_only: options.erasable_syntax_only,
            strict_null_checks: options.strict_null_checks.unwrap_or(options.strict),
            no_implicit_any: options.no_implicit_any.unwrap_or(options.strict),
            factory: options.jsx_factory,
            fragment: options.jsx_fragment_factory,
        },
    })
}

// Blank trivia in place so serde diagnostics keep their original line/column.
fn jsonc(input: &str) -> Result<Vec<u8>, String> {
    let mut bytes = input.trim_start_matches('\u{feff}').as_bytes().to_vec();
    let mut i = 0;
    let mut comma = None;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                comma = None;
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    i += 1;
                    if c == b'"' {
                        break;
                    }
                    if c == b'\\' {
                        i += 1
                    }
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && !matches!(bytes[i], b'\r' | b'\n') {
                    bytes[i] = b' ';
                    i += 1
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i + 1 < bytes.len() && &bytes[i..i + 2] != b"*/" {
                    i += 1
                }
                if i + 1 >= bytes.len() {
                    return Err("unterminated tsconfig comment".into());
                }
                i += 2;
                for b in &mut bytes[start..i] {
                    if !matches!(*b, b'\r' | b'\n') {
                        *b = b' '
                    }
                }
            }
            b',' => {
                comma = Some(i);
                i += 1
            }
            b'}' | b']' => {
                if let Some(at) = comma.take() {
                    bytes[at] = b' '
                }
                i += 1
            }
            c => {
                if !c.is_ascii_whitespace() {
                    comma = None
                }
                i += 1
            }
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compiler_options_accept_jsonc_and_keep_defaults() {
        let default = parse("{}").unwrap();
        assert!(!default.script.no_check);
        let opts = parse(
            r#"{ // single line
    "compilerOptions":{"noCheck":true,"strict":true,"jsx":"react-jsxdev",
    "jsxImportSource":"pkg//x", /* block */ },}"#,
        )
        .unwrap();
        assert!(opts.script.no_check && opts.script.strict_null_checks);
        assert_eq!(opts.script.development, Some(true));
        assert_eq!(opts.jsx_import_source, "pkg//x");
        assert!(parse(r#"{"compilerOptions":{"noCheck":"false"}}"#).is_err());
        assert!(parse(r#"{"compilerOptions":{"jsx":"invalid"}}"#).is_err());
    }

    #[test]
    fn fixed_module_settings_do_not_affect_compilation_or_cache_identity() {
        let options = parse(r#"{"compilerOptions":{"target":"ES5","module":"CommonJS","moduleResolution":"Node","isolatedModules":false,"verbatimModuleSyntax":false,"useDefineForClassFields":false}}"#).unwrap();
        let defaults = parse("{}").unwrap();
        assert_eq!(options.script, defaults.script);
        assert_eq!(options.script.cache_key(), defaults.script.cache_key());
        assert!(parse(r#"{"compilerOptions":{"erasableSyntaxOnly":"true"}}"#).is_err());
    }
}
