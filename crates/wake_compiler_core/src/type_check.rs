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
#[derive(Default)]
pub(super) struct LinkedCache {
    result: wake_common::index::Snapshot<Option<(TypeImports, bool, TypeResult)>>,
    uses: std::sync::OnceLock<wake_typescript_checker::ImportUses>,
    required: std::sync::OnceLock<Vec<(wake_common::Span, wake_ecma_ast::Ident)>>,
}

pub(super) enum CheckState {
    Leaf(Arc<TypeExports>),
    Linked {
        requests: Vec<String>,
        facts: Vec<wake_ecma_ast::TypeFact>,
        check_options: wake_typescript_checker::CheckOptions,
        last: LinkedCache,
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
        self.check_imports_counted(interner, imports, false, &mut 0)
    }

    pub fn direct_aliases(
        &self,
        interner: &Interner,
    ) -> &[(wake_common::Atom, wake_common::Atom, wake_common::Span)] {
        self.check.as_ref().map_or(&[], |check| {
            check.prepared.direct_aliases(&self.ast, interner)
        })
    }

    pub fn type_link_facts(&self) -> &[wake_ecma_ast::TypeFact] {
        match self.check.as_ref().map(|c| &c.state) {
            Some(CheckState::Linked { facts, .. }) => facts,
            _ => &[],
        }
    }

    /// Relative path policy belongs to the resolver. Index simple references
    /// once, independent of whether their provider currently exists.
    pub fn required_type_names(
        &self,
        interner: &Interner,
    ) -> &[(wake_common::Span, wake_ecma_ast::Ident)] {
        use wake_ecma_ast::TypeFact;
        let Some(CheckState::Linked { facts, last, .. }) = self.check.as_ref().map(|c| &c.state)
        else {
            return &[];
        };
        last.required.get_or_init(|| {
            let source = self.source();
            let mut consumed = wake_common::FxHashSet::default();
            for fact in facts {
                if let TypeFact::Annotation { ty, .. }
                | TypeFact::Assertion { ty, .. }
                | TypeFact::Satisfies { ty, .. } = fact
                {
                    consumed.insert(source[ty.lo as usize..ty.hi as usize].trim());
                }
            }
            let aliases: wake_common::FxHashSet<_> = self
                .direct_aliases(interner)
                .iter()
                .map(|&(_, target, _)| target)
                .collect();
            facts
                .iter()
                .filter_map(|fact| {
                    let TypeFact::Import {
                        request,
                        local,
                        imported,
                    } = *fact
                    else {
                        return None;
                    };
                    (aliases.contains(&local.name)
                        || interner.with_resolved(local.name, |name| consumed.contains(name)))
                    .then_some((request, imported))
                })
                .collect()
        })
    }

    /// Conservative proof for reporting missing named imports. Mixed modules
    /// may supply names outside the checker’s structural type vocabulary.
    pub fn has_only_alias_declarations(&self) -> bool {
        self.type_requests().is_empty()
            && self.ast.with_ast(|program| {
                program.body.iter().all(|stmt| {
                    let wake_ecma_ast::Statement::Empty(span) = stmt else {
                        return false;
                    };
                    let declaration = self.source()[span.lo as usize..span.hi as usize].trim();
                    declaration.starts_with("type ")
                        || declaration.starts_with("interface ")
                        || declaration == ";"
                })
            })
    }

    /// Acyclic propagation only. The caller must also check resolution and
    /// the policy for diagnostics about missing names before pruning an edge.
    pub fn unchanged_import(
        &self,
        interner: &Interner,
        request: &str,
        old: &TypeExports,
        new: &TypeExports,
    ) -> bool {
        let Some(ModuleCheck {
            prepared,
            state: CheckState::Linked { facts, last, .. },
        }) = self.check.as_deref()
        else {
            return false;
        };
        if prepared.bindings().model_for(&self.ast, interner).is_none() {
            return false;
        }
        last.uses
            .get_or_init(|| wake_typescript_checker::ImportUses::new(&self.ast, interner, facts))
            .unchanged_request(request, old, new)
    }

    /// Counts actual linked checker evaluations. Leaf work occurs during parse.
    pub fn check_imports_counted(
        &self,
        interner: &Interner,
        imports: TypeImports,
        cyclic: bool,
        evaluations: &mut usize,
    ) -> Option<TypeResult> {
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
                let cached = last.result.load();
                if let Some((previous, was_cyclic, result)) = cached.as_ref().as_ref()
                    && cyclic == *was_cyclic
                    && check
                        .prepared
                        .bindings()
                        .model_for(&self.ast, interner)
                        .is_some()
                {
                    if previous.len() == imports.len()
                        && previous.iter().all(|(request, old)| {
                            imports
                                .get(request)
                                .is_some_and(|new| Arc::ptr_eq(old, new))
                        })
                    {
                        return Some(result.clone());
                    }
                    // Cyclic templates also consume recursion guard identities.
                    // Equal shapes alone are insufficient inside the component.
                    let unchanged = if cyclic {
                        previous == &imports
                    } else {
                        last.uses
                            .get_or_init(|| {
                                wake_typescript_checker::ImportUses::new(&self.ast, interner, facts)
                            })
                            .unchanged(previous, &imports)
                    };
                    if unchanged {
                        // Release obsolete dependencies and make the next hit pointer-only.
                        last.result
                            .publish(&cached, Some((imports, cyclic, result.clone())));
                        return Some(result.clone());
                    }
                }
                *evaluations += 1;
                let (diagnostics, exports) = check.prepared.check_in_component(
                    &self.ast,
                    interner,
                    facts,
                    *check_options,
                    &imports,
                    cyclic,
                );
                let result = TypeResult {
                    exports: Arc::new(exports),
                    diagnostics: diagnostics.into(),
                };
                last.result
                    .publish(&cached, Some((imports, cyclic, result.clone())));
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

#[cfg(test)]
#[test]
fn named_type_consumers_observe_shapes_and_retractions() {
    let compiler = CompilerBackend::new();
    let parse = |text: &str| {
        compiler
            .parse_bundled_module(ParseInput::new(text, SourceType::TypeScript))
            .unwrap()
    };
    let consumer = parse("import type {T} from './a'; export const x:T=1;");
    let mut evaluations = 0;
    for (source, expected_work, errors) in [
        ("export type T=number; export type U=string;", 1, 0),
        ("export type T=number; export type U=boolean;", 1, 0),
        ("export type T=string; export type U=boolean;", 2, 1),
        ("export type U=boolean;", 3, 0),
        ("export type T=string;", 4, 1),
    ] {
        let exports = parse(source)
            .check_imports(compiler.interner(), TypeImports::default())
            .unwrap()
            .exports;
        let result = consumer
            .check_imports_counted(
                compiler.interner(),
                TypeImports::from_iter([("./a".into(), exports)]),
                false,
                &mut evaluations,
            )
            .unwrap();
        assert_eq!(result.diagnostics.len(), errors);
        assert_eq!(evaluations, expected_work);
    }
}

#[cfg(test)]
#[test]
fn guarded_import_edge_rejects_foreign_interners_and_preserves_reexport_origins() {
    let compiler = CompilerBackend::new();
    let parse = |text: &str| {
        compiler
            .parse_bundled_module(ParseInput::new(text, SourceType::TypeScript))
            .unwrap()
    };
    let exports = |text| {
        parse(text)
            .check_imports(compiler.interner(), TypeImports::default())
            .unwrap()
            .exports
    };
    let old = exports("export type T=number;export type U=string;");
    let new = exports("export type T=number;export type U=boolean;");
    let consumer = parse("import type {T} from './a';export const x:T=1;");
    assert!(consumer.unchanged_import(compiler.interner(), "./a", &old, &new));
    let foreign = CompilerBackend::new();
    assert!(!consumer.unchanged_import(foreign.interner(), "./a", &old, &new));
    for source in [
        "export type {T as A} from './a';",
        "export type * from './a';",
        "import type {T} from './a';export type {T as A};",
    ] {
        assert!(
            !parse(source).unchanged_import(compiler.interner(), "./a", &old, &new),
            "{source}"
        );
    }
}
