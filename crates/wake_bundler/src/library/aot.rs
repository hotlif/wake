//! A reusable library must mark lowered value hooks with the package's
//! reader exports. A local barrel need not expose those exports. Reject a
//! call that cannot carry the marker before publishing either format.
use super::{
    CompilerBackend, FxHashMap, FxHashSet, ParsedModule, Path, PathBuf, is_bare_specifier,
};
use wake_common::{Interner, Span};
use wake_compiler_core::EsmBindings;
use wake_ecma_ast::{Expression, MemberProperty, Visit, walk_expression};
use wake_ecma_semantic::DeclKind;

pub(super) const CORE: &str = "@crab-dev/aot-dom";

pub(super) struct Module {
    bindings: EsmBindings,
    calls: Vec<(String, Option<String>, Span)>,
}

impl Module {
    // Exact-file builds release each parsed module after emission. Retain
    // just its surface and resolved call sites until the layout is complete.
    pub(super) fn collect(compiler: &CompilerBackend, parsed: &ParsedModule) -> Self {
        let bindings = compiler.esm_bindings(parsed);
        let calls = if bindings
            .imports
            .iter()
            .any(|(_, s, _)| !is_bare_specifier(s))
        {
            imported_calls(parsed, compiler.interner())
        } else {
            Vec::new()
        };
        Self { bindings, calls }
    }
}

pub(super) fn validate(
    modules: FxHashMap<PathBuf, Module>,
    resolve: impl Fn(&Path, &str) -> Option<PathBuf>,
) -> Result<(), String> {
    let mut consumers = modules.keys().collect::<Vec<_>>();
    consumers.sort_unstable();
    for path in consumers {
        let Module { bindings, calls } = &modules[path];
        for (local, member, span) in calls {
            let Some((_, source, key)) = bindings.imports.iter().find(|(name, _, _)| name == local)
            else {
                continue;
            };
            if is_bare_specifier(source) {
                continue;
            }
            let Some(target) = resolve(path, source) else {
                continue;
            };
            // A named import can be an exported namespace. An import *
            // consumes its member directly from the target module.
            let (name, field) = match (key, member.clone()) {
                (Some(key), field) => (key.clone(), field),
                (None, Some(field)) => (field, None),
                _ => continue,
            };
            if let Some(api) = value_hook(&modules, &resolve, target, name, field) {
                return Err(format!(
                    "AOT DOM in {} at {}..{}: import {api} directly from '{CORE}' in the library module that calls it. A local re-export cannot mark an already lowered value hook.",
                    path.display(),
                    span.lo,
                    span.hi
                ));
            }
        }
    }
    Ok(())
}

fn value_hook(
    surfaces: &FxHashMap<PathBuf, Module>,
    resolve: &impl Fn(&Path, &str) -> Option<PathBuf>,
    target: PathBuf,
    name: String,
    field: Option<String>,
) -> Option<String> {
    let mut pending = vec![(target, name, field)];
    let mut seen = FxHashSet::default();
    while let Some(edge) = pending.pop() {
        if !seen.insert(edge.clone()) {
            continue;
        }
        let (path, name, field) = edge;
        let Some(Module {
            bindings: facts, ..
        }) = surfaces.get(&path)
        else {
            continue;
        };
        let matches = |s: &String| s == &name;
        let binding = if let Some((_, local)) = facts.exports.iter().find(|(s, _)| matches(s)) {
            // An explicit definition shadows all star exports.
            local
                .as_ref()
                .and_then(|local| facts.imports.iter().find(|(s, _, _)| s == local))
        } else if let Some(binding) = facts.forwards.iter().find(|(s, _, _)| matches(s)) {
            Some(binding)
        } else {
            if name != "default" {
                for source in &facts.stars {
                    if source == CORE && field.is_none() && is_value(&name) {
                        return Some(name);
                    }
                    if !is_bare_specifier(source)
                        && let Some(next) = resolve(&path, source)
                    {
                        pending.push((next, name.clone(), field.clone()));
                    }
                }
            }
            continue;
        };
        let Some((_, source, key)) = binding else {
            continue;
        };
        let (name, field) = match (key, field) {
            (Some(key), field) => (key.clone(), field),
            (None, Some(member)) => (member, None),
            _ => continue,
        };
        if source == CORE && field.is_none() && is_value(&name) {
            return Some(name);
        }
        if !is_bare_specifier(source)
            && let Some(next) = resolve(&path, source)
        {
            pending.push((next, name, field));
        }
    }
    None
}

fn is_value(name: &str) -> bool {
    matches!(name, "useState" | "useSyncExternalStore" | "useContext")
}

fn imported_calls(
    module: &ParsedModule,
    interner: &Interner,
) -> Vec<(String, Option<String>, Span)> {
    struct Calls<'i> {
        interner: &'i Interner,
        imports: FxHashSet<Span>,
        calls: Vec<(String, Option<String>, Span)>,
    }
    impl<'a> Visit<'a> for Calls<'_> {
        fn visit_expression(&mut self, expr: &Expression<'a>) {
            if let Expression::Call(call) = expr {
                let callee = match call.callee {
                    Expression::Identifier(id) => Some((id, None)),
                    Expression::Member(m) => match (m.object, m.property) {
                        (Expression::Identifier(id), MemberProperty::Ident(prop)) => {
                            Some((id, Some(prop.name)))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some((id, member)) = callee
                    && self.imports.contains(&id.span)
                {
                    self.calls.push((
                        self.interner.resolve(id.name),
                        member.map(|m| self.interner.resolve(m)),
                        call.span,
                    ));
                }
            }
            walk_expression(self, expr);
        }
    }
    module.ast().with_ast(|program| {
        let model = wake_ecma_semantic::analyze(program, interner);
        let imports = model
            .references
            .iter()
            .filter_map(|r| {
                (model.symbols[r.resolved? as usize].decl_kind == DeclKind::Import)
                    .then_some(r.span)
            })
            .collect();
        let mut calls = Calls {
            interner,
            imports,
            calls: Vec::new(),
        };
        calls.visit_program(program);
        calls.calls
    })
}
