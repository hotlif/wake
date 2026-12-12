//! ADR 0094 P5. The server records real requests, including browser preloads.
use super::*;

fn options(root: &Path) -> BuildOptions {
    BuildOptions {
        project: ProjectOptions {
            cwd: Some(root.to_owned()),
            config_path: None,
        },
        outdir: Some("dist".into()),
        ..Default::default()
    }
}

fn fixture(root: &Path, layered: bool) {
    write(root, "wake.config.toml", "[html]\nentry=\"src/main.js\"\n");
    write(
        root,
        "src/main.js",
        r#"
        import './main.css';
        globalThis.events=[];
        const routes={home:()=>import('./home.js'),orders:()=>import('./orders.js'),reports:()=>import('./reports.js')};
        let revision=0;
        const nav=async name=>{
            const current=++revision, page=await routes[name]();
            if(current===revision) { page.render();globalThis.visible=name; }
        };
        globalThis.demo={routes,nav};
        const selected=location.pathname.split('/')[1]||'home';
        globalThis.boot=selected==='idle'?Promise.resolve():nav(selected);
    "#,
    );
    write(root, "src/main.css", "body{--boot:ready;--page:base}");
    write(
        root,
        "src/home.js",
        r#"
        events.push('ran-home');
        export function render(){
            document.body.innerHTML='<nav><button id="orders">Orders</button><button>Reports</button></nav>';
            document.querySelector('#orders').onclick=()=>globalThis.navigation=demo.nav('orders');
        }"#,
    );
    write(
        root,
        "src/shared.js",
        "import './shared.css';events.push('ran-shared');",
    );
    write(
        root,
        "src/shared.css",
        "body{--shared:shared-ok;--page:shared}",
    );
    write(
        root,
        "src/reports.js",
        "import './shared.js';import './reports.css';events.push('ran-reports');export function render(){document.body.innerHTML='<main>Reports</main>'}",
    );
    write(
        root,
        "src/reports.css",
        "body{--page:reports;--reports:reports-ok}",
    );
    write(
        root,
        "src/orders.js",
        r#"
        import './shared.js';import './orders.css';events.push('ran-orders');
        export function render(){
            document.body.innerHTML='<button id="open">Open export</button><section></section>';
            document.querySelector('#open').onclick=()=>globalThis.opened=import('./dialog.js').then(m=>m.show());
        }"#,
    );
    write(
        root,
        "src/orders.css",
        "body{--page:orders;--orders:orders-ok}",
    );
    write(
        root,
        "src/dialog.js",
        r#"
        import './shared.js';import './dialog.css';
        events.push('ran-dialog:'+getComputedStyle(document.body).getPropertyValue('--dialog').trim());
        export function show(){
            const box=document.querySelector('section');
            box.innerHTML='<select><option>CSV</option><option>XLSX</option></select><button id="close">Close</button><button id="confirm">Export</button>';
            box.querySelector('#close').onclick=()=>box.innerHTML='';
            box.querySelector('#confirm').onclick=()=>{
                const format=box.querySelector('select').value;
                globalThis.exported=import('./excel.js').then(m=>m.save(format));
            };
        }"#,
    );
    write(
        root,
        "src/dialog.css",
        "body{--dialog:dialog-ok;--page:dialog}",
    );
    write(
        root,
        "src/excel.js",
        r#"
        import './excel.css';
        events.push('ran-excel');
        export const save=f=>f+':'+getComputedStyle(document.body).getPropertyValue('--excel').trim();"#,
    );
    write(root, "src/excel.css", "body{--excel:excel-ok}");
    let result = build_experimental_browser(
        options(root),
        &CancellationToken::default(),
        BrowserDelivery {
            layered,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
}

fn evaluate(page: &BrowserPage, body: &str) -> Value {
    page.evaluate_with_timeout(&format!("(async()=>{{{body}}})()"), Some(12000))
        .unwrap()
}

fn visit(
    driver: &BrowserDriver,
    host: &Host,
    path: &str,
) -> (wake_test_browser::BrowserContext, BrowserPage) {
    let ctx = driver.create_context().unwrap();
    let page = ctx.new_page("about:blank").unwrap();
    let url = format!("{}{path}", host.origin);
    page.navigate(&url).unwrap();
    page.wait_until_loaded(&url, WAIT).unwrap();
    let ready = evaluate(
        &page,
        r#"
        for(let i=0;i<500&&!window.demo;i++)await new Promise(r=>setTimeout(r,10));
        await window.boot;
        globalThis.css=k=>getComputedStyle(document.body).getPropertyValue('--'+k).trim();
        globalThis.sheets=()=>[...document.querySelectorAll('link[rel=stylesheet]')].map(n=>new URL(n.href).pathname.split('/').pop().split('.')[0]);
        return !!window.demo&&css('boot')==='ready';"#,
    );
    assert_eq!(ready, json!(true));
    (ctx, page)
}

fn requested(host: &Host) -> Vec<String> {
    host.requests()
        .into_iter()
        .filter(|s| s.ends_with(".js") || s.ends_with(".css"))
        .map(|s| s.rsplit('/').next().unwrap().to_owned())
        .collect()
}

fn wait_for(host: &Host, resource: &str) {
    let start = Instant::now();
    while !requested(host).iter().any(|f| f == resource) {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "missing {resource}: {:?}",
            host.requests()
        );
        thread::sleep(Duration::from_millis(8));
    }
}

// Check both actual URLs and the bodies delivered under those names.
fn stage(root: &Path, host: &Host, page: &BrowserPage, roots: &[&str], effects: &[&str]) {
    let current = evaluate(
        page,
        "await new Promise(r=>setTimeout(r,120));return events;",
    );
    assert_eq!(current, json!(effects));
    let mut expected = vec![
        file(root, "entry.", ".js"),
        file(root, "runtime.", ".js"),
        file(root, "main.", ".js"),
        file(root, "main.", ".css"),
    ];
    for name in roots {
        expected.push(file(root, &format!("{name}."), ".js"));
        if *name != "home" {
            expected.push(file(root, &format!("{name}."), ".css"));
        }
    }
    let mut actual = requested(host);
    actual.sort();
    expected.sort();
    assert_eq!(actual, expected);
    eprintln!("P5 {roots:?}: {} JS/CSS requests; {current}", actual.len());
    for name in actual
        .iter()
        .chain(std::iter::once(&"index.html".to_owned()))
    {
        let text = fs::read_to_string(root.join("dist").join(name)).unwrap();
        for feature in ["home", "orders", "reports", "dialog", "excel"] {
            if !roots.contains(&feature) {
                assert!(
                    !text.contains(&format!("ran-{feature}"))
                        && !text.contains(&format!("{feature}-ok")),
                    "{feature} shipped in {name}"
                );
            }
        }
    }
}

const OPEN_DIALOG: &str =
    "document.querySelector('#open').click();await opened;return css('dialog')";
const CONFIRM: &str = "document.querySelector('#confirm').click();return await exported;";

#[test]
#[ignore = "requires system Chromium"]
fn p5_steps_direct_route_and_retry_only_failed_excel() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fixture(root, false);
    let host = Host::start(&root.join("dist"));
    let (_ctx, p) = visit(&driver, &host, "/");
    assert_eq!(
        p.evaluate("document.querySelector('nav').innerText.includes('Orders')")
            .unwrap(),
        json!(true)
    );
    stage(root, &host, &p, &["home"], &["ran-home"]);
    assert_eq!(
        evaluate(
            &p,
            "document.querySelector('#orders').click();await navigation;return [visible,css('page'),css('shared')]"
        ),
        json!(["orders", "orders", "shared-ok"])
    );
    stage(
        root,
        &host,
        &p,
        &["home", "shared", "orders"],
        &["ran-home", "ran-shared", "ran-orders"],
    );
    for _ in 0..2 {
        assert_eq!(evaluate(&p, OPEN_DIALOG), json!("dialog-ok"));
        p.evaluate("document.querySelector('select').value='XLSX'")
            .unwrap();
        stage(
            root,
            &host,
            &p,
            &["home", "shared", "orders", "dialog"],
            &[
                "ran-home",
                "ran-shared",
                "ran-orders",
                "ran-dialog:dialog-ok",
            ],
        );
        p.evaluate("document.querySelector('#close').click()")
            .unwrap();
    }
    assert_eq!(evaluate(&p, OPEN_DIALOG), json!("dialog-ok"));
    let concurrent = evaluate(
        &p,
        "document.querySelector('select').value='XLSX';const click=()=>{document.querySelector('#confirm').click();return exported};return await Promise.all([click(),click()]);",
    );
    assert_eq!(concurrent, json!(["XLSX:excel-ok", "XLSX:excel-ok"]));
    assert_eq!(evaluate(&p, CONFIRM), json!("XLSX:excel-ok"));
    stage(
        root,
        &host,
        &p,
        &["home", "shared", "orders", "dialog", "excel"],
        &[
            "ran-home",
            "ran-shared",
            "ran-orders",
            "ran-dialog:dialog-ok",
            "ran-excel",
        ],
    );

    let host = Host::start(&root.join("dist"));
    let (_ctx, p) = visit(&driver, &host, "/orders/");
    stage(
        root,
        &host,
        &p,
        &["shared", "orders"],
        &["ran-shared", "ran-orders"],
    );
    assert_eq!(evaluate(&p, OPEN_DIALOG), json!("dialog-ok"));
    let excel = file(root, "excel.", ".js");
    p.evaluate(
        r#"window.retryDelays=[];
        const schedule=window.setTimeout;
        window.setTimeout=(fn,ms,...args)=>{
            if(ms!==30000)retryDelays.push(ms);
            return schedule(fn,ms,...args);
        };true"#,
    )
    .unwrap();
    host.state
        .lock()
        .unwrap()
        .failures
        .insert(excel.clone(), 503);
    let failure = evaluate(
        &p,
        "document.querySelector('#confirm').click();try{await exported}catch(e){return [e.stage,e.retryable,visible,css('dialog'),css('excel'),events]}",
    );
    assert_eq!(
        failure,
        json!([
            "network",
            true,
            "orders",
            "dialog-ok",
            "",
            ["ran-shared", "ran-orders", "ran-dialog:dialog-ok"]
        ])
    );
    host.state.lock().unwrap().failures.clear();
    p.evaluate("document.querySelector('#close').click()")
        .unwrap();
    assert_eq!(evaluate(&p, OPEN_DIALOG), json!("dialog-ok"));
    assert_eq!(evaluate(&p, CONFIRM), json!("CSV:excel-ok"));
    // A link and the script consuming its response share one attempt budget.
    assert_eq!(p.evaluate("retryDelays").unwrap(), json!([100]));
    let mut retry = requested(&host);
    assert_eq!(retry.iter().filter(|f| **f == excel).count(), 2);
    retry.sort();
    retry.dedup();
    assert_eq!(
        retry.len(),
        requested(&host).len() - 1,
        "successful resources must be reused"
    );
    assert!(
        retry
            .iter()
            .all(|f| !f.starts_with("home.") && !f.starts_with("reports."))
    );
}

#[test]
#[ignore = "requires system Chromium"]
fn p5_navigation_and_independent_preload_owners() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fixture(root, false);
    let orders = file(root, "orders.", ".js");
    let shared = file(root, "shared.", ".css");
    for cancel in [false, true] {
        let host = Host::start(&root.join("dist"));
        let (_ctx, p) = visit(&driver, &host, "/idle/");
        host.state
            .lock()
            .unwrap()
            .held
            .extend([orders.clone(), shared.clone()]);
        p.evaluate(if cancel {
            "window.owner=demo.routes.orders().preload();window.first=owner.ready.catch(e=>e.name);true"
        }else{"window.first=demo.nav('orders');true"}).unwrap();
        wait_for(&host, &orders);
        wait_for(&host, &shared);
        p.evaluate("window.second=demo.nav('reports');true")
            .unwrap();
        wait_for(&host, &file(root, "reports.", ".js"));
        if cancel {
            assert_eq!(
                evaluate(
                    &p,
                    "return [owner.cancel(),owner.cancel(),await first,await owner.activate().catch(e=>e.name)]"
                ),
                json!([true, false, "AbortError", "AbortError"])
            );
        }
        host.state.lock().unwrap().held.remove(&shared);
        assert_eq!(
            evaluate(&p, "await second;return [visible,css('page'),events]"),
            json!(["reports", "reports", ["ran-shared", "ran-reports"]])
        );
        host.state.lock().unwrap().held.remove(&orders);
        let result = evaluate(
            &p,
            "await first;await new Promise(r=>setTimeout(r,180));return [visible,document.body.innerText.trim(),css('page'),css('orders'),events,sheets()]",
        );
        if cancel {
            assert_eq!(
                result,
                json!([
                    "reports",
                    "Reports",
                    "reports",
                    "",
                    ["ran-shared", "ran-reports"],
                    ["main", "shared", "reports"]
                ])
            );
        } else {
            assert_eq!(
                result,
                json!([
                    "reports",
                    "Reports",
                    "reports",
                    "orders-ok",
                    ["ran-shared", "ran-reports", "ran-orders"],
                    ["main", "shared", "orders", "reports"]
                ])
            );
        }
        for ext in [".js", ".css"] {
            let f = file(root, "shared.", ext);
            assert_eq!(requested(&host).iter().filter(|x| **x == f).count(), 1);
        }
    }
    let host = Host::start(&root.join("dist"));
    let (_ctx, p) = visit(&driver, &host, "/idle/");
    let result = evaluate(
        &p,
        r#"
        const a=demo.routes.orders().preload(),b=demo.routes.orders().preload();
        const cancelled=a.ready.catch(e=>e.name);
        a.cancel();await b.ready;
        const before=[await cancelled,css('orders'),css('shared'),events.slice()];
        await b.activate();
        const c=demo.routes.reports().preload();await c.ready;
        return [before,b.cancel(),c.cancel(),css('page'),css('reports'),sheets(),events];"#,
    );
    assert_eq!(
        result,
        json!([
            ["AbortError", "", "", []],
            false,
            true,
            "orders",
            "",
            ["main", "shared", "orders"],
            ["ran-shared", "ran-orders"]
        ])
    );
    assert_eq!(requested(&host).iter().filter(|x| **x == orders).count(), 1);

    // Cancel the last owner while the stylesheet itself is still on the wire.
    let host = Host::start(&root.join("dist"));
    let (_ctx, p) = visit(&driver, &host, "/idle/");
    let css_file = file(root, "orders.", ".css");
    host.state.lock().unwrap().held.insert(css_file.clone());
    p.evaluate("window.original=demo.routes.orders();window.last=original.preload();true")
        .unwrap();
    wait_for(&host, &css_file);
    assert_eq!(
        evaluate(&p, "last.cancel();return await last.ready.catch(e=>e.name)"),
        json!("AbortError")
    );
    host.state.lock().unwrap().held.clear();
    let late = evaluate(
        &p,
        r#"
        for(let i=0;i<400&&sheets().length!==1;i++)await new Promise(r=>setTimeout(r,10));
        return [await original.then(()=>null,e=>e.name),sheets(),css('page'),css('orders'),events];"#,
    );
    assert_eq!(late, json!(["AbortError", ["main"], "base", "", []]));

    // A preload that actually failed must not announce readiness.
    host.state
        .lock()
        .unwrap()
        .failures
        .insert(file(root, "reports.", ".js"), 503);
    let failed = evaluate(
        &p,
        "const h=demo.routes.reports().preload();return h.ready.then(()=>null,e=>[e.stage,e.status,e.retryable,events,css('reports')]);",
    );
    assert_eq!(failed, json!(["network", 503, true, [], ""]));
    host.state.lock().unwrap().failures.clear();
    assert_eq!(
        evaluate(
            &p,
            "await demo.routes.reports();return [css('page'),events]"
        ),
        json!(["reports", ["ran-shared", "ran-reports"]])
    );
    assert_eq!(
        requested(&host)
            .iter()
            .filter(|f| f.starts_with("reports.") && f.ends_with(".js"))
            .count(),
        2
    );
}

#[test]
#[ignore = "requires system Chromium"]
fn p5_layered_cascade_uses_call_order() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fixture(root, true);
    for [first, second] in [["orders", "reports"], ["reports", "orders"]] {
        for [slow, fast] in [[first, second], [second, first]] {
            let host = Host::start(&root.join("dist"));
            let (_ctx, p) = visit(&driver, &host, "/idle/");
            let target = file(root, &format!("{slow}."), ".js");
            let layer = names(root)
                .into_iter()
                .find(|f| {
                    f.starts_with("bindings.")
                        && fs::read_to_string(root.join("dist").join(f))
                            .unwrap()
                            .contains(&target)
                })
                .unwrap();
            host.state.lock().unwrap().held.insert(layer.clone());
            p.evaluate(&format!("window.loads={{ {first}:demo.routes.{first}(), {second}:demo.routes.{second}() }};true")).unwrap();
            wait_for(&host, &layer);
            assert_eq!(
                evaluate(&p, &format!("await loads.{fast};return css('page');")),
                json!(fast)
            );
            host.state.lock().unwrap().held.clear();
            assert_eq!(
                evaluate(
                    &p,
                    "await Promise.all(Object.values(loads));return [css('page'),sheets(),css('shared')]"
                ),
                json!([second, ["main", "shared", first, second], "shared-ok"])
            );
            assert_eq!(
                requested(&host)
                    .iter()
                    .filter(|f| f.starts_with("shared.") && f.ends_with(".css"))
                    .count(),
                1
            );
        }
    }
}

#[test]
#[ignore = "requires system Chromium"]
fn p5_rollback_after_style_activation() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fixture(root, false);
    let host = Host::start(&root.join("dist"));
    let (_ctx, p) = visit(&driver, &host, "/orders/");
    let result = evaluate(
        &p,
        r#"
        const head=document.head, append=head.appendChild.bind(head);
        let before;
        head.appendChild=n=>{
            if(n.tagName==='SCRIPT'&&n.src.includes('/dialog.')){
                before=[css('page'),css('dialog')];
                n.__wake_register__=()=>{};
                head.appendChild=append;
            }
            return append(n)
        };
        document.querySelector('#open').click();
        try{await opened}catch(e){return [before,e.stage,e.retryable,css('page'),css('dialog'),css('boot'),css('shared'),sheets(),events]}
    "#,
    );
    assert_eq!(
        result,
        json!([
            ["dialog", "dialog-ok"],
            "registration",
            true,
            "orders",
            "",
            "ready",
            "shared-ok",
            ["main", "shared", "orders"],
            ["ran-shared", "ran-orders"]
        ])
    );
    evaluate(&p, "await demo.routes.reports();return true;");
    assert_eq!(evaluate(&p, OPEN_DIALOG), json!("dialog-ok"));
    assert_eq!(
        evaluate(&p, "return [css('page'),sheets(),events]"),
        json!([
            "reports",
            ["main", "shared", "orders", "dialog", "reports"],
            [
                "ran-shared",
                "ran-orders",
                "ran-reports",
                "ran-dialog:dialog-ok"
            ]
        ])
    );
}

#[test]
#[ignore = "requires system Chromium"]
fn p5_mixed_export_report_matches_delivered_bytes() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "wake.config.toml", "[html]\nentry=\"src/main.js\"\n");
    write(root, "src/main.css", "body{--boot:ready}");
    write(
        root,
        "src/main.js",
        r#"
        import './main.css';
        import {title as heading} from './lib.js';
        document.title=heading();
        globalThis.demo={open:()=>import('./export.js').then(m=>m.run())};
        document.body.innerHTML='<button>Export</button>';
        document.querySelector('button').onclick=()=>globalThis.finished=demo.open();"#,
    );
    let title = "export function title(){return 'Home'}";
    let excel = "export function exportExcel(){globalThis.runs=(globalThis.runs||0)+1;return 'EXCEL_IMPLEMENTATION_MARKER'}";
    for split in [false, true] {
        if split {
            write(root, "src/lib.js", title);
            write(root, "src/excel.js", excel);
            write(
                root,
                "src/export.js",
                "import {exportExcel} from './excel.js';export function run(){return exportExcel()}",
            );
        } else {
            write(root, "src/lib.js", &format!("{title}{excel}"));
            write(
                root,
                "src/export.js",
                "import {exportExcel} from './lib.js';export function run(){return exportExcel()}",
            );
        }
        let cancel = CancellationToken::default();
        let files = || {
            names(root)
                .into_iter()
                .map(|f| {
                    let bytes = fs::read(root.join("dist").join(&f)).unwrap();
                    (f, bytes)
                })
                .collect::<BTreeMap<_, _>>()
        };
        assert!(
            build_experimental_browser(options(root), &cancel, BrowserDelivery::default())
                .unwrap()
                .success
        );
        let plain = files();
        let (result, report) = wake_app::build_experimental_browser_with_analysis(
            options(root),
            &cancel,
            BrowserDelivery::default(),
        )
        .unwrap();
        assert!(result.success, "{:?}", result.diagnostics);
        assert!(plain == files(), "analysis changed public output");
        let host = Host::start(&root.join("dist"));
        let (_ctx, p) = visit(&driver, &host, "/");
        assert_eq!(
            evaluate(&p, "return [document.title,window.runs||0]"),
            json!(["Home", 0])
        );
        let sent = || {
            requested(&host)
                .into_iter()
                .chain(["index.html".into()])
                .filter(|f| {
                    String::from_utf8_lossy(&plain[f]).contains("EXCEL_IMPLEMENTATION_MARKER")
                })
                .collect::<Vec<_>>()
        };
        eprintln!("P5 split={split}, initial={:?}, report={report:?}", sent());
        assert!(!requested(&host).iter().any(|f| f.starts_with("export.")));
        if split {
            assert!(sent().is_empty());
            assert!(report.is_empty(), "{report:?}");
        } else {
            assert_eq!(report.len(), 1);
            let r = &report[0];
            assert_eq!(r.module, "src/lib.js");
            assert_eq!(sent(), std::slice::from_ref(&r.file));
            assert_eq!(r.early_exports.as_deref().unwrap(), ["exportExcel"]);
            assert_eq!(r.early_bytes, None);
            assert!(!r.reason.is_empty());
            assert_eq!(r.uses.len(), 2);
            for (root, startup, name) in [
                ("src/main.js", true, "title"),
                ("src/export.js", false, "exportExcel"),
            ] {
                let usage = r.uses.iter().find(|u| u.root == root).unwrap();
                assert_eq!(usage.startup, startup);
                assert_eq!(usage.exports.as_deref().unwrap(), [name]);
            }
        }
        assert_eq!(
            evaluate(
                &p,
                "document.querySelector('button').click();return [await finished,window.runs]"
            ),
            json!(["EXCEL_IMPLEMENTATION_MARKER", 1])
        );
        assert_eq!(sent().len(), 1);
    }
}
