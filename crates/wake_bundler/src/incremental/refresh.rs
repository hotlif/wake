//! Revalidate one module against its retained dependencies. Both the build
//! owner and detached worker batches run the same query and shape check.
use super::*;

pub(super) struct Item {
    pub id: u32,
    pub source_type: SourceType,
    pub content_key: u64,
    pub content_vc: Vc<Content>,
}

pub(super) struct Update {
    pub id: u32,
    pub old_key: u64,
    pub key: u64,
    pub may_have_resources: bool,
    pub had_tla: bool,
    pub has_tla: bool,
    pub memory: Option<(bool, MemoryScanSummary)>,
}

pub(super) struct Parser {
    compiler: CompilerBackend,
    interner: Arc<Interner>,
    jsx: JsxRuntimeOptions,
    target: TargetEnv,
    css_in_js: bool,
    need_uses: bool,
}

impl Parser {
    pub(super) fn new(driver: &IncrementalBundler, need_uses: bool) -> Self {
        Self {
            compiler: driver.compiler.clone(),
            interner: driver.interner.clone(),
            jsx: driver.jsx.clone(),
            target: driver.target.clone(),
            css_in_js: driver.css_in_js,
            need_uses,
        }
    }

    pub(super) fn parse(
        &self,
        rec: &mut ModuleRec,
        item: Item,
        previous: Option<&ScanFacts>,
        branch: Option<&mut early_effects::RefreshBatch>,
    ) -> Option<Update> {
        drop(rec.parsed.take());
        let path = &rec.path;
        let _progress = wake_common::progress::task("parse", || path_to_slash(path));
        let st = item.source_type;
        let target = IncrementalBundler::target_for_path(self.target.clone(), path);
        let file_name = self
            .jsx
            .script
            .development
            .unwrap_or(self.jsx.dev)
            .then(|| Arc::<str>::from(path_to_slash(path)));
        let (vc, parsed) = parse_request(
            item.content_vc,
            self.compiler.clone(),
            st,
            self.jsx.for_path(path),
            target,
            file_name,
        );
        if rec.source_type != st || !same_dependency_shape(&rec.deps, &parsed.deps) {
            return None;
        }
        // Reuse the cold scan's exact comparison, including dependency spans.
        // Only a prior simple_effect_facts result has complete root-only liveness.
        let mut batch = ScanBatch::default();
        if let (Some(old), Some(live)) = (previous, &rec.liveness)
            && rec.block_info.is_some_and(|info| info.binding_free_effects)
        {
            match old {
                ScanFacts::Portable(summary) => {
                    batch.recent = Some(EffectFacts {
                        live: Arc::clone(live),
                        summary: Arc::clone(summary),
                    })
                }
                ScanFacts::Bare => {
                    batch = ScanBatch::memory();
                    batch.bare_live = Some(live.clone());
                }
            }
        }
        let result = analyze_scan(
            Some(vc),
            parsed,
            &self.interner,
            self.need_uses,
            self.css_in_js,
            false,
            Some(&mut batch),
        );
        drop(_progress);
        let memory = match &result.summary {
            Some(ScanSummary::Ready(summary)) => {
                let stable = previous.is_some_and(|old| match (old, summary) {
                    (ScanFacts::Portable(a), ScanFacts::Portable(b)) => {
                        Arc::ptr_eq(a, b) || link_facts(a) == link_facts(b)
                    }
                    (ScanFacts::Bare, ScanFacts::Bare) => rec
                        .liveness
                        .as_ref()
                        .is_some_and(|old| old.root_refs == result.liveness.root_refs),
                    _ => false,
                });
                Some((
                    stable,
                    MemoryScanSummary {
                        parse: Some((item.content_vc, vc)),
                        facts: summary.clone(),
                        deps: result.deps.clone(),
                        liveness: Arc::clone(&result.liveness),
                        block_info: result.block_info,
                    },
                ))
            }
            _ => None,
        };
        if let (Some(branch), Some((true, _))) = (branch, &memory)
            && rec.content_key != item.content_key
        {
            branch.add(item.id, rec, &result);
        }
        let old_key = rec.content_key;
        rec.content_key = item.content_key;
        rec.content_vc = Some(item.content_vc);
        rec.deps = result.deps;
        rec.liveness = Some(result.liveness);
        rec.block_info = Some(result.block_info);
        let had_tla = rec.has_top_level_await;
        rec.has_top_level_await = result.parsed.has_top_level_await;
        rec.parse_vc = Some(vc);
        rec.parsed = Some(result.parsed);
        Some(Update {
            id: item.id,
            old_key,
            key: item.content_key,
            may_have_resources: result.block_info.may_have_meta_property,
            had_tla,
            has_tla: rec.has_top_level_await,
            memory,
        })
    }
}
