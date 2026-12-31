//! ECMA-426 scope trees. Only publish lexical ranges proven by the original
//! resolver and final token placements. Missing metadata falls back to V8 scopes.
use super::{FxHashMap, SourceMap};
use crate::incremental::ParsedModule;
use wake_common::{Atom, Interner, Span, source::EcmaPositions};
use wake_ecma_ast::Program;
use wake_ecma_codegen::sourcemap::{unsigned_vlq, vlq};
use wake_ecma_semantic::{DeclKind, ScopeKind, analyze_with_regions};

type Position = (u32, u32);

struct Scope {
    span: Span,
    frame: bool,
    name: Option<u32>,
    vars: Vec<(u32, u32)>,
    start: Position,
    end: Position,
    children: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Encoder {
    // Index once per chunk, so a project of N stateful modules doesn't scan
    // the complete chunk's token and name tables N times.
    mapping_bounds: Vec<std::ops::Range<usize>>,
    name_indices: FxHashMap<String, u32>,
    originals: Vec<Option<String>>,
    ranges: Vec<(Position, Vec<Scope>, usize)>,
    name: i64,
    variable: i64,
}

fn position(out: &mut String, previous: &mut Position, current: Position, omit_zero: bool) {
    let lines = current.0 - previous.0;
    if lines > 0 || !omit_zero {
        unsigned_vlq(out, lines.into());
    }
    let col = if lines == 0 {
        current.1 - previous.1
    } else {
        current.1
    };
    unsigned_vlq(out, col.into());
    *previous = current;
}

impl Encoder {
    fn intern(&mut self, map: &mut SourceMap, name: String) -> u32 {
        *self.name_indices.entry(name.clone()).or_insert_with(|| {
            let index = map.names.len() as u32;
            map.names.push(name);
            index
        })
    }

    pub(super) fn add(
        &mut self,
        index: usize,
        map: &mut SourceMap,
        parsed: &ParsedModule,
        program: &Program<'_>,
        interner: &Interner,
        names: &FxHashMap<Span, Atom>,
    ) {
        let (model, mut regions) = analyze_with_regions(program, interner);
        let states = wake_ecma_minify::aot_state_bindings(program, interner, &model);
        if states.is_empty() {
            return;
        }
        if self.mapping_bounds.is_empty() {
            self.mapping_bounds
                .resize(map.sources.len(), usize::MAX..usize::MAX);
            for (i, m) in map
                .mappings
                .iter()
                .enumerate()
                .filter(|(_, m)| !m.is_unmapped)
            {
                let range = &mut self.mapping_bounds[m.src_index as usize];
                range.start = range.start.min(i);
                range.end = i + 1;
            }
            self.name_indices.extend(
                map.names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (n.clone(), i as u32)),
            );
        }
        if self.mapping_bounds[index].is_empty() {
            return;
        }
        regions.insert(0, Span::new(0, parsed.source.len() as u32));
        let mut scopes: Vec<Scope> = Vec::new();
        let mut parents = Vec::new();
        // Scope IDs follow the resolver's lexical traversal. Bail out on synthetic,
        // overlapping or split environments instead of guessing at a binding.
        for (id, env) in model.scopes.iter().enumerate() {
            let Some(&span) = regions.get(&(id as u32)) else {
                return;
            };
            // The hoisted JSX location helper precedes every source scope.
            // Keep its resolver slot so symbol IDs stay aligned, but omit its
            // empty range from both trees below. A later dummy span would
            // break the sorted lookup used for source offsets.
            let synthetic_prefix = span.is_dummy()
                && env.kind == ScopeKind::Function
                && env.parent == Some(0)
                && scopes.last().is_some_and(|previous| previous.span.lo == 0);
            if (span.is_empty() && !synthetic_prefix) || span.hi as usize > parsed.source.len() {
                return;
            }
            if let Some(parent) = env.parent {
                let outer = &mut scopes[parent as usize];
                if !outer.span.contains(span) {
                    return;
                }
                if let Some(&prev) = outer.children.last()
                    && scopes[prev].span.hi > span.lo
                {
                    return;
                }
                scopes[parent as usize].children.push(id);
            }
            parents.push(env.parent);
            scopes.push(Scope {
                span,
                frame: env.kind == ScopeKind::Function,
                name: names
                    .get(&span)
                    .map(|atom| self.intern(map, interner.resolve(*atom))),
                vars: vec![],
                start: (u32::MAX, 0),
                end: (0, 0),
                children: vec![],
            });
        }
        let mut state_names = wake_common::FxHashSet::default();
        for (id, symbol) in model.symbols.iter().enumerate() {
            if symbol.span.is_dummy()
                || matches!(symbol.decl_kind, DeclKind::Import | DeclKind::Arguments)
            {
                continue;
            }
            let name = interner.resolve(symbol.name);
            let var = self.intern(map, name.clone());
            let binding = if states.contains(&(id as u32)) {
                state_names.insert(symbol.name);
                self.intern(map, format!("{name}.value"))
            } else {
                var
            };
            scopes[symbol.scope as usize].vars.push((var, binding));
        }
        // An expression evaluated in a nested scope cannot address a hidden outer reader.
        if model
            .symbols
            .iter()
            .filter(|s| !s.span.is_dummy() && state_names.contains(&s.name))
            .count()
            != states.len()
        {
            return;
        }
        for m in map.mappings[self.mapping_bounds[index].clone()]
            .iter()
            .filter(|m| !m.is_unmapped && m.src_index as usize == index)
        {
            let mut i = scopes
                .partition_point(|s| s.span.lo <= m.src_offset)
                .saturating_sub(1);
            loop {
                let scope = &mut scopes[i];
                if scope.span.contains_offset(m.src_offset) {
                    scope.start = scope.start.min((m.gen_line, m.gen_col));
                    scope.end = scope.end.max((m.gen_line, m.gen_col + 1));
                }
                let Some(next) = parents[i] else { break };
                i = next as usize;
            }
        }
        // Empty blocks and erased declarations have no generated range. Omit them
        // from both trees so the original and generated preorder stay in sync.
        let present: Vec<_> = scopes.iter().map(|s| s.start < s.end).collect();
        for scope in &mut scopes {
            scope.children.retain(|&id| present[id]);
        }
        if !present[0]
            || scopes.iter().any(|s| {
                s.children
                    .windows(2)
                    .any(|w| scopes[w[0]].end > scopes[w[1]].start)
            })
        {
            return;
        }
        let source = EcmaPositions::new(&parsed.source);
        let mut tree = String::new();
        self.name = 0;
        self.variable = 0;
        self.original(&mut tree, &source, &scopes, 0, &mut (0, 0));
        self.originals.resize(index, None);
        self.originals.push(Some(tree));
        self.ranges.push((scopes[0].start, scopes, index));
    }

    fn original(
        &mut self,
        out: &mut String,
        source: &EcmaPositions<'_>,
        scopes: &[Scope],
        id: usize,
        pos: &mut Position,
    ) {
        let scope = &scopes[id];
        out.push('B');
        unsigned_vlq(
            out,
            u64::from(scope.name.is_some()) | (u64::from(scope.frame) << 2),
        );
        position(out, pos, source.location0_utf16(scope.span.lo), false);
        if let Some(name) = scope.name {
            vlq(out, i64::from(name) - self.name);
            self.name = i64::from(name);
        }
        if !scope.vars.is_empty() {
            out.push_str(",D");
            for &(var, _) in &scope.vars {
                vlq(out, i64::from(var) - self.variable);
                self.variable = i64::from(var);
            }
        }
        for &child in &scope.children {
            out.push(',');
            self.original(out, source, scopes, child, pos);
        }
        out.push_str(",C");
        position(out, pos, source.location0_utf16(scope.span.hi), false);
    }

    fn generated(out: &mut String, scopes: &[Scope], id: usize, base: usize, pos: &mut Position) {
        let scope = &scopes[id];
        if id != 0 {
            out.push(',');
        }
        out.push('E');
        unsigned_vlq(
            out,
            2 | u64::from(scope.start.0 != pos.0) | (u64::from(scope.frame) << 2),
        );
        position(out, pos, scope.start, true);
        vlq(out, if id == 0 { base as i64 } else { 0 });
        // The original tree omits scopes without generated positions. Its
        // definitions are visited in the same preorder as the generated tree.
        vlq(out, if id == 0 { 0 } else { 1 });
        if !scope.vars.is_empty() {
            out.push_str(",G");
            for &(_, binding) in &scope.vars {
                unsigned_vlq(out, u64::from(binding) + 1);
            }
        }
        for &child in &scope.children {
            Self::generated(out, scopes, child, base, pos);
        }
        out.push_str(",F");
        position(out, pos, scope.end, true);
    }

    pub(super) fn finish(mut self, count: usize) -> (Vec<Option<String>>, Vec<String>) {
        if self.ranges.is_empty() {
            return Default::default();
        }
        self.originals.resize(count, None);
        let mut ranges = Vec::new();
        self.ranges.sort_unstable_by_key(|r| r.0);
        let mut pos = (0, 0);
        for (start, scopes, base) in self.ranges {
            if start < pos {
                return Default::default();
            }
            let mut out = String::new();
            Self::generated(&mut out, &scopes, 0, base, &mut (0, 0));
            ranges.push(out);
            pos = scopes[0].end;
        }
        (self.originals, ranges)
    }
}
