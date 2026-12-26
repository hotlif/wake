//! Generate a self-checking browser fixture. Use an 800 x 600 CSS px viewport.
//! Pass --split-dir=DIR and serve DIR over HTTP with stdout as its index.html
//! to exercise native dynamic imports and inspect actual patch requests.
use std::sync::Arc;
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;
use wake_transform_ecma_env::{BrowserTarget, TargetEnv};

fn main() {
    let extract = std::env::args().any(|x| x == "--extract");
    let split_dir = std::env::args().find_map(|arg| {
        arg.strip_prefix("--split-dir=")
            .map(std::path::PathBuf::from)
    });
    let native = std::env::args().any(|x| x == "--native");
    let mut cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("cases.json")).unwrap();
    let mut files = Vec::new();
    let mut entry = String::new();
    let mut body = String::new();
    let mut styles = vec!["body{container-type:inline-size}".to_owned()];
    for case in &mut cases {
        let html = case["html"].take();
        let html = html.as_str().unwrap();
        if let Some(count) = case["repeat"].as_u64() {
            body.push_str(&html.replace(
                "</section>",
                &format!("{}</section>", "<i></i>".repeat(count as usize)),
            ));
        } else {
            body.push_str(html);
        }
        if let Some(css) = case["before"].as_str() {
            styles.push(css.to_owned());
        }
        styles.push(case["css"].take().as_str().unwrap().to_owned());
        if let Some(css) = case["after"].as_str() {
            styles.push(css.to_owned());
        }
    }
    println!(
        "<!doctype html><meta charset=utf-8><style>body{{margin:0;width:600px}}div{{width:80px}}</style><body>{body}<div class=next></div>"
    );
    if native {
        println!("<style>{}</style>", styles.join("\n"));
    } else {
        for (i, css) in styles.into_iter().enumerate() {
            files.push((format!("a{i}.css"), css));
            entry.push_str(&format!("import './a{i}.css';\n"));
        }
        if let Some(dir) = &split_dir {
            std::fs::create_dir_all(dir).unwrap();
            println!(
                "<script>window.measureCases=function(){{var cases={};\n{}}}</script>",
                serde_json::to_string(&cases).unwrap(),
                include_str!("measure.js")
            );
            entry.push_str("window.measureCases();");
        }
        files.push(("index.js".into(), entry));
        let opts = BuildOptions {
            code_splitting: split_dir.is_some(),
            public_path: "./".to_owned(),
            extract_css: extract,
            minify: extract,
            target_env: TargetEnv::new(vec![BrowserTarget::new("chrome", "69")])
                .with_polyfills(true),
            ..Default::default()
        };
        let mut session = BuildSession::new(Arc::new(MemoryFileSystem::from_files(files)), opts);
        let out = session.build_current_ref(BuildRequest::new("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        for a in &out.assets {
            if a.is_css {
                println!("<style>{}</style>", String::from_utf8_lossy(&a.bytes))
            } else if let Some(dir) = &split_dir {
                std::fs::write(dir.join(&a.file_name), &a.bytes).unwrap();
            }
        }
        if let Some(dir) = split_dir {
            for chunk in &out.chunks {
                std::fs::write(dir.join(&chunk.file_name), &chunk.code).unwrap();
            }
            println!("<script src='{}'></script>", out.entry().file_name);
            return;
        }
        println!("<script>{}</script>", out.bundle);
    }
    println!(
        "<script>var cases={};\n{}</script>",
        serde_json::to_string(&cases).unwrap(),
        include_str!("measure.js")
    );
}
