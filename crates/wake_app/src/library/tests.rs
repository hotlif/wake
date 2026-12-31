use std::fs;

use super::*;

struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    fn write(&self, path: &str, source: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    fn generate(&self) -> Result<GenerateCssTokenResult, WakeError> {
        generate_css_token(
            GenerateCssTokenOptions {
                project: ProjectOptions {
                    cwd: Some(self.root.path().to_path_buf()),
                    config_path: None,
                },
                config_path: None,
            },
            &CancellationToken::default(),
        )
    }

    fn docgen(&self, entry: Option<&str>) -> Result<GenerateDocgenResult, WakeError> {
        generate_docgen(
            GenerateDocgenOptions {
                project: ProjectOptions {
                    cwd: Some(self.root.path().to_path_buf()),
                    config_path: None,
                },
                entry: entry.map(PathBuf::from),
            },
            &CancellationToken::default(),
        )
    }

    fn build_library(&self) -> Result<LibraryBuildResult, WakeError> {
        super::build_library(
            LibraryBuildOptions {
                project: ProjectOptions {
                    cwd: Some(self.root.path().to_path_buf()),
                    config_path: None,
                },
                entry: None,
            },
            &CancellationToken::default(),
        )
    }
}

#[test]
fn library_declarations_preserve_relational_call_expressions() {
    let fixture = Fixture::new();
    fixture.write(
        "package.json",
        r#"{"name":"@demo/compare","type":"module"}"#,
    );
    fixture.write(
            "src/index.ts",
            "export function compare(value: number, scores: Map<string, number>, key: string): boolean { return value < (scores.get(key) ?? Infinity); }",
        );
    let result = fixture.build_library().unwrap();
    assert!(Path::new(&result.declaration_entry).is_file());
    let declaration = fs::read_to_string(fixture.path("declarations/index.d.ts")).unwrap();
    assert!(declaration.contains("compare"), "{declaration}");
    assert!(declaration.contains("boolean"), "{declaration}");
}

#[test]
fn library_declarations_accept_type_predicates_and_generic_expressions() {
    for extension in ["ts", "tsx"] {
        let fixture = Fixture::new();
        fixture.write("package.json", r#"{"name":"@demo/syntax","type":"module"}"#);
        fixture.write("src/index.ts", "export * from './syntax.js';");
        fixture.write(
            &format!("src/syntax.{extension}"),
            r#"
export type Guard = (value: unknown) => value is string;
export type Assert = (value: unknown) => asserts value is string;
export interface Named { new: string; }
export function run(): unknown {
  function identity<T>(value: T): T { return value; }
  const specialized = identity<number>;
  const object = { method<T>(value: T): T { return value; } };
  class Box<T> {
    #value = 7;
    has(value: object): boolean { return #value in value; }
  }
  const box = new Box<number>;
  return [specialized(7), object.method?.<number>(8), box.has(box)];
}
"#,
        );
        let result = fixture.build_library().unwrap();
        assert!(Path::new(&result.cjs_entry).is_file());
        let declaration =
            fs::read_to_string(fixture.path("declarations/_wake/src/syntax.d.ts")).unwrap();
        for fragment in [
            "value is string",
            "asserts value is string",
            "new: string",
            "run()",
        ] {
            assert!(declaration.contains(fragment), "{extension}: {declaration}");
        }
    }
}

#[test]
fn builds_library_contract_and_replaces_all_outputs_transactionally() {
    let fixture = Fixture::new();
    fixture.write("package.json", r#"{"name":"@demo/button","type":"module"}"#);
    fixture.write(
            "src/index.ts",
            "import Button from './button.js';\nexport type { ButtonProps } from './button.js';\nexport default Button;\n",
        );
    fixture.write(
            "src/button.tsx",
            "export interface ButtonProps { label: string; }\nconst Button = (props: ButtonProps) => <button>{props.label}</button>;\nexport default Button;\n",
        );
    fixture.write("css/stale.css", "stale");

    let result = fixture.build_library().unwrap();
    assert!(Path::new(&result.esm_entry).is_file());
    assert!(Path::new(&result.cjs_entry).is_file());
    assert!(Path::new(&result.declaration_entry).is_file());
    assert!(result.css_entry.is_none());
    assert!(!fixture.path("css").exists());
    assert!(
        fs::read_to_string(fixture.path("declarations/index.d.ts"))
            .unwrap()
            .contains("./_wake/src/button.js")
    );

    let previous = fs::read_to_string(fixture.path("esm/index.mjs")).unwrap();
    fixture.write("src/index.ts", "export const answer = compute();\n");
    let error = fixture.build_library().unwrap_err();
    assert_eq!(error.code, "WAKE_LIBRARY_TYPE");
    assert_eq!(
        fs::read_to_string(fixture.path("esm/index.mjs")).unwrap(),
        previous
    );
}

#[test]
fn repeated_library_build_keeps_output_directories_stable() {
    let fixture = Fixture::new();
    fixture.write("package.json", r#"{"name":"@demo/button","type":"module"}"#);
    fixture.write(
        "src/index.ts",
        "export type { ButtonProps } from './button.js'; export { default } from './button.js';",
    );
    fixture.write(
            "src/button.tsx",
            "export interface ButtonProps { label: string; } export default function Button() { return null; }",
        );

    fixture.build_library().unwrap();

    #[cfg(windows)]
    let _declarations_guard = {
        use std::os::windows::fs::OpenOptionsExt;

        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x0000_0001 | 0x0000_0002)
            .custom_flags(0x0200_0000)
            .open(fixture.path("declarations"))
            .unwrap()
    };

    fixture.build_library().unwrap();
    fixture.write(
            "src/button.tsx",
            "export interface ButtonProps { label: string; disabled: boolean; } export default function Button() { return null; }",
        );
    fixture.build_library().unwrap();

    let declaration =
        fs::read_to_string(fixture.path("declarations/_wake/src/button.d.ts")).unwrap();
    assert!(declaration.contains("disabled: boolean"), "{declaration}");
}

#[cfg(windows)]
#[test]
fn library_commit_rolls_back_files_replaced_before_a_windows_lock_failure() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = Fixture::new();
    fixture.write("cjs/a.cjs", "old-a");
    fixture.write("cjs/b.cjs", "old-b");
    let staging = tempfile::Builder::new()
        .prefix(".wake-library-test-stage-")
        .tempdir_in(fixture.root.path())
        .unwrap();
    fs::create_dir_all(staging.path().join("cjs")).unwrap();
    fs::write(staging.path().join("cjs/a.cjs"), "new-a").unwrap();
    fs::write(staging.path().join("cjs/b.cjs"), "new-b").unwrap();
    let _locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x0000_0001)
        .open(fixture.path("cjs/b.cjs"))
        .unwrap();

    let error = commit_library_outputs(fixture.root.path(), staging.path()).unwrap_err();
    assert_eq!(error.code, "WAKE_IO");
    assert!(
        error.message.contains("install failed"),
        "{}",
        error.message
    );
    assert!(error.message.contains("cjs\\b.cjs"), "{}", error.message);
    assert_eq!(
        fs::read_to_string(fixture.path("cjs/a.cjs")).unwrap(),
        "old-a"
    );
    assert_eq!(
        fs::read_to_string(fixture.path("cjs/b.cjs")).unwrap(),
        "old-b"
    );
}

#[test]
fn generates_nested_tokens_and_inline_refs_in_source_order() {
    let fixture = Fixture::new();
    fixture.write(
        "node_modules/@scope/base/package.json",
        r#"{"name":"@scope/base"}"#,
    );
    fixture.write(
        "node_modules/@scope/base/token.toml",
        r#"[build]
output = "./src/token.ts"
prefix = "base"

[token]
color.primary = "red"
space.small = "4px"
"#,
    );
    fixture.write(
        "token.toml",
        r#"[build]
output = "./generated/token.ts"
prefix = "button"
imports = ["@scope/base"]

[token]
color.text = "$ref(color.primary)"
border = "1px solid $ref(color.primary)"
"#,
    );

    let result = fixture.generate().unwrap();
    assert!(result.success);
    let generated = fs::read_to_string(fixture.path("generated/token.ts")).unwrap();
    assert!(!generated.contains("@crab-dev/css"));
    assert_eq!(generated.matches("as const").count(), 2);
    assert!(generated.contains("'color.text': '--button-color-text'"));
    assert!(
        generated.contains("'text': `var(${vars['color.text']}, var(--base-color-primary, red))`")
    );
    assert!(
        generated.contains(
            "'border': `var(${vars['border']}, 1px solid var(--base-color-primary, red))`"
        )
    );
    let token_body = generated.split("const token =").nth(1).unwrap();
    assert!(token_body.find("'color': {").unwrap() < token_body.find("'border':").unwrap());
}

#[test]
fn later_import_overrides_an_earlier_reference() {
    let fixture = Fixture::new();
    for (name, prefix, value) in [("a", "first", "red"), ("b", "second", "blue")] {
        fixture.write(
            &format!("node_modules/{name}/package.json"),
            &format!(r#"{{"name":"{name}"}}"#),
        );
        fixture.write(
            &format!("node_modules/{name}/token.toml"),
            &format!("[build]\noutput='./token.ts'\nprefix='{prefix}'\n[token]\ncolor='{value}'\n"),
        );
    }
    fixture.write(
            "token.toml",
            "[build]\noutput='./token.ts'\nprefix='local'\nimports=['a','b']\n[token]\ncolor='$ref(color)'\n",
        );
    fixture.generate().unwrap();
    let generated = fs::read_to_string(fixture.path("token.ts")).unwrap();
    assert!(generated.contains("var(--second-color, blue)"));
}

#[test]
fn rejects_missing_references_without_replacing_old_output() {
    let fixture = Fixture::new();
    fixture.write("old.ts", "last known good");
    fixture.write(
        "token.toml",
        "[build]\noutput='./old.ts'\nprefix='local'\n[token]\ncolor='$ref(missing)'\n",
    );
    let error = fixture.generate().unwrap_err();
    assert_eq!(error.code, "WAKE_TOKEN_REF");
    assert_eq!(
        fs::read_to_string(fixture.path("old.ts")).unwrap(),
        "last known good"
    );
}

#[test]
fn token_output_cannot_replace_its_root_configuration() {
    let fixture = Fixture::new();
    fixture.write("sentinel.txt", "outside");
    fixture.write(
        "token.toml",
        "[build]\noutput='./token.toml'\nprefix='local'\n[token]\ncolor='red'\n",
    );
    let before = fs::read(fixture.path("token.toml")).unwrap();

    let error = fixture.generate().unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(fs::read(fixture.path("token.toml")).unwrap(), before);
    assert_eq!(
        fs::read_to_string(fixture.path("sentinel.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn token_output_cannot_replace_a_recursively_imported_configuration() {
    let fixture = Fixture::new();
    fixture.write("node_modules/base/package.json", r#"{"name":"base"}"#);
    fixture.write(
        "node_modules/base/token.toml",
        "[build]\noutput='./generated.ts'\nprefix='base'\n[token]\ncolor='red'\n",
    );
    fixture.write(
            "token.toml",
            "[build]\noutput='./node_modules/base/token.toml'\nprefix='local'\nimports=['base']\n[token]\ncolor='$ref(color)'\n",
        );
    fixture.write("sentinel.txt", "outside");
    let imported_before = fs::read(fixture.path("node_modules/base/token.toml")).unwrap();

    let error = fixture.generate().unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(
        fs::read(fixture.path("node_modules/base/token.toml")).unwrap(),
        imported_before
    );
    assert_eq!(
        fs::read_to_string(fixture.path("sentinel.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn token_output_cannot_replace_a_configuration_through_a_symbolic_alias() {
    let fixture = Fixture::new();
    fixture.write(
        "token.toml",
        "[build]\noutput='./generated.ts'\nprefix='local'\n[token]\ncolor='red'\n",
    );
    if create_file_symlink(&fixture.path("token.toml"), &fixture.path("generated.ts")).is_err() {
        return;
    }
    let before = fs::read(fixture.path("token.toml")).unwrap();

    let error = fixture.generate().unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(fs::read(fixture.path("token.toml")).unwrap(), before);
}

#[test]
fn rejects_recursive_package_imports() {
    let fixture = Fixture::new();
    for (name, dependency) in [("a", "b"), ("b", "a")] {
        fixture.write(
            &format!("node_modules/{name}/package.json"),
            &format!(r#"{{"name":"{name}"}}"#),
        );
        fixture.write(
                &format!("node_modules/{name}/token.toml"),
                &format!(
                    "[build]\noutput='./token.ts'\nprefix='{name}'\nimports=['{dependency}']\n[token]\nvalue='1'\n"
                ),
            );
    }
    fixture.write(
        "token.toml",
        "[build]\noutput='./token.ts'\nprefix='local'\nimports=['a']\n[token]\nvalue='1'\n",
    );
    let error = fixture.generate().unwrap_err();
    assert_eq!(error.code, "WAKE_TOKEN_CYCLE");
}

#[test]
fn escapes_generated_typescript_literals() {
    let fixture = Fixture::new();
    fixture.write(
            "token.toml",
            "[build]\noutput='./nested/token.ts'\nprefix='local'\n[token]\n\"quote'key\"='tick` ${danger} \\\\ path'\n",
        );
    fixture.generate().unwrap();
    let generated = fs::read_to_string(fixture.path("nested/token.ts")).unwrap();
    assert!(generated.contains("'quote\\'key': '--local-quote\\'key'"));
    assert!(
        generated.contains("tick\\` \\${danger} \\\\\\\\ path"),
        "{generated}"
    );
}

#[test]
fn resolves_imported_tokens_through_yarn_pnp_data() {
    let fixture = Fixture::new();
    fixture.write(".pnp.cjs", "module.exports = require('./.pnp.data.json');");
    fixture.write(
        ".pnp.data.json",
        r#"{
  "enableTopLevelFallback": false,
  "fallbackExclusionList": [],
  "fallbackPool": [],
  "packageRegistryData": [
    [null, [[null, {
      "packageLocation": "./",
      "packageDependencies": [["base", "workspace:base"]],
      "linkType": "SOFT"
    }]]],
    ["base", [["workspace:base", {
      "packageLocation": "./packages/base/",
      "packageDependencies": [["base", "workspace:base"]],
      "linkType": "SOFT"
    }]]]
  ]
}"#,
    );
    fixture.write("packages/base/package.json", r#"{"name":"base"}"#);
    fixture.write(
        "packages/base/token.toml",
        "[build]\noutput='./token.ts'\nprefix='base'\n[token]\ncolor='red'\n",
    );
    fixture.write(
            "token.toml",
            "[build]\noutput='./token.ts'\nprefix='local'\nimports=['base']\n[token]\ncolor='$ref(color)'\n",
        );

    fixture.generate().unwrap();
    let generated = fs::read_to_string(fixture.path("token.ts")).unwrap();
    assert!(generated.contains("var(--base-color, red)"), "{generated}");
}

#[test]
fn token_output_cannot_replace_a_pnp_manifest_read_by_resolution() {
    let fixture = Fixture::new();
    fixture.write(".pnp.cjs", "module.exports = require('./.pnp.data.json');");
    fixture.write(
        ".pnp.data.json",
        r#"{
  "enableTopLevelFallback": false,
  "fallbackExclusionList": [],
  "fallbackPool": [],
  "packageRegistryData": [
    [null, [[null, {
      "packageLocation": "./",
      "packageDependencies": [["base", "workspace:base"]],
      "linkType": "SOFT"
    }]]],
    ["base", [["workspace:base", {
      "packageLocation": "./packages/base/",
      "packageDependencies": [["base", "workspace:base"]],
      "linkType": "SOFT"
    }]]]
  ]
}"#,
    );
    fixture.write("packages/base/package.json", r#"{"name":"base"}"#);
    fixture.write(
        "packages/base/token.toml",
        "[build]\noutput='./token.ts'\nprefix='base'\n[token]\ncolor='red'\n",
    );
    fixture.write(
            "token.toml",
            "[build]\noutput='./.pnp.data.json'\nprefix='local'\nimports=['base']\n[token]\ncolor='$ref(color)'\n",
        );
    fixture.write("sentinel.txt", "outside");
    let before = fs::read(fixture.path(".pnp.data.json")).unwrap();

    let error = fixture.generate().unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(fs::read(fixture.path(".pnp.data.json")).unwrap(), before);
    assert_eq!(
        fs::read_to_string(fixture.path("sentinel.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn generates_compact_docgen_shape_from_typed_function() {
    let fixture = Fixture::new();
    fixture.write(
        "package.json",
        r#"{"name":"example","docgen":{"entry":"./src/button.tsx"}}"#,
    );
    fixture.write(
        "src/button.tsx",
        r#"
                export interface ButtonProps {
                    /** Visible text. */
                    label: string;
                    /** Disabled state. */
                    disabled?: boolean;
                }
                /** Primary button. */
                const Button = ({ label, disabled = false }: ButtonProps) => null;
                export default Button;
            "#,
    );
    let result = fixture.docgen(None).unwrap();
    assert_eq!(result.entry, "./src/button.tsx");
    let bytes = fs::read(fixture.path("public/docgen.json")).unwrap();
    assert!(!bytes.contains(&b'\n'), "docgen JSON must stay compact");
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let component = &value["./src/button.tsx"][0];
    assert_eq!(component["displayName"], "Button");
    assert_eq!(component["description"], "Primary button.");
    assert_eq!(component["props"]["label"]["required"], true);
    assert_eq!(component["props"]["label"]["tsType"]["name"], "string");
    assert_eq!(
        component["props"]["disabled"]["defaultValue"]["value"],
        "false"
    );
}

#[test]
fn traces_index_aliases_and_reexports_for_docgen() {
    let fixture = Fixture::new();
    fixture.write("package.json", r#"{"name":"example"}"#);
    fixture.write(
            "src/index.ts",
            "import DividerImpl from './divider.js';\nconst Divider = DividerImpl;\nexport default Divider;\n",
        );
    fixture.write(
            "src/divider.tsx",
            "interface DividerProps { vertical?: boolean; }\nconst DividerImpl = ({ vertical = true }: DividerProps) => null;\nexport default DividerImpl;\n",
        );
    let result = fixture.docgen(None).unwrap();
    assert_eq!(result.entry, "./src/divider.tsx");

    fixture.write("src/index.ts", "export { default } from './divider.js';");
    let result = fixture.docgen(None).unwrap();
    assert_eq!(result.entry, "./src/divider.tsx");
}

#[test]
fn docgen_failure_preserves_the_last_valid_output() {
    let fixture = Fixture::new();
    fixture.write("package.json", r#"{"name":"example"}"#);
    fixture.write("src/index.ts", "export default Missing;");
    fixture.write("public/docgen.json", "last known good");
    let error = fixture.docgen(None).unwrap_err();
    assert_eq!(error.code, "WAKE_DOCGEN_ENTRY");
    assert_eq!(
        fs::read_to_string(fixture.path("public/docgen.json")).unwrap(),
        "last known good"
    );
}

#[test]
fn docgen_output_cannot_replace_its_explicit_source_entry() {
    let fixture = Fixture::new();
    fixture.write(
            "public/docgen.json",
            "interface Props { label: string; }\nconst Button = (props: Props) => null;\nexport default Button;\n",
        );
    fixture.write("sentinel.txt", "outside");
    let before = fs::read(fixture.path("public/docgen.json")).unwrap();

    let error = fixture.docgen(Some("public/docgen.json")).unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(
        fs::read(fixture.path("public/docgen.json")).unwrap(),
        before
    );
    assert_eq!(
        fs::read_to_string(fixture.path("sentinel.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn docgen_output_cannot_replace_a_transitively_read_type_source() {
    let fixture = Fixture::new();
    fixture.write("package.json", r#"{"name":"example"}"#);
    fixture.write(
            "src/button.tsx",
            "import type { Props } from '../public/docgen.json';\nconst Button = (props: Props) => null;\nexport default Button;\n",
        );
    fixture.write(
        "public/docgen.json",
        "export interface Props { label: string; }\n",
    );
    fixture.write("sentinel.txt", "outside");
    let before = fs::read(fixture.path("public/docgen.json")).unwrap();

    let error = fixture.docgen(Some("src/button.tsx")).unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(
        fs::read(fixture.path("public/docgen.json")).unwrap(),
        before
    );
    assert_eq!(
        fs::read_to_string(fixture.path("sentinel.txt")).unwrap(),
        "outside"
    );
}

#[cfg(unix)]
fn create_file_symlink(input: &Path, output: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(input, output)
}

#[cfg(windows)]
fn create_file_symlink(input: &Path, output: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(input, output)
}

#[test]
fn library_css_variables_survive_package_boundaries() {
    let tokens = Fixture::new();
    tokens.write(
        "package.json",
        r#"{"name":"@demo/tokens","type":"module","exports":"./esm/index.mjs"}"#,
    );
    tokens.write(
        "src/index.ts",
        r#"
        import {createVar, type CSSVar} from '@crab-dev/css';
        export const primary: CSSVar = createVar('red');
        export const gap: CSSVar = createVar(0);
        export const bare: CSSVar = createVar();
    "#,
    );
    let result = tokens.build_library().unwrap();
    assert!(result.css_entry.is_none());
    let theme = Fixture::new();
    let button = Fixture::new();
    let install = |consumer: &Fixture, package: &str, producer: &Fixture| {
        for file in ["package.json", "esm/index.mjs", "css/index.meta.json"] {
            consumer.write(
                &format!("node_modules/{package}/{file}"),
                &fs::read_to_string(producer.path(file)).unwrap(),
            );
        }
    };
    install(&theme, "@demo/tokens", &tokens);
    install(&button, "@demo/tokens", &tokens);
    theme.write(
        "package.json",
        r#"{"name":"@design/theme","type":"module","exports":"./esm/index.mjs"}"#,
    );
    theme.write(
        "src/index.ts",
        r#"
        import {createVar, type CSSVar} from '@crab-dev/css';
        import {primary as base} from '@demo/tokens';
        export {primary as accent, gap, bare} from '@demo/tokens';
        export const background: CSSVar = createVar(base);
    "#,
    );
    theme.build_library().unwrap();
    install(&button, "@design/theme", &theme);
    button.write(
        "package.json",
        r#"{"name":"@design/button","type":"module"}"#,
    );
    button.write("src/index.ts", r#"
        import {css, createVar} from '@crab-dev/css';
        import {accent, background, gap, bare} from '@design/theme';
        const surface = createVar(background);
        export const button: string = css`color: ${accent}; background: ${surface}; gap: ${gap}; width: ${bare};`;
    "#);
    button.build_library().unwrap();
    let css = fs::read_to_string(button.path("css/index.css")).unwrap();
    assert!(css.contains("color: var(--crab-css-primary_"), "{css}");
    assert!(css.contains("red)))"), "{css}");
    assert!(
        css.contains("gap: var(--crab-css-gap_") && css.contains(", 0)"),
        "{css}"
    );
    assert!(css.contains("width: var(--crab-css-bare_"), "{css}");
    assert!(!button.path("css/index.meta.json").exists());

    tokens.write("src/index.ts", "export const primary: string = 'plain';");
    tokens.build_library().unwrap();
    assert!(!tokens.path("css/index.meta.json").exists());
}

#[test]
fn library_css_variables_in_objects_and_arrays_follow_the_resolved_entry() {
    let tokens = Fixture::new();
    tokens.write(
        "package.json",
        r#"{"name":"@theme/tokens","type":"module"}"#,
    );
    tokens.write(
        "src/index.ts",
        r#"
        import {createVar, type CSSVar} from '@crab-dev/css';
        const primary = createVar('red');
        const surface = createVar(primary);
        export const colors: {primary: CSSVar, palette: CSSVar[], label: string} =
            { primary, palette: [surface], label: '--plain' };
    "#,
    );
    tokens.build_library().unwrap();
    let consumer = Fixture::new();
    consumer.write("package.json", r#"{"name":"@demo/button","type":"module"}"#);
    consumer.write(
        "node_modules/@theme/tokens/package.json",
        r#"{"name":"@theme/tokens","type":"module","exports":"./dist/colors.mjs"}"#,
    );
    consumer.write(
        "node_modules/@theme/tokens/dist/colors.mjs",
        &fs::read_to_string(tokens.path("esm/index.mjs")).unwrap(),
    );
    consumer.write(
        "node_modules/@theme/tokens/css/colors.meta.json",
        &fs::read_to_string(tokens.path("css/index.meta.json")).unwrap(),
    );
    consumer.write("src/index.ts", r#"
        import {css} from '@crab-dev/css';
        import {colors as theme} from '@theme/tokens';
        export const box: string = css`color: ${theme.primary}; background: ${theme.palette[0]}; --label: ${theme.label};`;
    "#);
    consumer.build_library().unwrap();
    let css = fs::read_to_string(consumer.path("css/index.css")).unwrap();
    assert!(
        css.contains("color: var(--crab-css-primary_") && css.contains(", red);"),
        "{css}"
    );
    assert!(
        css.contains("background: var(--crab-css-surface_") && css.contains(", red));"),
        "{css}"
    );
    assert!(css.contains("--label: --plain"), "{css}");
}

#[test]
fn library_css_variables_follow_deep_subpath_with_renamed_exports() {
    let producer = Fixture::new();
    producer.write("package.json",r#"{"name":"@demo/button","type":"module","exports":{".":"./esm/index.mjs","./tokens":{"import":"./esm/_wake/src/token.mjs"}}}"#);
    producer.write(
        "src/index.ts",
        "export {surface as renamed} from './token.js';",
    );
    producer.write("src/token.ts","import {createVar,type CSSVar} from '@crab-dev/css';export const surface:CSSVar=createVar('#386b60');");
    producer.build_library().unwrap();
    let consumer = Fixture::new();
    consumer.write("package.json", r#"{"name":"@app/example","type":"module"}"#);
    for file in [
        "package.json",
        "esm/_wake/src/token.mjs",
        "css/index.meta.json",
    ] {
        consumer.write(
            &format!("node_modules/@demo/button/{file}"),
            &fs::read_to_string(producer.path(file)).unwrap(),
        );
    }
    consumer.write("src/index.ts","import {css,createVar} from '@crab-dev/css';import {surface} from '@demo/button/tokens';const local=createVar(surface);export const text:string=css`color: ${local};`;");
    consumer.build_library().unwrap();
    let text = fs::read_to_string(consumer.path("css/index.css")).unwrap();
    assert!(
        text.contains("var(--crab-css-surface_") && text.contains("#386b60))"),
        "{text}"
    );
    consumer.write(
        "node_modules/@crab-dev/css/package.json",
        r#"{"name":"@crab-dev/css","type":"module","exports":"./index.mjs"}"#,
    );
    consumer.write(
        "node_modules/@crab-dev/css/index.mjs",
        "export function css(){} export function createVar(){}",
    );
    let bundle = crate::bundle(
        crate::BundleOptions {
            project: ProjectOptions {
                cwd: Some(consumer.path("")),
                config_path: None,
            },
            entry: Some("src/index.ts".into()),
            format: Some(crate::ModuleFormat::Esm),
            minify: true,
            cache: false,
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(
        bundle.code.contains("var(--crab-css-surface_") && bundle.code.contains("#386b60))"),
        "{}",
        bundle.code
    );
}

#[test]
fn module_styles_follow_the_declaring_file() {
    let fixture = Fixture::new();
    fixture.write("package.json", r#"{"name":"@crab-dev/rc-spin"}"#);
    fixture.write("src/index.ts", "export { style } from './Indicator';");
    fixture.write(
        "src/Indicator.ts",
        "import { css } from '@crab-dev/css'; export const style: string = css`color: red;`;",
    );
    let result = fixture.build_library().unwrap();
    assert!(result.css_entry.is_none());
    assert!(!fixture.path("css/index.css").exists());
    let css = fs::read_to_string(fixture.path("css/_wake/src/Indicator.css")).unwrap();
    for js in ["esm/_wake/src/Indicator.mjs", "cjs/_wake/src/Indicator.cjs"] {
        let code = fs::read_to_string(fixture.path(js)).unwrap();
        assert!(
            code.contains(
                css.trim_start_matches('.')
                    .split('{')
                    .next()
                    .unwrap()
                    .trim()
            )
        );
    }
}
