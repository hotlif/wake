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
