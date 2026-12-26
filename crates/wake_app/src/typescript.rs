//! Only explicit project roots expand the build's type-checking scope.
//! Imported files are discovered by the module graph, independently of exclude.
use super::WakeError;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn source(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("ts" | "tsx" | "mts" | "cts")
    ) && ![".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

fn pattern(path: &Path) -> Result<Regex, WakeError> {
    let mut re = String::from("^");
    let normalized = path.to_string_lossy().replace('\\', "/");
    let mut chars = normalized.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.next_if_eq(&'*').is_some() => {
                re.push_str(if chars.next_if_eq(&'/').is_some() {
                    "(?:[^/]+/)*"
                } else {
                    ".*"
                });
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            _ => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    if !normalized.contains(['*', '?']) && !source(path) {
        re.push_str("(?:/.*)?");
    }
    re.push('$');
    Regex::new(&re).map_err(|e| WakeError::new("WAKE_TSCONFIG", e.to_string()).at(path))
}

pub(super) fn roots(config: &wake_config::TypeScript) -> Result<Vec<PathBuf>, WakeError> {
    if config.script.no_check || (config.files.is_empty() && config.include.is_empty()) {
        return Ok(Vec::new());
    }
    let mut selected = BTreeSet::new();
    for file in &config.files {
        if !file.is_file() {
            return Err(
                WakeError::new("TS6053", format!("File '{}' not found.", file.display())).at(file),
            );
        }
        if source(file) {
            selected.insert(file.clone());
        }
    }
    let includes = config
        .include
        .iter()
        .map(|p| pattern(p))
        .collect::<Result<Vec<_>, _>>()?;
    let excludes = config
        .exclude
        .iter()
        .map(|p| pattern(p))
        .collect::<Result<Vec<_>, _>>()?;
    let mut pending = Vec::new();
    for include in &config.include {
        let base: PathBuf = include
            .components()
            .take_while(|c| !c.as_os_str().to_string_lossy().contains(['*', '?']))
            .collect();
        if base.exists() {
            pending.push(base);
        }
    }
    let mut visited = BTreeSet::new();
    while let Some(path) = pending.pop() {
        let name = path.to_string_lossy().replace('\\', "/");
        if excludes.iter().any(|p| p.is_match(&name)) {
            continue;
        }
        if path.is_dir() {
            if !visited.insert(path.clone()) {
                continue;
            }
            let error =
                |e: std::io::Error| WakeError::new("WAKE_TSCONFIG", e.to_string()).at(&path);
            for entry in std::fs::read_dir(&path).map_err(error)? {
                let entry = entry.map_err(error)?;
                let file = entry.file_name();
                let name = file.to_string_lossy();
                if name.starts_with('.')
                    || matches!(
                        name.as_ref(),
                        "node_modules" | "bower_components" | "jspm_packages"
                    )
                {
                    continue;
                }
                let ty = entry.file_type().map_err(error)?;
                if ty.is_dir() || (ty.is_file() && source(&entry.path())) {
                    pending.push(entry.path());
                }
            }
        } else if source(&path) && includes.iter().any(|p| p.is_match(&name)) {
            selected.insert(path);
        }
    }
    Ok(selected.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn esm_file_lists_select_extra_sources_once() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        for file in [
            "src/ui/view.tsx",
            "src/ui/demo.test.ts",
            "src/ui/x.d.ts",
            "src/a.ts",
            "src/a.test.ts",
        ] {
            std::fs::write(root.join(file), "").unwrap();
        }
        std::fs::write(root.join("tsconfig.json"),r#"{"include":["src","src/**/*.ts*"],"exclude":["**/*.test.ts"],"files":["src/a.test.ts"]}"#).unwrap();
        let mut ts = wake_config::load_typescript(root).unwrap();
        assert_eq!(
            roots(&ts).unwrap(),
            ["src/a.test.ts", "src/a.ts", "src/ui/view.tsx"].map(|s| root.join(s))
        );
        ts.script.no_check = true;
        assert!(roots(&ts).unwrap().is_empty());
    }

    #[test]
    fn esm_application_loads_inherited_paths_and_checks_extra_sources() {
        use crate::{BuildOptions, CancellationToken, ProjectOptions, build};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        for (file, content) in [
            (
                "base.json",
                r#"{"compilerOptions":{"paths":{"@lib/*":["./src/*"]},"strict":true,"verbatimModuleSyntax":true}}"#,
            ),
            (
                "tsconfig.json",
                r#"{"extends":"./base.json","include":["src"],"exclude":["**/*.test.ts"]}"#,
            ),
            (
                "src/main.ts",
                "import {n} from '@lib/number.js'; console.log(n);",
            ),
            ("src/number.ts", "export const n=7;"),
            ("src/other.ts", "const x: number = 'wrong';"),
            ("src/skip.test.ts", "const ignored: number = 'bad';"),
        ] {
            std::fs::write(root.join(file), content).unwrap();
        }
        let opts = BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.into()),
                config_path: None,
            },
            entry: Some("src/main.ts".into()),
            write: false,
            ..Default::default()
        };
        let run = || build(opts.clone(), &CancellationToken::default());
        let bad = run().unwrap_err();
        assert!(
            bad.diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("TS2322")
                    && d.path.as_ref().is_some_and(|p| p.ends_with("other.ts"))),
            "{bad:?}"
        );
        std::fs::write(root.join("src/other.ts"), "console.log('not-in-runtime');").unwrap();
        let good = run().unwrap();
        assert!(good.success, "{good:?}");
        assert!(!good.code.unwrap().contains("not-in-runtime"));
    }
}
