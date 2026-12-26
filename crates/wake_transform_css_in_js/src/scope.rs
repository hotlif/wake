//! Propagate static values along edges already resolved by the host.
//! Hosts supply their own traversal order and cycle handling.

use wake_common::{FxHashSet, Interner};
use wake_css_in_js::value::{Scope, collect_imports, collect_static_reexports};
use wake_css_in_js::{StaticExports, StaticValue, collect_static_exports_with_class_prefix};
use wake_ecma_ast::Program;

/// Propagate an opaque reader backwards through re-exports and aliases.
pub fn blocked_providers(
    mut pending: Vec<u32>,
    mut dependencies: impl FnMut(u32, &mut Vec<u32>),
) -> FxHashSet<u32> {
    let mut blocked = FxHashSet::default();
    while let Some(id) = pending.pop() {
        if blocked.insert(id) {
            dependencies(id, &mut pending);
        }
    }
    blocked
}

pub fn check_exports(exports: &mut StaticExports, blocked: bool) {
    exports.retain(|_, value| {
        if matches!(value, StaticValue::Obj(_) | StaticValue::Arr(_)) {
            if blocked {
                return false;
            }
            *value =
                StaticValue::Checked(Box::new(std::mem::replace(value, StaticValue::Undefined)));
        }
        true
    });
}

pub enum ScopeTarget<'a> {
    Application,
    Library { class_prefix: &'a str },
}

fn namespace(exports: &StaticExports) -> StaticValue {
    let mut entries = exports
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    StaticValue::Obj(entries)
}

pub fn static_scope<'dep>(
    program: &Program<'_>,
    interner: &Interner,
    seed: &str,
    target: ScopeTarget<'_>,
    resolve: impl Fn(&str) -> Option<&'dep StaticExports>,
) -> (Scope, StaticExports) {
    let mut scope = Scope::default();
    for (local, specifier, name) in collect_imports(program, interner) {
        let Some(values) = resolve(&specifier) else {
            continue;
        };
        if name == "*" {
            scope.insert(local, namespace(values));
        } else if let Some(value) = values.get(&name) {
            scope.insert(local, value.clone());
        }
    }

    let prefix = match target {
        ScopeTarget::Application => None,
        ScopeTarget::Library { class_prefix } => Some(class_prefix),
    };
    let mut exports =
        collect_static_exports_with_class_prefix(program, interner, seed, &scope, prefix);
    for edge in collect_static_reexports(program, interner) {
        let Some(values) = resolve(&edge.specifier) else {
            continue;
        };
        match (edge.imported, edge.exported) {
            (Some(name), Some(alias)) => {
                if let Some(value) = values.get(&name) {
                    exports.insert(alias, value.clone());
                }
            }
            (None, Some(alias)) => {
                exports.insert(alias, namespace(values));
            }
            (None, None) => {
                // Preserve the library's existing analysis-only namespace. The
                // application linker excludes the default export on star edges.
                for (name, value) in values {
                    if name != "default" || matches!(target, ScopeTarget::Library { .. }) {
                        exports.entry(name.clone()).or_insert_with(|| value.clone());
                    }
                }
            }
            (Some(_), None) => unreachable!("named re-export always has an export name"),
        }
    }
    (scope, exports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wake_ecma_ast::SourceType;

    #[test]
    fn export_star_preserves_each_hosts_static_scope_and_explicit_aliases() {
        let it = Interner::new();
        let parsed = wake_ecma_parser::parse(
            "export * from './tokens'; export { default as alias } from './tokens';",
            &it,
            SourceType::Module,
        );
        assert!(!parsed.has_errors());
        let mut tokens = StaticExports::default();
        tokens.insert("default".into(), StaticValue::Bool(true));
        tokens.insert("color".into(), StaticValue::Str("blue".into()));
        for (target, include_default) in [
            (ScopeTarget::Application, false),
            (ScopeTarget::Library { class_prefix: "ui" }, true),
        ] {
            let (_, exports) = parsed.module.with_ast(|program| {
                static_scope(program, &it, "src/a.ts", target, |name| {
                    (name == "./tokens").then_some(&tokens)
                })
            });
            assert_eq!(exports.contains_key("default"), include_default);
            assert_eq!(exports["alias"], tokens["default"]);
            assert_eq!(exports["color"], tokens["color"]);
        }
    }
}
