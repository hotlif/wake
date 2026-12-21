use super::*;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DeclarationFileSystemCalls {
    canonicalize: Vec<PathBuf>,
    is_file: Vec<PathBuf>,
    reads: BTreeMap<PathBuf, usize>,
}

#[derive(Default)]
struct CountingDeclarationFileSystem {
    calls: Mutex<DeclarationFileSystemCalls>,
}

impl CountingDeclarationFileSystem {
    fn calls(&self) -> DeclarationFileSystemCalls {
        self.calls.lock().unwrap().clone()
    }
}

impl DeclarationFileSystem for CountingDeclarationFileSystem {
    fn canonicalize(&self, path: &Path) -> Result<PathBuf, String> {
        self.calls
            .lock()
            .unwrap()
            .canonicalize
            .push(path.to_path_buf());
        fs::canonicalize(path).map_err(|error| error.to_string())
    }

    fn is_file(&self, path: &Path) -> bool {
        self.calls.lock().unwrap().is_file.push(path.to_path_buf());
        path.is_file()
    }

    fn read_to_string(&self, path: &Path) -> Result<String, String> {
        *self
            .calls
            .lock()
            .unwrap()
            .reads
            .entry(path.to_path_buf())
            .or_default() += 1;
        fs::read_to_string(path).map_err(|error| error.to_string())
    }
}

fn fixture(files: &[(&str, &str)]) -> PathBuf {
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("wake-tsdoc-{id}"));
    fs::create_dir_all(&root).expect("fixture directory");
    for (name, source) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().expect("fixture parent"))
            .expect("fixture parent directory");
        fs::write(path, source).expect("fixture file");
    }
    root
}

#[test]
fn extracts_jsdoc_and_static_component_defaults() {
    let root = fixture(&[(
        "button.tsx",
        r#"
                /** Button properties. */
                export interface ButtonProps {
                    /** Visible label. */
                    label: string;
                    /**
                     * Visual intent.
                     * @default "primary"
                     * @since 1.2.0
                     */
                    intent?: "primary" | "danger";
                    /**
                     * Old flag.
                     * @deprecated Use intent.
                     */
                    danger?: boolean;
                    count?: number;
                }
                export function Button({ count = 2 }: ButtonProps) { return count }
            "#,
    )]);
    let doc = extract_api(root.join("button.tsx"), "ButtonProps", Some("Button")).unwrap();
    assert_eq!(doc.description, "Button properties.");
    assert_eq!(doc.props.len(), 4);
    assert_eq!(doc.props[0].name, "label");
    let intent = doc.props.iter().find(|prop| prop.name == "intent").unwrap();
    assert_eq!(intent.default_value.as_deref(), Some("\"primary\""));
    assert_eq!(intent.since.as_deref(), Some("1.2.0"));
    let danger = doc.props.iter().find(|prop| prop.name == "danger").unwrap();
    assert_eq!(danger.deprecated.as_deref(), Some("Use intent."));
    let count = doc.props.iter().find(|prop| prop.name == "count").unwrap();
    assert_eq!(count.default_value.as_deref(), Some("2"));
}

#[test]
fn resolves_local_utilities_and_collapses_package_types() {
    let root = fixture(&[
        (
            "base.ts",
            "export interface BaseProps { id: string; hidden?: boolean; }",
        ),
        (
            "input.tsx",
            r#"
                    import type { BaseProps } from "./base";
                    import type { HTMLAttributes } from "external-attributes";
                    export type InputProps = Required<Pick<BaseProps, "id">>
                        & Omit<BaseProps, "id">
                        & HTMLAttributes<HTMLInputElement>
                        & { value?: string };
                "#,
        ),
    ]);
    let doc = extract_api(root.join("input.tsx"), "InputProps", None).unwrap();
    assert!(
        doc.props
            .iter()
            .any(|prop| prop.name == "id" && prop.required)
    );
    assert!(doc.props.iter().any(|prop| prop.name == "hidden"));
    assert!(doc.props.iter().any(|prop| prop.name == "value"));
    assert!(
        doc.inherited
            .iter()
            .any(|group| group.source == "external-attributes")
    );
}

#[test]
fn reports_non_converging_local_cycles() {
    let root = fixture(&[(
        "cycle.ts",
        "export type A = B & { a: string }; export type B = A & { b: string };",
    )]);
    assert!(matches!(
        extract_api(root.join("cycle.ts"), "A", None),
        Err(ApiError::CircularType(_))
    ));
}
#[test]
fn extracts_demo_parameter_props_and_defaults() {
    let root = fixture(&[
        (
            "button.ts",
            r#"
                    export interface ButtonProps {
                        /**
                         * Label.
                         * @default "Docs"
                         */
                        label?: string;
                        count?: number;
                        disabled?: boolean;
                    }
                "#,
        ),
        (
            "demo.tsx",
            r#"
                    import type { ButtonProps } from "./button";
                    export const meta = { title: "Typed" };
                    export default function Demo(
                        { label = "Demo", count = 2 }: ButtonProps
                    ) { return <button disabled={false}>{label}{count}</button>; }
                "#,
        ),
    ]);
    let doc = extract_demo_props(root.join("demo.tsx"))
        .unwrap()
        .expect("typed demo");
    assert_eq!(doc.props.len(), 3);
    let label = doc.props.iter().find(|prop| prop.name == "label").unwrap();
    assert_eq!(label.default_value.as_deref(), Some("\"Docs\""));
    let count = doc.props.iter().find(|prop| prop.name == "count").unwrap();
    assert_eq!(count.default_value.as_deref(), Some("2"));
}

#[test]
fn extracts_named_typed_arrow_demo_and_ignores_untyped_demo() {
    let root = fixture(&[
        (
            "typed.tsx",
            r#"
                    interface Props { value: string; enabled?: boolean; }
                    const Demo = (props: Props) => <span>{props.value}</span>;
                    export default Demo;
                "#,
        ),
        (
            "untyped.tsx",
            "export default function Demo() { return <span />; }",
        ),
    ]);
    let typed = extract_demo_props(root.join("typed.tsx"))
        .unwrap()
        .expect("typed arrow demo");
    assert!(typed.props.iter().any(|prop| prop.name == "value"));
    assert!(
        extract_demo_props(root.join("untyped.tsx"))
            .unwrap()
            .is_none()
    );
}
#[test]
fn resolves_direct_arrow_demo_through_a_relative_reexport() {
    let root = fixture(&[
        (
            "base.ts",
            "export interface ButtonProps { label?: string; count: number; }",
        ),
        ("index.ts", "export { ButtonProps } from \"./base\";"),
        (
            "demo.tsx",
            r#"
                    import type { ButtonProps } from "./index";
                    export default ({ label = "Create", count }: ButtonProps) => (
                        <button>{label}{count}</button>
                    );
                "#,
        ),
        (
            "broken.tsx",
            "export default (props: MissingProps) => <span />;",
        ),
    ]);
    let doc = extract_demo_props(root.join("demo.tsx"))
        .unwrap()
        .expect("typed direct arrow demo");
    assert!(doc.props.iter().any(|prop| prop.name == "count"));
    let label = doc.props.iter().find(|prop| prop.name == "label").unwrap();
    assert_eq!(label.default_value.as_deref(), Some("\"Create\""));
    let broken = extract_demo_props(root.join("broken.tsx"))
        .unwrap()
        .expect("unresolved typed demo");
    assert!(broken.props.is_empty());
    assert!(!broken.warnings.is_empty());
}

#[test]
fn extracts_default_component_from_named_function_and_typed_arrows() {
    let root = fixture(&[
        (
            "button.tsx",
            r#"
                    /** Primary button. */
                    export interface ButtonProps {
                        /** Text. */
                        label: string;
                        /** Disabled state. */
                        disabled?: boolean;
                    }
                    /** Render a button. */
                    const Button = ({ disabled = false, label }: ButtonProps) => <button>{label}</button>;
                    export default Button;
                "#,
        ),
        (
            "divider.tsx",
            r#"
                    interface DividerProps { vertical?: boolean; }
                    const Divider = ({ vertical = true }: DividerProps) => <hr />;
                    export default Divider;
                "#,
        ),
        (
            "alert.tsx",
            r#"
                    interface AlertProps { message: string; }
                    export default function Alert(props: AlertProps) { return <div>{props.message}</div>; }
                "#,
        ),
    ]);
    let button = extract_component_api(root.join("button.tsx")).unwrap();
    assert_eq!(button.display_name, "Button");
    assert_eq!(button.description, "Render a button.");
    assert_eq!(button.api.symbol, "ButtonProps");
    assert_eq!(button.api.props.len(), 2);
    assert_eq!(
        button
            .api
            .props
            .iter()
            .find(|prop| prop.name == "disabled")
            .unwrap()
            .default_value
            .as_deref(),
        Some("false")
    );

    let divider = extract_component_api(root.join("divider.tsx")).unwrap();
    assert_eq!(divider.display_name, "Divider");
    assert_eq!(divider.api.symbol, "DividerProps");
    let alert = extract_component_api(root.join("alert.tsx")).unwrap();
    assert_eq!(alert.display_name, "Alert");
    assert_eq!(alert.api.symbol, "AlertProps");
}

#[test]
fn component_extraction_requires_a_typed_first_parameter() {
    for expr in [
        "const Button: Factory<Props> = (props) => null;",
        "const Button = wrapComponent<HTMLElement, Props>((props, node) => null);",
    ] {
        let source = format!("interface Props {{ title: string }}\n{expr}\nexport default Button;");
        let root = fixture(&[("button.tsx", &source)]);
        let error = extract_component_api(root.join("button.tsx")).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("explicit public props annotation")
        );
    }
}

#[test]
fn component_extraction_reports_every_transitively_read_source() {
    let root = fixture(&[
        (
            "button.tsx",
            "import type { ButtonProps } from './props.js';\nconst Button = (props: ButtonProps) => null;\nexport default Button;\n",
        ),
        (
            "props.ts",
            "import type { BaseProps } from './base.js';\nexport interface ButtonProps extends BaseProps { label: string; }\n",
        ),
        (
            "base.ts",
            "export interface BaseProps { disabled?: boolean; }\n",
        ),
    ]);

    let extraction = extract_component_api_with_provenance(root.join("button.tsx")).unwrap();

    assert_eq!(extraction.document.display_name, "Button");
    assert_eq!(
        extraction.inputs,
        ["base.ts", "button.tsx", "props.ts"]
            .map(|path| std::fs::canonicalize(root.join(path)).unwrap())
            .into_iter()
            .collect::<Vec<_>>()
    );
}

#[test]
fn freezes_multi_entry_graph_with_one_shared_read_per_source() {
    let root = fixture(&[
        (
            "src/one/index.ts",
            "import type Shared = require('../../shared.js'); export interface Public { shared: Shared; }",
        ),
        (
            "src/two/index.ts",
            "export type { Shared } from '../../shared.js'; export interface Public { other: Shared; }",
        ),
        (
            "shared.ts",
            "import { Model } from './model.js'; export interface Shared { model: Model; }",
        ),
        ("model.ts", "export interface Model { id: string; }"),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [
            DeclarationEntry::new("one", "src/one/index.ts"),
            DeclarationEntry::new("two", "src/two/index.ts"),
        ],
        &file_system,
    )
    .unwrap();

    assert_eq!(graph.inputs().count(), 4);
    let calls_after_prepare = file_system.calls();
    assert_eq!(calls_after_prepare.reads.len(), 4);
    assert!(calls_after_prepare.reads.values().all(|count| *count == 1));
    assert!(!calls_after_prepare.canonicalize.is_empty());
    assert!(!calls_after_prepare.is_file.is_empty());

    let bundles = graph.render();
    assert_eq!(bundles.len(), 2);
    for (bundle, owner) in bundles.iter().zip(["one", "two"]) {
        assert_eq!(bundle.owner, owner);
        assert!(
            bundle
                .files
                .iter()
                .any(|file| file.file_name == Path::new("index.d.ts"))
        );
        let shared = bundle
            .files
            .iter()
            .find(|file| file.file_name == Path::new("_wake/shared.d.ts"))
            .expect("shared dependency declaration");
        assert!(shared.code.contains("import { Model }"));
        assert!(shared.code.contains("./model.js"));
        assert!(
            bundle
                .files
                .iter()
                .any(|file| file.file_name == Path::new("_wake/model.d.ts"))
        );
    }
    assert_eq!(file_system.calls(), calls_after_prepare);
}

#[test]
fn implementation_graph_drops_runtime_resource_edges_but_keeps_type_references() {
    let root = fixture(&[
        (
            "src/index.ts",
            "import './broken.scss';\n\
                 import type {} from './type-augment.js';\n\
                 import logo from './shared.woff2';\n\
                 import { Model } from './model.js';\n\
                 export interface Public { model: Model; }\n\
                 export function renderLogo(): string { return logo; }",
        ),
        ("src/broken.scss", "$broken: true;"),
        ("src/shared.woff2", "not-a-declaration"),
        (
            "src/type-augment.ts",
            "export {}; declare global { interface TypeAugment { value: string; } }",
        ),
        ("src/model.ts", "export interface Model { id: string; }"),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("resources", "src/index.ts")],
        &file_system,
    )
    .unwrap();

    let inputs = graph.inputs().collect::<Vec<_>>();
    assert_eq!(inputs.len(), 2);
    assert!(inputs.iter().any(|path| path.ends_with("src/index.ts")));
    assert!(inputs.iter().any(|path| path.ends_with("src/model.ts")));
    let calls_after_prepare = file_system.calls();
    assert_eq!(calls_after_prepare.reads.len(), 2);
    assert!(calls_after_prepare.reads.values().all(|count| *count == 1));
    for resource in ["src/broken.scss", "src/shared.woff2", "src/type-augment.ts"] {
        assert!(
            !calls_after_prepare
                .reads
                .keys()
                .any(|path| path.ends_with(resource))
        );
        assert!(
            !calls_after_prepare
                .canonicalize
                .iter()
                .any(|path| path.ends_with(resource))
        );
        assert!(
            !calls_after_prepare
                .is_file
                .iter()
                .any(|path| path.ends_with(resource))
        );
    }

    let bundle = graph.render_entry("resources").unwrap();
    let entry = bundle
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(!entry.code.contains("broken.scss"));
    assert!(!entry.code.contains("type-augment.js"));
    assert!(!entry.code.contains("shared.woff2"));
    assert!(entry.code.contains("import { Model }"));
    assert!(entry.code.contains("model.js"));
    assert!(
        bundle
            .files
            .iter()
            .any(|file| file.source.ends_with("src/model.ts"))
    );
    assert_eq!(file_system.calls(), calls_after_prepare);
}

#[test]
fn generic_type_parameter_shadow_does_not_add_a_declaration_edge() {
    let root = fixture(&[
        (
            "src/index.ts",
            "import { T } from './runtime.js';\n\
                 import { LocalInfer } from './infer-runtime.js';\n\
                 import { LocalKey } from './mapped-runtime.js';\n\
                 import { ParameterValue } from './parameter-runtime.js';\n\
                 import { ArrowSignatureValue } from './arrow-signature-runtime.js';\n\
                 import { AsyncArrowValue } from './async-arrow-runtime.js';\n\
                 import { SingleArrowValue } from './single-arrow-runtime.js';\n\
                 import { AsyncSingleArrowValue } from './async-single-arrow-runtime.js';\n\
                 import type { ForwardType } from './forward-runtime.js';\n\
                 import { type InlineForward } from './inline-forward-runtime.js';\n\
                 export type Box<T> = T;\n\
                 export type Unwrap<Value> = Value extends infer LocalInfer ? LocalInfer : never;\n\
                 export type Mapping<Keys> = { [LocalKey in Keys as LocalKey]: LocalKey };\n\
                 export declare function forward<T extends ForwardType, ForwardType>(): void;\n\
                 export type InlineShadow<InlineForward> = InlineForward;\n\
                 export const callback = (first: typeof ArrowSignatureValue, ArrowSignatureValue: string): typeof ArrowSignatureValue => ArrowSignatureValue;\n\
                 export const asyncCallback = async <T,>(first: typeof AsyncArrowValue, { value: AsyncArrowValue }: { value: string }): Promise<typeof AsyncArrowValue> => AsyncArrowValue;\n\
                 export const single: (value: string) => string = SingleArrowValue => (null as typeof SingleArrowValue);\n\
                 export const asyncSingle: (value: string) => Promise<string> = async AsyncSingleArrowValue => (null as typeof AsyncSingleArrowValue);\n\
                 export declare function inspect(first: typeof ParameterValue, ParameterValue: string): typeof ParameterValue;",
        ),
        ("src/runtime.js", "export const T = run();"),
        ("src/infer-runtime.js", "export const LocalInfer = run();"),
        ("src/mapped-runtime.js", "export const LocalKey = run();"),
        (
            "src/parameter-runtime.js",
            "export const ParameterValue = run();",
        ),
        (
            "src/arrow-signature-runtime.js",
            "export const ArrowSignatureValue = run();",
        ),
        (
            "src/async-arrow-runtime.js",
            "export const AsyncArrowValue = run();",
        ),
        (
            "src/single-arrow-runtime.js",
            "export const SingleArrowValue = run();",
        ),
        (
            "src/async-single-arrow-runtime.js",
            "export const AsyncSingleArrowValue = run();",
        ),
        ("src/forward-runtime.js", "export interface ForwardType {}"),
        (
            "src/inline-forward-runtime.js",
            "export interface InlineForward {}",
        ),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("shadow", "src/index.ts")],
        &file_system,
    )
    .unwrap();

    assert_eq!(graph.inputs().count(), 1);
    let calls = file_system.calls();
    for shadowed in [
        "runtime.js",
        "infer-runtime.js",
        "mapped-runtime.js",
        "parameter-runtime.js",
        "arrow-signature-runtime.js",
        "async-arrow-runtime.js",
        "single-arrow-runtime.js",
        "async-single-arrow-runtime.js",
        "forward-runtime.js",
        "inline-forward-runtime.js",
    ] {
        assert!(!calls.reads.keys().any(|path| path.ends_with(shadowed)));
        assert!(!calls.is_file.iter().any(|path| path.ends_with(shadowed)));
    }
    let entry = graph
        .render_entry("shadow")
        .unwrap()
        .files
        .into_iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(!entry.code.contains("runtime.js"));
    assert!(entry.code.contains("export type Box<T> = T;"));
}

#[test]
fn generic_type_binding_does_not_shadow_typeof_value_dependency() {
    let root = fixture(&[
        (
            "src/index.ts",
            "import { T } from './dep.js'; export type Query<T> = typeof T;",
        ),
        ("src/dep.js", "throw new Error('runtime shadow');"),
        ("src/dep.ts", "export const T = 'token' as const;"),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("typeof-value", "src/index.ts")],
        &file_system,
    )
    .unwrap();

    let inputs = graph.inputs().collect::<Vec<_>>();
    assert_eq!(inputs.len(), 2);
    assert!(inputs.iter().any(|path| path.ends_with("src/dep.ts")));
    assert!(!inputs.iter().any(|path| path.ends_with("src/dep.js")));
    let calls_after_prepare = file_system.calls();
    assert!(
        !calls_after_prepare
            .reads
            .keys()
            .any(|path| path.ends_with("dep.js"))
    );

    let bundle = graph.render_entry("typeof-value").unwrap();
    let entry = bundle
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(entry.code.contains("typeof T"));
    assert!(entry.code.contains("./_wake/src/dep.js"));
    assert_eq!(file_system.calls(), calls_after_prepare);
}

#[test]
fn type_export_alias_only_follows_the_local_import_binding() {
    let root = fixture(&[
        (
            "src/index.ts",
            "import type { Foo } from './foo.js';\n\
                 import type { Public } from './public.js';\n\
                 export type { Foo as Public };",
        ),
        ("src/foo.ts", "export interface Foo { value: string; }"),
        ("src/public.ts", "export interface Public { wrong: true; }"),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("type-export", "src/index.ts")],
        &file_system,
    )
    .unwrap();

    let inputs = graph.inputs().collect::<Vec<_>>();
    assert_eq!(inputs.len(), 2);
    assert!(inputs.iter().any(|path| path.ends_with("src/foo.ts")));
    assert!(!inputs.iter().any(|path| path.ends_with("src/public.ts")));
    let calls = file_system.calls();
    assert!(!calls.reads.keys().any(|path| path.ends_with("public.ts")));
    assert!(!calls.is_file.iter().any(|path| path.ends_with("public.ts")));
}

#[test]
fn declaration_side_effect_import_keeps_ts_augmentation_and_drops_resources() {
    let root = fixture(&[
        (
            "types/index.d.ts",
            "import './augment.js';\n\
                 import type {} from './type-augment.js';\n\
                 import './theme.scss';\n\
                 import './missing.scss';\n\
                 export interface Public { value: string; }",
        ),
        (
            "types/augment.d.ts",
            "export interface Augmented { active: true; }",
        ),
        (
            "types/type-augment.d.ts",
            "export {}; declare global { interface WakeGlobal { value: string; } }",
        ),
        ("types/theme.scss", "$theme: true;"),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("augmentation", "types/index.d.ts")],
        &file_system,
    )
    .unwrap();

    let inputs = graph.inputs().collect::<Vec<_>>();
    assert_eq!(inputs.len(), 3);
    assert!(inputs.iter().any(|path| path.ends_with("types/index.d.ts")));
    assert!(
        inputs
            .iter()
            .any(|path| path.ends_with("types/augment.d.ts"))
    );
    assert!(
        inputs
            .iter()
            .any(|path| path.ends_with("types/type-augment.d.ts"))
    );
    let calls_after_prepare = file_system.calls();
    assert_eq!(calls_after_prepare.reads.len(), 3);
    assert!(calls_after_prepare.reads.values().all(|count| *count == 1));
    assert!(
        !calls_after_prepare
            .reads
            .keys()
            .any(|path| path.ends_with("types/theme.scss"))
    );

    let bundle = graph.render_entry("augmentation").unwrap();
    let entry = bundle
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(entry.code.contains("augment"), "{}", entry.code);
    assert!(entry.code.contains("type-augment"), "{}", entry.code);
    assert!(!entry.code.contains("theme.scss"));
    assert!(!entry.code.contains("missing.scss"));
    assert!(
        bundle
            .files
            .iter()
            .any(|file| file.source.ends_with("types/augment.d.ts"))
    );
    assert_eq!(file_system.calls(), calls_after_prepare);
}

#[test]
fn declaration_graph_resolves_node_next_runtime_extensions_before_legacy_fallbacks() {
    let root = fixture(&[
        (
            "src/index.ts",
            "export type { EsmSource } from './esm.mjs';\n\
                 export type { EsmDeclaration } from './esm-declaration.mjs';\n\
                 export type { CommonSource } from './common.cjs';\n\
                 export type { CommonDeclaration } from './common-declaration.cjs';\n\
                 export type { LegacyEsm } from './legacy-esm.mjs';\n\
                 export type { LegacyCommon } from './legacy-common.cjs';\n\
                 export type { LegacyJs } from './legacy-js.js';",
        ),
        ("src/esm.mts", "export interface EsmSource { esm: true; }"),
        ("src/esm.mjs", "throw new Error('runtime only');"),
        (
            "src/esm.ts",
            "export interface EsmFallback { wrong: true; }",
        ),
        (
            "src/esm-declaration.d.mts",
            "export interface EsmDeclaration { declaration: true; }",
        ),
        ("src/esm-declaration.mjs", "export const runtime = true;"),
        (
            "src/esm-declaration.d.ts",
            "export interface EsmDeclarationFallback { wrong: true; }",
        ),
        (
            "src/common.cts",
            "export interface CommonSource { common: true; }",
        ),
        ("src/common.cjs", "throw new Error('runtime only');"),
        (
            "src/common.ts",
            "export interface CommonFallback { wrong: true; }",
        ),
        (
            "src/common-declaration.d.cts",
            "export interface CommonDeclaration { declaration: true; }",
        ),
        (
            "src/common-declaration.cjs",
            "module.exports = { runtime: true };",
        ),
        (
            "src/common-declaration.d.ts",
            "export interface CommonDeclarationFallback { wrong: true; }",
        ),
        (
            "src/legacy-esm.ts",
            "export interface LegacyEsm { compatible: true; }",
        ),
        (
            "src/legacy-esm.mjs",
            "throw new Error('runtime literal must not shadow TypeScript');",
        ),
        (
            "src/legacy-common.ts",
            "export interface LegacyCommon { compatible: true; }",
        ),
        (
            "src/legacy-common.cjs",
            "throw new Error('runtime literal must not shadow TypeScript');",
        ),
        (
            "src/legacy-js.ts",
            "export interface LegacyJs { compatible: true; }",
        ),
        (
            "src/legacy-js.js",
            "throw new Error('runtime literal must not shadow TypeScript');",
        ),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("node-next", "src/index.ts")],
        &file_system,
    )
    .unwrap();

    let inputs = graph.inputs().collect::<Vec<_>>();
    for expected in [
        "src/index.ts",
        "src/esm.mts",
        "src/esm-declaration.d.mts",
        "src/common.cts",
        "src/common-declaration.d.cts",
        "src/legacy-esm.ts",
        "src/legacy-common.ts",
        "src/legacy-js.ts",
    ] {
        assert!(
            inputs.iter().any(|path| path.ends_with(expected)),
            "missing declaration input {expected}: {inputs:?}"
        );
    }
    for shadowed in [
        "src/esm.mjs",
        "src/esm.ts",
        "src/esm-declaration.mjs",
        "src/esm-declaration.d.ts",
        "src/common.cjs",
        "src/common.ts",
        "src/common-declaration.cjs",
        "src/common-declaration.d.ts",
        "src/legacy-esm.mjs",
        "src/legacy-common.cjs",
        "src/legacy-js.js",
    ] {
        assert!(
            !inputs.iter().any(|path| path.ends_with(shadowed)),
            "selected shadowed declaration input {shadowed}: {inputs:?}"
        );
    }
    let calls_after_prepare = file_system.calls();
    assert!(calls_after_prepare.reads.values().all(|count| *count == 1));
    assert_eq!(calls_after_prepare.reads.len(), inputs.len());
    let bundle = graph.render_entry("node-next").unwrap();
    assert_eq!(bundle.files.len(), inputs.len());
    assert_eq!(file_system.calls(), calls_after_prepare);
}

#[test]
fn rewrites_only_parser_registered_request_ranges_and_rerenders_without_reads() {
    let root = fixture(&[
        (
            "src/index.ts",
            r#"
                    export interface Exact {
                        literal: "./dep.js";
                        // keep "./dep.js" unchanged
                        nested: import("./dep.js").Value;
                    }
                "#,
        ),
        ("src/dep.ts", "export interface Value { ok: true; }"),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("exact", "src/index.ts")],
        &file_system,
    )
    .unwrap();
    let calls_after_prepare = file_system.calls();

    let default = graph.render_entry("exact").unwrap();
    let entry = default
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(entry.code.contains("literal: \"./dep.js\""));
    assert!(entry.code.contains("// keep \"./dep.js\" unchanged"));
    assert!(entry.code.contains("import(\"./_wake/src/dep.js\").Value"));

    let first = graph
        .render_entry_with("exact", |request| {
            request
                .resolved_source
                .is_some()
                .then(|| "virtual:first".to_string())
        })
        .unwrap();
    let second = graph
        .render_entry_with("exact", |request| {
            request
                .resolved_source
                .is_some()
                .then(|| "virtual:second".to_string())
        })
        .unwrap();
    let first_entry = first
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    let second_entry = second
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(first_entry.code.contains("virtual:first"));
    assert!(!first_entry.code.contains("virtual:second"));
    assert!(second_entry.code.contains("virtual:second"));
    assert_eq!(file_system.calls(), calls_after_prepare);
}

#[test]
fn quoted_request_rewrite_is_escaped_after_unicode_prefixes() {
    let root = fixture(&[
        (
            "src/index.ts",
            "export interface Cafe { snow: '雪原文'; value: import('./dep.js').Value; }",
        ),
        ("src/dep.ts", "export interface Value { ok: true; }"),
    ]);
    let graph =
        prepare_library_declarations(&root, [DeclarationEntry::new("unicode", "src/index.ts")])
            .unwrap();

    let bundle = graph
        .render_entry_with("unicode", |request| {
            request
                .resolved_source
                .is_some()
                .then(|| "@scope/雪'\\module".to_string())
        })
        .unwrap();
    let entry = bundle
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(entry.code.contains("Cafe"));
    assert!(entry.code.contains("snow: '雪原文'"));
    assert!(
        entry
            .code
            .contains("import('@scope/雪\\'\\\\module').Value")
    );
}

#[test]
fn surrogate_external_type_requests_keep_original_templates_and_can_be_rewritten() {
    let root = fixture(&[(
        "src/index.ts",
        r#"export type T = import('pkg\ud800').T; export type U = import('pkg\ud801').U;"#,
    )]);
    let file_system = CountingDeclarationFileSystem::default();
    let graph = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("utf16", "src/index.ts")],
        &file_system,
    )
    .unwrap();
    let calls = file_system.calls();
    let rendered = graph.render_entry("utf16").unwrap();
    assert!(rendered.files[0].code.contains(r"pkg\ud800"));
    assert!(rendered.files[0].code.contains(r"pkg\ud801"));
    let mut count = 0;
    let rewritten = graph
        .render_entry_with("utf16", |request| {
            assert!(request.resolved_source.is_none());
            assert_eq!(
                request.source_request.specifier().code_units().last(),
                Some(0xd800 + count)
            );
            count += 1;
            Some(format!("rewritten:{count}"))
        })
        .unwrap();
    assert_eq!(count, 2);
    assert!(rewritten.files[0].code.contains("rewritten:1"));
    assert!(rewritten.files[0].code.contains("rewritten:2"));
    assert_eq!(file_system.calls(), calls);
}

#[test]
fn surrogate_relative_type_request_fails_before_filesystem_path_probes() {
    let root = fixture(&[("src/index.ts", r#"export type T = import('./\ud800').T;"#)]);
    let file_system = CountingDeclarationFileSystem::default();
    let error = prepare_library_declarations_with_file_system(
        &root,
        [DeclarationEntry::new("utf16", "src/index.ts")],
        &file_system,
    )
    .unwrap_err();
    assert!(error.to_string().contains("UTF-16"), "{error}");
    assert!(file_system.calls().is_file.is_empty());
}

#[test]
fn ambient_render_uses_parser_proven_modifier_free_templates() {
    let root = fixture(&[
        (
            "src/index.ts",
            "export type { Shared } from './dependency.js';\n\
                 export declare function exported(value: string): void;\n\
                 export declare class Public { method(): void; }\n\
                 export declare const value: string;",
        ),
        (
            "src/dependency.ts",
            "declare function helper(value: string): void;\n\
                 export interface Shared { value: string; }",
        ),
    ]);
    let graph =
        prepare_library_declarations(&root, [DeclarationEntry::new("ambient", "src/index.ts")])
            .unwrap();
    let bundle = graph.render_entry_ambient("ambient").unwrap();

    let entry = bundle
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(
        entry.code.contains("export function exported"),
        "{}",
        entry.code
    );
    assert!(entry.code.contains("export class Public"));
    assert!(entry.code.contains("export const value"));
    assert!(!entry.code.contains("export declare"));

    let dependency = bundle
        .files
        .iter()
        .find(|file| file.file_name == Path::new("_wake/src/dependency.d.ts"))
        .unwrap();
    assert!(dependency.code.contains("function helper"));
    assert!(!dependency.code.contains("declare function helper"));

    for file in &bundle.files {
        validate_ambient_declaration_body(&file.file_name, &file.code).unwrap();
        let wrapped = format!("declare module \"ambient-test\" {{\n{}\n}}", file.code);
        validate_declaration_body(Path::new("wrapped.d.ts"), &wrapped).unwrap();
    }
    let error = validate_ambient_declaration_body(
        Path::new("invalid.d.ts"),
        "export declare const invalid: string;",
    )
    .unwrap_err();
    assert!(error.to_string().contains("redundant `declare` modifier"));
}

#[test]
fn strict_body_validation_returns_any_as_a_typed_policy_fact() {
    let facts = validate_declaration_body(
        Path::new("remote.d.ts"),
        "export interface Public { value: any; }",
    )
    .unwrap();
    assert!(facts.contains_forbidden_any());

    let facts = validate_ambient_declaration_body(
        Path::new("remote.d.ts"),
        "export interface Public { value: any; }",
    )
    .unwrap();
    assert!(facts.contains_forbidden_any());
    assert!(
        validate_declaration_body(
            Path::new("remote.d.ts"),
            "export const invalid: string = run();",
        )
        .is_err()
    );
    for invalid in [
        "export type InvalidConst<const T> = T;",
        "export type OptionalIndex = { [key: string]?: boolean };",
        "export type ParameterProperty = (public value: string) => void;",
        "export type InvalidReadonlyRemoval = { -readonly value: string };",
        "export interface InvalidReadonlyAddition { +readonly value: string; }",
        "type Keys = 'key'; export type MixedMapped<T> = { [Key in Keys]: T; extra: string };",
    ] {
        assert!(
            validate_declaration_body(Path::new("remote.d.ts"), invalid).is_err(),
            "invalid strict declaration was accepted: {invalid}"
        );
    }
    validate_declaration_body(
        Path::new("remote.d.ts"),
        "export interface ReadonlyNames { readonly?: string; readonly?(): void; }",
    )
    .unwrap();
}

#[test]
fn same_named_entries_keep_distinct_index_ownership() {
    let root = fixture(&[
        ("one/index.ts", "export interface Public { one: true; }"),
        ("two/index.ts", "export interface Public { two: true; }"),
    ]);
    let graph = prepare_library_declarations(
        &root,
        [
            DeclarationEntry::new("expose-one", "one/index.ts"),
            DeclarationEntry::new("expose-two", "two/index.ts"),
        ],
    )
    .unwrap();

    let one = graph.render_entry("expose-one").unwrap();
    let two = graph.render_entry("expose-two").unwrap();
    assert_eq!(one.files.len(), 1);
    assert_eq!(two.files.len(), 1);
    assert_eq!(one.files[0].file_name, Path::new("index.d.ts"));
    assert_eq!(two.files[0].file_name, Path::new("index.d.ts"));
    assert_ne!(one.source, two.source);
    assert!(one.files[0].code.contains("one: true"));
    assert!(two.files[0].code.contains("two: true"));
}

#[test]
fn graph_renders_same_line_overloads_and_anonymous_default_class() {
    let root = fixture(&[(
        "src/index.ts",
        "export interface A { a: string } export type B = A & { b: number };\n\
             export function overload(value: string): string;\n\
             export function overload(value: number): number;\n\
             export function overload(value: string | number): string | number { return value; }\n\
             export default class { readonly value: string = ''; method(input: B): A { return input; } }",
    )]);
    let files = emit_library_declarations(&root, "src/index.ts").unwrap();
    let code = &files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap()
        .code;

    assert!(code.contains("export interface A { a: string }"));
    assert!(code.contains("export type B = A & { b: number };"));
    assert_eq!(code.matches("function overload").count(), 2);
    assert!(code.contains("export default class"));
    assert!(code.contains("readonly value: string"));
    assert!(code.contains("method(input: B): A"));
    assert!(!code.contains("return value"));
    assert!(!code.contains("return input"));
}

#[test]
fn frozen_graph_preserves_valid_export_assignment_and_rejects_expressions() {
    let root = fixture(&[
        (
            "src/index.ts",
            "const api = { version: '1' }; export = api;",
        ),
        ("src/invalid.ts", "export = createApi();"),
    ]);
    let graph =
        prepare_library_declarations(&root, [DeclarationEntry::new("commonjs", "src/index.ts")])
            .unwrap();

    let standalone = graph.render_entry("commonjs").unwrap();
    let standalone = standalone
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(standalone.code.contains("declare const api:"));
    assert!(standalone.code.contains("export = api;"));
    assert!(!standalone.code.contains("export {};"));

    let ambient = graph.render_entry_ambient("commonjs").unwrap();
    let ambient = ambient
        .files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(ambient.code.contains("const api:"));
    assert!(!ambient.code.contains("declare const api:"));
    assert!(ambient.code.contains("export = api;"));
    validate_ambient_declaration_body(&ambient.file_name, &ambient.code).unwrap();

    let error =
        prepare_library_declarations(&root, [DeclarationEntry::new("invalid", "src/invalid.ts")])
            .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("export assignment requires an identifier or dotted name")
    );
}

#[test]
fn generated_library_declarations_keep_signature_helpers_private() {
    let root = fixture(&[
        (
            "src/index.ts",
            "function subscribe(notify: () => void): () => void { return notify; }
             export function listen(notify: Parameters<typeof subscribe>[0]): ReturnType<typeof subscribe> {
                 return subscribe(notify);
             }",
        ),
        (
            "src/authored.d.ts",
            "declare function notify(): void; export const ready: boolean;",
        ),
    ]);
    let graph = prepare_library_declarations(
        &root,
        [
            DeclarationEntry::new("generated", "src/index.ts"),
            DeclarationEntry::new("authored", "src/authored.d.ts"),
        ],
    )
    .unwrap();
    for bundle in [
        graph.render_entry("generated").unwrap(),
        graph.render_entry_ambient("generated").unwrap(),
    ] {
        let code = &bundle.files[0].code;
        assert!(code.contains("function subscribe("), "{code}");
        assert!(code.contains("ReturnType<typeof subscribe>"), "{code}");
        assert!(code.contains("export {};"), "{code}");
    }
    let authored = graph.render_entry("authored").unwrap();
    assert!(!authored.files[0].code.contains("export {};"));
}

#[test]
fn emits_preserved_library_declarations_without_any() {
    let root = fixture(&[
        ("package.json", r#"{"name":"@demo/button","type":"module"}"#),
        (
            "src/index.ts",
            r#"
                    import Button from "./button.js";
                    export type { ButtonProps } from "./button.js";
                    export { default as ButtonGroup } from "./group.js";
                    export type { Shader } from "./shaders/flat.vert.js";
                    export default Button;
                "#,
        ),
        (
            "src/shaders/flat.vert.ts",
            "export interface Shader { source: string; }",
        ),
        (
            "src/group.tsx",
            r#"
                    import { internal } from './internal.js';
                    export interface GroupProps { children: string; }
                    function ButtonGroup(props: GroupProps) { return <div>{internal}{props.children}</div>; }
                    export default ButtonGroup;
                "#,
        ),
        ("src/internal.ts", "export const internal = 42;"),
        (
            "src/button.tsx",
            r#"
                    import type { Child } from "@crab-dev/aot-dom";
                    export interface ButtonProps { label: Child; }
                    export const Icon = ({ title }: { title: string }) => <span>{title}</span>;
                    export const vars = { 'color': '--button-color', nested: { gap: '4px' } };
                    export const EPS = 1e-6;
                    export const ORDER = ['a', 'b'] as const;
                    export const alias = vars;
                    export const sizeOf = (value: number): string => String(value);
                    const Button = (props: ButtonProps) => <button>{props.label}</button>;
                    export default Button;
                "#,
        ),
    ]);
    let files = emit_library_declarations(&root, "src/index.ts").unwrap();
    assert_eq!(files.len(), 4);
    let entry = files
        .iter()
        .find(|file| file.file_name == Path::new("index.d.ts"))
        .unwrap();
    assert!(entry.code.contains("./_wake/src/button.js"));
    let button = files
        .iter()
        .find(|file| file.file_name == Path::new("_wake/src/button.d.ts"))
        .unwrap();
    assert!(button.code.contains("export interface ButtonProps"));
    assert!(button.code.contains(
        "declare const Button: (props: ButtonProps) => import(\"@crab-dev/aot-dom\").JSX.Element;"
    ));
    assert!(button.code.contains(
            "export declare const Icon: ({ title }: { title: string }) => import(\"@crab-dev/aot-dom\").JSX.Element;"
        ));
    assert!(button.code.contains("export declare const vars: { readonly 'color': string; readonly nested: { readonly gap: string; }; };"));
    assert!(button.code.contains("export declare const EPS: 1e-6;"));
    assert!(
        button
            .code
            .contains("export declare const ORDER: readonly ['a', 'b'];")
    );
    assert!(
        button
            .code
            .contains("export declare const alias: typeof vars;")
    );
    assert!(
        button
            .code
            .contains("export declare const sizeOf: (value: number) => string;")
    );
    assert!(!button.code.contains("any"));
    let group = files
        .iter()
        .find(|file| file.file_name == Path::new("_wake/src/group.d.ts"))
        .unwrap();
    assert!(group.code.contains(
            "declare function ButtonGroup(props: GroupProps): import(\"@crab-dev/aot-dom\").JSX.Element;"
        ));
    assert!(!group.code.contains("./internal.js"));
    assert!(
        !files
            .iter()
            .any(|file| file.file_name == Path::new("_wake/src/internal.d.ts"))
    );
}

#[test]
fn declarations_reject_untyped_public_values() {
    let root = fixture(&[
        ("package.json", r#"{"name":"demo"}"#),
        ("src/index.ts", "export const answer = compute();"),
    ]);
    let error = emit_library_declarations(&root, "src/index.ts").unwrap_err();
    assert!(error.to_string().contains("explicit type annotation"));
}
