//! Measure real filesystem entries in a fresh session and verify a no-change rebuild.
//! Run with a project root followed by entry paths relative to that root.
use sha2::{Digest, Sha256};
use std::{path::PathBuf, sync::Arc, time::Instant};
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::OsFileSystem;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().expect("project root"))
        .canonicalize()
        .unwrap();
    for entry in args {
        let request = BuildRequest::new(root.join(&entry));
        let options = BuildOptions {
            project_root: Some(root.clone()),
            ..Default::default()
        };
        let mut session = BuildSession::new(Arc::new(OsFileSystem), options);
        let start = Instant::now();
        let result = session.build_files(request.clone());
        let cold = start.elapsed();
        assert!(!result.has_errors(), "{:?}", result.diagnostics.first());
        let start = Instant::now();
        let reused = session.build_files(request);
        let warm = start.elapsed();
        assert!(!reused.has_errors());
        assert_eq!(result.entry().code, reused.entry().code);
        println!(
            "{}",
            serde_json::json!({
                "entry":entry.to_string_lossy(), "modules":result.module_count,
                "coldNs":cold.as_nanos(), "unchangedNs":warm.as_nanos(),
                "sha256":Sha256::digest(result.entry().code.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>()
            })
        );
    }
}
