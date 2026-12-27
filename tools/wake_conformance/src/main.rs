mod runner;
mod source;
mod suites;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use source::Source;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::PathBuf,
};
use suites::Case;

#[derive(Serialize, Deserialize)]
struct Baseline {
    revision: String,
    inputs: String,
    results: BTreeMap<String, String>,
}
impl Baseline {
    fn read(path: &std::path::Path) -> Self {
        serde_json::from_slice(&fs::read(path).unwrap_or_else(|e| panic!("{path:?}: {e}"))).unwrap()
    }
    // An edited baseline in a PR must not erase previous passes. A new
    // upstream revision may add/remove IDs but shared cases still count.
    fn lost_passes(&self, current: &Self) -> Vec<&str> {
        self.results
            .iter()
            .filter_map(|(id, status)| {
                let next = current.results.get(id);
                (status == "pass"
                    && (next.is_some_and(|s| s != "pass")
                        || (next.is_none() && self.revision == current.revision)))
                    .then_some(id.as_str())
            })
            .collect()
    }
}

fn changes(old: &BTreeMap<String, String>, new: &BTreeMap<String, String>) -> Vec<String> {
    old.keys()
        .chain(new.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|id| match (old.get(*id), new.get(*id)) {
            (Some(a), Some(b)) => a != b && b != "pass",
            _ => true,
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests;

fn digest(cases: &[Case]) -> String {
    let mut hash = Sha256::new();
    for c in cases {
        let meta = serde_json::to_vec(&(
            &c.id,
            format!("{:?}", c.kind),
            c.negative,
            &c.group,
            c.skip,
            c.source.len(),
        ))
        .unwrap();
        hash.update(meta);
        if let Some(rule) = c.required_diagnostic.or(c.option_error) {
            hash.update(rule.as_bytes());
        }
        hash.update(c.source.as_bytes());
    }
    crate::hex(hash)
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn main() {
    let mut args = env::args().skip(1);
    let action = args.next().unwrap_or_else(|| "check".into());
    assert!(
        matches!(action.as_str(), "check" | "update" | "run" | "failures"),
        "cargo syntax [check|update|run|failures] [--offline] [--suite NAME]"
    );
    let mut suite = None;
    let mut offline = false;
    let mut previous = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--suite" => suite = Some(args.next().expect("missing suite")),
            "--offline" => offline = true,
            "--previous" if action == "check" => {
                previous = Some(PathBuf::from(
                    args.next().expect("missing baseline directory"),
                ))
            }
            _ => panic!("unexpected argument {a}"),
        }
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let data = root.join("conformance/syntax");
    let cache = root.join(".tmp/wake-conformance");
    let reports = cache.join("reports");
    fs::create_dir_all(&reports).unwrap();
    let sources: BTreeMap<String, Source> =
        toml::from_str(&fs::read_to_string(data.join("sources.toml")).unwrap()).unwrap();
    let mut updates = vec![];
    let mut failed = false;
    let mut selected = false;
    for name in ["regression", "test262", "typescript", "babel"] {
        if suite.as_deref().is_some_and(|s| s != name) {
            continue;
        }
        selected = true;
        let (revision, cases) = if name == "regression" {
            (
                "local".into(),
                suites::collect(name, &data.join("regressions")),
            )
        } else {
            let source = &sources[name];
            let dir = cache.join(format!("{name}-{}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            let scratch = Scratch(dir);
            source.extract(&cache, &scratch.0, offline);
            (source.revision.clone(), suites::collect(name, &scratch.0))
        };
        let outcomes = runner::execute(&cases);
        let mut results = BTreeMap::new();
        let mut details = BTreeMap::new();
        let mut stages = BTreeMap::<String, usize>::new();
        let mut groups = BTreeMap::<_, [usize; 3]>::new();
        let mut counts = [0; 3];
        for (case, result) in cases.iter().zip(outcomes) {
            let index = if result.status == "pass" {
                0
            } else if result.status.starts_with("fail:") {
                1
            } else {
                2
            };
            counts[index] += 1;
            groups.entry(&case.group).or_default()[index] += 1;
            if index != 0 {
                if action == "failures" {
                    println!("{name}/{} {} {}", case.id, result.status, result.detail)
                }
                details.insert(
                    &case.id,
                    serde_json::json!({
                        "status":result.status, "detail":result.detail,
                        "negative":case.negative, "group":case.group
                    }),
                );
            }
            *stages.entry(result.status.clone()).or_default() += 1;
            results.insert(case.id.clone(), result.status);
        }
        println!(
            "{name}: {} pass, {} fail, {} skip ({} total)",
            counts[0],
            counts[1],
            counts[2],
            cases.len()
        );
        let baseline = Baseline {
            revision,
            inputs: digest(&cases),
            results,
        };
        let path = data.join("baseline").join(format!("{name}.json"));
        let report = serde_json::json!({
            "revision":baseline.revision, "inputs":baseline.inputs,
            "groups":groups, "counts":counts, "stages":stages, "details":details
        });
        fs::write(
            reports.join(format!("{name}.json")),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        match action.as_str() {
            "update" => updates.push((
                path,
                serde_json::to_string_pretty(&baseline).unwrap() + "\n",
            )),
            "check" => {
                if let Some(dir) = &previous {
                    let mut base = Baseline::read(&dir.join(format!("{name}.json")));
                    base.results.retain(|id, _| suites::in_scope(name, id));
                    for id in base.lost_passes(&baseline) {
                        eprintln!("{name}/{id}: previously passed on base branch");
                        failed = true;
                    }
                }
                let old = Baseline::read(&path);
                if old.revision != baseline.revision || old.inputs != baseline.inputs {
                    failed = true;
                    eprintln!("{name}: source revision or test inputs changed");
                }
                for id in changes(&old.results, &baseline.results) {
                    failed = true;
                    eprintln!(
                        "{name}/{id}: {:?} -> {:?}",
                        old.results.get(&id),
                        baseline.results.get(&id)
                    );
                }
                for (id, status) in &baseline.results {
                    if status == "pass" && old.results.get(id).is_some_and(|s| s != "pass") {
                        println!("improved {name}/{id}")
                    }
                }
            }
            _ => (),
        }
    }
    assert!(selected, "unknown suite");
    if failed {
        std::process::exit(1)
    }
    for (path, bytes) in updates {
        fs::write(path, bytes).unwrap();
    }
}
fn hex(hash: Sha256) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(64);
    for b in hash.finalize() {
        write!(result, "{b:02x}").unwrap()
    }
    result
}
