use super::*;
use std::collections::BTreeSet;

// Only the two flow lists (or indented sequences) used by this pinned revision.
fn list<'a>(meta: &'a str, key: &str) -> Vec<&'a str> {
    let mut lines = meta.lines();
    let Some(value) = lines.find_map(|l| l.strip_prefix(key)) else {
        return vec![];
    };
    if value.trim().is_empty() {
        return lines
            .map_while(|l| l.trim_start().strip_prefix("- "))
            .map(str::trim)
            .collect();
    }
    let value = value
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .expect("unknown Test262 list");
    value.split(',').map(str::trim).collect()
}
// These are feature cohorts, not a claim about a test's minimum parser version.
// Test262 does not assign an edition to every file.
fn edition(features: &[&str]) -> Option<u16> {
    features
        .iter()
        .filter_map(|feature| {
            Some(match *feature {
                "arrow-function"
                | "class"
                | "computed-property-names"
                | "const"
                | "default-parameters"
                | "destructuring-assignment"
                | "destructuring-binding"
                | "for-of"
                | "generators"
                | "let"
                | "new.target"
                | "rest-parameters"
                | "super"
                | "template" => 2015,
                "exponentiation" => 2016,
                "async-functions" => 2017,
                "async-iteration"
                | "object-rest"
                | "object-spread"
                | "regexp-dotall"
                | "regexp-lookbehind"
                | "regexp-named-groups"
                | "regexp-unicode-property-escapes" => 2018,
                "optional-catch-binding" | "json-superset" => 2019,
                "BigInt"
                | "coalesce-expression"
                | "dynamic-import"
                | "export-star-as-namespace-from-module"
                | "import.meta"
                | "optional-chaining" => 2020,
                "logical-assignment-operators" | "numeric-separator-literal" => 2021,
                "top-level-await" | "regexp-match-indices" | "arbitrary-module-namespace-names" => {
                    2022
                }
                f if f.starts_with("class-") => 2022,
                "hashbang" => 2023,
                "regexp-v-flag" => 2024,
                "import-attributes"
                | "json-modules"
                | "regexp-duplicate-named-groups"
                | "regexp-modifiers" => 2025,
                "explicit-resource-management" => 2026,
                _ => return None,
            })
        })
        .max()
}
fn variants(name: &str, src: &str, proposals: &BTreeSet<&str>) -> Vec<Case> {
    let meta = src
        .split_once("/*---")
        .and_then(|(_, s)| s.split_once("---*/"))
        .unwrap_or_else(|| panic!("missing frontmatter: {name}"))
        .0;
    let flags = list(meta, "flags:");
    let features = list(meta, "features:");
    let phase = meta
        .lines()
        .find_map(|l| l.trim().strip_prefix("phase:").map(str::trim));
    let negative = match phase {
        Some("parse" | "early") => true,
        Some("runtime" | "resolution") => false,
        None if !meta.lines().any(|l| l.starts_with("negative:")) => false,
        _ => panic!("unknown negative phase {name}"),
    };
    let modes: &[&str] = if flags.contains(&"module") {
        &["module"]
    } else if flags.contains(&"raw") {
        &["raw"]
    } else if flags.contains(&"onlyStrict") {
        &["strict"]
    } else if flags.contains(&"noStrict") {
        &["sloppy"]
    } else {
        &["sloppy", "strict"]
    };
    modes
        .iter()
        .map(|&mode| {
            let text = if mode == "strict" {
                format!("'use strict';\n{src}")
            } else {
                src.into()
            };
            let kind = if mode == "module" {
                SourceType::Module
            } else {
                SourceType::Script
            };
            let mut case = Case::new(&format!("{name}#{mode}"), text, kind, negative);
            case.group = if features.iter().any(|f| proposals.contains(f)) {
                "proposal".into()
            } else {
                edition(&features).map_or_else(|| "unassigned".into(), |y| format!("es{y}"))
            };
            case
        })
        .collect()
}
pub(super) fn collect(root: &Path) -> Vec<Case> {
    let features = fs::read_to_string(root.join("features.txt")).unwrap();
    let proposals = features
        .split_once("## Standard language features")
        .unwrap()
        .0
        .lines()
        .map(|line| line.split('#').next().unwrap().trim())
        .filter(|s| !s.is_empty())
        .collect();
    let root = root.join("test/language");
    files(&root)
        .into_iter()
        .filter(|p| {
            p.extension().is_some_and(|s| s == "js") && !p.to_string_lossy().contains("_FIXTURE")
        })
        .flat_map(|p| {
            let name = id(&root, &p);
            variants(&name, &fs::read_to_string(p).unwrap(), &proposals)
        })
        .collect()
}
#[test]
fn modes_and_phases() {
    for (flag, phase, count, bad) in [
        ("onlyStrict", "parse", 1, true),
        ("noStrict", "early", 1, true),
        ("module", "resolution", 1, false),
        ("raw", "runtime", 1, false),
        ("", "runtime", 2, false),
    ] {
        let src = format!("/*---\nflags: [{flag}]\nnegative:\n  phase: {phase}\n---*/");
        let cases = variants("x", &src, &BTreeSet::new());
        assert_eq!(cases.len(), count);
        assert!(cases.iter().all(|c| c.negative == bad
            && c.source.starts_with("'use strict'") == c.id.ends_with("#strict")));
    }
}
