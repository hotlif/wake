use std::fs;
use wake_app::{BuildOptions, CancellationToken, ProjectOptions, build};

#[test]
fn sharded_delivery_separates_startup_and_limits_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("wake.config.toml"), "[html]\nentry='main.js'\n").unwrap();
    let mut source = "import './main.css'; window.pages=[".to_string();
    fs::write(root.join("main.css"), "body{color:red}").unwrap();
    for n in 0..500 {
        source += &format!("()=>import('./page{n}.js'),");
        fs::write(
            root.join(format!("page{n}.js")),
            format!("import './page{n}.css';export const n={n}"),
        )
        .unwrap();
        fs::write(
            root.join(format!("page{n}.css")),
            format!("body{{--page:{n}}}"),
        )
        .unwrap();
    }
    fs::write(root.join("main.js"), source + "];").unwrap();
    let result = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.into()),
                config_path: None,
            },
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
    let dist = root.join("dist");
    assert!(dist.join("wake-sw.js").exists());
    let html = fs::read_to_string(dist.join("index.html")).unwrap();
    assert!(html.contains("assets/startup/main.css?wake="));
    assert!(!html.contains("m.bin"));
    let entry = fs::read_to_string(dist.join("assets/startup/entry.js")).unwrap();
    assert!(!entry.contains("page499"));
    let plan = entry
        .lines()
        .find_map(|s| s.strip_prefix("__wake__.plan = "))
        .unwrap();
    assert!(plan.len() <= 4096);
    assert!(
        !result
            .files
            .iter()
            .any(|f| f.path.starts_with("assets/plans/"))
    );
    let mut count = 0;
    for file in result.files {
        if file.path.ends_with("/m.bin") {
            let data = fs::read(dist.join(file.path)).unwrap();
            assert_eq!(&data[16..20], b"WKM3");
            assert!(data.len() <= 16384);
            count += 1;
        }
    }
    assert!(count > 1);
}

#[test]
fn shared_assets_have_stable_paths_and_content_versions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("wake.config.toml"),
        "public_path='/shop/'\n[html]\nentry='main.js'\n",
    )
    .unwrap();
    fs::write(
        root.join("main.js"),
        "window.nav=[()=>import('./a.js'),()=>import('./b.js')]",
    )
    .unwrap();
    for name in ["a", "b"] {
        fs::write(
            root.join(format!("{name}.js")),
            format!("import './common.js'; export const name='{name}';"),
        )
        .unwrap();
    }
    fs::write(root.join("common.js"), "import './common.css';window.ran=1").unwrap();
    let compile = |color: &str| {
        fs::write(root.join("common.css"), format!("body{{color:{color}}}")).unwrap();
        let result = build(
            BuildOptions {
                project: ProjectOptions {
                    cwd: Some(root.into()),
                    config_path: None,
                },
                ..Default::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(result.success, "{:?}", result.diagnostics);
        let dist = root.join("dist");
        let html = fs::read_to_string(dist.join("index.html")).unwrap();
        assert!(html.contains("/shop/assets/startup/entry.js?wake="));
        let css = &result
            .files
            .iter()
            .find(|f| f.path.ends_with(".css"))
            .unwrap()
            .path;
        assert_eq!(css.split('/').next_back().unwrap().matches('.').count(), 1);
        let table = dist
            .join(css)
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("m.bin");
        (css.clone(), fs::read(table).unwrap())
    };
    let red = compile("red");
    assert_eq!(red, compile("red"));
    let blue = compile("blue");
    assert_eq!(red.0, blue.0);
    assert_ne!(&red.1[..16], &blue.1[..16]);
}

#[test]
fn single_file_startup_needs_no_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("wake.config.toml"), "[html]\nentry='main.js'").unwrap();
    fs::write(root.join("main.js"), "window.booted=true;").unwrap();
    let options = BuildOptions {
        project: ProjectOptions {
            cwd: Some(root.into()),
            config_path: None,
        },
        ..Default::default()
    };
    let result = build(options.clone(), &CancellationToken::default()).unwrap();
    assert!(result.success);
    assert!(!result.files.iter().any(|f| f.path.ends_with("m.bin")));
    assert!(root.join("dist/wake-sw.js").exists());
    assert!(!root.join("dist/manifest.json").exists());
    let worker = || fs::read_to_string(root.join("dist/wake-sw.js")).unwrap();
    assert!(worker().starts_with("const MAX_CACHE_BYTES = 314572800;"));
    let entry = fs::read(root.join("dist/assets/startup/entry.js")).unwrap();
    for (size, bytes) in [("'16MiB'", 16777216), ("0", 0)] {
        fs::write(
            root.join("wake.config.toml"),
            format!("browserCache.maxSize = {size}\n[html]\nentry='main.js'"),
        )
        .unwrap();
        assert!(
            build(options.clone(), &CancellationToken::default())
                .unwrap()
                .success
        );
        assert!(worker().starts_with(&format!("const MAX_CACHE_BYTES = {bytes};")));
        assert_eq!(
            fs::read(root.join("dist/assets/startup/entry.js")).unwrap(),
            entry
        );
    }
    fs::write(root.join("dist/manifest.json"), "old").unwrap();
    fs::write(
        root.join("wake.config.toml"),
        "[html]\nentry='main.js'\nservice_worker=false",
    )
    .unwrap();
    let result = build(options, &CancellationToken::default()).unwrap();
    assert!(result.success);
    assert!(!root.join("dist/wake-sw.js").exists());
    assert!(!root.join("dist/manifest.json").exists());
    assert!(root.join("dist/assets/startup").is_dir());
}

#[test]
fn shared_routes_do_not_emit_plan_pages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("wake.config.toml"), "[html]\nentry='main.js'").unwrap();
    fs::write(
        root.join("shared.js"),
        "import './shared.css';window.shared=true",
    )
    .unwrap();
    fs::write(root.join("shared.css"), "body{--shared:1}").unwrap();
    let mut source = String::from("window.routes=[");
    for i in 0..320 {
        fs::write(
            root.join(format!("route{i}.css")),
            format!("body{{--route:{i}}}"),
        )
        .unwrap();
        source += &format!("()=>import('./route{i}.js'),");
        fs::write(
            root.join(format!("route{i}.js")),
            format!("import './shared.js';import './route{i}.css';export const value={i}"),
        )
        .unwrap();
    }
    fs::write(root.join("main.js"), source + "];").unwrap();
    let result = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.into()),
                config_path: None,
            },
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
    let dist = root.join("dist");
    assert!(!dist.join("assets/plans").exists());
    let entry = fs::read_to_string(dist.join("assets/startup/entry.js")).unwrap();
    let raw = entry
        .lines()
        .find_map(|l| l.strip_prefix("__wake__.plan = "))
        .unwrap();
    assert!(raw.len() <= 4096);
    let plan: serde_json::Value = serde_json::from_str(raw.trim_end_matches(';')).unwrap();
    assert!(plan.get("routes").is_none() && plan.get("singles").is_none());
    assert!(!plan["warm"].as_array().unwrap().is_empty());
    assert_eq!(plan["hints"].as_object().unwrap().len(), 1);
    assert_eq!(plan["hints"]["0"], 0);
    let main = fs::read_to_string(dist.join("assets/startup/main.js")).unwrap();
    assert!(!main.contains("__wake__.routes("));
    assert!(
        main.len() + entry.len() < 19 * 1024,
        "shared startup JS regressed to {} bytes",
        main.len() + entry.len()
    );
    for f in result.files.iter().filter(|f| f.path.ends_with("m.bin")) {
        assert!(f.path.starts_with("assets/chunks/"));
        assert!(f.bytes <= 16384);
    }
}

#[test]
fn default_build_groups_binary_assets_and_preserves_urls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("wake.config.toml"),
        "public_path='/shop/'\n[html]\nentry='main.js'",
    )
    .unwrap();
    fs::write(root.join("main.js"),"import './main.css';import img from './icon.png';import video from './movie.mp4';window.worker=new Worker(new URL('./job.js',import.meta.url));window.files=[img,video,new URL('./file.dat',import.meta.url)];window.openPage=()=>import('./page.js');").unwrap();
    fs::write(
        root.join("job.js"),
        "import logo from './nested.png';self.postMessage(logo)",
    )
    .unwrap();
    fs::write(root.join("page.js"), "export const page=42").unwrap();
    fs::write(
        root.join("main.css"),
        "@font-face{font-family:demo;src:url('./font.woff2?#demo')}",
    )
    .unwrap();
    for name in [
        "icon.png",
        "nested.png",
        "movie.mp4",
        "font.woff2",
        "file.dat",
    ] {
        fs::write(root.join(name), vec![37; 8192]).unwrap();
    }
    fs::create_dir(root.join("public")).unwrap();
    fs::write(root.join("public/banner.svg"), "svg").unwrap();
    let result = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.into()),
                config_path: None,
            },
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
    let dist = root.join("dist");
    let mut code = String::new();
    for f in &result.files {
        assert!(
            f.path.starts_with("assets/") || matches!(f.path.as_str(), "index.html" | "wake-sw.js"),
            "{}",
            f.path
        );
        if f.path.ends_with(".js") || f.path.ends_with(".css") {
            code.push_str(&fs::read_to_string(dist.join(&f.path)).unwrap());
        }
    }
    for prefix in [
        "images/icon.",
        "workers/job.",
        "images/nested.",
        "media/movie.",
        "fonts/font.",
        "files/file.",
    ] {
        let file = result
            .files
            .iter()
            .find(|f| f.path.starts_with(&format!("assets/{prefix}")))
            .unwrap();
        assert!(
            code.contains(&format!("/shop/{}", file.path)),
            "{}",
            file.path
        );
    }
    assert!(code.contains("woff2?#demo"));
    assert!(dist.join("assets/public/banner.svg").exists());
    assert!(
        result
            .files
            .iter()
            .any(|f| f.path.starts_with("assets/chunks/") && f.path.ends_with("/m.bin"))
    );
}

#[test]
fn unsupported_scope_falls_back_and_reserved_directories_reject_public_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("main.js"), "window.main = true;").unwrap();
    let options = BuildOptions {
        project: ProjectOptions {
            cwd: Some(root.into()),
            config_path: None,
        },
        ..Default::default()
    };
    let config = root.join("wake.config.toml");
    let external = "public_path='https://cdn.example.org/'\n[html]\nentry='main.js'\n";
    fs::write(&config, external).unwrap();
    let run = || build(options.clone(), &CancellationToken::default());
    assert!(run().unwrap().success);
    assert!(!root.join("dist/wake-sw.js").exists());
    assert!(!root.join("dist/manifest.json").exists());
    fs::write(&config, format!("{external}service_worker=true")).unwrap();
    assert_eq!(run().unwrap_err().code, "WAKE_DELIVERY");
    fs::write(&config, "[html]\nentry='main.js'\nservice_worker=true").unwrap();
    assert!(run().unwrap().success);
    for dir in ["startup", "chunks"] {
        let reserved = root.join("public/assets").join(dir);
        fs::create_dir_all(&reserved).unwrap();
        let path = reserved.join("third-party.js");
        fs::write(&path, "external()").unwrap();
        assert_eq!(run().unwrap_err().code, "WAKE_IO");
        assert!(root.join("dist/wake-sw.js").exists());
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn public_files_version_the_worker_without_changing_urls_or_startup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dist = root.join("dist");
    let config = root.join("wake.config.toml");
    fs::write(&config, "public_path='/shop/'\n[html]\nentry='main.js'").unwrap();
    fs::write(root.join("main.js"), "window.ready=true").unwrap();
    fs::create_dir_all(root.join("public/assets")).unwrap();
    fs::write(root.join("public/assets/cities.json"), "[]").unwrap();
    let logo = root.join("public/图 标.svg");
    fs::write(&logo, "first").unwrap();
    let run = || {
        let result = build(
            BuildOptions {
                project: ProjectOptions {
                    cwd: Some(root.into()),
                    config_path: None,
                },
                ..Default::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(result.success, "{:?}", result.diagnostics);
        let worker = fs::read(dist.join("wake-sw.js")).unwrap();
        assert_eq!(
            result
                .files
                .iter()
                .find(|f| f.path == "wake-sw.js")
                .unwrap()
                .bytes,
            worker.len()
        );
        worker
    };
    let first = run();
    let entry = fs::read(dist.join("assets/startup/entry.js")).unwrap();
    assert_eq!(run(), first);
    fs::write(&logo, "other").unwrap();
    let changed = run();
    assert!(
        changed != first,
        "same-length public update must change the worker"
    );
    assert_eq!(
        fs::read(dist.join("assets/startup/entry.js")).unwrap(),
        entry
    );
    assert_eq!(
        fs::read(dist.join("assets/public/图 标.svg")).unwrap(),
        b"other"
    );
    fs::remove_file(root.join("public/assets/cities.json")).unwrap();
    assert!(changed != run());
    for i in 0..410 {
        fs::write(root.join(format!("public/{i}.png")), [0]).unwrap();
    }
    run();
    let tables = dist.join("assets/chunks/public");
    let sizes: Vec<_> = fs::read_dir(&tables)
        .unwrap()
        .map(|item| item.unwrap().metadata().unwrap().len())
        .collect();
    assert_eq!(sizes.len(), 2);
    assert!(sizes.iter().all(|size| *size <= 16384));
    assert_eq!(sizes.iter().sum::<u64>(), 411 * 40);
    fs::write(&config, "browserCache.maxSize=0\n[html]\nentry='main.js'").unwrap();
    let disabled = run();
    assert!(!tables.exists());
    fs::write(&logo, "new").unwrap();
    assert_eq!(disabled, run());
}
