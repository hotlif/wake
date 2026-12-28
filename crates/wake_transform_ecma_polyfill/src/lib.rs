//! Per-module usage pass. Side-effect imports are ordinary graph edges, so
//! the existing linker owns evaluation order, deduplication and async chunks.
use bumpalo::Bump;
use wake_browserslist::PolyfillSet;
use wake_common::{Interner, Span};
use wake_ecma_ast::*;

mod analyze;
mod browser;
pub use browser::browser_entry;
#[rustfmt::skip]
mod catalog;
#[rustfmt::skip]
mod dependencies;

struct Plan<'a> {
    missing: &'a PolyfillSet,
    seen: Vec<&'static str>,
    ordered: Vec<(&'static str, Span)>,
    anchor: Span,
}

impl Plan<'_> {
    fn add(&mut self, name: &'static str) {
        if self.seen.contains(&name) || !self.missing.contains(name) {
            return;
        }
        self.seen.push(name);
        for dep in dependencies::dependencies(name) {
            self.add(dep)
        }
        self.ordered.push((name, self.anchor));
    }
}

pub fn analyze(
    program: &Program<'_>,
    interner: &Interner,
    missing: &PolyfillSet,
) -> Vec<(&'static str, Span)> {
    if missing.is_empty() {
        return Vec::new();
    }
    let mut plan = Plan {
        missing,
        anchor: program.span,
        seen: Vec::new(),
        ordered: Vec::new(),
    };
    analyze::collect(program, interner, &mut plan);
    plan.ordered
}

pub fn inject<'a>(
    arena: &'a Bump,
    interner: &Interner,
    program: &mut Program<'a>,
    deps: &mut Vec<Dependency>,
    missing: &PolyfillSet,
) {
    let modules = analyze(program, interner, missing);
    if modules.is_empty() {
        return;
    }
    let directives=program.body.iter().take_while(|s|matches!(s,Statement::Expression(e) if matches!(e.expression,Expression::StringLiteral(_)))).count();
    let mut imports = AVec::with_capacity_in(program.body.len() + modules.len(), arena);
    imports.extend_from_slice(&program.body[..directives]);
    let mut edges = Vec::with_capacity(deps.len() + modules.len());
    for (module, origin) in modules {
        let specifier = format!("@crab-dev/wake-polyfill/{module}");
        if deps
            .iter()
            .any(|d| d.kind == DependencyKind::Import && d.specifier.as_str() == Some(&specifier))
        {
            continue;
        }
        // Link side-effect requests to the first use, including diagnostics.
        // Lowered runtime helpers can have a synthetic source location.
        let span = if origin.is_dummy() || origin.hi > program.span.hi {
            program.span
        } else {
            origin
        };
        imports.push(Statement::Import(arena.alloc(ImportDeclaration {
            span,
            source: interner.intern_js(specifier.as_str()),
            specifiers: AVec::new_in(arena),
            attributes: None,
        })));
        edges.push(Dependency {
            injected_polyfill: true,
            span,
            kind: DependencyKind::Import,
            specifier: specifier.into(),
        });
    }
    imports.extend_from_slice(&program.body[directives..]);
    program.body = imports;
    edges.append(deps);
    *deps = edges;
}
