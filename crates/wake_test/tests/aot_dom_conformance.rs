//! Browser assertions exercise the project's actual JSX compiler and renderer.
use std::fs;
use std::path::Path;

use wake_app::{CancellationToken, LibraryBuildOptions, ProjectOptions, build_library};
use wake_test::{TestOptions, run_tests};

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn aot_dom_browser_conformance() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let fixture = tempfile::Builder::new()
        .prefix("wake-dom-conformance-")
        .tempdir_in(repository.join("target"))
        .unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    // Exercise the production library ABI even when the test runner uses development JSX.
    let library = fixture.path().join("rows");
    fs::create_dir_all(library.join("src")).unwrap();
    fs::write(
        library.join("package.json"),
        r#"{"name":"rows","peerDependencies":{"@crab-dev/aot-dom":"*"}}"#,
    )
    .unwrap();
    fs::write(
        library.join("src/index.tsx"),
        include_str!("aot_dom_conformance/row.tsx"),
    )
    .unwrap();
    let output = build_library(
        LibraryBuildOptions {
            project: ProjectOptions {
                cwd: Some(library),
                ..Default::default()
            },
            entry: Some("src/index.tsx".into()),
        },
        &CancellationToken::default(),
    )
    .unwrap();
    for entry in [output.esm_entry, output.cjs_entry] {
        let js = fs::read_to_string(entry).unwrap();
        assert!(
            js.contains("jsxTemplate") && !js.contains("aot-host-"),
            "{js}"
        );
    }
    fs::write(
        fixture.path().join("template.test.tsx"),
        include_str!("aot_dom_conformance/template.test.tsx"),
    )
    .unwrap();
    fs::write(
        fixture.path().join("useQuantity.ts"),
        include_str!("aot_dom_conformance/useQuantity.ts"),
    )
    .unwrap();
    fs::write(
        fixture.path().join("component-updates.test.tsx"),
        include_str!("aot_dom_conformance/component-updates.test.tsx"),
    )
    .unwrap();
    fs::write(
        fixture.path().join("semantics.test.tsx"),
        include_str!("aot_dom_conformance/semantics.test.tsx"),
    )
    .unwrap();
    fs::write(
        fixture.path().join("host.test.tsx"),
        include_str!("aot_dom_conformance/host.test.tsx"),
    )
    .unwrap();
    fs::write(
        fixture.path().join("hooks.ts"),
        include_str!("aot_dom_conformance/hooks.ts"),
    )
    .unwrap();
    fs::write(
        fixture.path().join("barrel.ts"),
        include_str!("aot_dom_conformance/barrel.ts"),
    )
    .unwrap();
    // The entry imports the adapter transitively. Literal source scans miss this edge.
    fs::write(
        fixture.path().join("helpers.ts"),
        include_str!("aot_dom_conformance/helpers.ts"),
    )
    .unwrap();
    // This suite has no JSX or renderer imports to accidentally supply the adapter's edges.
    fs::write(
        fixture.path().join("deferred.test.ts"),
        r#"
            import {expect, mock, test} from '@crab-dev/wake/test'
            test('a deferred adapter can mount without JSX in the suite', async () => {
                const {render} = await mock.import('@crab-dev/wake/test/browser')
                const view = await render('loaded')
                expect(view.container.textContent).toBe('loaded')
            })
        "#,
    )
    .unwrap();
    fs::write(
        fixture.path().join("useTotals.ts"),
        r#"
            import {useState} from '@crab-dev/aot-dom'
            export function useTotals(initial: number) {
                const [total, setTotal] = useState(initial)
                const doubled = total * 2
                function increment() { setTotal(total + 1) }
                return {total, doubled, increment}
            }
        "#,
    )
    .unwrap();
    // No JSX or direct runtime import. Destructuring and re-exporting fields must retain reads.
    fs::write(
        fixture.path().join("useOuter.ts"),
        r#"
            import {useTotals} from './useTotals'
            export function useOuter() {
                const {total, doubled, increment} = useTotals(2)
                return {total, doubled, increment}
            }
        "#,
    )
    .unwrap();
    fs::write(
        fixture.path().join("component.test.tsx"),
        r#"
            import {expect, test} from '@crab-dev/wake/test'
            import {createContext, useContext, useState, useEffect} from '@crab-dev/aot-dom'
            import {cleanup, render, renderHook, screen} from './helpers'
            import {useTotals as useMeter} from './useTotals'
            import {useOuter} from './useOuter'

            let disposed = 0
            function Counter({initial}) {
                const [count, setCount] = useState(initial)
                useEffect(() => () => { disposed++ }, [])
                return <button onClick={() => setCount(count + 1)}>Count {count}</button>
            }
            test('a click updates a single instance without replacing its button', async () => {
                const first = await render(<Counter initial={0} />)
                await render(<Counter initial={10} />)
                const button = screen.getByRole('button', {name: 'Count 0'})
                await first.mouse.click(button)
                expect(screen.getByRole('button', {name: 'Count 1'})).toBe(button)
                expect(screen.getByRole('button', {name: 'Count 10'})).toBeInTheDocument()
                await first.rerender(<Counter initial={42} />)
                expect(disposed).toBe(1)
                expect(screen.getByRole('button', {name: 'Count 42'})).toBeInTheDocument()
                await first.unmount()
                await first.unmount()
                expect(disposed).toBe(2)
            })
            test('automatic cleanup releases all remaining instances', () => {
                expect(disposed).toBe(3)
                expect(screen.queryByRole('button')).toBe(null)
            })
            function Meters() {
                const {total, doubled, increment} = useOuter()
                const other = useMeter(5)
                return <section>
                    <button onClick={increment}>First {total} / {doubled}</button>
                    <button onClick={other.increment}>Second {other.doubled}</button>
                </section>
            }
            test('an imported Hook keeps live fields and independent state per call', async () => {
                const { mouse } = await render(<Meters />)
                const first = screen.getByRole('button', {name: 'First 2 / 4'})
                const second = screen.getByRole('button', {name: 'Second 10'})
                await mouse.click(first)
                await mouse.click(first)
                expect(first.textContent).toBe('First 4 / 8')
                expect(screen.getByRole('button', {name: 'Second 10'})).toBe(second)
                await mouse.click(second)
                expect(screen.getByRole('button', {name: 'Second 12'})).toBe(second)
                expect(screen.getByRole('button', {name: 'First 4 / 8'})).toBe(first)
            })
            test('wrapper and manual cleanup retain a caller-owned container', async () => {
                const target = document.body.appendChild(document.createElement('section'))
                function Wrapper({children}) { return <aside>{children}</aside> }
                await render(<span>wrapped</span>, {container: target, wrapper: Wrapper})
                expect(target.querySelector('aside').textContent).toBe('wrapped')
                await cleanup()
                expect(target.isConnected).toBe(true)
                expect(target.childNodes.length).toBe(0)
                target.remove()
            })
            test('a hook belongs to its mount and gets new props on remount', async () => {
                let cleanups = 0
                const Factor = createContext(1)
                function Wrapper({children}) {
                    return <Factor.Provider value={2}>{children}</Factor.Provider>
                }
                const hook = await renderHook(value => {
                    useEffect(() => () => { cleanups++ }, [])
                    return value * useContext(Factor)
                }, {initialProps: 4, wrapper: Wrapper})
                expect(hook.result.current).toBe(8)
                await hook.rerender(6)
                expect(hook.result.current).toBe(12)
                expect(cleanups).toBe(1)
                await hook.unmount()
                expect(cleanups).toBe(2)
            })
        "#,
    )
    .unwrap();
    let result = run_tests(TestOptions {
        root: Some(fixture.path().to_path_buf()),
        environment: Some("browser".into()),
        browser_path: std::env::var_os("WAKE_SYSTEM_BROWSER_PATH")
            .filter(|path| !path.is_empty())
            .map(Into::into),
        serial: true,
        ..TestOptions::default()
    })
    .unwrap();
    assert!(result.success, "{result:#?}");
    assert_eq!(result.counts.tests.passed, 47, "{result:#?}");
    assert!(!result.environment.browser.unwrap().version.is_empty());
}

#[test]
#[ignore = "requires Chromium"]
fn browser_render_exposes_native_document_and_trusted_input() {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let fixture = tempfile::tempdir_in(target).unwrap();
    let root = fixture.path();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(
        root.join("helpers.ts"),
        "export { render } from '@crab-dev/wake/test/browser'",
    )
    .unwrap();
    fs::write(
        root.join("login.browser.test.tsx"),
        include_str!("aot_dom_conformance/login.browser.test.tsx"),
    )
    .unwrap();
    let result = run_tests(TestOptions {
        root: Some(root.to_owned()),
        browser_path: std::env::var_os("WAKE_SYSTEM_BROWSER_PATH").map(Into::into),
        ..Default::default()
    })
    .unwrap();
    assert!(result.success, "{result:#?}");
    assert_eq!(
        result.environment.kind,
        wake_test::TestEnvironmentKind::Browser
    );
    assert_eq!(result.counts.tests.passed, 15);
}
