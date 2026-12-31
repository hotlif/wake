//! Compile only the static browser registry. User factories, the namespace
//! token and the plan are linked afterwards and never parsed a second time.
use super::{Interner, SourceType};
use std::sync::OnceLock;
use wake_ecma_codegen::{ModuleLinker, ModuleRequestKind};

struct Registry;
impl ModuleLinker for Registry {
    fn module_id(&self, _: &str, _: ModuleRequestKind) -> Option<u32> {
        None
    }
}

fn compile(source: &str, prefix: &str) -> Option<String> {
    let names = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &names, SourceType::Module);
    if parsed.has_errors() {
        return None;
    }
    let mut input = wake_ecma_minify::OptimizeInput::new(source);
    input.minify = true;
    input.set_bundled_commonjs(true);
    let optimized = wake_ecma_minify::optimize_one_shot(parsed.module, &names, &input).ok()?;
    let code = wake_ecma_codegen::codegen_optimized(&optimized, &names, &Registry, true);
    let code = code.trim();
    (code.starts_with(prefix) && code.len() < source.len()).then(|| code.to_owned())
}

pub(super) fn compact(prelude: &mut String, styles: bool, asynchronous: bool) {
    // Style loading and asynchronous evaluation independently change the
    // static registry. Project-specific retry IDs are linked after compaction.
    // Keep the original prelude if the template or optimizer changes shape.
    static CACHE: [OnceLock<Option<String>>; 4] = [const { OnceLock::new() }; 4];
    let Some(start) = prelude.find("var __wake__ = ").map(|i| i + 4) else {
        return;
    };
    let Some(end) = prelude.find("\nif (typeof process") else {
        return;
    };
    let index = usize::from(styles) + 2 * usize::from(asynchronous);
    if let Some(compact) = CACHE[index].get_or_init(|| {
        compile(&prelude[start..end], "__wake__=").filter(|js| {
            js.contains("__WAKE_NS__") && (asynchronous || js.contains("__WAKE_RETRY__"))
        })
    }) {
        prelude.replace_range(start..end, compact);
    }
}

/// Link only the formats selected by the application. The template is
/// static, so no per-build or project-specific strings enter this cache.
pub fn route_decoder(packed: bool, sparse: bool) -> &'static str {
    if !packed && !sparse {
        return "";
    }
    static DECODERS: [OnceLock<String>; 4] = [const { OnceLock::new() }; 4];
    DECODERS[usize::from(packed) * 2 + usize::from(sparse)].get_or_init(|| {
        let (head, rest) = include_str!("route_decoder.js")
            .split_once("/* PACKED */")
            .unwrap();
        let (matrix, rest) = rest.split_once("/* SPARSE */").unwrap();
        let (deltas, tail) = rest.split_once("/* END */").unwrap();
        let source = [
            head,
            if packed { matrix } else { "" },
            if sparse { deltas } else { "" },
            tail,
        ]
        .concat();
        compile(&source, "__wake__.routes=").unwrap_or(source)
    })
}

pub fn reverse_lookup() -> &'static str {
    static LOOKUP: OnceLock<String> = OnceLock::new();
    LOOKUP.get_or_init(|| {
        let source = include_str!("reverse_lookup.js");
        compile(source, "__wake__.slot=").unwrap_or_else(|| source.to_string())
    })
}
