use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use super::{
    RuntimeError, TranspiledModule, transpile_module_with_mappings, virtual_module_path,
    virtual_module_relative,
};

include!(concat!(env!("OUT_DIR"), "/wake_happy_dom_sources.rs"));
const PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/wake_happy_dom.zlib"));

pub(super) struct EmbeddedFile {
    key: &'static str,
    start: usize,
    end: usize,
    compiled: Mutex<Option<Arc<TranspiledModule>>>,
}

pub(super) fn find_path(path: &Path) -> Option<&'static EmbeddedFile> {
    let key = virtual_module_relative(path)?;
    let index = FILES
        .binary_search_by_key(&key.as_str(), |file| file.key)
        .ok()?;
    Some(&FILES[index])
}

impl EmbeddedFile {
    const fn new(key: &'static str, start: usize, end: usize) -> Self {
        Self {
            key,
            start,
            end,
            compiled: Mutex::new(None),
        }
    }

    pub(super) fn source(&self) -> &'static str {
        static SOURCES: OnceLock<String> = OnceLock::new();
        let text = SOURCES.get_or_init(|| {
            let mut text = String::with_capacity(RAW_LEN);
            flate2::read::ZlibDecoder::new(PACKED)
                .read_to_string(&mut text)
                .expect("invalid built-in DOM archive");
            assert_eq!(text.len(), RAW_LEN);
            text
        });
        &text[self.start..self.end]
    }

    fn compile_one(&self) -> Result<Arc<TranspiledModule>, RuntimeError> {
        // Transpilation does not follow imports. Never hold two file locks at once.
        let mut slot = self.compiled.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(body) = slot.as_ref() {
            return Ok(Arc::clone(body));
        }
        let body = transpile_module_with_mappings(&virtual_module_path(self.key), self.source())?;
        Ok(Arc::clone(slot.insert(Arc::new(body))))
    }

    // Only precompile already resolved, immutable siblings. Visit order, errors and
    // cancellation stay with the graph traversal. Bound the work before its next poll.
    pub(super) fn compile(
        &self,
        pending: &[(PathBuf, Option<String>)],
    ) -> Result<Arc<TranspiledModule>, RuntimeError> {
        if !self.needs_compilation() {
            return self.compile_one();
        }
        static LANES: OnceLock<usize> = OnceLock::new();
        let lanes = *LANES.get_or_init(|| {
            thread::available_parallelism()
                .map_or(1, usize::from)
                .min(8)
        });
        if lanes == 1 || pending.is_empty() {
            return self.compile_one();
        }
        // Parallel suites share the same work budget. Contending callers can
        // still compile their own current module and consume any ready results.
        static PREFETCH: Mutex<()> = Mutex::new(());
        let Ok(_permit) = PREFETCH.try_lock() else {
            return self.compile_one();
        };
        let mut batch = Vec::with_capacity((lanes - 1) * 3);
        for (path, source) in pending.iter().rev().take(96) {
            if source.is_none()
                && let Some(file) = find_path(path)
                && file.needs_compilation()
                && file.key != self.key
                && !batch.iter().any(|f: &&EmbeddedFile| f.key == file.key)
            {
                batch.push(file);
                if batch.len() == (lanes - 1) * 3 {
                    break;
                }
            }
        }
        if batch.is_empty() {
            return self.compile_one();
        }
        thread::scope(|scope| {
            for chunk in batch.chunks(batch.len().div_ceil(lanes - 1)) {
                // Spawn and parse failures fall back to the ordinary traversal.
                let _ = thread::Builder::new().spawn_scoped(scope, move || {
                    for file in chunk {
                        let _ = file.compile_one();
                    }
                });
            }
            self.compile_one()
        })
    }

    fn needs_compilation(&self) -> bool {
        self.compiled.try_lock().is_ok_and(|slot| slot.is_none())
    }
}

#[cfg(test)]
#[test]
fn archive_preserves_every_pinned_source_and_normalized_key() {
    assert!(PACKED.len() < RAW_LEN / 2);
    assert_eq!(ORIGINALS.len(), FILES.len());
    for &(key, original) in ORIGINALS {
        assert!(!key.contains('\\'));
        assert_eq!(
            find_path(&virtual_module_path(key)).unwrap().source(),
            original,
            "{key}"
        );
    }
    assert!(find_path(&virtual_module_path("unknown.js")).is_none());
}
