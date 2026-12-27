//! A checked module owns at most one generation of resolved import types.
//! Keep path lookup and ordering outside the compiler.
use super::*;
pub use wake_typescript_checker::{Exports as TypeExports, Imports as TypeImports};

#[derive(Clone)]
pub struct TypeResult {
    pub exports: Arc<TypeExports>,
    pub diagnostics: Arc<[WakeDiagnostic]>,
}

pub(super) struct ModuleCheck {
    pub prepared: wake_typescript_checker::PreparedModule,
    pub state: CheckState,
}
pub(super) enum CheckState {
    Leaf(Arc<TypeExports>),
    Linked {
        requests: Vec<String>,
        facts: Vec<wake_ecma_ast::TypeFact>,
        check_options: wake_typescript_checker::CheckOptions,
        last: wake_common::index::Snapshot<Option<(TypeImports, TypeResult)>>,
    },
}

impl ParsedModule {
    pub fn type_requests(&self) -> &[String] {
        match self.check.as_ref().map(|c| &c.state) {
            Some(CheckState::Linked { requests, .. }) => requests,
            _ => &[],
        }
    }
    pub fn check_imports(&self, interner: &Interner, imports: TypeImports) -> Option<TypeResult> {
        let check = self.check.as_ref()?;
        match &check.state {
            CheckState::Leaf(exports) => Some(TypeResult {
                exports: exports.clone(),
                diagnostics: Arc::default(),
            }),
            CheckState::Linked {
                facts,
                check_options,
                last,
                ..
            } => {
                let cached = last.load();
                if let Some((previous, result)) = cached.as_ref().as_ref()
                    && check
                        .prepared
                        .imports_unchanged(&self.ast, interner, facts, previous, &imports)
                {
                    // Release obsolete dependencies and make the next hit pointer-only.
                    last.publish(&cached, Some((imports, result.clone())));
                    return Some(result.clone());
                }
                let (diagnostics, exports) = check.prepared.check_with_options(
                    &self.ast,
                    interner,
                    facts,
                    *check_options,
                    &imports,
                );
                let result = TypeResult {
                    exports: Arc::new(exports),
                    diagnostics: diagnostics.into(),
                };
                last.publish(&cached, Some((imports, result.clone())));
                Some(result)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(backend: &CompilerBackend, text: &str) -> ParsedModule {
        backend
            .parse_bundled_module(ParseInput::new(text, SourceType::TypeScript))
            .unwrap()
    }
    fn exports(backend: &CompilerBackend, text: &str) -> Arc<TypeExports> {
        parse(backend, text)
            .check_imports(backend.interner(), TypeImports::default())
            .unwrap()
            .exports
    }
    #[test]
    fn only_consumed_exports_invalidate_a_linked_checker() {
        let backend = CompilerBackend::new();
        let consumer = parse(
            &backend,
            "import {x as local} from './m'; export const n:number=local;",
        );
        let check = |src| {
            consumer
                .check_imports(
                    backend.interner(),
                    TypeImports::from_iter([("./m".into(), exports(&backend, src))]),
                )
                .unwrap()
        };
        let first = check("export const x=1, other=1;");
        let unrelated = check("export const x=2, other='new';");
        assert!(Arc::ptr_eq(&first.exports, &unrelated.exports));
        let changed = check("export const x='bad', other='new';");
        assert_eq!(changed.diagnostics[0].code.as_deref(), Some("TS2322"));
        let repeated = check("export const x='still bad', other=true;");
        assert!(Arc::ptr_eq(&changed.diagnostics, &repeated.diagnostics));
        assert!(check("export const x=42;").diagnostics.is_empty());
    }

    #[test]
    fn erased_imports_and_reexports_track_their_own_inputs() {
        let backend = CompilerBackend::new();
        for src in [
            "import type {T} from './m'; export const n:T=1;",
            "export {x} from './m';",
            "export * from './m';",
        ] {
            let consumer = parse(&backend, src);
            let check = |text| {
                consumer
                    .check_imports(
                        backend.interner(),
                        TypeImports::from_iter([("./m".into(), exports(&backend, text))]),
                    )
                    .unwrap()
            };
            let first = check("export type T=number; export const x=1;");
            let changed = check("export type T=string; export const x='a';");
            assert!(!Arc::ptr_eq(&first.exports, &changed.exports));
            assert_eq!(
                changed.diagnostics.len(),
                usize::from(src.starts_with("import type"))
            );
        }
    }
}

#[cfg(test)]
#[test]
fn checked_generations_reuse_bindings_across_diagnostics() {
    let backend = CompilerBackend::new();
    let src = "import {x} from './m'; export const y:number=x;";
    let input = || ParseInput::new(src, SourceType::TypeScript);
    let parsed = backend.parse_bundled_module(input()).unwrap();
    let model = || {
        parsed
            .check
            .as_ref()
            .unwrap()
            .prepared
            .bindings()
            .model_for(&parsed.ast, backend.interner())
            .unwrap()
    };
    let first = model();
    for (value, errors) in [("1", 0), ("'bad'", 1), ("42", 0)] {
        let dependency = backend
            .parse_bundled_module(ParseInput::new(
                &format!("export const x={value}"),
                SourceType::TypeScript,
            ))
            .unwrap();
        let exports = dependency
            .check_imports(backend.interner(), TypeImports::default())
            .unwrap()
            .exports;
        let result = parsed
            .check_imports(
                backend.interner(),
                TypeImports::from_iter([("./m".into(), exports)]),
            )
            .unwrap();
        assert_eq!(result.diagnostics.len(), errors);
        assert!(std::ptr::eq(first, model()));
    }
    let unchecked = backend
        .parse_bundled_module(input().with_script(ScriptOptions {
            no_check: true,
            ..Default::default()
        }))
        .unwrap();
    assert!(unchecked.check.is_none());
    assert!(
        backend
            .parse_bundled_module(ParseInput::new("export const x=1", SourceType::Module))
            .unwrap()
            .check
            .is_none()
    );
}
