use super::*;

fn envelope(payload: &[u8]) -> Vec<u8> {
    let mut prefix = [0_u8; 16];
    prefix[..4].copy_from_slice(MAGIC);
    prefix[4..8].copy_from_slice(&SCHEMA.to_le_bytes());
    prefix[8..].copy_from_slice(&(payload.len() as u64).to_le_bytes());
    let mut bytes = Vec::with_capacity(HEADER_LEN + payload.len());
    bytes.extend_from_slice(&prefix);
    bytes.extend_from_slice(&envelope_checksum(&prefix, payload).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

fn load_bytes(bytes: &[u8]) -> CacheLoadOutcome {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    std::fs::write(&path, bytes).unwrap();
    BuildCache::load(&path)
}

fn loaded(outcome: CacheLoadOutcome) -> BuildCache {
    match outcome {
        CacheLoadOutcome::Loaded(cache) => *cache,
        other => panic!("expected loaded cache, got {other:?}"),
    }
}

fn empty_payload() -> Vec<u8> {
    let mut payload = Vec::new();
    put_u32(&mut payload, 0).unwrap();
    put_u32(&mut payload, 0).unwrap();
    put_u32(&mut payload, 0).unwrap();
    put_u32(&mut payload, 0).unwrap();
    payload
}

fn put_empty_summary(payload: &mut Vec<u8>, key: u64) {
    put_u64(payload, key).unwrap();
    put_u32(payload, 0).unwrap();
    put_u32(payload, 0).unwrap();
    put_bool(payload, false).unwrap();
    put_liveness(
        payload,
        &CachedLiveness::default(),
        &mut EncodeBudget::default(),
    )
    .unwrap();
    put_bool(payload, false).unwrap();
    put_bool(payload, false).unwrap();
    put_bool(payload, false).unwrap();
}

fn retained(specifier: &str, kind: CachedModuleRequestKind) -> CachedRetainedRequest {
    CachedRetainedRequest {
        specifier: specifier.into(),
        kind,
    }
}

fn sample() -> BuildCache {
    let mut c = BuildCache::new();
    c.put_summary(
        0xDEAD_BEEF,
        ModuleSummary {
            deps: vec![CachedDep {
                specifier: "./a.js".into(),
                kind: 2,
                lo: 3,
                hi: 9,
            }],
            uses: vec![CachedUse {
                specifier: "@example/view".into(),
                all: false,
                reexport: false,
                names: vec!["useState".into(), "default".into()],
            }],
            has_top_level_await: true,
            liveness: CachedLiveness {
                root_refs: vec!["sideEffect".into()],
                ..CachedLiveness::default()
            },
            concat_is_esm: true,
            concat_block_safe: true,
            concat_observes_commonjs_bindings: false,
        },
    );
    c.put_body(
        0x1234_5678_9ABC_DEF0_1111_2222_3333_4444,
        Arc::new("9;exports.x = 1;".to_string()),
    );
    c.put_retained_requests(
        0x1234_5678_9ABC_DEF0_1111_2222_3333_4444,
        Arc::new(vec![
            retained("./a.js", CachedModuleRequestKind::StaticImport),
            retained("./z.js", CachedModuleRequestKind::Require),
        ]),
    );
    c.put_mappings(
        0x1234_5678_9ABC_DEF0_1111_2222_3333_4444,
        Arc::new(CachedModuleMappings {
            mappings: vec![
                CachedMapping {
                    gen_line: 1,
                    gen_col: 2,
                    src_index: 0,
                    src_offset: 7,
                    name_index: Some(0),
                    is_unmapped: false,
                },
                CachedMapping {
                    gen_line: 1,
                    gen_col: 9,
                    src_index: 0,
                    src_offset: 0,
                    name_index: None,
                    is_unmapped: true,
                },
            ],
            names: vec!["descriptiveName".into()],
            generated_module_requests: vec![CachedModuleRequest {
                start: 0,
                end: 1,
                specifier: "./dep.js".into(),
                kind: CachedModuleRequestKind::StaticImport,
                role: CachedModuleRequestRole::DiscardedStatic,
            }],
            runtime_names: CachedModuleRuntimeNames {
                module: "$module".into(),
                exports: "_exports2".into(),
                require: "require$3".into(),
                capabilities: CachedModuleRuntimeCapabilities {
                    meta_url: true,
                    object_define_property: true,
                    live_export_getter: true,
                    ..CachedModuleRuntimeCapabilities::default()
                },
            },
        }),
    );
    c
}

#[test]
fn in_place_encoding_matches_the_original_envelope() {
    let mut cache = BuildCache::new();
    cache.put_summary(7, ModuleSummary::default());
    let mut payload = Vec::new();
    put_u32(&mut payload, 1).unwrap();
    put_empty_summary(&mut payload, 7);
    payload.extend_from_slice(&empty_payload()[4..]);
    assert_eq!(cache.encode().unwrap(), envelope(&payload));
}

#[test]
fn mapping_rows_preserve_the_wire_format_and_reject_invalid_flags() {
    let mut cache = BuildCache::new();
    let mapping = CachedMapping {
        gen_line: 1,
        gen_col: 2,
        src_index: 3,
        src_offset: 4,
        name_index: None,
        is_unmapped: true,
    };
    cache.put_emission(
        5,
        Arc::new("a".into()),
        Arc::new(CachedModuleMappings {
            mappings: vec![mapping, mapping],
            ..Default::default()
        }),
    );
    let encoded = cache.encode().unwrap();
    let payload = &encoded[HEADER_LEN..];
    let mut row = Vec::new();
    for value in [1, 2, 3, 4, u32::MAX] {
        put_u32(&mut row, value).unwrap();
    }
    put_bool(&mut row, true).unwrap();
    let rows = row.repeat(2);
    let start = payload.windows(rows.len()).position(|p| p == rows).unwrap();
    let back = loaded(load_bytes(&encoded));
    assert_eq!(back.mappings[&5].mappings, [mapping, mapping]);
    let last = start + rows.len() - 1;
    assert!(matches!(
        load_bytes(&envelope(&payload[..last])),
        CacheLoadOutcome::Corrupt(CacheDecodeError::TruncatedPayload)
    ));
    let mut bad = payload.to_vec();
    bad[last] = 2;
    assert!(matches!(
        load_bytes(&envelope(&bad)),
        CacheLoadOutcome::Corrupt(CacheDecodeError::InvalidTag {
            field: "unmapped mapping",
            value: 2
        })
    ));
}

#[test]
fn roundtrip_encode_decode() {
    let c = sample();
    let bytes = c.encode().unwrap();
    assert_eq!(&bytes[..4], MAGIC);
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 24);
    assert_eq!(
        u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize,
        bytes.len() - HEADER_LEN
    );
    let mut back = loaded(load_bytes(&bytes));
    assert_eq!(
        back.summary(0xDEAD_BEEF).unwrap().deps[0].specifier,
        "./a.js"
    );
    assert_eq!(
        back.mappings(0x1234_5678_9ABC_DEF0_1111_2222_3333_4444)
            .expect("cached mappings")
            .mappings[1],
        CachedMapping {
            gen_line: 1,
            gen_col: 9,
            src_index: 0,
            src_offset: 0,
            name_index: None,
            is_unmapped: true,
        }
    );
    assert_eq!(back.summary(0xDEAD_BEEF).unwrap().uses[0].names.len(), 2);
    assert!(back.summary(0xDEAD_BEEF).unwrap().has_top_level_await);
    assert_eq!(
        back.summary(0xDEAD_BEEF).unwrap().liveness.root_refs,
        ["sideEffect"]
    );
    assert_eq!(
        back.body(0x1234_5678_9ABC_DEF0_1111_2222_3333_4444)
            .as_deref()
            .map(String::as_str),
        Some("9;exports.x = 1;")
    );
    assert!(back.body(0).is_none());
    assert_eq!(
        back.retained_requests(0x1234_5678_9ABC_DEF0_1111_2222_3333_4444)
            .expect("cached retained dependencies")
            .as_slice(),
        [
            retained("./a.js", CachedModuleRequestKind::StaticImport),
            retained("./z.js", CachedModuleRequestKind::Require),
        ]
    );
    assert!(back.retained_requests(0).is_none());
    assert_eq!(
        back.mappings(0x1234_5678_9ABC_DEF0_1111_2222_3333_4444)
            .expect("cached mappings")
            .mappings[0],
        CachedMapping {
            gen_line: 1,
            gen_col: 2,
            src_index: 0,
            src_offset: 7,
            name_index: Some(0),
            is_unmapped: false,
        }
    );
    assert_eq!(
        back.mappings(0x1234_5678_9ABC_DEF0_1111_2222_3333_4444)
            .expect("cached mappings")
            .names,
        ["descriptiveName"]
    );
    assert_eq!(
        back.mappings(0x1234_5678_9ABC_DEF0_1111_2222_3333_4444)
            .expect("cached mappings")
            .generated_module_requests,
        [CachedModuleRequest {
            start: 0,
            end: 1,
            specifier: "./dep.js".into(),
            kind: CachedModuleRequestKind::StaticImport,
            role: CachedModuleRequestRole::DiscardedStatic,
        }]
    );
    assert_eq!(
        back.mappings(0x1234_5678_9ABC_DEF0_1111_2222_3333_4444)
            .expect("cached mappings")
            .runtime_names,
        CachedModuleRuntimeNames {
            module: "$module".into(),
            exports: "_exports2".into(),
            require: "require$3".into(),
            capabilities: CachedModuleRuntimeCapabilities {
                meta_url: true,
                object_define_property: true,
                live_export_getter: true,
                ..CachedModuleRuntimeCapabilities::default()
            },
        }
    );
    assert!(back.mappings(0).is_none());
}

#[test]
fn bad_magic_and_schema_have_distinct_outcomes() {
    for previous in [13_u32, 14, 21, 22, 23] {
        let mut bytes = sample().encode().unwrap();
        bytes[4..8].copy_from_slice(&previous.to_le_bytes());
        assert!(
            matches!(load_bytes(&bytes), CacheLoadOutcome::Incompatible { found_schema } if found_schema == previous)
        );
    }
    assert!(matches!(
        load_bytes(b"XXXX................."),
        CacheLoadOutcome::Corrupt(CacheDecodeError::InvalidMagic)
    ));
    let mut bytes = MAGIC.to_vec();
    bytes.extend_from_slice(&(delta::SCHEMA_ID + 1).to_le_bytes());
    assert!(matches!(
        load_bytes(&bytes),
        CacheLoadOutcome::Incompatible { found_schema } if found_schema == delta::SCHEMA_ID + 1
    ));
}

#[test]
fn store_load_file() {
    let dir = std::env::temp_dir();
    let path = dir.join("wake_cache_roundtrip_test.bin");
    let mut cache = sample();
    cache.store(&path).unwrap();
    let mut loaded = loaded(BuildCache::load(&path));
    assert_eq!(loaded.summary(0xDEAD_BEEF).unwrap().deps[0].kind, 2);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn first_store_preserves_local_summary_storage_and_does_not_republish_evicted_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let mut cache = sample();
    let expected = cache.encode().unwrap();
    let storage = cache.summaries[&0xDEAD_BEEF].deps.as_ptr();
    cache.store(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), expected);
    assert_eq!(cache.summaries[&0xDEAD_BEEF].deps.as_ptr(), storage);
    assert!(!cache.is_dirty());
    std::fs::remove_file(&path).unwrap();
    cache.put_summary(123, ModuleSummary::default());
    cache.store(&path).unwrap();
    let reloaded = loaded(BuildCache::load(&path));
    assert_eq!(reloaded.summaries.len(), 1);
    assert!(reloaded.summaries.contains_key(&123));
    assert!(reloaded.bodies.is_empty());
}

#[test]
fn prepared_store_is_memory_only_and_matches_an_ordinary_first_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let writer = sample();
    let expected = writer.encode().unwrap();
    let mut prepared = writer.prepare_first_store();
    assert!(prepared.first.is_some());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    assert_eq!(prepared.store(&path).unwrap(), CacheStoreReport::default());
    assert_eq!(std::fs::read(&path).unwrap(), expected);
    assert!(!prepared.into_cache().is_dirty());
}

#[test]
fn first_store_encodes_mapping_partitions_in_canonical_key_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let mut cache = sample();
    let module = Arc::clone(cache.mappings.values().next().unwrap());
    for key in (0..8197).rev() {
        cache.put_emission(key, Arc::new(format!("9;/*雪{key}*/")), module.clone());
    }
    let expected = cache.encode().unwrap();
    let mut prepared = cache.prepare_first_store();
    if thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
        assert!(prepared.first.as_ref().unwrap().parts.len() > 1);
    }
    prepared.store(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), expected);
    let mut cache = prepared.into_cache();
    let mappings = cache.mappings.get_mut(&8196).unwrap();
    Arc::make_mut(mappings).mappings[0].name_index = Some(u32::MAX);
    let mut parts = Vec::new();
    assert_eq!(cache.encode_parts(None, &mut parts, 4), cache.encode());
    assert!(cache.encode().is_err());
}

#[test]
fn terminal_emissions_release_all_owners_even_without_analysis_records() {
    let mut cache = BuildCache::new();
    let body = Arc::new("x".to_owned());
    let mappings = Arc::new(CachedModuleMappings::default());
    for key in 0..8192 {
        cache.put_emission(key, body.clone(), mappings.clone());
    }
    assert_eq!(cache.release_workers(1), 1);
    assert_eq!(cache.release_workers(20), 4);
    let prepared = cache.prepare_first_store();
    let writer = prepared.into_cache();
    assert_eq!(Arc::strong_count(&body), 8193);
    assert_eq!(Arc::strong_count(&mappings), 8193);
    drop(writer.prepare_first_store());
    assert_eq!(Arc::strong_count(&body), 1);
    assert_eq!(Arc::strong_count(&mappings), 1);
}

#[test]
fn prepared_store_reloads_concurrent_writes_and_reports_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let mut prepared = sample().prepare_first_store();
    let mut other = BuildCache::new();
    other.put_summary(0xDEAD_BEEF, ModuleSummary::default());
    other.put_summary(42, ModuleSummary::default());
    other.store(&path).unwrap();
    let report = prepared.store(&path).unwrap();
    assert_eq!(report.dropped_conflicts, 1);
    let merged = loaded(BuildCache::load(&path));
    assert!(merged.summaries.contains_key(&42));
    assert!(!merged.summaries.contains_key(&0xDEAD_BEEF));
    assert_eq!(
        merged.encode().unwrap(),
        prepared.into_cache().encode().unwrap()
    );
}

#[test]
fn discarded_or_failed_preparation_preserves_the_dirty_writer() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    let writer = sample();
    let expected = writer.encode().unwrap();
    let writer = writer.prepare_first_store().into_cache();
    assert!(writer.is_dirty());
    std::fs::write(&file, b"sentinel").unwrap();
    let mut prepared = writer.prepare_first_store();
    assert!(prepared.store(&file.join("cache.bin")).is_err());
    let mut writer = prepared.into_cache();
    assert!(writer.is_dirty() && writer.only_authored_entries());
    assert_eq!(writer.encode().unwrap(), expected);
    writer.store(&dir.path().join("cache.bin")).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"sentinel");
}

#[test]
fn analysis_eviction_obeys_item_budget_and_finishes_releasing_old_owners() {
    let mut cache = BuildCache::new();
    let summary = Arc::new(ModuleSummary::default());
    for key in 0..4096 {
        cache.put_shared_summary(key, summary.clone());
    }
    let metadata = Arc::new(CachedModuleMappings {
        names: vec!["k".into(); MAX_CACHE_ITEMS / 1000],
        ..Default::default()
    });
    let limits = CacheLimits::default();
    for key in 0..1000 {
        cache.put_emission(key, Arc::new("x".into()), metadata.clone());
    }
    assert!(!cache.emissions_displace_analysis(&cache.emission_usage(), limits));
    cache.put_emission(1000, Arc::new("x".into()), metadata);
    assert!(cache.emissions_displace_analysis(&cache.emission_usage(), limits));
    let committed = cache.local_candidate(limits).unwrap();
    assert!(committed.summaries.is_empty());
    assert_eq!(committed.mappings.len(), 1000);
    assert!(!committed.bodies.contains_key(&0));
    assert_eq!(Arc::strong_count(&summary), 4097);
    cache.release_after_commit();
    assert_eq!(Arc::strong_count(&summary), 1);
}

#[test]
fn deferred_summaries_obey_eviction_hits_retry_and_conflict_resolution() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let called = Arc::new(AtomicUsize::new(0));
    let mut writer = BuildCache::new();
    let count = Arc::clone(&called);
    writer.put_deferred_summary(7, move || {
        count.fetch_add(1, Ordering::Relaxed);
        Arc::new(ModuleSummary {
            has_top_level_await: true,
            ..Default::default()
        })
    });
    assert!(writer.is_dirty() && !writer.is_empty());
    for key in 0..20 {
        writer.put_emission(key, Arc::new("x".repeat(512)), Arc::default());
    }
    let limits = CacheLimits {
        max_bytes: 3100,
        ..CacheLimits::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let mut prepared = writer.clone().prepare_with_limits(limits);
    let path = dir.path().join("empty.bin");
    prepared.store(&path).unwrap();
    let mut stored = prepared.into_cache();
    assert!(!stored.is_dirty() && stored.summary(7).is_none());
    assert_eq!(called.load(Ordering::Relaxed), 0);
    let mut retry = writer.clone().prepare_with_limits(limits);
    assert!(retry.store(&path.join("bad")).is_err());
    assert_eq!(called.load(Ordering::Relaxed), 0);
    let mut retry = retry.into_cache();
    let mut competitor = BuildCache::new();
    competitor.put_summary(7, ModuleSummary::default());
    competitor.put_summary(8, ModuleSummary::default());
    let other = dir.path().join("merged.bin");
    competitor.store(&other).unwrap();
    let mut pending = writer.prepare_with_limits(limits);
    assert_eq!(pending.store(&other).unwrap().dropped_conflicts, 1);
    assert_eq!(called.load(Ordering::Relaxed), 1);
    let mut result = loaded(BuildCache::load(&other));
    assert!(result.summary(7).is_none() && result.summary(8).is_some());
    assert!(retry.summary(7).unwrap().has_top_level_await);
    assert_eq!(retry.summary_hits, 1);
    assert_eq!(called.load(Ordering::Relaxed), 1);
    let saved = dir.path().join("retry.bin");
    retry.store(&saved).unwrap();
    assert!(
        loaded(BuildCache::load(&saved))
            .summary(7)
            .unwrap()
            .has_top_level_await
    );
}

#[test]
fn deferred_analysis_fits_and_matches_eager_bytes_and_recency() {
    let mut writer = BuildCache::new();
    writer.put_deferred_summary(1, || Arc::new(ModuleSummary::default()));
    let mut eager = BuildCache::new();
    eager.put_summary(1, ModuleSummary::default());
    let expected = eager.encode().unwrap();
    let prepared = writer.prepare_first_store();
    assert_eq!(prepared.first.as_ref().unwrap().bytes, expected);
    let mut writer = prepared.into_cache();
    assert_eq!(writer.summary_access, eager.summary_access);
    assert_eq!(writer.shared_summary(1), eager.shared_summary(1));
    assert_eq!(writer.summary_access, eager.summary_access);
}

#[test]
fn only_strictly_newer_emissions_over_budget_displace_all_analysis() {
    let mut cache = BuildCache::new();
    cache.put_summary(4, ModuleSummary::default());
    cache.put_retained_requests(7, Arc::new(vec![]));
    for key in 0..20 {
        cache.put_emission(key, Arc::new("x".repeat(512)), Arc::default());
    }
    let limits = CacheLimits {
        max_bytes: 3100,
        ..CacheLimits::default()
    };
    let emissions = cache.emission_usage();
    assert!(cache.emissions_displace_analysis(&emissions, limits));
    assert!(!cache.emissions_displace_analysis(&emissions, CacheLimits::default()));
    let mut expected = cache.clone();
    expected.compact(limits);
    let actual = cache.local_candidate(limits).unwrap();
    assert!(actual.summaries.is_empty() && actual.retained_requests.is_empty());
    assert_eq!(actual.encode().unwrap(), expected.encode().unwrap());
    assert_eq!(actual.body_access, expected.body_access);
    assert_eq!(actual.mapping_access, expected.mapping_access);
    assert_eq!(actual.access_clock, expected.access_clock);
    assert!(cache.shared_summary(4).is_some());
    assert!(!cache.emissions_displace_analysis(&emissions, limits));
    assert!(
        cache
            .local_candidate(limits)
            .unwrap()
            .summaries
            .contains_key(&4)
    );
    // A tie must use the ordinary eviction order.
    cache.summary_access.insert(4, cache.body_access[&0]);
    assert!(!cache.emissions_displace_analysis(&emissions, limits));
}

#[test]
fn oversized_local_snapshot_compacts_without_remerging_or_mutating_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let mut cache = BuildCache::new();
    for key in 0..8 {
        cache.put_summary(key, ModuleSummary::default());
        cache.put_emission(u128::from(key), Arc::new("ok".into()), Arc::default());
    }
    // Make a non-prefix pair the most recent entry. A failed store must still
    // be able to retry the original, uncompacted overlay.
    assert!(cache.body(1).is_some());
    let original = cache.encode().unwrap();
    let limits = CacheLimits {
        max_entries: 4,
        ..CacheLimits::default()
    };
    let mut expected = cache.clone();
    expected.compact(limits);
    let mut report = CacheStoreReport::default();
    let candidate = cache
        .reload_and_merge(&path, None, limits, &mut report)
        .unwrap()
        .unwrap();
    assert_eq!(report.dropped_conflicts, 0);
    assert_eq!(candidate.encode().unwrap(), expected.encode().unwrap());
    assert_eq!(candidate.bodies.len(), 2);
    assert!(candidate.mappings.contains_key(&1));
    assert!(candidate.authored_bodies.is_empty());
    assert!(cache.is_dirty() && cache.only_authored_entries());
    assert_eq!(cache.encode().unwrap(), original);
}

#[test]
fn additive_store_keeps_loaded_tables_and_matches_full_encoding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let mut seed = BuildCache::new();
    let add = |cache: &mut BuildCache, key: u64| {
        cache.put_summary(key, ModuleSummary::default());
        cache.put_retained_requests(key.into(), Arc::new(Vec::new()));
        cache.put_emission(
            key.into(),
            Arc::new(format!("let v={key};")),
            Arc::default(),
        );
    };
    for key in [2, 4, 6] {
        add(&mut seed, key);
    }
    seed.store(&path).unwrap();
    let mut cache = loaded(BuildCache::load(&path));
    for key in [5, 1, 8, 3] {
        add(&mut cache, key);
    }
    let expected = cache.encode().unwrap();
    // Rebuilding the latest map allocates a new slot even if its Arc is shared.
    let original_slot = std::ptr::from_ref(&cache.summaries[&2]);
    cache.store(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), expected);
    assert_eq!(loaded(BuildCache::load(&path)).encode().unwrap(), expected);
    assert_eq!(original_slot, std::ptr::from_ref(&cache.summaries[&2]));
    assert!(!cache.is_dirty());
}

#[test]
fn unsorted_snapshot_falls_back_to_canonical_full_encoding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let mut payload = Vec::new();
    put_u32(&mut payload, 2).unwrap();
    put_empty_summary(&mut payload, 12);
    put_empty_summary(&mut payload, 3);
    for _ in 0..3 {
        put_u32(&mut payload, 0).unwrap();
    }
    std::fs::write(&path, envelope(&payload)).unwrap();
    let mut cache = loaded(BuildCache::load(&path));
    assert!(cache.snapshot.is_none());
    cache.put_summary(7, ModuleSummary::default());
    let expected = cache.encode().unwrap();
    cache.store(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), expected);
}

#[test]
fn reused_rows_count_towards_the_nested_item_budget() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    sample().store(&path).unwrap();
    let mut writer = loaded(BuildCache::load(&path));
    let snapshot = Arc::get_mut(writer.snapshot.as_mut().unwrap()).unwrap();
    assert!(snapshot.items > 0);
    snapshot.items = MAX_CACHE_ITEMS;
    writer.put_retained_requests(
        42,
        Arc::new(vec![retained(
            "./mod.js",
            CachedModuleRequestKind::StaticImport,
        )]),
    );
    assert!(matches!(
        writer.store(&path),
        Err(CacheStoreError::Encode(CacheEncodeError::BudgetExceeded(
            "nested items"
        )))
    ));
    assert!(writer.is_dirty());
}

#[test]
fn changed_snapshot_with_unchanged_header_does_not_reuse_cached_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    sample().store(&path).unwrap();
    let mut writer = loaded(BuildCache::load(&path));
    writer.put_summary(17, ModuleSummary::default());
    let mut bytes = std::fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&path, bytes).unwrap();
    let report = writer.store(&path).unwrap();
    assert!(report.repaired_corrupt_latest);
    let result = loaded(BuildCache::load(&path));
    assert_eq!(result.summaries.len(), 1);
    assert!(result.summaries.contains_key(&17));
    assert!(result.bodies.is_empty());
}

#[test]
fn locked_reload_shares_equal_facts_and_keeps_different_disk_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let mut cache = sample();
    cache.store(&path).unwrap();
    let key = 0x1234_5678_9ABC_DEF0_1111_2222_3333_4444;
    let summary = cache.summaries[&0xDEAD_BEEF].clone();
    let body = cache.bodies[&key].clone();
    let requests = cache.retained_requests[&key].clone();
    let mappings = cache.mappings[&key].clone();
    cache.put_summary(1, ModuleSummary::default());
    cache.store(&path).unwrap();
    assert!(Arc::ptr_eq(&summary, &cache.summaries[&0xDEAD_BEEF]));
    assert!(Arc::ptr_eq(&body, &cache.bodies[&key]));
    assert!(Arc::ptr_eq(&requests, &cache.retained_requests[&key]));
    assert!(Arc::ptr_eq(&mappings, &cache.mappings[&key]));

    // Another writer replaces the contents at the same keys. None of these
    // entries are in our authored overlay, so the locked snapshot wins.
    let mut latest = sample();
    latest.put_summary(0xDEAD_BEEF, ModuleSummary::default());
    latest.put_retained_requests(key, Arc::new(Vec::new()));
    latest.put_emission(key, Arc::new("new".into()), Arc::default());
    std::fs::write(&path, latest.encode().unwrap()).unwrap();
    cache.put_summary(2, ModuleSummary::default());
    cache.store(&path).unwrap();
    latest.put_summary(2, ModuleSummary::default());
    assert_eq!(cache.encode().unwrap(), latest.encode().unwrap());
    assert_eq!(std::fs::read(path).unwrap(), latest.encode().unwrap());
}

#[test]
fn successful_store_commits_dirty_state() {
    let dir = std::env::temp_dir();
    let path = dir.join(format!(
        "wake_cache_commit_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut cache = sample();

    assert!(cache.is_dirty());
    cache.store(&path).unwrap();
    assert!(!cache.is_dirty());

    cache.put_body(99, Arc::new("changed".to_string()));
    cache.put_mappings(99, Arc::new(CachedModuleMappings::default()));
    assert!(cache.is_dirty());
    cache.store(&path).unwrap();
    assert!(!cache.is_dirty());
    let _ = std::fs::remove_file(path);
}

#[test]
fn failed_store_preserves_dirty_state_for_retry() {
    let dir = std::env::temp_dir().join(format!(
        "wake_cache_store_failure_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut cache = sample();

    assert!(cache.store(&dir).is_err());
    assert!(cache.is_dirty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stage_budgets_retain_legacy_limits_and_guard_each_stage() {
    let mut legacy = DecodeBudget::default();
    legacy
        .claim_entries(MAX_CACHE_ENTRIES, CacheStage::Analysis)
        .unwrap();
    assert!(legacy.claim_entries(1, CacheStage::Emission).is_err());
    let mut split = DecodeBudget {
        separate_stages: true,
        ..DecodeBudget::default()
    };
    for stage in [CacheStage::Analysis, CacheStage::Emission] {
        split.claim_entries(MAX_CACHE_ENTRIES, stage).unwrap();
        assert_eq!(
            split.claim_entries(1, stage),
            Err(CacheDecodeError::BudgetExceeded("top-level entries"))
        );
    }
    assert_eq!(
        EntryCounts {
            analysis: 1,
            emission: MAX_CACHE_ENTRIES - 1
        }
        .schema(),
        SCHEMA
    );
}

#[test]
fn large_cache_restores_both_stages_across_a_real_file_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    let mut cache = BuildCache::new();
    let summary = Arc::new(ModuleSummary::default());
    let retained = Arc::new(Vec::new());
    let body = Arc::new("x".to_owned());
    let mappings = Arc::new(CachedModuleMappings::default());
    let count = (MAX_CACHE_ENTRIES / 4 + 1) as u64;
    for i in 0..count {
        cache.put_shared_summary(i, summary.clone());
        cache.put_retained_requests(i.into(), retained.clone());
        cache.put_emission(i.into(), body.clone(), mappings.clone());
    }
    cache.store(&path).unwrap();
    assert!(Arc::ptr_eq(&summary, &cache.shared_summary(0).unwrap()));
    drop(cache);
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(bytes[4..8], STAGE_BUDGET_SCHEMA.to_le_bytes());
    let mut restored = loaded(BuildCache::load(&path));
    assert_eq!(restored.entry_counts().analysis, 2 * count as usize);
    assert!(restored.retained_requests(0).is_some());
    assert!(restored.body(0).is_some());
    assert!(restored.mappings(0).is_some());
    assert_eq!(restored.encode().unwrap(), bytes);
    // Same payload with a valid legacy checksum must still respect the old aggregate bound.
    assert!(matches!(
        load_bytes(&envelope(&bytes[HEADER_LEN..])),
        CacheLoadOutcome::Corrupt(CacheDecodeError::BudgetExceeded("top-level entries"))
    ));
}

#[test]
fn nested_item_pressure_evicts_old_emissions_before_encoding() {
    let mut cache = loaded(load_bytes(&BuildCache::new().encode().unwrap()));
    let base = cache.snapshot.clone().unwrap();
    // Share allocations in the test. Every serialized row still pays for all its segments.
    let mapping = CachedMapping {
        gen_line: 0,
        gen_col: 0,
        src_index: 0,
        src_offset: 0,
        name_index: None,
        is_unmapped: false,
    };
    let metadata = Arc::new(CachedModuleMappings {
        mappings: vec![mapping; MAX_CACHE_ITEMS / 1000],
        ..Default::default()
    });
    for key in 0..1000 {
        cache.put_emission(key, Arc::new("ok".into()), metadata.clone());
    }
    assert!(base.can_extend(&cache, CacheLimits::default()));
    cache.compact(CacheLimits::default());
    assert_eq!(cache.bodies.len(), 1000);
    cache.put_retained_requests(
        7,
        Arc::new(vec![retained(
            "./a.js",
            CachedModuleRequestKind::StaticImport,
        )]),
    );
    assert!(cache.body(0).is_some());
    assert!(!base.can_extend(&cache, CacheLimits::default()));
    cache.compact(CacheLimits::default());
    assert_eq!(cache.bodies.len(), 999);
    assert!(cache.mappings.contains_key(&0));
    assert!(!cache.bodies.contains_key(&1));
    assert!(!cache.mappings.contains_key(&1));
    assert!(cache.retained_requests.contains_key(&7));
}

#[test]
fn compaction_counts_the_same_nested_items_as_the_decoder() {
    let mut cache = sample();
    cache.put_summary(
        2,
        ModuleSummary {
            liveness: CachedLiveness {
                decls: vec![("x".into(), vec!["a".into(), "b".into()])],
                named_imports: vec![CachedNamedImport::default()],
                namespace_imports: vec![("ns".into(), "./a".into())],
                namespace_members: vec![("ns".into(), "keep".into())],
                pure_exports: vec!["make".into()],
                discarded_calls: vec![("build".into(), 10, 25)],
                dynamic_members: vec![("./dep".into(), "used".into())],
                reexport_star: vec!["./b".into()],
                ns_reexports: vec![("all".into(), "./c".into())],
                reexport_named: vec![("y".into(), "./d".into(), "z".into())],
                exports: vec![("x".into(), Some("x".into()))],
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let mut restored = loaded(load_bytes(&cache.encode().unwrap()));
    assert_eq!(
        restored.summary(2).unwrap().liveness.namespace_members,
        vec![("ns".into(), "keep".into())]
    );
    assert_eq!(
        restored.summary(2).unwrap().liveness.dynamic_members,
        vec![("./dep".into(), "used".into())]
    );
    assert_eq!(
        restored.summary(2).unwrap().liveness.discarded_calls,
        vec![("build".into(), 10, 25)]
    );
    assert_eq!(
        restored.summary(2).unwrap().liveness.pure_exports,
        vec!["make".to_owned()]
    );
    assert_eq!(cache.usage().items, restored.snapshot.unwrap().items);
}

#[test]
fn emission_pressure_does_not_displace_analysis_facts() {
    let mut cache = BuildCache::new();
    for id in 0..3 {
        cache.put_summary(id, ModuleSummary::default());
        cache.put_retained_requests(id.into(), Arc::new(Vec::new()));
    }
    for id in 0..4 {
        cache.put_emission(
            id,
            Arc::new("ok".into()),
            Arc::new(CachedModuleMappings::default()),
        );
    }
    let limits = CacheLimits {
        max_bytes: usize::MAX,
        max_entries: 6,
    };
    cache.compact(limits);
    assert_eq!(cache.summaries.len(), 3);
    assert_eq!(cache.retained_requests.len(), 3);
    assert_eq!(cache.bodies.len(), 3);
    assert!(!cache.bodies.contains_key(&0));
    assert!(!cache.mappings.contains_key(&0));
    cache.put_summary(4, ModuleSummary::default());
    cache.compact(limits);
    assert!(!cache.summaries.contains_key(&0));
    assert_eq!(cache.bodies.len(), 3);
    assert_eq!(cache.mappings.len(), 3);
    cache.compact(CacheLimits {
        max_bytes: 64,
        ..limits
    });
    assert!(cache.is_empty());
}

#[test]
fn compaction_keeps_recent_entries_within_budget() {
    let mut cache = BuildCache::new();
    for key in 0..6u128 {
        cache.put_body(key, Arc::new(format!("body-{key}")));
    }
    // Refresh an old key so recency, not insertion order, owns retention.
    assert!(cache.body(0).is_some());
    cache.compact(CacheLimits {
        max_bytes: usize::MAX,
        max_entries: 2,
    });

    assert_eq!(cache.bodies.len(), 2);
    assert!(cache.bodies.contains_key(&0));
    assert!(cache.bodies.contains_key(&5));
}

#[test]
fn body_dependency_edges_and_source_map_entries_are_independent() {
    let mut cache = BuildCache::new();
    cache.put_body(7, Arc::new("body".into()));
    assert!(cache.body(7).is_some());
    assert!(cache.retained_requests(7).is_none());
    assert!(cache.mappings(7).is_none());

    cache.put_retained_requests(
        7,
        Arc::new(vec![
            retained("./a.js", CachedModuleRequestKind::StaticImport),
            retained("./b.js", CachedModuleRequestKind::DynamicImport),
        ]),
    );
    assert_eq!(
        cache.retained_requests(7).expect("edges").as_slice(),
        [
            retained("./a.js", CachedModuleRequestKind::StaticImport),
            retained("./b.js", CachedModuleRequestKind::DynamicImport),
        ]
    );

    cache.put_mappings(
        7,
        Arc::new(CachedModuleMappings {
            mappings: vec![
                CachedMapping {
                    gen_line: 0,
                    gen_col: 1,
                    src_index: 0,
                    src_offset: 2,
                    name_index: Some(0),
                    is_unmapped: false,
                },
                CachedMapping {
                    gen_line: 0,
                    gen_col: 4,
                    src_index: 0,
                    src_offset: 5,
                    name_index: None,
                    is_unmapped: true,
                },
            ],
            names: vec!["original".into()],
            generated_module_requests: Vec::new(),
            runtime_names: CachedModuleRuntimeNames::default(),
        }),
    );
    assert!(cache.body(7).is_some());
    let mappings = cache.mappings(7).expect("map");
    assert_eq!(mappings.mappings.len(), 2);
    assert_eq!(mappings.mappings[1].name_index, None);
    assert_eq!(mappings.names, ["original"]);
}

#[test]
fn mismatched_generated_request_metadata_evicts_the_body_pair() {
    let mut cache = BuildCache::new();
    cache.put_body(7, Arc::new("x".into()));
    cache.put_mappings(
        7,
        Arc::new(CachedModuleMappings {
            generated_module_requests: vec![CachedModuleRequest {
                start: 0,
                end: 1,
                specifier: "./dep.js".into(),
                kind: CachedModuleRequestKind::StaticImport,
                role: CachedModuleRequestRole::Value,
            }],
            ..CachedModuleMappings::default()
        }),
    );

    assert!(matches!(
        cache.encode(),
        Err(CacheEncodeError::InvalidValue("module mappings"))
    ));
}

#[test]
fn module_runtime_names_default_to_canonical_bindings() {
    assert_eq!(
        CachedModuleRuntimeNames::default(),
        CachedModuleRuntimeNames {
            module: "module".into(),
            exports: "exports".into(),
            require: "__wake_require__".into(),
            capabilities: CachedModuleRuntimeCapabilities::default(),
        }
    );
}

#[test]
fn malformed_module_runtime_names_reject_the_persistent_cache() {
    let malformed = [
        CachedModuleRuntimeNames {
            module: String::new(),
            ..CachedModuleRuntimeNames::default()
        },
        CachedModuleRuntimeNames {
            exports: "module".into(),
            ..CachedModuleRuntimeNames::default()
        },
        CachedModuleRuntimeNames {
            module: "1module".into(),
            ..CachedModuleRuntimeNames::default()
        },
        CachedModuleRuntimeNames {
            exports: "wake-exports".into(),
            ..CachedModuleRuntimeNames::default()
        },
        CachedModuleRuntimeNames {
            require: "请求".into(),
            ..CachedModuleRuntimeNames::default()
        },
        CachedModuleRuntimeNames {
            module: "class".into(),
            ..CachedModuleRuntimeNames::default()
        },
    ];

    for runtime_names in malformed {
        let mut cache = BuildCache::new();
        cache.put_emission(
            7,
            Arc::new("body".into()),
            Arc::new(CachedModuleMappings {
                runtime_names,
                ..CachedModuleMappings::default()
            }),
        );
        assert!(matches!(
            cache.encode(),
            Err(CacheEncodeError::InvalidValue("module mappings"))
        ));
    }
}

#[test]
fn discarded_static_role_requires_a_static_import_on_encode_and_decode() {
    for kind in [
        CachedModuleRequestKind::DynamicImport,
        CachedModuleRequestKind::Require,
    ] {
        let mut cache = BuildCache::new();
        cache.put_emission(
            7,
            Arc::new("0".into()),
            Arc::new(CachedModuleMappings {
                generated_module_requests: vec![CachedModuleRequest {
                    start: 0,
                    end: 1,
                    specifier: "role-kind-sentinel".into(),
                    kind,
                    role: CachedModuleRequestRole::DiscardedStatic,
                }],
                ..CachedModuleMappings::default()
            }),
        );
        assert!(matches!(
            cache.encode(),
            Err(CacheEncodeError::InvalidValue("module mappings"))
        ));
    }

    let mut cache = BuildCache::new();
    cache.put_emission(
        7,
        Arc::new("0".into()),
        Arc::new(CachedModuleMappings {
            generated_module_requests: vec![CachedModuleRequest {
                start: 0,
                end: 1,
                specifier: "role-kind-sentinel".into(),
                kind: CachedModuleRequestKind::StaticImport,
                role: CachedModuleRequestRole::DiscardedStatic,
            }],
            ..CachedModuleMappings::default()
        }),
    );
    let mut bytes = cache.encode().unwrap();
    let sentinel = b"role-kind-sentinel";
    let start = bytes
        .windows(sentinel.len())
        .position(|window| window == sentinel)
        .expect("encoded request specifier");
    let kind = start + sentinel.len();
    assert_eq!(bytes[kind], CachedModuleRequestKind::StaticImport.as_u8());
    assert_eq!(
        bytes[kind + 1],
        CachedModuleRequestRole::DiscardedStatic.as_u8()
    );
    bytes[kind] = CachedModuleRequestKind::DynamicImport.as_u8();
    let mut checksum_prefix = [0_u8; 16];
    checksum_prefix.copy_from_slice(&bytes[..16]);
    let checksum = envelope_checksum(&checksum_prefix, &bytes[HEADER_LEN..]);
    bytes[16..HEADER_LEN].copy_from_slice(&checksum.to_le_bytes());

    assert!(matches!(
        load_bytes(&bytes),
        CacheLoadOutcome::Corrupt(CacheDecodeError::InvalidValue("module mappings"))
    ));
}

#[test]
fn runtime_capability_flags_use_strict_persistent_encodings() {
    let mut valid_false = Cursor::new(&[0]);
    assert_eq!(valid_false.strict_bool("test"), Ok(false));
    let mut valid_true = Cursor::new(&[1]);
    assert_eq!(valid_true.strict_bool("test"), Ok(true));
    let mut malformed_bool = Cursor::new(&[2]);
    assert!(matches!(
        malformed_bool.strict_bool("test"),
        Err(CacheDecodeError::InvalidTag {
            field: "test",
            value: 2
        })
    ));
}

#[test]
fn checksum_rejects_a_valid_utf8_body_bit_flip() {
    let mut bytes = sample().encode().unwrap();
    let marker = b"exports.x";
    let offset = bytes
        .windows(marker.len())
        .position(|window| window == marker)
        .expect("body marker");
    bytes[offset] = b'f';
    assert!(matches!(
        load_bytes(&bytes),
        CacheLoadOutcome::Corrupt(CacheDecodeError::ChecksumMismatch)
    ));
}

#[test]
fn deterministic_encoding_ignores_hash_map_insertion_order() {
    fn build(order: &[u64]) -> BuildCache {
        let mut cache = BuildCache::new();
        for &key in order {
            cache.put_summary(
                key,
                ModuleSummary {
                    has_top_level_await: key % 2 == 0,
                    ..ModuleSummary::default()
                },
            );
            cache.put_retained_requests(
                key as u128,
                Arc::new(vec![retained(
                    &format!("./{key}.js"),
                    CachedModuleRequestKind::StaticImport,
                )]),
            );
            cache.put_emission(
                key as u128,
                Arc::new(format!("body-{key}")),
                Arc::new(CachedModuleMappings::default()),
            );
        }
        cache
    }

    assert_eq!(
        build(&[3, 1, 2]).encode().unwrap(),
        build(&[2, 1, 3]).encode().unwrap()
    );
}

#[test]
fn declared_and_semantic_trailing_bytes_are_rejected() {
    let mut declared_trailing = envelope(&empty_payload());
    declared_trailing.push(0);
    assert!(matches!(
        load_bytes(&declared_trailing),
        CacheLoadOutcome::Corrupt(CacheDecodeError::TrailingBytes)
    ));

    let mut payload = empty_payload();
    payload.push(0);
    assert!(matches!(
        load_bytes(&envelope(&payload)),
        CacheLoadOutcome::Corrupt(CacheDecodeError::TrailingBytes)
    ));
}

#[test]
fn strict_decoder_rejects_invalid_bool_and_dependency_kind() {
    let mut invalid_bool = Vec::new();
    put_u32(&mut invalid_bool, 1).unwrap();
    put_u64(&mut invalid_bool, 7).unwrap();
    put_u32(&mut invalid_bool, 0).unwrap();
    put_u32(&mut invalid_bool, 0).unwrap();
    put_u8(&mut invalid_bool, 2).unwrap();
    assert!(matches!(
        load_bytes(&envelope(&invalid_bool)),
        CacheLoadOutcome::Corrupt(CacheDecodeError::InvalidTag {
            field: "top-level await",
            value: 2
        })
    ));

    let mut invalid_kind = Vec::new();
    put_u32(&mut invalid_kind, 1).unwrap();
    put_u64(&mut invalid_kind, 7).unwrap();
    put_u32(&mut invalid_kind, 1).unwrap();
    put_str(&mut invalid_kind, "./dep.js").unwrap();
    put_u8(&mut invalid_kind, 5).unwrap();
    put_u32(&mut invalid_kind, 0).unwrap();
    put_u32(&mut invalid_kind, 1).unwrap();
    assert!(matches!(
        load_bytes(&envelope(&invalid_kind)),
        CacheLoadOutcome::Corrupt(CacheDecodeError::InvalidTag {
            field: "dependency kind",
            value: 5
        })
    ));
}

#[test]
fn duplicate_top_level_keys_are_corrupt() {
    let mut payload = Vec::new();
    put_u32(&mut payload, 2).unwrap();
    put_empty_summary(&mut payload, 9);
    put_empty_summary(&mut payload, 9);
    put_u32(&mut payload, 0).unwrap();
    put_u32(&mut payload, 0).unwrap();
    put_u32(&mut payload, 0).unwrap();
    assert!(matches!(
        load_bytes(&envelope(&payload)),
        CacheLoadOutcome::Corrupt(CacheDecodeError::DuplicateKey("summary"))
    ));
}

#[test]
fn aggregate_budget_and_cursor_overflow_fail_without_allocating() {
    let mut payload = Vec::new();
    put_u32(&mut payload, u32::MAX).unwrap();
    assert!(matches!(
        load_bytes(&envelope(&payload)),
        CacheLoadOutcome::Corrupt(CacheDecodeError::BudgetExceeded("top-level entries"))
    ));

    let mut cursor = Cursor {
        bytes: &[],
        position: usize::MAX,
        budget: DecodeBudget::default(),
    };
    assert_eq!(cursor.take(1), Err(CacheDecodeError::TruncatedPayload));

    let mut nested = Vec::new();
    put_u32(&mut nested, 1).unwrap();
    put_u64(&mut nested, 1).unwrap();
    put_u32(&mut nested, u32::MAX).unwrap();
    assert!(matches!(
        load_bytes(&envelope(&nested)),
        CacheLoadOutcome::Corrupt(CacheDecodeError::BudgetExceeded("nested items"))
    ));
}

#[test]
fn oversized_declared_payload_is_rejected_before_reading_it() {
    let mut prefix = [0_u8; HEADER_LEN];
    prefix[..4].copy_from_slice(MAGIC);
    prefix[4..8].copy_from_slice(&SCHEMA.to_le_bytes());
    prefix[8..16].copy_from_slice(&((MAX_CACHE_BYTES as u64) + 1).to_le_bytes());
    assert!(matches!(
        load_bytes(&prefix),
        CacheLoadOutcome::Corrupt(CacheDecodeError::PayloadTooLarge { .. })
    ));
}

#[test]
fn stale_writers_merge_only_authored_disjoint_keys() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    let mut seed = BuildCache::new();
    seed.put_summary(1, ModuleSummary::default());
    seed.store(&path).unwrap();

    let mut first = loaded(BuildCache::load(&path));
    let mut second = loaded(BuildCache::load(&path));
    first.put_summary(
        2,
        ModuleSummary {
            has_top_level_await: true,
            ..ModuleSummary::default()
        },
    );
    second.put_summary(
        3,
        ModuleSummary {
            concat_is_esm: true,
            ..ModuleSummary::default()
        },
    );
    first.store(&path).unwrap();
    second.store(&path).unwrap();

    let mut merged = loaded(BuildCache::load(&path));
    assert!(merged.summary(1).is_some());
    assert!(merged.summary(2).is_some());
    assert!(merged.summary(3).is_some());
}

#[test]
fn concurrent_writers_are_serialized_by_the_companion_lock() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    let mut seed = BuildCache::new();
    seed.put_summary(1, ModuleSummary::default());
    seed.store(&path).unwrap();

    let barrier = Arc::new(std::sync::Barrier::new(2));
    let writers = [2_u64, 3].map(|key| {
        let path = path.clone();
        let barrier = Arc::clone(&barrier);
        std::thread::spawn(move || {
            let mut cache = loaded(BuildCache::load(&path));
            cache.put_summary(
                key,
                ModuleSummary {
                    has_top_level_await: key == 2,
                    concat_is_esm: key == 3,
                    ..ModuleSummary::default()
                },
            );
            barrier.wait();
            cache.store(&path).unwrap();
        })
    });
    for writer in writers {
        writer.join().unwrap();
    }
    let mut merged = loaded(BuildCache::load(&path));
    assert!(merged.summary(1).is_some());
    assert!(merged.summary(2).is_some());
    assert!(merged.summary(3).is_some());
}

#[test]
fn held_companion_lock_times_out_without_replacing_or_committing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    let mut seed = BuildCache::new();
    seed.put_summary(1, ModuleSummary::default());
    seed.store(&path).unwrap();
    let original = std::fs::read(&path).unwrap();

    let mut writer = loaded(BuildCache::load(&path));
    writer.put_summary(
        2,
        ModuleSummary {
            has_top_level_await: true,
            ..ModuleSummary::default()
        },
    );
    let held_lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(companion_lock_path(&path))
        .unwrap();
    held_lock.lock().unwrap();

    let started = Instant::now();
    let error = writer
        .store_inner(&path, None, Duration::from_millis(40), || Ok(()))
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(matches!(
        error,
        CacheStoreError::Io {
            stage: CacheStoreStage::Lock,
            source,
        } if source.kind() == io::ErrorKind::WouldBlock
    ));
    assert!(writer.is_dirty());
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

#[test]
fn stale_snapshot_does_not_resurrect_a_conflict_removed_key() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    let mut seed = BuildCache::new();
    seed.put_summary(1, ModuleSummary::default());
    seed.store(&path).unwrap();

    let mut remover = loaded(BuildCache::load(&path));
    let mut stale = loaded(BuildCache::load(&path));
    remover.put_summary(
        1,
        ModuleSummary {
            has_top_level_await: true,
            ..ModuleSummary::default()
        },
    );
    assert_eq!(remover.store(&path).unwrap().dropped_conflicts, 1);
    stale.put_summary(2, ModuleSummary::default());
    stale.store(&path).unwrap();

    let mut merged = loaded(BuildCache::load(&path));
    assert!(merged.summary(1).is_none());
    assert!(merged.summary(2).is_some());
}

#[test]
fn body_and_mapping_conflicts_or_complementary_halves_drop_the_group() {
    let mut latest = BuildCache::new();
    latest.put_body(7, Arc::new("latest".into()));
    let mut local = BuildCache::new();
    local.put_mappings(7, Arc::new(CachedModuleMappings::default()));
    let (merged, conflicts) = local.merge_with_latest(latest);
    assert_eq!(conflicts, 1);
    assert!(!merged.bodies.contains_key(&7));
    assert!(!merged.mappings.contains_key(&7));

    let mut latest = BuildCache::new();
    latest.put_emission(
        8,
        Arc::new("one".into()),
        Arc::new(CachedModuleMappings::default()),
    );
    let mut local = BuildCache::new();
    local.put_emission(
        8,
        Arc::new("two".into()),
        Arc::new(CachedModuleMappings::default()),
    );
    let (merged, conflicts) = local.merge_with_latest(latest);
    assert_eq!(conflicts, 1);
    assert!(!merged.bodies.contains_key(&8));
    assert!(!merged.mappings.contains_key(&8));
}

#[test]
fn corrupt_latest_is_repaired_by_atomic_store() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nested/cache.bin");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"corrupt").unwrap();
    let mut cache = sample();
    let report = cache.store(&path).unwrap();
    assert!(report.repaired_corrupt_latest);
    assert!(!cache.is_dirty());
    assert!(matches!(
        BuildCache::load(&path),
        CacheLoadOutcome::Loaded(_)
    ));
    assert!(companion_lock_path(&path).is_file());
}

#[test]
fn encode_failure_preserves_old_file_and_dirty_state() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    let mut baseline = sample();
    baseline.store(&path).unwrap();
    let old = std::fs::read(&path).unwrap();

    let mut invalid = loaded(BuildCache::load(&path));
    invalid.put_summary(
        99,
        ModuleSummary {
            deps: vec![CachedDep {
                specifier: "./bad.js".into(),
                kind: 9,
                lo: 0,
                hi: 1,
            }],
            ..ModuleSummary::default()
        },
    );
    assert!(matches!(
        invalid.store(&path),
        Err(CacheStoreError::Encode(CacheEncodeError::InvalidValue(
            "dependency"
        )))
    ));
    assert!(invalid.is_dirty());
    assert_eq!(std::fs::read(&path).unwrap(), old);
}

#[test]
#[cfg(windows)]
fn cache_replace_survives_a_transient_windows_reader_without_delete_sharing() {
    use std::os::windows::fs::OpenOptionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    sample().store(&path).unwrap();
    let mut changed = loaded(BuildCache::load(&path));
    changed.put_summary(99, ModuleSummary::default());
    let expected = changed.encode().unwrap();
    let result = thread::scope(|scope| {
        changed.store_inner(&path, None, LOCK_WAIT_TIMEOUT, || {
            let reader = OpenOptions::new().read(true).share_mode(1).open(&path)?;
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(3));
                drop(reader);
            });
            Ok(())
        })
    });
    result.unwrap();
    assert!(!changed.is_dirty());
    assert_eq!(std::fs::read(&path).unwrap(), expected);
}

#[test]
#[cfg(windows)]
fn cache_replace_preserves_snapshot_and_dirty_overlay_for_a_persistent_reader() {
    use std::os::windows::fs::OpenOptionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    sample().store(&path).unwrap();
    let old = std::fs::read(&path).unwrap();
    let mut changed = loaded(BuildCache::load(&path));
    changed.put_summary(99, ModuleSummary::default());
    let reader = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    let error = changed.store(&path).unwrap_err();
    assert!(matches!(
        error,
        CacheStoreError::Io {
            stage: CacheStoreStage::Replace,
            ..
        }
    ));
    assert!(changed.is_dirty());
    assert_eq!(std::fs::read(&path).unwrap(), old);
    drop(reader);
    changed.store(&path).unwrap();
    assert!(!changed.is_dirty());
}

#[test]
fn failure_after_sync_before_replace_preserves_old_file_and_dirty_state() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cache.bin");
    let mut baseline = sample();
    baseline.store(&path).unwrap();
    let old = std::fs::read(&path).unwrap();

    let mut changed = loaded(BuildCache::load(&path));
    changed.put_summary(99, ModuleSummary::default());
    let error = changed
        .store_inner(&path, None, LOCK_WAIT_TIMEOUT, || {
            Err(io::Error::other("injected before replace"))
        })
        .unwrap_err();
    assert!(matches!(
        error,
        CacheStoreError::Io {
            stage: CacheStoreStage::Replace,
            ..
        }
    ));
    assert!(changed.is_dirty());
    assert_eq!(std::fs::read(&path).unwrap(), old);
    let expected = changed.encode().unwrap();
    changed.store(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), expected);
    assert!(!changed.is_dirty());
}

#[test]
fn emission_compaction_is_atomic() {
    let mut cache = BuildCache::new();
    for key in 0..3 {
        cache.put_emission(
            key,
            Arc::new(format!("body-{key}")),
            Arc::new(CachedModuleMappings::default()),
        );
    }
    assert!(cache.body(0).is_some());
    assert!(cache.mappings(0).is_some());
    cache.compact(CacheLimits {
        max_bytes: usize::MAX,
        max_entries: 2,
    });
    assert_eq!(cache.bodies.len(), 1);
    assert_eq!(cache.mappings.len(), 1);
    assert_eq!(
        cache.bodies.keys().copied().collect::<BTreeSet<_>>(),
        cache.mappings.keys().copied().collect()
    );
    assert!(cache.bodies.contains_key(&0));
}

#[test]
fn missing_file_is_empty() {
    assert!(matches!(
        BuildCache::load(Path::new("does/not/exist.bin")),
        CacheLoadOutcome::Missing
    ));
}

#[test]
fn directory_load_is_an_io_outcome() {
    let directory = tempfile::tempdir().unwrap();
    assert!(matches!(
        BuildCache::load(directory.path()),
        CacheLoadOutcome::Io(_)
    ));
}

fn seed_large_snapshot(path: &Path) {
    let mut cache = BuildCache::new();
    cache.put_emission(1, Arc::new("x".repeat(1024 * 1024)), Arc::default());
    cache.store(path).unwrap();
}

#[test]
fn large_additive_edits_commit_bounded_deltas_and_compact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    seed_large_snapshot(&path);
    let mut expected = loaded(BuildCache::load(&path));
    for key in 2..=6 {
        let mut cache = loaded(BuildCache::load(&path));
        cache.put_summary(key, ModuleSummary::default());
        expected.put_summary(key, ModuleSummary::default());
        cache.store(&path).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() < 4096);
        assert_eq!(
            loaded(BuildCache::load(&path)).encode().unwrap(),
            expected.encode().unwrap()
        );
    }
    let mut cache = loaded(BuildCache::load(&path));
    cache.put_emission(9, Arc::new("z".repeat(600_000)), Arc::default());
    let full = cache.encode().unwrap();
    cache.store(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), full);
    let mut next = loaded(BuildCache::load(&path));
    next.put_summary(42, ModuleSummary::default());
    next.store(&path).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() < 4096);
    assert_eq!(
        loaded(BuildCache::load(&path)).encode().unwrap(),
        next.encode().unwrap()
    );
}

#[test]
fn delta_store_reloads_competitors_and_leaves_prior_generation_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    seed_large_snapshot(&path);
    let mut a = loaded(BuildCache::load(&path));
    let mut b = loaded(BuildCache::load(&path));
    a.put_summary(2, ModuleSummary::default());
    b.put_summary(3, ModuleSummary::default());
    a.store(&path).unwrap();
    let prior = std::fs::read(&path).unwrap();
    assert!(prior.len() < 4096);
    assert!(
        b.store_inner(&path, None, LOCK_WAIT_TIMEOUT, || Err(io::Error::other(
            "interrupted"
        )))
        .is_err()
    );
    assert!(b.is_dirty());
    assert_eq!(std::fs::read(&path).unwrap(), prior);
    assert!(loaded(BuildCache::load(&path)).summaries.contains_key(&2));
    b.store(&path).unwrap();
    let merged = loaded(BuildCache::load(&path));
    assert!(merged.summaries.contains_key(&2) && merged.summaries.contains_key(&3));
    assert!(
        !delta::base_path(&path).exists(),
        "compaction after a stale write should release the base"
    );
    assert!(b.snapshot.is_none());
}

#[test]
fn corrupt_or_missing_delta_inputs_do_not_publish_partial_facts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    seed_large_snapshot(&path);
    let mut changed = loaded(BuildCache::load(&path));
    changed.put_summary(7, ModuleSummary::default());
    changed.store(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() < 4096);
    let base = delta::base_path(&path);
    for len in [12, bytes.len() - 1] {
        std::fs::write(&path, &bytes[..len]).unwrap();
        assert!(matches!(
            BuildCache::load(&path),
            CacheLoadOutcome::Corrupt(_)
        ));
    }
    std::fs::write(&path, bytes).unwrap();
    std::fs::remove_file(&base).unwrap();
    assert!(matches!(
        BuildCache::load(&path),
        CacheLoadOutcome::Corrupt(_)
    ));
    let mut wrong = BuildCache::new();
    wrong.put_summary(9, ModuleSummary::default());
    wrong.store(&base).unwrap();
    assert!(matches!(
        BuildCache::load(&path),
        CacheLoadOutcome::Corrupt(_)
    ));
}

#[test]
fn existing_unrelated_companion_is_preserved_on_full_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.bin");
    seed_large_snapshot(&path);
    let base = delta::base_path(&path);
    std::fs::write(&base, b"unrelated").unwrap();
    let mut changed = loaded(BuildCache::load(&path));
    changed.put_summary(7, ModuleSummary::default());
    changed.store(&path).unwrap();
    assert_eq!(std::fs::read(&base).unwrap(), b"unrelated");
    assert_eq!(std::fs::read(&path).unwrap(), changed.encode().unwrap());
}
