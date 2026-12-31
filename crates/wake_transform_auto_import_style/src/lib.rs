//! Discover component styles without editing source, using the caller's virtual filesystem.
use std::path::Path;
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};
use wake_common::FileSystem;

const CRAB: &str = "@crab-dev/rc-*";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    package: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    style: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    from: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<String>,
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
                style: None,
                from: vec!["esm".into(), "cjs".into()],
                to: Some("css".into()),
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
            let valid_layout = match (&rule.style, &rule.to) {
                (Some(file), None) => {
                    rule.from.is_empty() && file.ends_with(".css") && file.split('/').all(valid)
                }
                (None, Some(dir)) => {
                    valid(dir) && !rule.from.is_empty() && rule.from.iter().all(|s| valid(s))
                }
                _ => false,
            };
            if !valid_package || !valid_layout {
                return Err(format!("invalid auto_import_style rule: {rule:?}"));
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
    pub fn disabled() -> Self {
        Self(Arc::default())
    }

    /// A missing style or manifest is also a dependency of these cached scripts.
    /// Keep this conservative and free of filesystem probes.
    pub fn may_associate(&self, path: &Path) -> bool {
        !self.0.is_empty()
            && matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("js" | "mjs" | "cjs")
            )
            && (is_entry_name(path)
                || path.ancestors().skip(1).any(|dir| {
                    dir.file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|name| {
                            self.0
                                .iter()
                                .any(|r| r.from.iter().any(|segment| segment == name))
                        })
                }))
    }

    /// Return a relative resource request. Fixed paths apply only to public entries.
    pub fn resolve_style(&self, fs: &dyn FileSystem, path: &Path) -> Option<String> {
        self.resolve_with(fs, path, |root| {
            #[derive(Deserialize)]
            struct Package {
                name: String,
            }
            let text = fs.read_to_string(&root.join("package.json")).ok()?;
            Some(serde_json::from_str::<Package>(&text).ok()?.name)
        })
    }

    pub fn resolve_with(
        &self,
        fs: &dyn FileSystem,
        path: &Path,
        package_name: impl Fn(&Path) -> Option<String>,
    ) -> Option<String> {
        if self.0.is_empty() || !matches!(path.extension()?.to_str()?, "js" | "mjs" | "cjs") {
            return None;
        }
        let parent = path.parent()?;
        // Only probe package boundaries for configured output directories.
        // Never cross into a different installed dependency.
        let mut matched = None;
        for dir in parent.ancestors() {
            if dir.ends_with("node_modules") {
                break;
            }
            let Some(segment) = dir.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !self
                .0
                .iter()
                .any(|rule| rule.from.iter().any(|name| name == segment))
            {
                continue;
            }
            let root = dir.parent()?;
            let manifest = root.join("package.json");
            if !fs.is_file(&manifest) {
                continue;
            }
            let name = package_name(root)?;
            let rule = self.0.iter().find(|r| matches_package(&r.package, &name))?;
            if rule.from.iter().any(|name| name == segment) {
                let relative = path.strip_prefix(dir).ok()?;
                matched = Some((root, mapped_style(rule.to.as_deref()?, relative)));
            }
            break;
        }
        let (root, style) = if let Some(layout) = matched {
            layout
        } else {
            let (root, name) = entry(fs, path)?;
            let rule = self.0.iter().find(|r| matches_package(&r.package, &name))?;
            let style = match &rule.style {
                Some(file) => file.into(),
                None if parent == root => {
                    mapped_style(rule.to.as_deref()?, Path::new(path.file_name()?))
                }
                None => return None,
            };
            (root, style)
        };
        if !fs.is_file(&root.join(&style)) {
            return None;
        }
        let depth = parent.strip_prefix(root).ok()?.components().count();
        let prefix = if depth == 0 {
            "./".to_owned()
        } else {
            "../".repeat(depth)
        };
        Some(format!("{prefix}{}", style.to_str()?.replace('\\', "/")))
    }
}

/// Shared by the library writer and the application loader.
pub fn style_path(module_relative: &Path) -> std::path::PathBuf {
    mapped_style("css", module_relative)
}

fn mapped_style(directory: &str, module_relative: &Path) -> std::path::PathBuf {
    Path::new(directory)
        .join(module_relative)
        .with_extension("css")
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
        assert_eq!(
            rules.resolve_style(&fs, path).as_deref(),
            Some("../dist/theme.css")
        );
        assert!(crab_component_package_dir(&fs, path).is_none());
        assert!(
            rules
                .resolve_style(&fs, Path::new("pkg/esm/private.js"))
                .is_none()
        );
        assert!(
            AutoImportStyle::default()
                .resolve_style(&fs, path)
                .is_none()
        );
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

#[test]
fn module_rules_preserve_nested_paths() {
    let fs = wake_common::MemoryFileSystem::from_files([
        ("pkg/package.json", r#"{"name":"@example/ui-kit"}"#),
        ("pkg/styles/ui/Button.css", ".button{}"),
    ]);
    let rules: AutoImportStyle =
        serde_json::from_str(r#"[{"package":"@example/ui-*","from":["lib"],"to":"styles"}]"#)
            .unwrap();
    assert_eq!(
        rules
            .resolve_style(&fs, Path::new("pkg/lib/ui/Button.js"))
            .as_deref(),
        Some("../../styles/ui/Button.css")
    );
}
