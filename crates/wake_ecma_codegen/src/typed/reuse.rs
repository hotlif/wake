//! A sealed transformation fixes the full token walk except for ordinary data operands.
//! Record boundaries as the typed emitter writes those operands. Only equal-width tokens
//! can share both byte request offsets and UTF-16 mapping columns.

use super::*;
use std::sync::{Arc, Mutex, Weak};
use wake_common::FxHashMap;

type Output = (
    String,
    ModuleMappings,
    Vec<GeneratedModuleRequest>,
    GeneratedModuleRuntimeNames,
);

// A layout captured without a map cannot satisfy a later mapped emission.
type LayoutShard = Mutex<FxHashMap<(usize, bool, bool), Arc<Layout>>>;

/// Bounded by the lifetime of a prepared optimizer batch. The weak key pins only
/// the allocation identity, never the optimizer's program or the interner.
#[derive(Debug, Default)]
pub struct OneShotEmitter {
    layouts: [LayoutShard; 16],
    #[cfg(test)]
    hits: std::sync::atomic::AtomicUsize,
}

#[derive(Debug)]
struct Layout {
    parameters: Weak<[NodeId]>,
    slots: Vec<Slot>,
    tail: Box<str>,
    bytes: usize,
    mappings: ModuleMappings,
    requests: Vec<GeneratedModuleRequest>,
    runtime: GeneratedModuleRuntimeNames,
}

#[derive(Debug)]
struct Slot {
    prefix: Box<str>,
    id: NodeId,
    bytes: usize,
    columns: usize,
    starts_with_digit: bool,
}

// Only quoted strings and positive finite numbers are parameterized. A number ends
// in a digit and can start with a digit or dot, strings start and end in a quote.
// These are the only relevant boundary classes for TypedEmitter::needs_separator.
impl Layout {
    fn emit(&self, program: &TypedProgram, minify: bool) -> Option<Output> {
        let mut out = String::with_capacity(self.bytes);
        for slot in &self.slots {
            let text = match program.node(slot.id)?.data() {
                IrNodeData::StringLiteral { value } => quote_string(value, minify),
                IrNodeData::NumberLiteral { value } if value.is_finite() && *value > 0.0 => {
                    number_source(*value, minify)
                }
                _ => return None,
            };
            if text.len() != slot.bytes
                || text.as_bytes().first()?.is_ascii_digit() != slot.starts_with_digit
                || text.encode_utf16().count() != slot.columns
                || text.contains('\n')
            {
                return None;
            }
            out.push_str(&slot.prefix);
            out.push_str(&text);
        }
        out.push_str(&self.tail);
        Some((
            out,
            self.mappings.clone(),
            self.requests.clone(),
            self.runtime.clone(),
        ))
    }
}

pub(super) struct Capture {
    ids: Arc<[NodeId]>,
    slots: Vec<Slot>,
    cursor: usize,
}

impl Capture {
    pub(super) fn token(&mut self, id: NodeId, out: &str, text: &str) {
        if out.len() > 16384 || self.ids.binary_search(&id).is_err() {
            return;
        }
        self.slots.push(Slot {
            prefix: out[self.cursor..].into(),
            id,
            bytes: text.len(),
            columns: text.encode_utf16().count(),
            starts_with_digit: text.as_bytes()[0].is_ascii_digit(),
        });
        self.cursor = out.len() + text.len();
    }

    fn finish(self, output: &Output) -> Option<Layout> {
        if output.0.len() > 16384 || self.slots.len() != self.ids.len() {
            return None;
        }
        let mut emitted: Vec<_> = self.slots.iter().map(|slot| slot.id).collect();
        emitted.sort_unstable();
        if emitted.as_slice() != self.ids.as_ref() {
            return None;
        }
        Some(Layout {
            parameters: Arc::downgrade(&self.ids),
            slots: self.slots,
            tail: output.0[self.cursor..].into(),
            bytes: output.0.len(),
            mappings: output.1.clone(),
            requests: output.2.clone(),
            runtime: output.3.clone(),
        })
    }
}

impl OneShotEmitter {
    #[cfg(test)]
    pub(crate) fn hits(&self) -> usize {
        self.hits.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn try_emit(
        &self,
        program: &TypedProgram,
        minify: bool,
        ids: &Arc<[NodeId]>,
        want_map: bool,
    ) -> Option<Output> {
        let key = (Arc::as_ptr(ids).addr(), minify, want_map);
        let layout = self.layouts[(key.0 >> 5) % self.layouts.len()]
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&key)?
            .clone();
        if !layout.parameters.ptr_eq(&Arc::downgrade(ids)) {
            return None;
        }
        let output = layout.emit(program, minify)?;
        #[cfg(test)]
        self.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(output)
    }

    pub(crate) fn emit_finalized(
        &self,
        program: &FinalizedTypedProgram,
        minify: bool,
        want_map: bool,
    ) -> Output {
        let Some(ids) = program.emission_parameters().filter(|ids| ids.len() <= 512) else {
            return codegen_finalized_typed_with_requests(program, minify, want_map);
        };
        let key = (Arc::as_ptr(ids).addr(), minify, want_map);
        let shard = &self.layouts[(key.0 >> 5) % self.layouts.len()];
        if shard
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .contains_key(&key)
        {
            return codegen_finalized_typed_with_requests(program, minify, want_map);
        }

        let mut capture = Capture {
            ids: ids.clone(),
            slots: Vec::with_capacity(ids.len()),
            cursor: 0,
        };
        let (code, mappings, requests) = emit_tokens(
            program.program(),
            minify,
            want_map,
            program.generated_module_requests(),
            Some(&mut capture),
        );
        let output = (
            code,
            mappings.unwrap_or_default(),
            requests,
            generated_module_runtime_names(program.program(), program.plan()),
        );
        if let Some(layout) = capture.finish(&output) {
            let mut layouts = shard.lock().unwrap_or_else(|err| err.into_inner());
            if layouts.len() >= 16 {
                layouts.retain(|_, value| value.parameters.strong_count() > 0);
            }
            if layouts.len() < 16 {
                layouts.entry(key).or_insert_with(|| Arc::new(layout));
            }
        }
        output
    }
}
