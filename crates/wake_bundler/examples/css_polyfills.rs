//! Emit self-checking HTML for local testing in a native or legacy browser.
use std::sync::Arc;
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;
use wake_transform_ecma_env::{BrowserTarget, TargetEnv};

fn main() {
    let extract = std::env::args().any(|a| a == "--extract");
    let fs = MemoryFileSystem::from_files([
        ("index.js", "import './base.css'; import './panel.css';"),
        (
            "base.css",
            ".box {height: 50dvh; width:25dvw; opacity:0.2} .box:has(.active) {opacity:0.8}",
        ),
        (
            "panel.css",
            ".box:has(> .active) {margin-top: 11px} .inner{height:10dvh}",
        ),
    ]);
    let options = BuildOptions {
        extract_css: extract,
        minify: extract,
        target_env: TargetEnv::new(vec![BrowserTarget::new("chrome", "69")]).with_polyfills(true),
        ..Default::default()
    };
    let mut session = BuildSession::new(Arc::new(fs), options);
    let out = session.build_current_ref(BuildRequest::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = out
        .assets
        .iter()
        .filter(|a| a.is_css)
        .map(|a| String::from_utf8_lossy(&a.bytes))
        .collect::<String>();
    println!(
        "<!doctype html><style>{css}</style><div class=box><div class=inner><span class=active></span></div></div><script>{}</script>",
        out.bundle
    );
    println!(
        "{}",
        r#"<script>
const box = document.querySelector('.box'), child = document.querySelector('span');
function check(condition, name) {
  if (!condition) {
    document.body.dataset.status = 'failed-' + name;
    throw Error(name);
  }
}
Promise.resolve().then(function () {
  const style = getComputedStyle(box);
  check(Math.abs(parseFloat(style.height) - innerHeight / 2) < 1, 'height');
  check(Math.abs(parseFloat(style.width) - innerWidth / 4) < 1, 'width');
  check(style.opacity === '0.8' && style.marginTop === '0px', 'descendant');
  child.className = '';
}).then(function () {
  check(getComputedStyle(box).opacity === '0.2', 'class-change');
  child.className = 'active';
  box.appendChild(child);
}).then(function () {
  check(getComputedStyle(box).marginTop === '11px', 'direct-child');
  child.remove();
}).then(function () {
  check(getComputedStyle(box).marginTop === '0px', 'removal');
  check(!!window.__wake_css_has__ === !CSS.supports('selector(:has(*))'), 'native-selector');
  check(!!window.__wake_css_viewport__ === !CSS.supports('height','1dvh'), 'native-unit');
  document.body.dataset.status = 'passed';
});
</script>"#
    );
}
