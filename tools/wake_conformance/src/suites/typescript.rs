use super::*;
use std::collections::{HashMap, HashSet};

// Never infer syntactic validity from tsc's exit status. Only use known
// parser diagnostics or unambiguous type/binding errors from the reference.
fn expected(errors: &str) -> Option<bool> {
    let mut type_only = true;
    let mut found = false;
    for line in errors.lines().take_while(|l| !l.starts_with("====")) {
        if line.trim().is_empty() {
            continue;
        }
        let (_, suffix) = line.split_once(": error TS")?;
        let code = suffix.split_once(':')?.0.parse::<u32>().ok()?;
        found = true;
        match code {
            1002 | 1003 | 1005 | 1009 | 1010 | 1109 | 1110 | 1126 | 1127 | 1128 | 1131 | 1134
            | 1135 | 1136 | 1146 | 1160 | 1161 | 1381 | 1382 | 17002 | 17008 | 17014 | 17015 => {
                return Some(true);
            }
            2304 | 2307 | 2322 | 2339 | 2345 | 2344 | 2353 | 2367 | 2454 | 2551 | 2552 | 2554
            | 2741 | 7006 | 7053 => (),
            _ => type_only = false,
        }
    }
    (found && type_only).then_some(false)
}
// The tsc fixture harness strips leading compiler directives before scanning a hashbang.
fn fixture_source(text: String) -> String {
    let mut remaining = text.as_str();
    while remaining.trim_start().starts_with("// @") {
        let Some((_, rest)) = remaining.split_once('\n') else {
            break;
        };
        remaining = rest;
    }
    if remaining.starts_with("#!") && remaining.len() != text.len() {
        remaining.to_owned()
    } else {
        text
    }
}

fn suite(root: &Path, dir: &str) -> Vec<Case> {
    let cases = root.join("tests/cases");
    let refs = root.join("baselines/reference").join(dir);
    let mut known: HashMap<String, HashSet<String>> = HashMap::new();
    for f in fs::read_dir(&refs).unwrap() {
        let name = f.unwrap().file_name().into_string().unwrap();
        for suffix in [".js", ".symbols", ".types", ".errors.txt"] {
            if let Some(stem) = name.strip_suffix(suffix) {
                let base = stem.split_once('(').map_or(stem, |(base, _)| base);
                known
                    .entry(base.to_owned())
                    .or_default()
                    .insert(stem.to_owned());
            }
        }
    }
    let inputs = files(&cases.join(dir));
    let mut names = HashMap::new();
    for p in &inputs {
        *names.entry(p.file_stem().unwrap().to_owned()).or_insert(0) += 1;
    }
    inputs
        .iter()
        .map(|p| {
            let name = id(&cases, p);
            let stem = p.file_stem().unwrap().to_str().unwrap();
            let skip = |s| Case::skip(&name, s);
            if names[p.file_stem().unwrap()] != 1 {
                return skip("ambiguous-reference");
            }
            let Ok(src) = fs::read_to_string(p) else {
                return skip("encoding");
            };
            if src.lines().any(|l| {
                l.trim_start_matches(['\u{feff}', ' ', '\t', '/'])
                    .to_ascii_lowercase()
                    .starts_with("@filename:")
            }) {
                return skip("virtual-files");
            }
            let Some(variants) = known.get(stem) else {
                return skip("no-reference");
            };
            // Only use a target matrix when all expected syntactic outcomes agree.
            let mut outcomes = HashSet::new();
            for variant in variants {
                let errors = refs.join(format!("{variant}.errors.txt"));
                let outcome = if errors.exists() {
                    expected(&fs::read_to_string(errors).unwrap())
                } else {
                    Some(false)
                };
                outcomes.insert(outcome);
            }
            if outcomes.contains(&None) {
                return skip("unclassified-diagnostics");
            }
            if outcomes.len() != 1 {
                return skip("ambiguous-reference");
            }
            let negative = outcomes.contains(&Some(true));
            let kind = match p.extension().and_then(|s| s.to_str()) {
                Some("ts") => SourceType::TypeScript,
                Some("tsx") => SourceType::Tsx,
                Some("js") => SourceType::Script,
                _ => return skip("unsupported-extension"),
            };
            let commonjs = src
                .lines()
                .map(str::trim)
                .take_while(|l| l.is_empty() || l.starts_with("//"))
                .filter_map(|l| {
                    l.strip_prefix("//")?
                        .trim()
                        .strip_prefix('@')?
                        .split_once(':')
                })
                .any(|(key, value)| {
                    key.trim().eq_ignore_ascii_case("module")
                        && value.trim().eq_ignore_ascii_case("commonjs")
                });
            let mut case = Case::new(&name, fixture_source(src), kind, negative);
            case.syntax.legacy_import_call = kind.is_typescript() && commonjs;
            case.syntax.allow_await_identifier = kind.is_typescript();
            case
        })
        .collect()
}
pub(super) fn collect(root: &Path) -> Vec<Case> {
    ["compiler", "conformance"]
        .into_iter()
        .flat_map(|dir| suite(root, dir))
        .collect()
}
#[test]
fn type_errors_are_not_syntax_errors() {
    assert_eq!(
        expected("a.ts(1,1): error TS2322: type mismatch"),
        Some(false)
    );
    assert_eq!(
        expected("a.ts(1,1): error TS1005: token expected"),
        Some(true)
    );
    assert_eq!(expected("a.ts(1,1): error TS9999: unknown"), None);
}

#[test]
fn hashbang_only_moves_past_fixture_directives() {
    assert_eq!(
        fixture_source("// @target: es2015\r\n#!/bin/js\nx()".into()),
        "#!/bin/js\nx()"
    );
    let ordinary = "// user comment\n#!/bin/js";
    assert_eq!(fixture_source(ordinary.into()), ordinary);
}
