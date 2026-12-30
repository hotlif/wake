//! Run with two exact builds in WAKE_BROWSER_CACHE or allow the official downloads.
use std::fs;
use wake_test::{TestEnvironmentKind, TestOptions, run_tests};

#[test]
#[ignore = "requires two Chrome for Testing builds"]
fn pinned_matrix_runs_logic_once_and_reports_distinct_browser_cases() {
    // Resolve the actual workspace AOT DOM package via Yarn PnP.
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let root = tempfile::tempdir_in(target).unwrap();
    fs::write(root.path().join("package.json"), "{}").unwrap();
    let pins = std::env::var("WAKE_TEST_CHROME_VERSIONS").unwrap_or_else(|_| {
        format!(
            "131.0.6778.204,{}",
            wake_test_browser::chrome::DEFAULT_VERSION
        )
    });
    let (first, second) = pins.split_once(',').unwrap();
    assert_ne!(first, second);
    fs::write(
        root.path().join("wake.config.toml"),
        format!("[test]\nbrowser = [{first:?},{second:?},{first:?}]\n"),
    )
    .unwrap();
    fs::write(
        root.path().join("math.test.ts"),
        r#"import {expect, test} from '@crab-dev/wake/test'
           test('logic', () => expect(typeof document).toBe('undefined'))"#,
    )
    .unwrap();
    fs::write(
        root.path().join("page.browser.test.tsx"),
        r#"import {expect, test} from '@crab-dev/wake/test'
           import {render} from '@crab-dev/wake/test/browser'
           test('component', async () => {
             const {document, mouse} = await render(<button>Save</button>)
             const button = document.querySelector('button')!
             let trusted = false
             button.addEventListener('click', event => { trusted = event.isTrusted })
             await mouse.click(button)
             expect(trusted).toBe(true)
           })"#,
    )
    .unwrap();
    let result = run_tests(TestOptions {
        root: Some(root.path().into()),
        ..Default::default()
    })
    .unwrap();
    assert!(result.success, "{result:#?}");
    assert_eq!(result.counts.tests.passed, 3);
    assert_eq!(result.suites.len(), 3);
    assert_eq!(
        result
            .suites
            .iter()
            .filter(|s| s.environment.as_ref().unwrap().kind == TestEnvironmentKind::V8)
            .count(),
        1
    );
    let pages: Vec<_> = result
        .suites
        .iter()
        .filter(|suite| suite.environment.as_ref().unwrap().kind == TestEnvironmentKind::Browser)
        .collect();
    assert_eq!(pages.len(), 2);
    assert_ne!(pages[0].id, pages[1].id);
    assert_ne!(pages[0].tests[0].id, pages[1].tests[0].id);
    for (page, pin) in pages.iter().zip([first, second]) {
        assert_eq!(
            page.environment
                .as_ref()
                .unwrap()
                .browser
                .as_ref()
                .unwrap()
                .version
                .rsplit('/')
                .next(),
            Some(pin)
        );
    }
}
