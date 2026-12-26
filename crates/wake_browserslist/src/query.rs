use crate::{BrowserTarget, Targets};

/// Keep all selected distributions for config callers. Target planning later
/// folds monotonic support tables to the lowest version per engine.
pub fn resolve_queries(
    queries: impl IntoIterator<Item = impl AsRef<str>>,
    mobile_to_desktop: bool,
) -> Result<Vec<BrowserTarget>, String> {
    let opts = browserslist::Opts {
        mobile_to_desktop,
        ..Default::default()
    };
    let mut selected = browserslist::resolve(queries, &opts)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|d| BrowserTarget {
            name: d.name().to_ascii_lowercase(),
            version: d.version().to_owned(),
        })
        .collect::<Vec<_>>();
    selected.sort();
    selected.dedup();
    if selected.is_empty() {
        return Err("Browserslist 查询未匹配任何版本".into());
    }
    Ok(selected)
}
impl Targets {
    pub fn resolve(queries: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Self, String> {
        resolve_queries(queries, false).map(Self::new)
    }
}
