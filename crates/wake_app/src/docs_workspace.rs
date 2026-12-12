use super::{
    DocsBuildOptions, WakeError, absolute_from, canonical_project_root, normalize_path,
    normalize_public_path,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) type DocsWorkspaceTopology = Vec<(String, String, String, &'static str, &'static str)>;

#[derive(Debug, Clone)]
pub(super) struct ResolvedDocsWorkspace {
    pub(super) name: String,
    pub(super) config_dir: PathBuf,
    pub(super) root: PathBuf,
    pub(super) base_path: String,
    pub(super) presentation: wake_config::DocsWorkspacePresentation,
    pub(super) dev_loading: wake_config::DocsWorkspaceDevLoading,
}

pub(super) fn discover_docs_workspaces(
    options: &DocsBuildOptions,
) -> Result<Vec<ResolvedDocsWorkspace>, WakeError> {
    let config_dir = options.project.config_dir()?;
    let config = wake_config::load(&config_dir)
        .map_err(|error| WakeError::new("WAKE_CONFIG", error.to_string()).at(&config_dir))?;
    if config.docs.workspace.is_empty() {
        return Ok(Vec::new());
    }
    let configured_root = normalize_path(&config.resolved_root(&config_dir));
    let site_root = canonical_project_root(&configured_root)?;
    let site_base = normalize_public_path(
        options
            .base_path
            .as_deref()
            .unwrap_or(&config.docs.base_path),
    );
    let mut discovered = Vec::new();
    let mut seen_names = BTreeSet::new();
    let mut seen_roots = BTreeSet::new();
    let mut seen_bases = BTreeSet::new();

    for rule in &config.docs.workspace {
        validate_docs_workspace_rule(rule)?;
        let parent = absolute_from(&site_root, Path::new(&rule.root));
        let parent = canonical_project_root(&parent).map_err(|error| {
            WakeError::new(
                "WAKE_CONFIG",
                format!(
                    "cannot discover Docs workspaces below `{}`: {}",
                    parent.display(),
                    error.message
                ),
            )
            .at(&parent)
        })?;
        if !parent.is_dir() {
            return Err(WakeError::new(
                "WAKE_CONFIG",
                format!(
                    "Docs workspace root is not a directory: {}",
                    parent.display()
                ),
            )
            .at(&parent));
        }
        let mut children = std::fs::read_dir(&parent)
            .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&parent))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&parent))?;
        children.sort_by_key(std::fs::DirEntry::file_name);

        for child in children {
            let Some(name) = child.file_name().to_str().map(str::to_string) else {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    format!(
                        "Docs workspace name below `{}` is not valid UTF-8",
                        parent.display()
                    ),
                ));
            };
            if !rule
                .include
                .iter()
                .any(|pattern| wildcard_name_match(&name, pattern))
            {
                continue;
            }
            validate_workspace_name(&name)?;
            let child_path = child.path();
            if !child_path.is_dir() || !child_path.join(wake_config::CONFIG_FILE).is_file() {
                continue;
            }
            let child_root = canonical_project_root(&child_path)?;
            if !child_root.starts_with(&parent) {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    format!("Docs workspace `{name}` resolves outside its configured parent"),
                )
                .at(&child_path));
            }
            let child_config = wake_config::load(&child_root).map_err(|error| {
                WakeError::new(
                    "WAKE_CONFIG",
                    format!("Docs workspace `{name}` configuration is invalid: {error}"),
                )
                .at(&child_root)
            })?;
            let resolved_root =
                canonical_project_root(&normalize_path(&child_config.resolved_root(&child_root)))?;
            if !resolved_root.starts_with(&child_root) {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    format!("Docs workspace `{name}` root_dir escapes its workspace"),
                )
                .at(&resolved_root));
            }
            let base_path = effective_workspace_base(&site_base, &rule.base_path, &name)?;
            if !seen_names.insert(name.clone()) {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    format!("duplicate Docs workspace name `{name}`"),
                )
                .at(&resolved_root));
            }
            if !seen_roots.insert(resolved_root.clone()) {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    format!("Docs workspace `{name}` was discovered more than once"),
                )
                .at(&resolved_root));
            }
            if !seen_bases.insert(base_path.clone()) {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    format!("duplicate Docs workspace base path `{base_path}`"),
                ));
            }
            discovered.push(ResolvedDocsWorkspace {
                name,
                config_dir: child_root,
                root: resolved_root,
                base_path,
                presentation: rule.presentation,
                dev_loading: rule.dev_loading,
            });
        }
    }

    discovered.sort_by(|left, right| left.name.cmp(&right.name));
    for (index, workspace) in discovered.iter().enumerate() {
        for other in &discovered[index + 1..] {
            if workspace.base_path.starts_with(&other.base_path)
                || other.base_path.starts_with(&workspace.base_path)
            {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    format!(
                        "overlapping Docs workspace base paths `{}` and `{}`",
                        workspace.base_path, other.base_path
                    ),
                ));
            }
        }
    }
    Ok(discovered)
}

fn validate_docs_workspace_rule(rule: &wake_config::DocsWorkspace) -> Result<(), WakeError> {
    if rule.root.trim().is_empty() {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            "Docs workspace root must not be empty",
        ));
    }
    if rule.include.is_empty() {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            "Docs workspace include must contain at least one name pattern",
        ));
    }
    for pattern in &rule.include {
        if pattern.is_empty()
            || pattern.chars().any(|character| {
                !(character.is_ascii_alphanumeric() || "._-*?".contains(character))
            })
        {
            return Err(WakeError::new(
                "WAKE_CONFIG",
                format!("invalid Docs workspace include pattern `{pattern}`"),
            ));
        }
    }
    if !rule.base_path.contains("{name}") {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            "Docs workspace base_path must contain `{name}`",
        ));
    }
    Ok(())
}

fn validate_workspace_name(name: &str) -> Result<(), WakeError> {
    let mut characters = name.chars();
    if !characters
        .next()
        .is_some_and(|character| character.is_ascii_alphanumeric())
        || characters.any(|character| {
            !(character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
        })
    {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!("Docs workspace name `{name}` is not a URL-safe path segment"),
        ));
    }
    Ok(())
}

pub(super) fn wildcard_name_match(value: &str, pattern: &str) -> bool {
    let value = value.as_bytes();
    let pattern = pattern.as_bytes();
    let mut previous = vec![false; value.len() + 1];
    previous[0] = true;
    for token in pattern {
        let mut next = vec![false; value.len() + 1];
        if *token == b'*' {
            next[0] = previous[0];
            for index in 1..=value.len() {
                next[index] = previous[index] || next[index - 1];
            }
        } else {
            for index in 1..=value.len() {
                next[index] = previous[index - 1] && (*token == b'?' || *token == value[index - 1]);
            }
        }
        previous = next;
    }
    previous[value.len()]
}

pub(super) fn effective_workspace_base(
    site_base: &str,
    template: &str,
    name: &str,
) -> Result<String, WakeError> {
    if !site_base.starts_with('/')
        || site_base
            .chars()
            .any(|character| matches!(character, '\\' | '%' | '?' | '#'))
        || site_base
            .trim_matches('/')
            .split('/')
            .any(|segment| matches!(segment, "." | ".."))
    {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!("invalid Docs site base path `{site_base}`"),
        ));
    }
    if !template.starts_with('/')
        || template
            .chars()
            .any(|character| matches!(character, '\\' | '%' | '?' | '#'))
        || template.contains("//")
    {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!("invalid Docs workspace base_path `{template}`"),
        ));
    }
    let expanded = template.replace("{name}", name);
    if expanded.contains('{') || expanded.contains('}') {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!("invalid Docs workspace base_path placeholder in `{template}`"),
        ));
    }
    let segments = expanded.trim_matches('/').split('/').collect::<Vec<_>>();
    if segments.is_empty()
        || segments
            .iter()
            .any(|segment| segment.is_empty() || matches!(*segment, "." | ".."))
    {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!("invalid Docs workspace base_path `{template}`"),
        ));
    }
    let relative = segments.join("/");
    Ok(if site_base == "/" {
        format!("/{relative}/")
    } else {
        format!("{}{relative}/", site_base)
    })
}

pub(super) fn validate_workspace_route_mounts(
    site_base: &str,
    routes: &[wake_docs::RouteInfo],
    workspaces: &[ResolvedDocsWorkspace],
) -> Result<(), WakeError> {
    for workspace in workspaces {
        for route in routes {
            let relative = route.slug.trim_matches('/');
            let route_base = if relative.is_empty() {
                site_base.to_string()
            } else if site_base == "/" {
                format!("/{relative}/")
            } else {
                format!("{site_base}{relative}/")
            };
            if route_base.starts_with(&workspace.base_path) {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    format!(
                        "Docs workspace `{}` mount `{}` shadows parent site route `{}`",
                        workspace.name, workspace.base_path, route.slug
                    ),
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn workspace_output_relative(
    site_base: &str,
    workspace_base: &str,
) -> Result<PathBuf, WakeError> {
    let relative = workspace_base
        .strip_prefix(site_base)
        .ok_or_else(|| {
            WakeError::new(
                "WAKE_CONFIG",
                format!(
                    "Docs workspace base path `{workspace_base}` is outside site base `{site_base}`"
                ),
            )
        })?
        .trim_matches('/');
    if relative.is_empty() {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            "Docs workspace cannot replace the parent site root",
        ));
    }
    Ok(relative.split('/').collect())
}

pub(super) fn scope_workspace_error(mut error: WakeError, name: &str, root: &Path) -> WakeError {
    error.message = format!("Docs workspace `{name}` failed: {}", error.message);
    if error.path.is_none() {
        error.path = Some(root.to_string_lossy().into_owned());
    }
    for diagnostic in &mut error.diagnostics {
        diagnostic.notes.push(format!("Docs workspace: {name}"));
        if let Some(path) = &diagnostic.path {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                diagnostic.path = Some(root.join(path).to_string_lossy().into_owned());
            }
        }
    }
    error
}

pub(super) fn docs_workspace_topology(
    workspaces: &[ResolvedDocsWorkspace],
) -> DocsWorkspaceTopology {
    workspaces
        .iter()
        .map(|workspace| {
            (
                workspace.name.clone(),
                workspace.root.to_string_lossy().into_owned(),
                workspace.base_path.clone(),
                workspace.presentation.as_str(),
                workspace.dev_loading.as_str(),
            )
        })
        .collect()
}
