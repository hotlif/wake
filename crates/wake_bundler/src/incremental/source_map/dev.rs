//! Developer-only annotations on the final chunk map. Never rewrite emitted JavaScript.
use super::{FxHashMap, Mapping, SourceMap};
use crate::incremental::{IncrementalBundler, ModuleRec, ParsedModule};
use std::sync::Arc;
use wake_ecma_ast::{ArrowBody, Expression, ObjectMember, SourceType, Visit, walk_expression};
mod scopes;

#[derive(Default)]
pub(super) struct DebugInfo {
    pub ignored: Vec<usize>,
    pub scopes: Vec<Option<String>>,
    pub ranges: Vec<String>,
}

pub(super) fn internal(name: &str) -> bool {
    name == ".wake/entry.tsx"
        || name.split('/').any(|part| part == "node_modules")
        || name
            .strip_prefix("wake-workspace:///")
            .unwrap_or(name)
            .starts_with("npm/aot-dom/dist/")
            && name.ends_with(".mjs")
}

// Resolve engine cells while the build generation is active. HTTP readers
// retain only the few parsed modules needed for JSX events and AOT scopes.
pub(super) fn debug_input(
    module: &ModuleRec,
    name: &str,
    bundler: &IncrementalBundler,
) -> Option<Arc<ParsedModule>> {
    if !bundler.jsx.dev
        || bundler.minify
        || internal(name)
        || !(matches!(module.source_type, SourceType::Tsx | SourceType::Jsx)
            || module
                .deps
                .iter()
                .any(|dep| dep.specifier == "@crab-dev/aot-dom"))
    {
        return None;
    }
    module
        .parsed
        .clone()
        .or_else(|| module.parse_vc.map(|vc| bundler.engine.enter(|| vc.read())))
}

pub(super) fn annotate(
    map: &mut SourceMap,
    sources: &[&super::Source],
    interner: &wake_common::Interner,
) -> DebugInfo {
    let mut info = DebugInfo::default();
    let mut entries = FxHashMap::default();
    let mut scopes = scopes::Encoder::default();
    for (index, source) in sources.iter().enumerate() {
        if internal(&source.name) {
            info.ignored.push(index);
            continue;
        }
        let Some(parsed) = &source.parsed else {
            continue;
        };
        parsed.ast.with_ast(|program| {
            let mut names = FxHashMap::default();
            Events {
                source: &parsed.source,
                index: index as u32,
                entries: &mut entries,
                names: &mut names,
            }
            .visit_program(program);
            if parsed.deps.iter().any(|dep| {
                dep.specifier == "@crab-dev/aot-dom" || dep.specifier == "@crab-dev/aot-dom/static"
            }) {
                scopes.add(index, map, parsed, program, interner, &names);
            }
        });
    }
    (info.scopes, info.ranges) = scopes.finish(map.sources.len());
    if !entries.is_empty() {
        // A line breakpoint resolves to the first original column, normally the JSX factory
        // call. Add a separate stop in the space immediately before the body. The executable
        // token itself keeps its exact column for stack traces, profiling and column stops.
        let mut additions = Vec::new();
        let mut last = None;
        for m in &map.mappings {
            if !m.is_unmapped
                && let Some(start) = entries.remove(&(m.src_index, m.src_offset))
                && m.gen_col > 0
                && last != Some((m.gen_line, m.gen_col - 1))
            {
                additions.push(Mapping {
                    gen_col: m.gen_col - 1,
                    src_offset: start,
                    name_index: None,
                    ..*m
                });
            }
            last = Some((m.gen_line, m.gen_col));
        }
        map.mappings.extend(additions);
    }
    info
}

struct Events<'s> {
    names: &'s mut FxHashMap<wake_common::Span, wake_common::Atom>,
    source: &'s str,
    index: u32,
    entries: &'s mut FxHashMap<(u32, u32), u32>,
}

impl<'a> Visit<'a> for Events<'_> {
    fn visit_function(&mut self, function: &wake_ecma_ast::Function<'a>) {
        if let Some(id) = function.id {
            self.names.insert(function.span, id.name);
        }
        wake_ecma_ast::walk_function(self, function);
    }
    fn visit_expression(&mut self, expression: &Expression<'a>) {
        if let Expression::Object(props) = expression
            && self.source.as_bytes().get(props.span.lo as usize) == Some(&b'<')
        {
            for member in &props.properties {
                let ObjectMember::Property(prop) = member else {
                    continue;
                };
                let Expression::Arrow(arrow) = prop.value else {
                    continue;
                };
                let key = &self.source[prop.span.lo as usize..prop.span.hi as usize];
                if !key.starts_with("on")
                    || key.len() <= 2
                    || !key.chars().all(char::is_alphanumeric)
                {
                    continue;
                }
                let entry = match arrow.body {
                    ArrowBody::Expression(e) => e.span().lo,
                    ArrowBody::Block(b) => match b.statements.first() {
                        Some(statement) => statement.span().lo,
                        None => continue,
                    },
                };
                let before = &self.source[..entry as usize];
                let start = before
                    .rmatch_indices(['\n', '\r', '\u{2028}', '\u{2029}'])
                    .next()
                    .map_or(0, |(i, separator)| i + separator.len());
                if let Some(prefix) = before.get(start..prop.span.lo as usize) {
                    let prefix = prefix.trim_start();
                    if prefix.starts_with('<') || prefix.is_empty() {
                        self.entries.insert((self.index, entry), start as u32);
                    }
                }
            }
        }
        walk_expression(self, expression);
    }
}
