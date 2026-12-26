mod babel;
mod test262;
mod typescript;

use std::{
    fs,
    path::{Path, PathBuf},
};
use wake_ecma_ast::SourceType;

#[derive(Debug)]
pub struct Case {
    pub id: String,
    pub source: String,
    pub kind: SourceType,
    pub negative: bool,
    pub group: String,
    pub skip: Option<&'static str>,
}
impl Case {
    fn new(id: &str, source: String, kind: SourceType, negative: bool) -> Self {
        Self {
            id: id.into(),
            source,
            kind,
            negative,
            group: format!("{kind:?}"),
            skip: None,
        }
    }
    fn skip(id: &str, reason: &'static str) -> Self {
        Self {
            skip: Some(reason),
            group: "unclassified".into(),
            ..Self::new(id, String::new(), SourceType::Script, false)
        }
    }
}

fn files(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(root).unwrap_or_else(|e| panic!("{root:?}: {e}")) {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        if ty.is_dir() {
            paths.extend(files(&entry.path()))
        } else if ty.is_file() {
            paths.push(entry.path())
        }
    }
    paths
}
fn id(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap()
        .to_str()
        .unwrap()
        .replace('\\', "/")
}
pub fn collect(suite: &str, root: &Path) -> Vec<Case> {
    let mut cases = match suite {
        "babel" => babel::collect(&root.join("packages/babel-parser/test/fixtures")),
        "typescript" => typescript::collect(&root.join("tsc/testdata")),
        "test262" => test262::collect(root),
        "regression" => files(root)
            .into_iter()
            .map(|p| {
                let name = id(root, &p);
                let kind = match p.extension().unwrap().to_str().unwrap() {
                    "ts" => SourceType::TypeScript,
                    "tsx" => SourceType::Tsx,
                    "jsx" => SourceType::Jsx,
                    "js" => SourceType::Module,
                    _ => panic!("unknown fixture {name}"),
                };
                Case::new(
                    &name,
                    fs::read_to_string(p).unwrap(),
                    kind,
                    name.contains(".invalid."),
                )
            })
            .collect(),
        _ => panic!("unknown suite {suite}"),
    };
    cases.sort_by(|a, b| a.id.cmp(&b.id));
    assert!(
        !cases.is_empty() && cases.windows(2).all(|p| p[0].id != p[1].id),
        "empty or duplicate IDs in {suite}"
    );
    cases
}
