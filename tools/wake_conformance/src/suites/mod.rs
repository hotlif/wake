mod babel;
mod test262;
mod typescript;

use std::{
    fs,
    path::{Path, PathBuf},
};
use wake_ecma_ast::SourceType;

/// Apply the current suite scope to archived results as well as fresh inputs.
pub fn in_scope(suite: &str, id: &str) -> bool {
    suite != "babel" || !babel::flow_directory(id)
}

#[derive(Debug)]
pub struct Case {
    pub id: String,
    pub source: String,
    pub kind: SourceType,
    pub negative: bool,
    pub option_error: Option<&'static str>,
    pub required_diagnostic: Option<&'static str>,
    pub syntax: wake_ecma_parser::SyntaxOptions,
    pub group: String,
    pub skip: Option<&'static str>,
}
impl Case {
    pub(crate) fn new(id: &str, source: String, kind: SourceType, negative: bool) -> Self {
        Self {
            id: id.into(),
            source,
            kind,
            negative,
            option_error: None,
            required_diagnostic: None,
            syntax: Default::default(),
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
    if matches!(suite, "typescript" | "babel") {
        require_erasure_errors(suite, &mut cases);
    }
    cases.sort_by(|a, b| a.id.cmp(&b.id));
    assert!(
        !cases.is_empty() && cases.windows(2).all(|p| p[0].id != p[1].id),
        "empty or duplicate IDs in {suite}"
    );
    cases
}

// Parser fixtures can accept a TS AST even when the remaining JavaScript
// violates Early Errors. Pin independent parse-only evidence to exact inputs.
// Never use diagnostics from Wake's generated output as the expected result.
fn require_erasure_errors(suite: &str, cases: &mut [Case]) {
    use sha2::{Digest, Sha256};
    #[derive(serde::Deserialize)]
    struct Evidence {
        rule: String,
        sha256: String,
    }
    let evidence: std::collections::BTreeMap<String, Evidence> = serde_json::from_str(
        include_str!("../../../../conformance/syntax/erasure-errors.json"),
    )
    .unwrap();
    for (path, reference) in evidence {
        let (name, id) = path.split_once('/').unwrap();
        if name != suite {
            continue;
        }
        let case = cases
            .iter_mut()
            .find(|c| c.id == id)
            .expect("missing erasure input");
        assert_eq!(
            crate::hex(Sha256::new().chain_update(case.source.as_bytes())),
            reference.sha256,
            "refresh erasure evidence for {id}"
        );
        if case.negative {
            continue;
        }
        case.required_diagnostic = Some(match reference.rule.as_str() {
            "duplicate-default" => "重复默认导出",
            "duplicate-constructor" => "重复构造函数实现",
            "private-scope" => "私有名未在可见类作用域中声明",
            "strict-with" => "严格模式禁止 with",
            "catch-binding" => "var 与绑定冲突",
            rule => panic!("unknown erasure rule {rule}"),
        });
        case.negative = true;
    }
}
