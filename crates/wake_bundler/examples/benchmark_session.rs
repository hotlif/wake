//! Line protocol for the real-project benchmark. Each line lists changed paths.
use std::{
    io::{self, BufRead},
    sync::Arc,
    time::Instant,
};
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::OsFileSystem;

fn main() -> io::Result<()> {
    let root = std::env::current_dir()?;
    let request = BuildRequest::new(root.join("entry.js"));
    let options = BuildOptions {
        project_root: Some(root.clone()),
        minify: std::env::args().any(|arg| arg == "--minify"),
        tree_shaking: true,
        target_env: wake_transform_ecma_env::TargetEnv::esnext(),
        dead_module_elimination: true,
        ..Default::default()
    };
    let mut session = BuildSession::new(Arc::new(OsFileSystem), options);
    for line in io::stdin().lock().lines() {
        let changes: Vec<String> = serde_json::from_str(&line?)?;
        let paths: Vec<_> = changes.iter().map(|p| root.join(p)).collect();
        let start = Instant::now();
        if !paths.is_empty() {
            session.invalidate_paths(&paths, false);
        }
        let result = session.build_files(request.clone());
        assert!(!result.has_errors(), "{:?}", result.diagnostics.first());
        std::fs::write("bundle.js", result.entry().code.as_bytes())?;
        println!(
            "{}",
            serde_json::json!({"ms":start.elapsed().as_secs_f64()*1000.0,"modules":result.module_count})
        );
    }
    Ok(())
}
