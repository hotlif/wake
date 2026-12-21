//! Source-authored ESM bindings for hosts that link their own module graph.

use super::{CompilerBackend, ParsedModule};
use wake_common::Atom;
use wake_ecma_ast::{ExportDefaultKind, ImportSpecifier, ModuleExportName, Pattern, Statement};

/// Source-order binding facts. No file resolution or provenance is inferred.
#[derive(Clone, Debug, Default)]
pub struct EsmBindings {
    /// Local name, source, imported name (`None` for a namespace).
    pub imports: Vec<(String, String, Option<String>)>,
    /// Exported name and local binding (`None` for an anonymous definition or expression).
    pub exports: Vec<(String, Option<String>)>,
    /// Exported name, source, imported name (`None` for a namespace).
    pub forwards: Vec<(String, String, Option<String>)>,
    /// Sources of plain star exports.
    pub stars: Vec<String>,
}

impl CompilerBackend {
    /// Read the static ESM surface from a module parsed by this backend.
    pub fn esm_bindings(&self, parsed: &ParsedModule) -> EsmBindings {
        let interner = self.interner();
        let name = |key| {
            interner.resolve(match key {
                ModuleExportName::Ident(id) => id.name,
                ModuleExportName::String(value) => value,
            })
        };
        // An unpaired surrogate cannot identify a host UTF-8 module source.
        let source = |key| interner.resolve_js(key).as_str().map(str::to_owned);
        let mut facts = EsmBindings::default();
        parsed.ast.with_ast(|program| {
            for statement in &program.body {
                match statement {
                    Statement::Import(import) if !import.span.is_dummy() => {
                        let Some(path) = source(import.source) else {
                            continue;
                        };
                        for spec in &import.specifiers {
                            let (local, imported) = match spec {
                                ImportSpecifier::Named {
                                    local, imported, ..
                                } => (local, Some(name(*imported))),
                                ImportSpecifier::Default { local, .. } => {
                                    (local, Some("default".to_owned()))
                                }
                                ImportSpecifier::Namespace { local, .. } => (local, None),
                            };
                            facts.imports.push((
                                interner.resolve(local.name),
                                path.clone(),
                                imported,
                            ));
                        }
                    }
                    Statement::ExportNamed(export) => {
                        if let Some(key) = export.source {
                            let Some(path) = source(key) else { continue };
                            for spec in &export.specifiers {
                                facts.forwards.push((
                                    name(spec.exported),
                                    path.clone(),
                                    Some(name(spec.local)),
                                ));
                            }
                        } else if let Some(declaration) = &export.declaration {
                            declaration_names(declaration, &mut |atom| {
                                let local = interner.resolve(atom);
                                facts.exports.push((local.clone(), Some(local)));
                            });
                        } else {
                            for spec in &export.specifiers {
                                facts
                                    .exports
                                    .push((name(spec.exported), Some(name(spec.local))));
                            }
                        }
                    }
                    Statement::ExportDefault(export) => {
                        let id = match export.declaration {
                            ExportDefaultKind::Function(function) => function.id,
                            ExportDefaultKind::Class(class) => class.id,
                            // Even a bare identifier here is a value captured at
                            // evaluation, unlike `export { local as default }`.
                            ExportDefaultKind::Expression(_) => None,
                        };
                        facts
                            .exports
                            .push(("default".into(), id.map(|id| interner.resolve(id.name))));
                    }
                    Statement::ExportAll(export) => {
                        let Some(path) = source(export.source) else {
                            continue;
                        };
                        if let Some(key) = export.exported {
                            facts.forwards.push((name(key), path, None));
                        } else {
                            facts.stars.push(path);
                        }
                    }
                    _ => {}
                }
            }
        });
        facts
    }
}

fn declaration_names(declaration: &Statement<'_>, add: &mut impl FnMut(Atom)) {
    match declaration {
        Statement::FunctionDeclaration(function) => {
            if let Some(id) = function.id {
                add(id.name)
            }
        }
        Statement::ClassDeclaration(class) => {
            if let Some(id) = class.id {
                add(id.name)
            }
        }
        Statement::VariableDeclaration(var) => {
            for binding in &var.declarations {
                pattern_names(&binding.id, add);
            }
        }
        _ => {}
    }
}

// Skip computed keys, initializers and all nested scopes.
fn pattern_names(pattern: &Pattern<'_>, add: &mut impl FnMut(Atom)) {
    match pattern {
        Pattern::Ident(id) => add(id.name),
        Pattern::Array(array) => {
            for element in array.elements.iter().flatten() {
                pattern_names(element, add);
            }
        }
        Pattern::Object(object) => {
            for property in &object.properties {
                pattern_names(&property.value, add);
            }
            if let Some(rest) = object.rest {
                pattern_names(&rest.argument, add);
            }
        }
        Pattern::Assignment(assignment) => pattern_names(&assignment.left, add),
        Pattern::Rest(rest) => pattern_names(&rest.argument, add),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ParseInput, SourceType};

    fn inspect(source: &str) -> EsmBindings {
        let backend = CompilerBackend::new();
        let parsed = backend
            .parse_module(ParseInput::new(source, SourceType::Tsx))
            .unwrap();
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics());
        backend.esm_bindings(&parsed)
    }

    #[test]
    fn source_imports_exclude_synthetic_jsx_helpers_and_type_only_bindings() {
        let facts = inspect(
            r#"
            import type {Props} from './types'
            import initial, {useState as local, "key-name" as alias} from './third'
            import * as ns from './other'
            import './side-effects'
            export {local as start, initial as default}
            export function View(local: Props) { return <div>{local}</div> }
            void import('./lazy')
        "#,
        );
        assert_eq!(
            facts.imports,
            [
                ("initial".into(), "./third".into(), Some("default".into())),
                ("local".into(), "./third".into(), Some("useState".into())),
                ("alias".into(), "./third".into(), Some("key-name".into())),
                ("ns".into(), "./other".into(), None),
            ]
        );
        assert_eq!(
            facts.exports,
            [
                ("start".into(), Some("local".into())),
                ("default".into(), Some("initial".into())),
                ("View".into(), Some("View".into())),
            ]
        );
    }

    #[test]
    fn forwards_preserve_aliases_and_distinguish_namespace_from_stars() {
        let facts = inspect(
            r#"
            export {useState as count, default as create} from './base'
            export * as api from './ns'
            export * from './one'
            export * from './two'
        "#,
        );
        assert_eq!(
            facts.forwards,
            [
                ("count".into(), "./base".into(), Some("useState".into())),
                ("create".into(), "./base".into(), Some("default".into())),
                ("api".into(), "./ns".into(), None),
            ]
        );
        assert_eq!(facts.stars, ["./one", "./two"]);
        assert!(facts.exports.is_empty());
    }

    #[test]
    fn explicit_declarations_capture_only_bound_names_and_default_identity() {
        let facts = inspect(
            r#"
            export const {x: [first = fallback, , ...tail], ...rest} = value
            export class Item {}
            export default function run() {}
        "#,
        );
        assert_eq!(
            facts.exports,
            [
                ("first".into(), Some("first".into())),
                ("tail".into(), Some("tail".into())),
                ("rest".into(), Some("rest".into())),
                ("Item".into(), Some("Item".into())),
                ("default".into(), Some("run".into())),
            ]
        );
        assert_eq!(
            inspect("export default class Named {}").exports,
            [("default".into(), Some("Named".into()))]
        );
        for source in [
            "export default class {}",
            "export default function() {}",
            "export default local",
        ] {
            assert_eq!(inspect(source).exports, [("default".into(), None)]);
        }
    }
}
