//! Refresh the public side-effect entries and direct ES dependencies from the
//! same pinned release as wake_browserslist. Never run on a consumer build.
#[path = "support/catalog.rs"]
mod catalog;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write, fs, path::Path};
use wake_browserslist::PolyfillSet;

fn main() {
    let input = std::env::args()
        .nth(1)
        .expect("path to core-js-compat/entries.json");
    let bytes = fs::read(input).unwrap();
    let mut hash = String::new();
    for byte in Sha256::digest(&bytes) {
        write!(hash, "{byte:02x}").unwrap()
    }
    assert_eq!(
        hash, "df75f7d3df7430499a6dde955870d5e6b0b0ac27cb513bee6404939b65a5e263",
        "expected core-js-compat 3.52.0"
    );
    let entries: BTreeMap<String, Vec<String>> = serde_json::from_slice(&bytes).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = root.join("../../npm/wake-polyfill/modules");
    fs::create_dir_all(&dir).unwrap();
    let mut table = String::from(
        "// Generated from core-js-compat/entries.json by examples/generate.rs.\npub fn dependencies(name:&str)->&'static [&'static str]{ match name {\n",
    );
    for &name in PolyfillSet::modules() {
        fs::write(
            dir.join(format!("{name}.js")),
            format!("import 'core-js/modules/{name}.js'\n"),
        )
        .unwrap();
        let path = format!("core-js/{}", name.trim_end_matches(".v2").replace('.', "/"));
        // Aggregate constructor entries may install every method in the family.
        // Select prerequisites only, never siblings of an API.
        let deps: Vec<&str> = match name {
            "es.iterator.from"
            | "es.iterator.concat"
            | "es.iterator.zip"
            | "es.iterator.zip-keyed" => vec!["es.iterator.constructor"],
            "es.aggregate-error" | "es.map.group-by" | "es.string.at-alternative" => vec![],
            _ => entries
                .get(&path)
                .into_iter()
                .flatten()
                .map(String::as_str)
                .filter(|&s| s != name && PolyfillSet::modules().binary_search(&s).is_ok())
                .collect(),
        };
        if !deps.is_empty() {
            assert!(
                deps.iter()
                    .all(|n| PolyfillSet::modules().binary_search(n).is_ok())
            );
            writeln!(table, "    {name:?} => &{deps:?},").unwrap();
        }
    }
    table.push_str("    _ => &[],\n}}\n");
    fs::write(root.join("src/catalog.rs"), catalog::generate()).unwrap();
    fs::write(root.join("src/dependencies.rs"), table).unwrap();
}
