//! Measure the whole editing path, including deferred output consumption and
//! retirement of the old generation. Run one workload per process.
//! cargo run -p wake_bundler --release --example compiler_v2_sessions -- candidate 1024 32
use sha2::{Digest, Sha256};
use std::{path::PathBuf, sync::Arc, time::Instant};
use wake_bundler::{BuildGeneration, BuildOptions, BuildRequest};
use wake_common::MemoryFileSystem;

const GROUPS: usize = 4;

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().expect("retained | candidate | dev | payload");
    let width: usize = args
        .next()
        .unwrap_or_else(|| "1024".into())
        .parse()
        .unwrap();
    let edits: usize = args.next().unwrap_or_else(|| "32".into()).parse().unwrap();
    let (fork, dev, padding) = match mode.as_str() {
        "retained" => (false, false, 0),
        "candidate" => (true, false, 0),
        "dev" => (true, true, 0),
        "payload" => (false, false, 2048),
        _ => panic!("unknown workload {mode}"),
    };
    assert!(width > 0 && edits > 0);
    let mut options = BuildOptions {
        module_hot: dev,
        code_splitting: dev,
        source_map: dev,
        css_in_js: dev,
        tree_shaking: dev,
        ..Default::default()
    };
    options.jsx.development = dev;
    let fs = Arc::new(MemoryFileSystem::default());
    let payload = "x".repeat(padding);
    let mut entries = Vec::new();
    for group in 0..GROUPS {
        let mut entry = String::new();
        for i in group * width..(group + 1) * width {
            let file = format!("m{i:05}.js");
            fs.insert(&file, format!("console.log('mod-{i:05}!{payload}');"));
            entry.push_str(&format!("import './{file}';"));
        }
        entries.push(entry);
    }

    let path = PathBuf::from("index.js");
    let request = BuildRequest::new(&path);
    let mut generation = BuildGeneration::new(fs.clone());
    let mut session = generation.retained_session(options.clone());
    let mut hashes = [None; GROUPS];
    println!(
        "mode,step,warmup,group,commit_ns,consume_ns,retire_ns,total_ns,loads,emitted,writes,hits,evictions,misses,identity_misses,deferred,sha256"
    );
    for step in 0..edits + GROUPS {
        let group = step % GROUPS;
        fs.insert(&path, entries[group].clone());
        let changed = std::slice::from_ref(&path);
        let start = Instant::now();
        let mut old = None;
        if step != 0 {
            if fork {
                let next = BuildGeneration::new(fs.clone());
                let candidate =
                    next.candidate_session(&mut session, options.clone(), Some((changed, false)));
                old = Some((
                    std::mem::replace(&mut session, candidate),
                    std::mem::replace(&mut generation, next),
                ));
            } else {
                generation.advance_generation();
                session.invalidate_paths(changed, false);
            }
        }
        let mut digest = Sha256::new();
        let (commit, consume) = if dev {
            let (out, lazy, maps) = session.build_for_dev_server_lazy(request.clone());
            let commit = start.elapsed();
            let chunks = out
                .chunks
                .iter()
                .map(|c| {
                    let code = lazy
                        .as_ref()
                        .filter(|entry| entry.id() == c.chunk_id)
                        .map_or(c.code.as_str(), |entry| entry.code());
                    (code, maps.get(c.chunk_id).expect("missing map"))
                })
                .collect::<Vec<_>>();
            let consume = start.elapsed() - commit;
            assert!(!out.has_errors() && out.module_count == width + 1);
            for (js, map) in chunks {
                digest.update(js);
                digest.update(map.as_bytes());
            }
            (commit, consume)
        } else {
            let out = session.build_current_ref(request.clone());
            let commit = start.elapsed();
            assert!(!out.has_errors() && out.module_count == width + 1);
            for chunk in &out.chunks {
                digest.update(&chunk.code);
            }
            (commit, Default::default())
        };
        let before = Instant::now();
        drop(old);
        let retire = before.elapsed();
        let hash = digest.finalize();
        assert_eq!(
            hash,
            *hashes[group].get_or_insert(hash),
            "inconsistent group {group}"
        );
        let report = session.last_execution();
        let work = report.returning;
        if fork {
            assert_eq!(
                work.writes, 0,
                "detached bodies would be lost at the next fork"
            );
        }
        let hex = hash
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        println!(
            "{mode},{step},{},{group},{},{},{},{},{},{},{},{},{},{},{},{},{hex}",
            step < GROUPS,
            commit.as_nanos(),
            consume.as_nanos(),
            retire.as_nanos(),
            (commit + consume + retire).as_nanos(),
            report.loads,
            report.emitted,
            work.writes,
            work.hits,
            work.evictions,
            work.misses,
            work.identity_misses,
            work.deferred
        );
    }
}
