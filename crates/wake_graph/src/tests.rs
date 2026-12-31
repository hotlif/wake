use super::*;

#[test]
fn used_merge_all_absorbs() {
    let mut u = Used::Names(["a".to_string()].into_iter().collect());
    u.merge(&ImportUse::All);
    assert!(matches!(u, Used::All));
    // All 之后再并具名仍是 All。
    u.merge(&ImportUse::Names(vec!["b".into()]));
    assert!(matches!(u, Used::All));
}

#[test]
fn used_merge_names_union() {
    let mut u = Used::None;
    u.merge(&ImportUse::Names(vec!["a".into(), "b".into()]));
    u.merge(&ImportUse::Names(vec!["b".into(), "c".into()]));
    let keep = u.to_keep_list().unwrap();
    assert_eq!(keep, vec!["a", "b", "c"]);
}

#[test]
fn to_keep_list_all_is_none() {
    assert!(Used::All.to_keep_list().is_none());
    assert_eq!(Used::None.to_keep_list(), Some(vec![]));
}

// —— 绑定级活跃性 mark-sweep —— (手构 ModuleLiveness, 免 parser 依赖)

fn named(local: Atom, spec: &str, imported: Atom) -> NamedImport {
    NamedImport {
        local,
        spec: spec.to_string(),
        imported,
    }
}

#[test]
fn direct_worklist_matches_general_marking_for_cycles_aliases_and_unknown_exports() {
    let it = Interner::new();
    let [x, y, alias, imported, other, missing] =
        ["x", "y", "alias", "imported", "other", "missing"].map(|s| it.intern(s));
    // Each of three modules may import from any module, including itself.
    for graph in 0..27usize {
        let resolve =
            |id: u32, spec: &str| (spec == "source").then_some((graph / 3usize.pow(id) % 3) as u32);
        for bits in 0..256 {
            let modules: [_; 3] = std::array::from_fn(|id| ModuleLiveness {
                decls: vec![
                    (x, [y].into_iter().collect()),
                    (y, [x, imported].into_iter().collect()),
                ],
                named_imports: vec![
                    named(imported, "shadowed", missing),
                    named(
                        imported,
                        "source",
                        if bits & (1 << id) == 0 { x } else { alias },
                    ),
                    named(
                        other,
                        "source",
                        if bits & 64 == 0 { alias } else { missing },
                    ),
                ],
                root_refs: if bits & (8 << id) == 0 {
                    [y].into_iter().collect()
                } else {
                    [other].into_iter().collect()
                },
                exports: vec![
                    (x, Some(x)),
                    (y, Some(x)),
                    (alias, Some(imported)),
                    (other, None),
                ],
                ..Default::default()
            });
            let facts = modules
                .iter()
                .enumerate()
                .map(|(id, m)| (id as u32, m))
                .collect();
            let force = if bits & 128 == 0 {
                FxHashSet::default()
            } else {
                FxHashSet::from_iter([2])
            };
            assert_eq!(
                direct::compute(&facts, &resolve, 0, &force),
                Some(general_live_keep(&facts, &resolve, 0, &force)),
                "graph={graph} bits={bits}"
            );
            let expected = general_live_keep(&facts, &resolve, 0, &force);
            let rows = modules
                .into_iter()
                .enumerate()
                .map(|(id, facts)| {
                    (
                        std::sync::Arc::new(facts),
                        id == 0 || force.contains(&(id as u32)),
                    )
                })
                .collect::<Vec<_>>();
            // Deliver the second range first, including cyclic demands
            // against a range whose initial work is still in flight.
            let mut queue = LiveQueue::new(3, 2);
            let lookup = |id: u32| Some(rows[id as usize].clone());
            let first = queue.dispatch(&lookup).unwrap();
            let second = queue.dispatch(&lookup).unwrap();
            queue.complete(second(), &resolve);
            queue.complete(first(), &resolve);
            while let Some(work) = queue.dispatch(&lookup) {
                queue.complete(work(), &resolve);
            }
            assert_eq!(
                queue.finish().unwrap(),
                expected,
                "graph={graph} bits={bits}"
            );
            let batches = rows
                .chunks(2)
                .map(|rows| LiveBatch::analyze(rows.to_vec()).unwrap())
                .collect();
            assert_eq!(
                LiveBatch::finish(batches, &resolve),
                expected,
                "graph={graph} bits={bits}"
            );
        }
    }
}

#[test]
fn direct_worklist_handles_wide_imports_and_declines_unindexed_graphs() {
    let it = Interner::new();
    let x = it.intern("x");
    let mut entry = ModuleLiveness {
        named_imports: (0..512)
            .map(|i| named(it.intern(&format!("v{i}")), "ok", x))
            .collect(),
        ..Default::default()
    };
    entry
        .named_imports
        .push(named(it.intern("v0"), "outside", x));
    let mut leaf = ModuleLiveness {
        exports: vec![(x, Some(x))],
        ..Default::default()
    };
    let force = FxHashSet::default();
    let resolve = |_: u32, s: &str| if s == "ok" { Some(1) } else { Some(u32::MAX) };
    let facts = [(0, &entry), (1, &leaf)].into_iter().collect();
    assert_eq!(
        direct::compute(&facts, &resolve, 0, &force),
        Some(general_live_keep(&facts, &resolve, 0, &force))
    );
    let sparse = [(0, &entry), (u32::MAX, &leaf)].into_iter().collect();
    assert!(direct::compute(&sparse, &resolve, 0, &force).is_none());
    leaf.reexport_star.push("ok".into());
    let facts = [(0, &entry), (1, &leaf)].into_iter().collect();
    assert!(direct::compute(&facts, &resolve, 0, &force).is_none());
}

#[test]
fn repeated_public_names_traverse_each_named_reexport_once() {
    let it = Interner::new();
    let x = it.intern("x");
    let y = it.intern("y");
    let entry = ModuleLiveness {
        named_imports: (0..32)
            .map(|i| named(it.intern(&format!("binding{i}")), "barrel", x))
            .collect(),
        ..Default::default()
    };
    let barrel = ModuleLiveness {
        reexport_named: vec![(x, "source".into(), y)],
        ..Default::default()
    };
    let source = ModuleLiveness {
        exports: vec![(y, Some(y))],
        ..Default::default()
    };
    let modules = [(0, &entry), (1, &barrel), (2, &source)]
        .into_iter()
        .collect();
    let traversals = std::cell::Cell::new(0);
    let resolve = |module, spec: &str| match (module, spec) {
        (0, "barrel") => Some(1),
        (1, "source") => {
            traversals.set(traversals.get() + 1);
            Some(2)
        }
        _ => None,
    };
    let keep = compute_live_keep(&modules, &resolve, 0, &FxHashSet::default());
    for (module, name) in [(1, x), (2, y)] {
        assert_eq!(
            keep[&module],
            LiveResult::Names {
                retained: [name].into_iter().collect(),
                observed: [name].into_iter().collect(),
            }
        );
    }
    assert_eq!(traversals.get(), 1);
}

#[test]
fn cyclic_named_reexports_terminate_and_observe_both_aliases() {
    let it = Interner::new();
    let x = it.intern("x");
    let y = it.intern("y");
    let entry = ModuleLiveness {
        named_imports: vec![named(x, "left", x)],
        ..Default::default()
    };
    let left = ModuleLiveness {
        reexport_named: vec![(x, "right".into(), y)],
        ..Default::default()
    };
    let right = ModuleLiveness {
        reexport_named: vec![(y, "left".into(), x)],
        ..Default::default()
    };
    let modules = [(0, &entry), (1, &left), (2, &right)].into_iter().collect();
    let calls = std::cell::Cell::new(0);
    let resolve = |_, spec: &str| {
        calls.set(calls.get() + 1);
        assert!(calls.get() <= 3, "repeated a resolved edge");
        match spec {
            "left" => Some(1),
            "right" => Some(2),
            _ => None,
        }
    };
    let keep = compute_live_keep(&modules, &resolve, 0, &FxHashSet::default());
    for (id, alias) in [(1, x), (2, y)] {
        assert_eq!(
            keep[&id],
            LiveResult::Names {
                observed: [alias].into_iter().collect(),
                retained: [alias].into_iter().collect(),
            }
        );
    }
}

#[test]
fn live_indexes_borrow_short_lists_and_keep_last_declaration_wins() {
    let it = Interner::new();
    let x = it.intern("x");
    let y = it.intern("y");
    for width in [0, 32] {
        let mut facts = ModuleLiveness::default();
        for i in 0..width {
            let name = it.intern(&format!("f{i}"));
            facts.decls.push((name, FxHashSet::default()));
            facts.exports.push((name, Some(name)));
        }
        facts.decls.push((x, FxHashSet::default()));
        facts.decls.push((x, [y].into_iter().collect()));
        facts.exports.push((x, Some(x)));
        facts.exports.push((x, None));
        let modules = [(0, &facts)].into_iter().collect();
        let indexes = liveness_index(&modules, &|_, _| None);
        let index = &indexes[&0];
        assert!(index.decl_refs.get(&x).unwrap().contains(&y));
        assert_eq!(index.local_exports.get(&x), Some(&None));
        assert_eq!(
            matches!(index.decl_refs, BindingIndex::Slice(_)),
            width == 0
        );
        assert_eq!(
            matches!(index.local_exports, BindingIndex::Slice(_)),
            width == 0
        );
        assert_eq!(index.provides.capacity(), 0);
    }
}

#[test]
fn liveness_drops_unreferenced_import_and_unused_export() {
    // m1(runtime): export function createElement(){}
    // m2(hooks):   import {createElement}; export function useState(){}  ← 不引用 createElement
    // entry(0):    仅副作用 require, 不 import 任何导出
    // 期望: createElement 死(被 import 但引用它的代码不存在), useState 死(无人用)。
    let it = Interner::new();
    let create = it.intern("createElement");
    let use_state = it.intern("useState");

    let m1 = ModuleLiveness {
        decls: vec![(create, FxHashSet::default())],
        exports: vec![(create, Some(create))],
        ..Default::default()
    };
    let mut m2 = ModuleLiveness {
        decls: vec![(use_state, FxHashSet::default())],
        exports: vec![(use_state, Some(use_state))],
        ..Default::default()
    };
    m2.named_imports.push(named(create, "runtime", create));

    let m0 = ModuleLiveness::default();
    let mut mods: FxHashMap<u32, &ModuleLiveness> = FxHashMap::default();
    mods.insert(0u32, &m0);
    mods.insert(1u32, &m1);
    mods.insert(2u32, &m2);
    let resolve = |_m: u32, spec: &str| (spec == "runtime").then_some(1u32);
    let keep = compute_live_keep(&mods, &resolve, 0, &FxHashSet::default());

    assert_eq!(keep[&0], LiveResult::All, "entry 全保留");
    match &keep[&1] {
        LiveResult::Names { retained, .. } => {
            assert!(!retained.contains(&create), "createElement 应死")
        }
        _ => panic!("m1 不应 All"),
    }
    match &keep[&2] {
        LiveResult::Names { retained, .. } => {
            assert!(!retained.contains(&use_state), "useState 应死")
        }
        _ => panic!("m2 不应 All"),
    }
}

#[test]
fn liveness_keeps_transitively_used() {
    // entry 顶层调用 useState(); useState 体内引用 createElement → 两者都活。
    let it = Interner::new();
    let create = it.intern("createElement");
    let use_state = it.intern("useState");

    let m1 = ModuleLiveness {
        decls: vec![(create, FxHashSet::default())],
        exports: vec![(create, Some(create))],
        ..Default::default()
    };
    let mut refs = FxHashSet::default();
    refs.insert(create);
    let mut m2 = ModuleLiveness {
        decls: vec![(use_state, refs)],
        exports: vec![(use_state, Some(use_state))],
        ..Default::default()
    };
    m2.named_imports.push(named(create, "runtime", create));

    let mut m0 = ModuleLiveness::default();
    m0.named_imports.push(named(use_state, "hooks", use_state));
    m0.root_refs.insert(use_state); // 顶层副作用调用 useState()

    let mut mods: FxHashMap<u32, &ModuleLiveness> = FxHashMap::default();
    mods.insert(0u32, &m0);
    mods.insert(1u32, &m1);
    mods.insert(2u32, &m2);
    let resolve = |_m: u32, spec: &str| match spec {
        "runtime" => Some(1u32),
        "hooks" => Some(2u32),
        _ => None,
    };
    let keep = compute_live_keep(&mods, &resolve, 0, &FxHashSet::default());

    if let LiveResult::Names { retained, .. } = &keep[&2] {
        assert!(retained.contains(&use_state), "useState 应活(entry 用了)");
    }
    if let LiveResult::Names { retained, .. } = &keep[&1] {
        assert!(
            retained.contains(&create),
            "createElement 应活(useState 传递引用)"
        )
    }
}

#[test]
fn liveness_separates_retained_binding_aliases_from_observed_public_names() {
    let it = Interner::new();
    let value = it.intern("value");
    let kept = it.intern("kept");
    let dead_alias = it.intern("deadAlias");
    let imported = it.intern("imported");

    let library = ModuleLiveness {
        decls: vec![(value, FxHashSet::default())],
        exports: vec![(kept, Some(value)), (dead_alias, Some(value))],
        ..Default::default()
    };
    let mut entry = ModuleLiveness::default();
    entry.named_imports.push(named(imported, "library", kept));
    entry.root_refs.insert(imported);

    let mut mods: FxHashMap<u32, &ModuleLiveness> = FxHashMap::default();
    mods.insert(0, &entry);
    mods.insert(1, &library);
    let resolve = |_module: u32, specifier: &str| (specifier == "library").then_some(1);
    let keep = compute_live_keep(&mods, &resolve, 0, &FxHashSet::default());

    let LiveResult::Names { retained, observed } = &keep[&1] else {
        panic!("library should retain exact liveness")
    };
    assert_eq!(retained, &FxHashSet::from_iter([kept, dead_alias]));
    assert_eq!(observed, &FxHashSet::from_iter([kept]));
}

#[test]
fn liveness_local_reexport_of_named_import_propagates_to_source() {
    // runtime(1): import { Icon } from "barrel"; export { Icon };
    // barrel(2):  export { default as Icon } from "icon";
    // icon(3):    const IconImpl = createIcon(); export { IconImpl as default };
    // entry(0):   import { Icon } from "runtime"; use(Icon);
    //
    // The local export in runtime makes an imported binding live. That must
    // request the named export from barrel and ultimately keep icon's default.
    let it = Interner::new();
    let icon = it.intern("Icon");
    let icon_impl = it.intern("IconImpl");
    let default = it.intern("default");

    let source = ModuleLiveness {
        decls: vec![(icon_impl, FxHashSet::default())],
        exports: vec![(default, Some(icon_impl))],
        ..Default::default()
    };
    let barrel = ModuleLiveness {
        reexport_named: vec![(icon, "icon".to_string(), default)],
        ..Default::default()
    };
    let mut runtime = ModuleLiveness {
        exports: vec![(icon, Some(icon))],
        ..Default::default()
    };
    runtime.named_imports.push(named(icon, "barrel", icon));

    let mut entry = ModuleLiveness::default();
    entry.named_imports.push(named(icon, "runtime", icon));
    entry.root_refs.insert(icon);

    let mut mods: FxHashMap<u32, &ModuleLiveness> = FxHashMap::default();
    mods.insert(0u32, &entry);
    mods.insert(1u32, &runtime);
    mods.insert(2u32, &barrel);
    mods.insert(3u32, &source);
    let resolve = |m: u32, spec: &str| match (m, spec) {
        (0, "runtime") => Some(1u32),
        (1, "barrel") => Some(2u32),
        (2, "icon") => Some(3u32),
        _ => None,
    };
    let keep = compute_live_keep(&mods, &resolve, 0, &FxHashSet::default());

    match &keep[&3] {
        LiveResult::Names {
            retained: names, ..
        } => {
            assert!(
                names.contains(&default),
                "icon default export should be live"
            )
        }
        LiveResult::All => {}
    }
}

#[test]
fn liveness_local_reexport_of_namespace_import_keeps_source_all() {
    // runtime(1): import * as icons from "icons"; export { icons };
    // entry(0):   import { icons } from "runtime"; use(icons);
    let it = Interner::new();
    let icons = it.intern("icons");
    let value = it.intern("value");

    let source = ModuleLiveness {
        decls: vec![(value, FxHashSet::default())],
        exports: vec![(value, Some(value))],
        ..Default::default()
    };
    let runtime = ModuleLiveness {
        namespace_imports: vec![(icons, "icons".to_string())],
        exports: vec![(icons, Some(icons))],
        ..Default::default()
    };
    let mut entry = ModuleLiveness::default();
    entry.named_imports.push(named(icons, "runtime", icons));
    entry.root_refs.insert(icons);

    let mut mods: FxHashMap<u32, &ModuleLiveness> = FxHashMap::default();
    mods.insert(0u32, &entry);
    mods.insert(1u32, &runtime);
    mods.insert(2u32, &source);
    let resolve = |m: u32, spec: &str| match (m, spec) {
        (0, "runtime") => Some(1u32),
        (1, "icons") => Some(2u32),
        _ => None,
    };
    let keep = compute_live_keep(&mods, &resolve, 0, &FxHashSet::default());

    assert_eq!(keep[&2], LiveResult::All);
}

#[test]
fn liveness_barrel_star_resolves_by_name() {
    // barrel(1): export * from 'a'; export * from 'b'
    // a(2): export function fa(){}   b(3): export function fb(){}
    // entry(0): import { fa } from 'barrel'; 顶层调用 fa()
    // 期望: a.fa 活；b.fb 死且 b 不被整体 All（名级解析只把 fa 传给真正提供它的 a）。
    let it = Interner::new();
    let fa = it.intern("fa");
    let fb = it.intern("fb");
    let a = ModuleLiveness {
        decls: vec![(fa, FxHashSet::default())],
        exports: vec![(fa, Some(fa))],
        ..Default::default()
    };
    let b = ModuleLiveness {
        decls: vec![(fb, FxHashSet::default())],
        exports: vec![(fb, Some(fb))],
        ..Default::default()
    };
    let barrel = ModuleLiveness {
        reexport_star: vec!["a".to_string(), "b".to_string()],
        ..Default::default()
    };
    let mut entry = ModuleLiveness::default();
    entry.named_imports.push(named(fa, "barrel", fa));
    entry.root_refs.insert(fa);

    let mut mods: FxHashMap<u32, &ModuleLiveness> = FxHashMap::default();
    mods.insert(0u32, &entry);
    mods.insert(1u32, &barrel);
    mods.insert(2u32, &a);
    mods.insert(3u32, &b);
    let resolve = |_m: u32, spec: &str| match spec {
        "barrel" => Some(1u32),
        "a" => Some(2u32),
        "b" => Some(3u32),
        _ => None,
    };
    let keep = compute_live_keep(&mods, &resolve, 0, &FxHashSet::default());

    let LiveResult::Names {
        retained: barrel_names,
        observed,
    } = &keep[&1]
    else {
        panic!("barrel 应保持精确名级活跃性，而不是退化为 All")
    };
    assert_eq!(
        barrel_names,
        &FxHashSet::from_iter([fa]),
        "barrel 必须且只需保留 fa 的 export-star 转发"
    );
    assert_eq!(observed, &FxHashSet::from_iter([fa]));

    match &keep[&2] {
        LiveResult::Names { retained, .. } => assert!(retained.contains(&fa), "a.fa 应活"),
        LiveResult::All => {} // All 也可接受
    }
    match &keep[&3] {
        LiveResult::Names { retained, .. } => assert!(!retained.contains(&fb), "b.fb 应死"),
        LiveResult::All => panic!("b 不应被整体 All（名级解析应只命中 a）"),
    }
}

#[test]
fn export_star_plan_excludes_explicit_and_ambiguous_names() {
    let interner = Interner::new();
    let value = interner.intern("value");
    let only_a = interner.intern("onlyA");
    let only_b = interner.intern("onlyB");
    let default = interner.intern("default");
    let a = ModuleLiveness {
        exports: vec![(value, Some(value)), (only_a, Some(only_a))],
        ..Default::default()
    };
    let b = ModuleLiveness {
        exports: vec![(value, Some(value)), (only_b, Some(only_b))],
        ..Default::default()
    };
    let ambiguous = ModuleLiveness {
        reexport_star: vec!["a".into(), "b".into()],
        ..Default::default()
    };
    let explicit = ModuleLiveness {
        reexport_named: vec![(value, "b".into(), value)],
        reexport_star: vec!["a".into()],
        ..Default::default()
    };
    let mods = FxHashMap::from_iter([(0, &ambiguous), (1, &a), (2, &b), (3, &explicit)]);
    let resolve = |module, specifier: &str| match (module, specifier) {
        (0 | 3, "a") => Some(1),
        (0 | 3, "b") => Some(2),
        _ => None,
    };
    let plans = compute_export_star_plans(
        &mods,
        &resolve,
        &FxHashSet::from_iter([0, 1, 2, 3]),
        default,
    );

    assert_eq!(
        plans[&0],
        vec![
            ExportStarPlan {
                specifier: "a".into(),
                resolution: ExportStarResolution::Exact(vec![only_a]),
            },
            ExportStarPlan {
                specifier: "b".into(),
                resolution: ExportStarResolution::Exact(vec![only_b]),
            },
        ]
    );
    assert_eq!(
        plans[&3],
        vec![ExportStarPlan {
            specifier: "a".into(),
            resolution: ExportStarResolution::Exact(vec![only_a]),
        }]
    );
}

#[test]
fn export_star_plan_deduplicates_one_binding_and_closes_cycles() {
    let interner = Interner::new();
    let value = interner.intern("value");
    let a_name = interner.intern("a");
    let b_name = interner.intern("b");
    let default = interner.intern("default");
    let source = ModuleLiveness {
        exports: vec![(value, Some(value))],
        ..Default::default()
    };
    let left = ModuleLiveness {
        reexport_star: vec!["source".into()],
        ..Default::default()
    };
    let right = ModuleLiveness {
        reexport_star: vec!["source".into()],
        ..Default::default()
    };
    let diamond = ModuleLiveness {
        reexport_star: vec!["left".into(), "right".into()],
        ..Default::default()
    };
    let cycle_a = ModuleLiveness {
        exports: vec![(a_name, Some(a_name))],
        reexport_star: vec!["cycle-b".into()],
        ..Default::default()
    };
    let cycle_b = ModuleLiveness {
        exports: vec![(b_name, Some(b_name))],
        reexport_star: vec!["cycle-a".into()],
        ..Default::default()
    };
    let mods = FxHashMap::from_iter([
        (0, &diamond),
        (1, &left),
        (2, &right),
        (3, &source),
        (4, &cycle_a),
        (5, &cycle_b),
    ]);
    let resolve = |module, specifier: &str| match (module, specifier) {
        (0, "left") => Some(1),
        (0, "right") => Some(2),
        (1 | 2, "source") => Some(3),
        (4, "cycle-b") => Some(5),
        (5, "cycle-a") => Some(4),
        _ => None,
    };
    let plans = compute_export_star_plans(
        &mods,
        &resolve,
        &FxHashSet::from_iter([0, 1, 2, 3, 4, 5]),
        default,
    );

    assert_eq!(
        plans[&0][0].resolution,
        ExportStarResolution::Exact(vec![value])
    );
    assert_eq!(
        plans[&0][1].resolution,
        ExportStarResolution::Exact(Vec::new())
    );
    assert_eq!(
        plans[&4][0].resolution,
        ExportStarResolution::Exact(vec![b_name])
    );
    assert_eq!(
        plans[&5][0].resolution,
        ExportStarResolution::Exact(vec![a_name])
    );
}

#[test]
fn wide_star_plan_does_not_resolve_unique_forwarders_twice() {
    let interner = Interner::new();
    let count = 64;
    let names: Vec<_> = (0..count)
        .map(|i| interner.intern(&format!("x{i}")))
        .collect();
    let root = ModuleLiveness {
        reexport_star: (1..=count).map(|n| n.to_string()).collect(),
        ..Default::default()
    };
    let leaves: Vec<_> = names
        .iter()
        .map(|&name| ModuleLiveness {
            reexport_named: vec![(name, "source".into(), name)],
            ..Default::default()
        })
        .collect();
    let mut mods = FxHashMap::from_iter([(0, &root)]);
    for (i, leaf) in leaves.iter().enumerate() {
        mods.insert(i as u32 + 1, leaf);
    }
    let lookups = std::cell::Cell::new(0);
    let resolve = |_: u32, spec: &str| {
        if spec == "source" {
            lookups.set(lookups.get() + 1);
            None
        } else {
            spec.parse().ok()
        }
    };
    let plans = compute_export_star_plans(
        &mods,
        &resolve,
        &mods.keys().copied().collect(),
        interner.intern("default"),
    );
    assert_eq!(plans[&0].len(), count);
    for (plan, name) in plans[&0].iter().zip(names) {
        assert_eq!(plan.resolution, ExportStarResolution::Exact(vec![name]));
    }
    assert_eq!(lookups.get(), count);
}

#[test]
fn export_star_tracks_the_named_import_behind_a_local_export() {
    let interner = Interner::new();
    let [x, y, default] = ["x", "y", "default"].map(|n| interner.intern(n));
    let source = ModuleLiveness {
        exports: vec![(x, Some(x))],
        ..Default::default()
    };
    let alias = ModuleLiveness {
        named_imports: vec![named(y, "0", x)],
        exports: vec![(x, Some(y))],
        ..Default::default()
    };
    let barrel = ModuleLiveness {
        reexport_star: vec!["0".into(), "1".into()],
        ..Default::default()
    };
    let reader = ModuleLiveness {
        named_imports: vec![named(x, "2", x)],
        ..Default::default()
    };
    let mods = FxHashMap::from_iter([(0, &source), (1, &alias), (2, &barrel), (3, &reader)]);
    let resolve = |_: u32, spec: &str| spec.parse().ok();
    let plans = checked_export_star_plans(
        &mods,
        &resolve,
        &mods.keys().copied().collect(),
        default,
        |_, _, _, _| panic!("alias of the same imported binding is not ambiguous"),
    );
    assert_eq!(
        plans[&2][0].resolution,
        ExportStarResolution::Exact(vec![x])
    );
    assert_eq!(plans[&2][1].resolution, ExportStarResolution::Exact(vec![]));
    let live = compute_live_keep(&mods, &resolve, 3, &FxHashSet::default());
    assert!(matches!(&live[&2], LiveResult::Names { retained, .. } if retained.contains(&x)));
}

#[test]
fn export_star_getters_leave_a_cycle_even_with_two_exits() {
    let interner = Interner::new();
    let x = interner.intern("x");
    let source = ModuleLiveness {
        exports: vec![(x, Some(x))],
        ..Default::default()
    };
    let a = ModuleLiveness {
        reexport_star: vec!["1".into(), "2".into()],
        ..Default::default()
    };
    for two_exits in [false, true] {
        let mut b = ModuleLiveness {
            reexport_star: vec!["0".into()],
            ..Default::default()
        };
        if two_exits {
            b.reexport_star.push("2".into());
        }
        let mods = FxHashMap::from_iter([(0, &a), (1, &b), (2, &source)]);
        let plans = compute_export_star_plans(
            &mods,
            &|_, s| s.parse().ok(),
            &mods.keys().copied().collect(),
            interner.intern("default"),
        );
        // Walk the actual generated getter edges, from both possible entry points.
        for mut id in [0, 1] {
            let mut seen = FxHashSet::default();
            while id != 2 {
                assert!(seen.insert(id), "recursive getter for x in {plans:?}");
                let mut owners = plans[&id]
                    .iter()
                    .filter(|plan| plan.resolution == ExportStarResolution::Exact(vec![x]));
                id = owners
                    .next()
                    .expect("missing getter")
                    .specifier
                    .parse()
                    .unwrap();
                assert!(owners.next().is_none());
            }
        }
    }
}

#[test]
fn export_star_preserves_a_named_import_from_an_opaque_module() {
    let interner = Interner::new();
    let x = interner.intern("x");
    let commonjs = ModuleLiveness::default();
    let alias = ModuleLiveness {
        named_imports: vec![named(x, "0", x)],
        exports: vec![(x, Some(x))],
        ..Default::default()
    };
    let barrel = ModuleLiveness {
        reexport_star: vec!["1".into()],
        ..Default::default()
    };
    let mods = FxHashMap::from_iter([(0, &commonjs), (1, &alias), (2, &barrel)]);
    let plans = compute_export_star_plans(
        &mods,
        &|_, s| s.parse().ok(),
        &FxHashSet::from_iter([1, 2]),
        interner.intern("default"),
    );
    assert_eq!(
        plans[&2][0].resolution,
        ExportStarResolution::Exact(vec![x])
    );
}

#[test]
fn export_star_diamonds_propagate_a_late_conflict_with_bounded_lookups() {
    let interner = Interner::new();
    let x = interner.intern("x");
    let mut modules = vec![ModuleLiveness {
        reexport_named: vec![(x, "external".into(), x)],
        ..Default::default()
    }];
    for layer in 1..=64 {
        // Two edges to the same origin at every layer: 2^64 paths.
        modules.push(ModuleLiveness {
            reexport_star: vec![(layer - 1).to_string(); 2],
            ..Default::default()
        });
    }
    modules.push(ModuleLiveness {
        exports: vec![(x, Some(x))],
        ..Default::default()
    });
    modules.push(ModuleLiveness {
        reexport_star: vec!["65".into(), "64".into()],
        ..Default::default()
    });
    modules.push(ModuleLiveness {
        reexport_star: vec!["66".into()],
        ..Default::default()
    });
    modules.push(ModuleLiveness {
        named_imports: vec![named(x, "67", x)],
        ..Default::default()
    });
    let mods: FxHashMap<_, _> = modules
        .iter()
        .enumerate()
        .map(|(i, m)| (i as u32, m))
        .collect();
    let calls = std::cell::Cell::new(0);
    let mut conflicts = Vec::new();
    let plans = checked_export_star_plans(
        &mods,
        &|_, s| {
            calls.set(calls.get() + 1);
            s.parse().ok()
        },
        &mods.keys().copied().collect(),
        interner.intern("default"),
        |id, _, name, issue| {
            assert_eq!(issue, StarImportError::Ambiguous);
            conflicts.push((id, name));
        },
    );
    assert_eq!(conflicts, [(68, x)]);
    assert_eq!(
        plans[&67][0].resolution,
        ExportStarResolution::Exact(vec![])
    );
    assert_eq!(
        plans[&64][0].resolution,
        ExportStarResolution::Exact(vec![x])
    );
    assert_eq!(
        plans[&64][1].resolution,
        ExportStarResolution::Exact(vec![])
    );
    assert!(calls.get() <= 2 * modules.len());
}
