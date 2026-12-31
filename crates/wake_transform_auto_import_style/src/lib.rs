//! Append component stylesheet dependencies before parsing, using the caller's virtual filesystem.
use std::path::Path;
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};
use wake_common::FileSystem;

const CRAB: &str = "@crab-dev/rc-*";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    package: String,
    style: String,
}

/// Ordered rules. An explicit list replaces the built-in preset, including an empty list.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Vec<Rule>")]
pub struct AutoImportStyle(Arc<[Rule]>);

impl Serialize for AutoImportStyle {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl Default for AutoImportStyle {
    fn default() -> Self {
        static PRESET: LazyLock<AutoImportStyle> = LazyLock::new(|| {
            AutoImportStyle(Arc::from([Rule {
                package: CRAB.into(),
                style: "css/index.css".into(),
            }]))
        });
        PRESET.clone()
    }
}

impl TryFrom<Vec<Rule>> for AutoImportStyle {
    type Error = String;

    fn try_from(rules: Vec<Rule>) -> Result<Self, String> {
        for rule in &rules {
            let prefix = rule.package.strip_suffix('*').unwrap_or(&rule.package);
            let valid = |s: &str| {
                !s.is_empty()
                    && !matches!(s, "." | "..")
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            };
            let valid_package = match prefix.strip_prefix('@') {
                Some(scoped) => scoped
                    .split_once('/')
                    .is_some_and(|(scope, name)| valid(scope) && valid(name)),
                None => valid(prefix),
            };
            if !valid_package || !rule.style.ends_with(".css") || !rule.style.split('/').all(valid)
            {
                return Err(format!(
                    "invalid auto_import_style rule: {} -> {}",
                    rule.package, rule.style
                ));
            }
        }
        Ok(Self(rules.into()))
    }
}

fn matches_package(pattern: &str, name: &str) -> bool {
    let Some(prefix) = pattern.strip_suffix('*') else {
        return name == pattern;
    };
    name.strip_prefix(prefix).is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    })
}

// Use the manifest rather than physical directory names for workspaces and Yarn PnP.
fn is_entry_name(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("index.js" | "index.mjs" | "index.cjs")
    )
}

fn entry<'a>(fs: &dyn FileSystem, path: &'a Path) -> Option<(&'a Path, String)> {
    if !is_entry_name(path) {
        return None;
    }
    let parent = path.parent()?;
    let root = match parent.file_name().and_then(|name| name.to_str()) {
        Some("esm" | "cjs") => parent.parent()?,
        _ => parent,
    };
    #[derive(Deserialize)]
    struct Manifest {
        name: String,
    }
    let manifest = root.join("package.json");
    if !fs.is_file(&manifest) {
        return None;
    }
    let package: Manifest = serde_json::from_str(&fs.read_to_string(&manifest).ok()?).ok()?;
    Some((root, package.name))
}

/// Legacy runtime identity is independent of the user's stylesheet rules.
pub fn crab_component_package_dir<'a>(fs: &dyn FileSystem, path: &'a Path) -> Option<&'a Path> {
    let (root, name) = entry(fs, path)?;
    matches_package(CRAB, &name).then_some(root)
}

impl AutoImportStyle {
    /// Whether this path can require a mutable source buffer for style injection.
    pub fn may_transform(&self, path: &Path) -> bool {
        !self.0.is_empty() && is_entry_name(path)
    }

    pub fn disabled() -> Self {
        Self(Arc::default())
    }

    /// Append after existing dependencies so child styles precede the parent in the cascade.
    pub fn transform(&self, fs: &dyn FileSystem, path: &Path, source: &mut String) {
        if self.0.is_empty() {
            return;
        }
        let Some((root, name)) = entry(fs, path) else {
            return;
        };
        let Some(rule) = self
            .0
            .iter()
            .find(|rule| matches_package(&rule.package, &name))
        else {
            return;
        };
        if !fs.is_file(&root.join(&rule.style)) {
            return;
        }
        // Rule validation limits paths to safe ASCII segments.
        source.push_str(if path.parent() == Some(root) {
            "\nimport \"./"
        } else {
            "\nimport \"../"
        });
        source.push_str(&rule.style);
        source.push_str("\";\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wake_common::MemoryFileSystem;

    #[test]
    fn custom_styles_do_not_change_legacy_runtime_identity() {
        let fs = MemoryFileSystem::from_files([
            ("pkg/package.json", r#"{"name":"@example/ui-card"}"#),
            ("pkg/dist/theme.css", ".card {}"),
        ]);
        let rules: AutoImportStyle = serde_json::from_str(
            r#"[
            {"package":"@example/ui-*","style":"dist/theme.css"},
            {"package":"@example/ui-card","style":"other.css"}
        ]"#,
        )
        .unwrap();
        let path = Path::new("pkg/esm/index.mjs");
        let mut source = "import './child.js';".to_owned();
        rules.transform(&fs, path, &mut source);
        assert_eq!(
            source,
            "import './child.js';\nimport \"../dist/theme.css\";\n"
        );
        assert!(crab_component_package_dir(&fs, path).is_none());
        let mut ignored = String::new();
        rules.transform(&fs, Path::new("pkg/esm/private.js"), &mut ignored);
        AutoImportStyle::default().transform(&fs, path, &mut ignored);
        assert!(ignored.is_empty());
    }

    #[test]
    fn reject_unsafe_or_ambiguous_rules() {
        for style in [
            "../outer.css",
            "/absolute.css",
            "x.js",
            "a\\b.css",
            "x\".css",
            "a//b.css",
        ] {
            assert!(
                serde_json::from_value::<AutoImportStyle>(
                    serde_json::json!([{"package":"foo","style":style}])
                )
                .is_err()
            );
        }
        for package in ["*", "foo*bar", "foo/bar", "@scope", ""] {
            assert!(
                serde_json::from_value::<AutoImportStyle>(
                    serde_json::json!([{"package":package,"style":"a.css"}])
                )
                .is_err()
            );
        }
    }
}
