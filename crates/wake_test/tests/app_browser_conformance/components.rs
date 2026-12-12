//! P3 uses ordinary package imports. No synthetic roots or hand-written resource maps.
use super::*;

fn package(root: &Path, name: &str, version: &str, code: &str) {
    let base = format!("node_modules/{name}");
    let leaf = name.rsplit("/node_modules/").next().unwrap();
    write(
        root,
        &format!("{base}/package.json"),
        &json!({"name":leaf,"version":version,"main":"index.js"}).to_string(),
    );
    write(root, &format!("{base}/index.js"), code);
}

struct Release {
    files: BTreeMap<String, Vec<u8>>,
    entry: String,
}

impl Release {
    fn build(root: &Path, main: &str) -> Self {
        write(
            root,
            "src/index.js",
            &format!("globalThis.events=[];globalThis.demo={main};"),
        );
        crate::isolated_chunks::build_project(root);
        // The output transaction's private ownership marker is not a deployed resource.
        let files = names(root)
            .into_iter()
            .filter(|f| f != ".wake-output.json")
            .map(|file| {
                let bytes = fs::read(root.join("dist").join(&file)).unwrap();
                (file, bytes)
            })
            .collect::<BTreeMap<_, _>>();
        let manifest: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
        let entry = manifest["entry"].as_str().unwrap().to_owned();
        let js = std::str::from_utf8(&files[&entry]).unwrap();
        let html = std::str::from_utf8(&files["index.html"]).unwrap();
        assert!(html.contains(&entry));
        let mut declared = BTreeSet::new();
        for key in ["chunks", "assets"] {
            for item in manifest[key].as_array().unwrap() {
                let file = item.as_str().unwrap();
                assert!(declared.insert(file));
                assert!(files.contains_key(file));
                if file != entry {
                    assert!(js.contains(file), "missing binding for {file}");
                }
                assert_eq!(manifest["sha256"][file].as_str().unwrap().len(), 64);
            }
        }
        declared.extend(["index.html", "manifest.json"]);
        assert_eq!(
            declared,
            files.keys().map(String::as_str).collect(),
            "stale output or missing public file"
        );
        let listed = manifest["chunkStyles"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|rec| {
                rec["styles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s.as_str().unwrap())
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            listed,
            declared
                .iter()
                .copied()
                .filter(|f| f.ends_with(".css"))
                .collect()
        );
        Self { files, entry }
    }

    fn named(&self, marker: &str, ext: &str) -> String {
        let matches = self
            .files
            .iter()
            .filter(|(k, v)| {
                k.ends_with(ext)
                    && k.as_str() != self.entry
                    && String::from_utf8_lossy(v).contains(marker)
            })
            .map(|(k, _)| k.clone())
            .collect::<Vec<_>>();
        assert_eq!(matches.len(), 1, "marker {marker}: {matches:?}");
        matches[0].clone()
    }

    fn js(&self, marker: &str) -> String {
        self.named(&format!("init:{marker}"), ".js")
    }

    // Compare every deployed byte, including the two mutable files. An unchanged
    // URL can never hide an edit, and an unexpected new/removed file fails the test.
    fn difference(&self, new: &Self, removed: &[String], added: &[String]) {
        let changes = |a: &Self, b: &Self| {
            a.files
                .iter()
                .filter(|(k, v)| b.files.get(*k) != Some(*v))
                .map(|(k, _)| k.clone())
                .collect::<BTreeSet<_>>()
        };
        let expected = |version: &Self, files: &[String]| {
            let mut list = BTreeSet::from([
                "manifest.json".to_owned(),
                "index.html".to_owned(),
                version.entry.clone(),
            ]);
            list.extend(files.iter().cloned());
            list
        };
        assert_ne!(self.entry, new.entry);
        assert_eq!(changes(self, new), expected(self, removed));
        assert_eq!(changes(new, self), expected(new, added));
        for name in removed {
            assert!(!new.files.contains_key(name));
            assert!(!String::from_utf8_lossy(&new.files[&new.entry]).contains(name));
        }
        eprintln!("Removed {removed:?}, added {added:?}, plus entry, HTML and manifest");
    }

    fn run(&self, root: &Path, driver: &BrowserDriver, body: &str) -> (Value, Vec<String>) {
        let host = Host::start(&root.join("dist"));
        let ctx = driver.create_context().unwrap();
        let page = ctx.new_page("about:blank").unwrap();
        let url = format!("{}/", host.origin);
        page.navigate(&url).unwrap();
        page.wait_until_loaded(&url, WAIT).unwrap();
        assert_eq!(
            page.evaluate_with_timeout(
                r#"(async()=>{
            for(let i=0;i<300&&!window.demo;i++)await new Promise(r=>setTimeout(r,10));
            return window.demo && events.length===0;
        })()"#,
                Some(5000)
            )
            .unwrap(),
            json!(true)
        );
        let before = host.requests();
        let html = std::str::from_utf8(&self.files["index.html"]).unwrap();
        let mut initial = BTreeSet::new();
        for p in before
            .iter()
            .filter(|p| p.ends_with(".js") || p.ends_with(".css"))
        {
            initial.insert(p[1..].to_owned());
            assert!(
                html.contains(&p[1..]),
                "unrequested feature loaded at startup: {p}"
            );
        }
        assert_eq!(
            initial,
            BTreeSet::from([
                self.entry.clone(),
                self.named("demo", ".js"),
                self.files
                    .keys()
                    .find(|key| key.starts_with("runtime."))
                    .unwrap()
                    .clone()
            ]),
            "only the entry, runtime and application shell may load at startup"
        );
        let result = page
            .evaluate_with_timeout(&format!("(async()=>{{{body}}})()"), Some(10000))
            .unwrap();
        let requests = host
            .requests()
            .into_iter()
            .filter(|p| p.ends_with(".js") || p.ends_with(".css"))
            .map(|p| p[1..].to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            requests.iter().collect::<BTreeSet<_>>().len(),
            requests.len(),
            "duplicate transfers {requests:?}"
        );
        assert!(requests.iter().all(|file| self.files.contains_key(file)));
        (result, requests)
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p3_dialog_chain_styles_and_inlined_token() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    package(
        root,
        "dialog",
        "1.0.0",
        "import {value} from 'button';events.push('init:dialog');export const show=()=>value;",
    );
    package(
        root,
        "spin",
        "1.0.0",
        "import {value as hook} from 'hooks';events.push('init:spin');export const value='Spin'+hook;",
    );
    package(
        root,
        "hooks",
        "1.0.0",
        "events.push('init:hooks');export const value='Hooks';",
    );
    package(
        root,
        "theme",
        "1.0.0",
        "import './theme.css';events.push('init:theme');",
    );
    let release = |button: &str, style: &str, theme: &str, token: &str| {
        package(
            root,
            "button",
            "1.0.0",
            &format!(
                r#"
            import {{value as spin}} from 'spin';import 'theme';import './button.css';
            events.push('init:button');
            const css=getComputedStyle(document.body);
            export const value=['{button}'+spin,css.getPropertyValue('--button').trim(),css.getPropertyValue('--theme').trim(),'{token}'];"#
            ),
        );
        write(
            root,
            "node_modules/button/button.css",
            &format!("body{{--button:{style}}}"),
        );
        write(
            root,
            "node_modules/theme/theme.css",
            &format!("body{{--theme:{theme}}}"),
        );
        let out = Release::build(root, "{dialog:()=>import('dialog')}");
        let (v, requests) = out.run(
            root,
            &driver,
            "const [a,b]=await Promise.all([demo.dialog(),demo.dialog()]);return [a===b,a.show(),events]",
        );
        assert_eq!(
            v,
            json!([
                true,
                [format!("{button}SpinHooks"), style, theme, token],
                [
                    "init:hooks",
                    "init:spin",
                    "init:theme",
                    "init:button",
                    "init:dialog"
                ]
            ])
        );
        let files = ["dialog", "button", "spin", "hooks", "theme"].map(|k| out.js(k));
        assert_eq!(
            files.iter().collect::<BTreeSet<_>>().len(),
            5,
            "one independent resource per component"
        );
        assert!(files.iter().all(|file| requests.contains(file)));
        out
    };
    let a = release("ButtonA", "red", "day", "small");
    let b = release("ButtonB", "red", "day", "small");
    a.difference(&b, &[a.js("button")], &[b.js("button")]);
    let c = release("ButtonB", "blue", "day", "small");
    b.difference(
        &c,
        &[b.named("--button", ".css")],
        &[c.named("--button", ".css")],
    );
    let d = release("ButtonB", "blue", "night", "small");
    c.difference(
        &d,
        &[c.named("--theme", ".css")],
        &[d.named("--theme", ".css")],
    );
    let e = release("ButtonB", "blue", "night", "large");
    d.difference(&e, &[d.js("button")], &[e.js("button")]);
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p3_shared_virtual_nested_checkbox_and_retained_imports() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    package(
        root,
        "tree",
        "1.0.0",
        r#"
        import {v} from 'virtual';import {c} from 'checkbox';import {r} from 'retained';
        events.push('init:tree');export const read=()=>[v,c,r];"#,
    );
    package(
        root,
        "tree/node_modules/checkbox",
        "0.0.2",
        "events.push('init:old-check');export const c='0.0.2';",
    );
    package(
        root,
        "retained",
        "1.0.0",
        "events.push('init:retained');export const r='keep';",
    );
    package(
        root,
        "extra",
        "1.0.0",
        "import './extra.css';events.push('init:extra');export const x='extra';",
    );
    write(root, "node_modules/extra/extra.css", "body{--extra:yes}");
    package(root, "unused", "1.0.0", "throw new Error('must-not-ship');");
    let release = |version: &str, check: &str, extra: bool, declared: bool| {
        package(
            root,
            "virtual",
            version,
            &format!("events.push('init:virtual');export const v='{version}';"),
        );
        package(
            root,
            "select/node_modules/checkbox",
            check,
            &format!("events.push('init:new-check');export const c='{check}';"),
        );
        let (imports, read) = if extra {
            ("import {x} from 'extra';import {r} from 'retained';", "x+r")
        } else {
            ("", "'none'")
        };
        package(
            root,
            "select",
            "1.0.0",
            &format!(
                r#"
            import {{v}} from 'virtual';import {{c}} from 'checkbox';{imports}
            if(false)import('unused');
            events.push('init:select');export const read=()=>[v,c,{read}];"#
            ),
        );
        if declared {
            write(
                root,
                "node_modules/select/package.json",
                r#"{"name":"select","version":"1.0.0","main":"index.js","dependencies":{"unused":"1.0.0","extra":"1.0.0"}}"#,
            );
        }
        let snapshot = Release::build(
            root,
            "{select:()=>import('select'),tree:()=>import('tree')}",
        );
        let (actual, requests) = snapshot.run(
            root,
            &driver,
            r#"
            const [a,b,c]=await Promise.all([demo.select(),demo.tree(),demo.select()]);
            return [a===c,a.read(),b.read(),events.sort()];"#,
        );
        let mut expected = vec![
            "init:virtual",
            "init:select",
            "init:tree",
            "init:new-check",
            "init:old-check",
            "init:retained",
        ];
        if extra {
            expected.push("init:extra");
        }
        expected.sort_unstable();
        let optional = if extra { "extrakeep" } else { "none" };
        assert_eq!(
            actual,
            json!([
                true,
                [version, check, optional],
                [version, "0.0.2", "keep"],
                expected
            ])
        );
        assert!(
            snapshot
                .files
                .values()
                .all(|v| !String::from_utf8_lossy(v).contains("must-not-ship"))
        );
        let files = expected
            .iter()
            .map(|m| snapshot.named(m, ".js"))
            .collect::<BTreeSet<_>>();
        assert_eq!(files.len(), expected.len());
        assert!(files.iter().all(|f| requests.contains(f)));
        assert_eq!(
            requests.len(),
            files.len() + 3 + usize::from(extra),
            "only runtime, entry, main and used packages"
        );
        snapshot
    };
    let a = release("1.0.0", "0.0.3", false, false);
    let b = release("2.0.0", "0.0.3", false, false);
    a.difference(&b, &[a.js("virtual")], &[b.js("virtual")]);
    let c = release("2.0.0", "0.0.4", false, false);
    b.difference(&c, &[b.js("new-check")], &[c.js("new-check")]);
    assert_eq!(c.js("old-check"), a.js("old-check"));
    let declared = release("2.0.0", "0.0.4", false, true);
    assert_eq!(declared.files, c.files);
    let d = release("2.0.0", "0.0.4", true, true);
    let added = [d.js("select"), d.js("extra"), d.named("--extra", ".css")];
    declared.difference(&d, &[declared.js("select")], &added);
    let e = release("2.0.0", "0.0.4", false, true);
    d.difference(&e, &added, &[e.js("select")]);
    assert_eq!(declared.files, e.files);
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p3_peer_and_ordinary_instances_follow_bindings_not_install_paths() {
    let driver = browser();
    for peer in [true, false] {
        let release = |same: bool, hoisted: bool, reverse: bool| {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            for side in ["left", "right"] {
                let base = format!("{side}/node_modules/");
                let version = if same || side == "left" {
                    "1.1.0"
                } else {
                    "1.2.0"
                };
                package(
                    root,
                    side,
                    "1.0.0",
                    &format!(
                        "import {{read}} from 'common';events.push('init:{side}');export {{read}};"
                    ),
                );
                let nested = if hoisted { "" } else { base.as_str() };
                package(
                    root,
                    &format!("{nested}common"),
                    "1.0.0",
                    "import {value} from 'leaf';events.push('init:common'+value);let n=0;export function read(){return value+':'+ ++n}",
                );
                let field = if peer {
                    "peerDependencies"
                } else {
                    "dependencies"
                };
                write(root,&format!("node_modules/{nested}common/package.json"),
                    &json!({"name":"common","main":"index.js","version":"1.0.0",(field):{"leaf":"^1.0.0"}}).to_string());
                package(
                    root,
                    &format!("{nested}leaf"),
                    version,
                    &format!("events.push('init:leaf{version}');export const value='{version}'"),
                );
            }
            let main = if reverse {
                "{right:()=>import('right'),left:()=>import('left')}"
            } else {
                "{left:()=>import('left'),right:()=>import('right')}"
            };
            let snapshot = Release::build(root, main);
            let order = if reverse {
                "const b=await demo.right(),a=await demo.left();"
            } else {
                "const a=await demo.left(),b=await demo.right();"
            };
            let (v, requests) = snapshot.run(root, &driver,
                &format!("{order}return [a.read(),b.read(),(await demo.left()).read(),b.read(),events.sort()]"));
            if same {
                assert_eq!(
                    v,
                    json!([
                        "1.1.0:1",
                        "1.1.0:2",
                        "1.1.0:3",
                        "1.1.0:4",
                        [
                            "init:common1.1.0",
                            "init:leaf1.1.0",
                            "init:left",
                            "init:right"
                        ]
                    ])
                );
                assert_eq!(requests.len(), 7);
            } else {
                assert_eq!(
                    v,
                    json!([
                        "1.1.0:1",
                        "1.2.0:1",
                        "1.1.0:2",
                        "1.2.0:2",
                        [
                            "init:common1.1.0",
                            "init:common1.2.0",
                            "init:leaf1.1.0",
                            "init:leaf1.2.0",
                            "init:left",
                            "init:right"
                        ]
                    ])
                );
                assert_eq!(requests.len(), 9);
            }
            snapshot
        };
        let split = release(false, false, false);
        let reversed = release(false, false, true);
        for key in ["left", "right"] {
            assert_eq!(split.js(key), reversed.js(key));
        }
        let nested = release(true, false, false);
        let hoisted = release(true, true, false);
        assert_eq!(
            nested.files, hoisted.files,
            "equivalent contexts changed with install location"
        );
        assert_eq!(nested.js("left"), split.js("left"));
        assert_eq!(nested.js("right"), split.js("right"));
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p3_static_cycle_and_top_level_await_settlement() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    package(
        root,
        "alpha",
        "1.0.0",
        r#"
        import {read} from 'beta';import {suffix} from 'sibling';
        events.push('init:alpha');export let delayed='ready';
        export function show(){return read()+suffix}"#,
    );
    package(
        root,
        "beta",
        "1.0.0",
        "import {delayed} from 'alpha';events.push('init:beta');export function read(){return delayed}",
    );
    package(
        root,
        "sibling",
        "1.0.0",
        "events.push('init:sibling');export const suffix='!';",
    );
    package(
        root,
        "gate",
        "1.0.0",
        r#"
        events.push('init:gate');
        await new Promise((resolve,reject)=>{globalThis.finish=ok=>ok?resolve():reject(globalThis.failure)});
        export const value='complete';"#,
    );
    package(
        root,
        "parent",
        "1.0.0",
        "import {value} from 'gate';events.push('init:parent');export const answer=value;",
    );
    let snapshot = Release::build(
        root,
        "{cycle:()=>import('alpha'),parent:()=>import('parent')}",
    );
    let (cycle, network) = snapshot.run(
        root,
        &driver,
        "const a=await demo.cycle();return [a.show(),a===await demo.cycle(),events]",
    );
    assert_eq!(
        cycle,
        json!(["ready!", true, ["init:beta", "init:sibling", "init:alpha"]])
    );
    assert!(!network.contains(&snapshot.js("gate")));
    for ok in [true, false] {
        let run = format!(
            r#"
            globalThis.failure={{reason:'test'}};
            const one=demo.parent(),two=demo.parent();
            for(let i=0;i<300&&!window.finish;i++) await new Promise(r=>setTimeout(r,10));
            const before=events.slice();
            finish({ok});
            const settled=await Promise.allSettled([one,two]);
            settled.push(...await Promise.allSettled([demo.parent()]));
            return [before,settled.map(x=>x.status==='fulfilled'?x.value.answer:x.reason===failure),events];"#
        );
        let (result, loads) = snapshot.run(root, &driver, &run);
        let expected = if ok {
            json!([
                ["init:gate"],
                ["complete", "complete", "complete"],
                ["init:gate", "init:parent"]
            ])
        } else {
            json!([["init:gate"], [true, true, true], ["init:gate"]])
        };
        assert_eq!(result, expected);
        assert!(!loads.contains(&snapshot.js("alpha")));
        assert!(loads.contains(&snapshot.js("parent")) && loads.contains(&snapshot.js("gate")));
    }
    assert_eq!(snapshot.js("alpha"), snapshot.js("beta"));
    assert_ne!(snapshot.js("alpha"), snapshot.js("sibling"));
    assert_ne!(snapshot.js("parent"), snapshot.js("gate"));
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p3_style_cascade_follows_static_import_order() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["zebra", "apple"] {
        package(
            root,
            name,
            "1.0.0",
            &format!("import './color.css';events.push('init:{name}');"),
        );
        write(
            root,
            &format!("node_modules/{name}/color.css"),
            &format!("body{{--color:{name}}}"),
        );
    }
    for (first, last) in [("zebra", "apple"), ("apple", "zebra")] {
        package(
            root,
            "panel",
            "1.0.0",
            &format!(
                "import '{first}';import '{last}';events.push('init:panel');export const color=getComputedStyle(document.body).getPropertyValue('--color').trim();"
            ),
        );
        let out = Release::build(root, "{panel:()=>import('panel')}");
        let (value, _) = out.run(root, &driver, "return [(await demo.panel()).color,events]");
        assert_eq!(
            value,
            json!([
                last,
                [
                    format!("init:{first}"),
                    format!("init:{last}"),
                    "init:panel"
                ]
            ])
        );
        assert_ne!(out.js(first), out.js(last));
    }

    // A package-local sheet before and after a dependency cannot be split
    // without changing the cascade. Its dynamic subpath must still stay lazy.
    package(
        root,
        "panel",
        "1.0.0",
        r#"
        import './before.css';import 'zebra';import './after.css';
        events.push('init:panel');
        export const color=getComputedStyle(document.body).getPropertyValue('--color').trim();
        export const open=()=>import('./more.js');"#,
    );
    write(
        root,
        "node_modules/panel/before.css",
        "body{--color:before}",
    );
    write(root, "node_modules/panel/after.css", "body{--color:after}");
    write(
        root,
        "node_modules/panel/more.js",
        "import './more.css';events.push('init:more');export const value=getComputedStyle(document.body).getPropertyValue('--more').trim();",
    );
    write(root, "node_modules/panel/more.css", "body{--more:active}");
    let out = Release::build(root, "{panel:()=>import('panel')}");
    assert_eq!(out.js("panel"), out.js("zebra"));
    let (v, requests) = out.run(root, &driver, "return [(await demo.panel()).color, events]");
    assert_eq!(v, json!(["after", ["init:zebra", "init:panel"]]));
    let lazy = [out.js("more"), out.named("--more", ".css")];
    assert!(lazy.iter().all(|file| !requests.contains(file)));
    let (v, requests) = out.run(
        root,
        &driver,
        "const p=await demo.panel();return [(await p.open()).value,events]",
    );
    assert_eq!(
        v,
        json!(["active", ["init:zebra", "init:panel", "init:more"]])
    );
    assert!(lazy.iter().all(|file| requests.contains(file)));
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p4_small_packages_keep_nested_features_lazy_and_split_locally() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    package(
        root,
        "panel",
        "1.0.0",
        r#"
        import {values as a} from 'left';import {values as b} from 'right';
        events.push('init:panel');export const values=[...a,...b];
        export const open=()=>import('./more.js');"#,
    );
    write(
        root,
        "node_modules/panel/more.js",
        r#"
        import './more.css';events.push('init:optional');
        export const active=getComputedStyle(document.body).getPropertyValue('--optional').trim();"#,
    );
    write(root, "node_modules/panel/more.css", "body{--optional:yes}");
    let release = |rev: &str| {
        let mut expected = Vec::new();
        let mut effects = Vec::new();
        for owner in ["left", "right"] {
            let mut imports = String::new();
            for i in 0..8 {
                let name = format!("{owner}-util-{i}");
                let value = if owner == "left" && i == 0 {
                    rev
                } else {
                    &name
                };
                package(
                    root,
                    &name,
                    "1.0.0",
                    &format!("events.push('init:{name}');export const v='{value}';"),
                );
                imports.push_str(&format!("import {{v as v{i}}} from '{name}';"));
                expected.push(value.to_owned());
                effects.push(format!("init:{name}"));
            }
            effects.push(format!("init:{owner}"));
            package(
                root,
                owner,
                "1.0.0",
                &format!(
                    "{imports}events.push('init:{owner}');export const values=[v0,v1,v2,v3,v4,v5,v6,v7];"
                ),
            );
        }
        effects.push("init:panel".to_owned());
        let out = Release::build(root, "{panel:()=>import('panel')}");
        let (v, requests) = out.run(
            root,
            &driver,
            r#"
            const [a,b]=await Promise.all([demo.panel(),demo.panel()]);
            return [a===b,a.values,events];"#,
        );
        assert_eq!(v, json!([true, expected, effects]));
        let later = [out.js("optional"), out.named("--optional", ".css")];
        assert!(later.iter().all(|f| !requests.contains(f)));
        assert!(
            requests
                .iter()
                .all(|f| !String::from_utf8_lossy(&out.files[f]).contains("init:optional"))
        );
        eprintln!(
            "P4 panel revision={} cumulative transfers={} {requests:?}",
            rev.len(),
            requests.len()
        );
        let (value,all)=out.run(root,&driver,r#"
            const panel=await demo.panel();const [a,b]=await Promise.all([panel.open(),panel.open()]);
            return [a===b,a.active,events.filter(e=>e==='init:optional').length];"#);
        assert_eq!(value, json!([true, "yes", 1]));
        assert!(later.iter().all(|f| all.contains(f)));
        assert_eq!(all.len(), requests.len() + 2);
        (out, requests.len())
    };
    let members = |out: &Release, owner: &str| {
        (0..8)
            .map(|i| out.js(&format!("{owner}-util-{i}")))
            .collect::<BTreeSet<_>>()
    };
    let (a, initial) = release("a");
    assert_eq!(
        initial, 8,
        "P3 has 22 transfers: shell (3), panel and its two consumers (3), 16 leaves"
    );
    let left = members(&a, "left");
    let right = members(&a, "right");
    assert_eq!((left.len(), right.len()), (1, 1));
    assert!(left.is_disjoint(&right));
    let (b, count) = release("b");
    assert_eq!(count, initial);
    a.difference(&b, &[a.js("left-util-0")], &[b.js("left-util-0")]);
    let (c, count) = release(&"x".repeat(10 * 1024));
    let split = members(&c, "left");
    assert!(split.len() > 1);
    assert_eq!(count, initial - 1 + split.len());
    assert_eq!(members(&c, "right"), right);
    b.difference(
        &c,
        &[b.js("left-util-0")],
        &split.into_iter().collect::<Vec<_>>(),
    );
}
