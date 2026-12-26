use super::*;

#[test]
fn function_type_returns_accept_type_and_assertion_predicates() {
    for source_type in [SourceType::TypeScript, SourceType::Tsx] {
        for source in [
            "export type Guard = (value: unknown) => value is string;",
            "export type Assert = (value: unknown) => asserts value is string;",
            "export type Truthy = (value: unknown) => asserts value;",
            "export type ThisGuard = (this: unknown) => this is string;",
            "export type ThisAssert = (this: unknown) => asserts this is string;",
            "export type GenericGuard = <T>(value: unknown) => value is T;",
            "export type NestedGuard = { test: (value: unknown) => value is string };",
        ] {
            let parsed = crate::parse(source, &Interner::new(), source_type);
            assert!(!parsed.has_errors(), "{source}: {:?}", parsed.diagnostics);
            let facts = parse_declaration_facts(source, source_type).unwrap();
            assert_eq!(facts.items().len(), 1, "{source}");
            validate_declaration_module(source, source_type).unwrap();
        }
    }
}

#[test]
fn function_type_predicates_keep_parameter_bindings_and_type_references_distinct() {
    let facts = parse_declaration_facts(
        r#"
                import { value } from './shadowed-value.js';
                import type { Model } from './model.js';
                export type Guard = (value: unknown) => value is Model;
                export type Assert = (value: unknown) => asserts value is Model;
                export type LocalQuery = (value: unknown) => value is typeof value;
            "#,
        SourceType::TypeScript,
    )
    .unwrap();
    let requests = facts.requests().collect::<Vec<_>>();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].specifier(), "./model.js");
}

#[test]
fn declaration_type_members_distinguish_new_properties_and_construct_signatures() {
    for source_type in [SourceType::TypeScript, SourceType::Tsx] {
        for members in [
            "new: string;",
            "new?: string;",
            "new?(): boolean;",
            "new?<T>(value: T): T;",
            "'new'(): boolean;",
            "new (value: string): object;",
            "new <T>(value: T): object;",
            "readonly new: string;",
        ] {
            for source in [
                format!("export type Public = {{ {members} }};"),
                format!("export interface Public {{ {members} }}"),
            ] {
                let parsed = crate::parse(&source, &Interner::new(), source_type);
                assert!(!parsed.has_errors(), "{source}: {:?}", parsed.diagnostics);
                let facts = parse_declaration_facts(&source, source_type).unwrap();
                assert_eq!(facts.items().len(), 1, "{source}");
                validate_declaration_module(&source, source_type).unwrap();
            }
        }
    }
}

#[test]
fn predicate_and_new_member_validation_still_rejects_incomplete_types() {
    for source in [
        "export type Guard = (value: unknown) => value is;",
        "export type Assert = (value: unknown) => asserts value is;",
        "export type ThisGuard = (this: unknown) => this is;",
        "export type Public = { new: };",
        "export type Public = { new?: };",
        "export type Public = { new?<T>(value: T): };",
        "export type Public = { new <T>: T };",
        "export type Public = { new (value: string): };",
        "export type Public = { new: string = run() };",
    ] {
        assert!(
            validate_declaration_module_allow_any(source, SourceType::TypeScript).is_err(),
            "invalid declaration unexpectedly validated: {source}"
        );
    }
}

#[test]
fn relational_calls_are_not_speculative_type_arguments() {
    for source_type in [SourceType::TypeScript, SourceType::Tsx] {
        for expression in [
            "value < (scores.get(key) ?? Infinity)",
            "value < (scores.get(key))",
            "value < scores.get(key)",
            "value > (scores.get(key) ?? Infinity)",
            "identity<number>(value) < (scores.get(key) ?? Infinity)",
        ] {
            let source = format!(
                "export function compare(value: number, scores: Map<string, number>, key: string): boolean {{ if ({expression}) return true; return false; }}"
            );
            let result = parse_declaration_facts(&source, source_type);
            assert!(result.is_ok(), "{source_type:?}: {expression}: {result:?}");
        }
    }
}

#[test]
fn same_line_declarations_are_owned_by_the_main_parser() {
    let facts = parse_declaration_facts(
        "export interface A { value: string } export type B = import('./b').B;",
        SourceType::TypeScript,
    )
    .unwrap();

    assert_eq!(facts.items().len(), 2);
    assert_eq!(facts.items()[0].kind(), DeclarationItemKind::Interface);
    assert_eq!(facts.items()[1].kind(), DeclarationItemKind::TypeAlias);
    let requests = facts.requests().collect::<Vec<_>>();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].specifier(), "./b");
    assert_eq!(
        requests[0].role(),
        DeclarationRequestRole::ImportTypeExpression
    );
}

#[test]
fn interface_member_name_any_is_not_a_forbidden_type() {
    validate_declaration_module(
        "export interface Allowed { any?: string; any(): void; any?(): void; nested: [string?] }",
        SourceType::TypeScript,
    )
    .unwrap();

    let error = validate_declaration_module(
        "export interface Rejected { any?: string; value: any }",
        SourceType::TypeScript,
    )
    .unwrap_err();
    assert!(error.message().contains("must not contain `any`"));

    let error =
        validate_declaration_module("export type OptionalAny = [any?];", SourceType::TypeScript)
            .unwrap_err();
    assert!(error.message().contains("must not contain `any`"));

    let error = validate_declaration_module(
        "export type InterpolatedAny = `${any}`;",
        SourceType::TypeScript,
    )
    .unwrap_err();
    assert!(error.message().contains("must not contain `any`"));
}

#[test]
fn speculative_type_requests_do_not_escape_checkpoint() {
    let facts = parse_declaration_facts(
        "type Imported = import('./types').T; const pending = async<T>(import('./runtime'));",
        SourceType::TypeScript,
    )
    .unwrap();
    let requests = facts.requests().collect::<Vec<_>>();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].specifier(), "./types");
}

#[test]
fn import_equals_requests_and_roles_are_parser_owned() {
    let facts = parse_declaration_facts(
            "import Value = require('./value'); import type Model = require(\"./model\"); import Alias = Namespace.Member; export interface Public { value: Value; model: Model; alias: Alias; }",
            SourceType::TypeScript,
        )
        .unwrap();
    let imports = facts
        .items()
        .iter()
        .filter(|item| item.kind() == DeclarationItemKind::Import)
        .collect::<Vec<_>>();
    assert_eq!(imports.len(), 3);
    let requests = facts.requests().collect::<Vec<_>>();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].specifier(), "./value");
    assert_eq!(requests[0].role(), DeclarationRequestRole::ImportValue);
    assert_eq!(requests[1].specifier(), "./model");
    assert_eq!(requests[1].role(), DeclarationRequestRole::ImportType);
}

#[test]
fn export_assignment_is_a_parser_owned_declaration_fact() {
    let facts = parse_declaration_facts(
        "const api = { version: '1' }; export = api;",
        SourceType::TypeScript,
    )
    .unwrap();
    assert!(facts.items().iter().any(|item| {
        item.kind() == DeclarationItemKind::Variable
            && item.template().starts_with("declare const api:")
    }));
    let assignment = facts
        .items()
        .iter()
        .find(|item| item.kind() == DeclarationItemKind::Ambient)
        .unwrap();
    assert_eq!(assignment.template(), "export = api;");
    assert_eq!(assignment.ambient_template(), "export = api;");

    validate_declaration_module_allow_any(
        "declare namespace Api { interface Value { ok: true; } } export = Api.Value;",
        SourceType::TypeScript,
    )
    .unwrap();
    for invalid in ["export = run();", "export = { value: true };"] {
        assert!(
            parse_declaration_facts(invalid, SourceType::TypeScript).is_err(),
            "invalid export assignment unexpectedly produced facts: {invalid}"
        );
        assert!(
            validate_declaration_module_allow_any(invalid, SourceType::TypeScript).is_err(),
            "invalid export assignment unexpectedly validated: {invalid}"
        );
    }
}

#[test]
fn request_facts_ignore_attribute_and_export_name_literals() {
    let facts = parse_declaration_facts(
            "import type from './value.js' with { type: 'json' }; export default type; export { 'source-name' as 'public-name' } from \"./dep.js\" with { type: 'json' };",
            SourceType::TypeScript,
        )
        .unwrap();
    let requests = facts.requests().collect::<Vec<_>>();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].specifier(), "./value.js");
    assert_eq!(requests[0].role(), DeclarationRequestRole::ImportValue);
    assert_eq!(requests[1].specifier(), "./dep.js");
    assert_eq!(requests[1].role(), DeclarationRequestRole::ExportValue);
}

#[test]
fn request_facts_expose_cooked_value_and_exact_quoted_span() {
    let source =
        r#"import type { Value } from './de\u0070.js'; export interface Public { value: Value; }"#;
    let facts = parse_declaration_facts(source, SourceType::TypeScript).unwrap();
    let request = facts.requests().next().unwrap();
    assert_eq!(request.specifier(), "./dep.js");
    let item = &facts.items()[0];
    assert_eq!(
        &item.template()[request.template_range()],
        r#"'./de\u0070.js'"#
    );
}

#[test]
fn declaration_imports_are_selected_by_parser_owned_type_references() {
    let facts = parse_declaration_facts(
        r#"
                import './runtime.scss';
                import logo from './logo.png';
                import styles from './styles.scss';
                import { Model } from './model.js';
                import type { Token } from './token.js';
                const runtimeImage = logo;
                export interface Public { model: Model; styles: string; token?: Token; }
                export type Extra = import('./extra.js').Value;
                export { Shared } from './shared.js';
            "#,
        SourceType::TypeScript,
    )
    .unwrap();

    let imports = facts
        .items()
        .iter()
        .filter(|item| item.kind() == DeclarationItemKind::Import)
        .collect::<Vec<_>>();
    assert_eq!(imports.len(), 3);
    assert!(imports.iter().any(|item| {
        item.template().contains("runtime.scss")
            && item.import_usage() == Some(DeclarationImportUsage::RuntimeSideEffect)
    }));
    assert!(imports.iter().any(|item| {
        item.template().contains("./model.js")
            && item.import_usage() == Some(DeclarationImportUsage::ReferencedValue)
    }));
    assert!(imports.iter().any(|item| {
        item.template().contains("./token.js")
            && item.import_usage() == Some(DeclarationImportUsage::TypeOnly)
    }));
    assert!(!facts.items().iter().any(|item| {
        item.template().contains("logo.png") || item.template().contains("styles.scss")
    }));
    assert!(
        facts
            .requests()
            .any(|request| request.specifier() == "./extra.js")
    );
    assert!(
        facts
            .requests()
            .any(|request| request.specifier() == "./shared.js")
    );
}

#[test]
fn type_export_alias_does_not_retain_an_import_matching_only_the_public_name() {
    let facts = parse_declaration_facts(
            "import type { Foo } from './foo.js'; import type { Public } from './public.js'; export type { Foo as Public };",
            SourceType::TypeScript,
        )
        .unwrap();

    let imports = facts
        .items()
        .iter()
        .filter(|item| item.kind() == DeclarationItemKind::Import)
        .map(DeclarationItemFact::template)
        .collect::<Vec<_>>();
    assert!(imports.iter().any(|item| item.contains("./foo.js")));
    assert!(!imports.iter().any(|item| item.contains("./public.js")));
}

#[test]
fn generic_type_bindings_shadow_same_named_imports() {
    let facts = parse_declaration_facts(
        r#"
                import { T } from './shadowed.js';
                import { FunctionValue } from './shadowed-function.js';
                import { ClassValue } from './shadowed-class.js';
                import { ArrowValue } from './shadowed-arrow.js';
                import { Model } from './model.js';
                export type Box<T> = T;
                export function identity<FunctionValue>(value: FunctionValue): FunctionValue {
                    return value;
                }
                export class Store<ClassValue> { value: ClassValue; }
                export const arrow = <ArrowValue,>(value: ArrowValue): ArrowValue => value;
                export interface Public<Value> { model: Model; value: Value; }
            "#,
        SourceType::TypeScript,
    )
    .unwrap();

    assert!(!facts.items().iter().any(|item| {
        item.kind() == DeclarationItemKind::Import && item.template().contains("./shadowed")
    }));
    assert!(facts.items().iter().any(|item| {
        item.kind() == DeclarationItemKind::Import
            && item.template().contains("./model.js")
            && item.import_usage() == Some(DeclarationImportUsage::ReferencedValue)
    }));
}

#[test]
fn type_and_value_namespaces_and_local_type_bindings_are_distinct() {
    let facts = parse_declaration_facts(
            r#"
                import { ValueQuery } from './value-query.js';
                import { LocalInfer } from './local-infer.js';
                import { PatternInfer } from './pattern-infer.js';
                import { FalseInfer } from './false-infer.js';
                import { LocalKey } from './local-key.js';
                import { ConstraintKey } from './constraint-key.js';
                import { AfterKey } from './after-key.js';
                import { ParameterValue } from './parameter-value.js';
                import { SignatureValue } from './signature-value.js';
                import { ArrowSignatureValue } from './arrow-signature-value.js';
                import { AsyncArrowValue } from './async-arrow-value.js';
                import { SingleArrowValue } from './single-arrow-value.js';
                import { AsyncSingleArrowValue } from './async-single-arrow-value.js';
                import { AfterArrowValue } from './after-arrow-value.js';
                import type { ForwardType } from './forward-type.js';
                import { type InlineForward } from './inline-forward.js';
                export type Query<ValueQuery> = typeof ValueQuery;
                export type Local<T> = T extends infer LocalInfer ? LocalInfer : never;
                export type Pattern<T> = T extends [infer PatternInfer, PatternInfer] ? never : never;
                export type FalseBranch<T> = T extends infer FalseInfer ? never : FalseInfer;
                export type Mapped<Keys> = { [LocalKey in Keys as LocalKey]: LocalKey };
                export type Constraint = { [ConstraintKey in ConstraintKey]: never };
                export type After<Keys> = { [AfterKey in Keys]: never } | AfterKey;
                export declare function inspect(first: typeof ParameterValue, ParameterValue: string): typeof ParameterValue;
                export declare function forward<T extends ForwardType, ForwardType>(): void;
                export type InlineShadow<InlineForward> = InlineForward;
                export type Callback = (first: typeof SignatureValue, SignatureValue: string) => typeof SignatureValue;
                export const callback = (first: typeof ArrowSignatureValue, ArrowSignatureValue: string): typeof ArrowSignatureValue => ArrowSignatureValue;
                export const asyncCallback = async <T,>(first: typeof AsyncArrowValue, { value: AsyncArrowValue }: { value: string }): Promise<typeof AsyncArrowValue> => AsyncArrowValue;
                export const single: (value: string) => string = SingleArrowValue => (null as typeof SingleArrowValue);
                export const asyncSingle: (value: string) => Promise<string> = async AsyncSingleArrowValue => (null as typeof AsyncSingleArrowValue);
                export type AfterArrow = typeof AfterArrowValue;
            "#,
            SourceType::TypeScript,
        )
        .unwrap();

    let retained_imports = facts
        .items()
        .iter()
        .filter(|item| item.kind() == DeclarationItemKind::Import)
        .map(DeclarationItemFact::template)
        .collect::<Vec<_>>();
    for retained in [
        "value-query.js",
        "pattern-infer.js",
        "false-infer.js",
        "constraint-key.js",
        "after-key.js",
        "after-arrow-value.js",
    ] {
        assert!(
            retained_imports.iter().any(|item| item.contains(retained)),
            "missing external namespace reference {retained}: {retained_imports:?}"
        );
    }
    for shadowed in [
        "local-infer.js",
        "local-key.js",
        "parameter-value.js",
        "signature-value.js",
        "arrow-signature-value.js",
        "async-arrow-value.js",
        "single-arrow-value.js",
        "async-single-arrow-value.js",
        "forward-type.js",
        "inline-forward.js",
    ] {
        assert!(
            !retained_imports.iter().any(|item| item.contains(shadowed)),
            "retained locally shadowed reference {shadowed}: {retained_imports:?}"
        );
    }
}

#[test]
fn strict_declaration_validation_rejects_runtime_statements() {
    let error = validate_declaration_module("run();", SourceType::TypeScript).unwrap_err();
    assert!(error.message().contains("executable top-level"));
}

#[test]
fn implementation_functions_and_public_values_have_typed_templates() {
    let facts = parse_declaration_facts(
        r#"
                function overloaded(value: string): string;
                function overloaded(value: number): number;
                function overloaded(value: string | number): string | number { return value; }
                export const scalar = 1e-6;
                export const tuple = ['a', 'b'] as const;
                export const tokens = { color: 'red', nested: { gap: 4 } };
                export const render = ({ title }: { title: string }) => <span>{title}</span>;
            "#,
        SourceType::Tsx,
    )
    .unwrap();
    let templates = facts
        .items()
        .iter()
        .map(DeclarationItemFact::template)
        .collect::<Vec<_>>();
    assert!(templates.contains(&"declare function overloaded(value: string): string;"));
    assert!(templates.contains(&"declare function overloaded(value: number): number;"));
    assert!(
        !templates
            .iter()
            .any(|item| item.contains("string | number)"))
    );
    assert!(templates.contains(&"export declare const scalar: 1e-6;"));
    assert!(templates.contains(&"export declare const tuple: readonly ['a', 'b'];"));
    assert!(templates.contains(&
            "export declare const tokens: { readonly color: string; readonly nested: { readonly gap: number; }; };"
        ));
    assert!(templates.contains(&
            "export declare const render: ({ title }: { title: string }) => import(\"@crab-dev/aot-dom\").JSX.Element;"
        ));
}

#[test]
fn overload_suppression_is_scoped_to_the_current_parser_item_stream() {
    let facts = parse_declaration_facts(
        r#"
                namespace Nested {
                    export function load(value: string): string;
                    export function load(value: string): string { return value; }
                }
                export function load(value: number): number { return value; }
            "#,
        SourceType::TypeScript,
    )
    .unwrap_err();
    assert!(
        facts
            .message()
            .contains("declaration functions must not have implementations")
    );

    let facts = parse_declaration_facts(
        r#"
                declare namespace Nested { export function load(value: string): string; }
                export function load(value: number): number { return value; }
            "#,
        SourceType::TypeScript,
    )
    .unwrap();
    assert!(facts.items().iter().any(|item| {
        item.kind() == DeclarationItemKind::Function
            && item.template() == "export function load(value: number): number;"
    }));
}

#[test]
fn implementation_parameter_initializers_are_removed_from_declaration_templates() {
    let facts = parse_declaration_facts(
        r#"
                export function value(
                    input: number = 1,
                    { name = "default" }: { name?: string } = {},
                ): number { return input; }
                export function overloaded(input: number = 1): number;
                export const callback = (input: number = 1): number => input;
                export class Box {
                    method(input: number = 1): number { return input; }
                    constructor(input: number = 1) { this.value = input; }
                    value: number;
                }
            "#,
        SourceType::TypeScript,
    )
    .unwrap();
    let templates = facts
        .items()
        .iter()
        .map(DeclarationItemFact::template)
        .collect::<Vec<_>>();
    assert!(templates.contains(&"export function value(\n                    input: number,\n                    { name }: { name?: string },\n                ): number;"));
    assert!(templates.contains(&"export declare const callback: (input: number) => number;"));
    assert!(templates.contains(&"export declare function overloaded(input: number): number;"));
    let class = templates
        .iter()
        .find(|template| template.starts_with("export class Box"))
        .expect("class declaration template");
    assert!(class.contains("method(input: number): number;"));
    assert!(class.contains("constructor(input: number);"));
    assert!(!templates.iter().any(|template| template.contains("= 1")));
    assert!(
        !templates
            .iter()
            .any(|template| template.contains("= \"default\""))
    );
}

#[test]
fn class_members_are_projected_from_parser_owned_boundaries() {
    let facts = parse_declaration_facts(
        r#"
                export default class Service<T> implements Disposable {
                    readonly value: T = createValue();
                    method(input: T): import('./types').Result { return use(input); }
                    overloaded(input: string): string;
                    overloaded(input: number): number;
                    overloaded(input: string | number): string | number { return input; }
                    [key: string]: unknown;
                }
            "#,
        SourceType::TypeScript,
    )
    .unwrap();
    let class = facts
        .items()
        .iter()
        .find(|item| item.kind() == DeclarationItemKind::Class)
        .unwrap();
    assert!(
        class
            .template()
            .starts_with("export default class Service<T>")
    );
    assert!(class.template().contains("readonly value: T;"));
    assert!(
        class
            .template()
            .contains("method(input: T): import('./types').Result;")
    );
    assert_eq!(class.template().matches("overloaded(").count(), 2);
    assert!(class.template().contains("[key: string]: unknown;"));
    assert!(!class.template().contains("createValue"));
    assert!(!class.template().contains("return use"));
    assert_eq!(class.requests().len(), 1);
}

#[test]
fn strict_class_signatures_pass_but_implementations_fail() {
    validate_declaration_module(
        "export class Valid { value: string; method(input: string): void; }",
        SourceType::TypeScript,
    )
    .unwrap();
    let error = validate_declaration_module(
        "export class Invalid { method(input: string): void {} }",
        SourceType::TypeScript,
    )
    .unwrap_err();
    assert!(error.message().contains("must not have implementations"));
}

#[test]
fn declared_items_have_standalone_and_ambient_templates() {
    let facts = validate_declaration_module(
        r#"
                export declare function load(value: string): import('./types').Result;
                export declare class Client { request(): Promise<void>; }
                export declare const version: string;
                declare function helper(): void;
            "#,
        SourceType::TypeScript,
    )
    .unwrap();
    let templates = facts
        .items()
        .iter()
        .map(|item| (item.template(), item.ambient_template()))
        .collect::<Vec<_>>();
    assert!(templates.contains(&(
        "export declare function load(value: string): import('./types').Result;",
        "export function load(value: string): import('./types').Result;"
    )));
    assert!(templates.contains(&(
        "export declare class Client {\n  request(): Promise<void>;\n}",
        "export class Client {\n  request(): Promise<void>;\n}"
    )));
    assert!(templates.contains(&(
        "export declare const version: string;",
        "export const version: string;"
    )));
    assert!(templates.contains(&(
        "declare function helper(): void;",
        "function helper(): void;"
    )));
    let load = facts
        .items()
        .iter()
        .find(|item| item.name() == Some("load"))
        .unwrap();
    assert!(load.has_declare_modifier());
    assert_eq!(load.requests().len(), 1);
    assert_eq!(load.ambient_requests().len(), 1);
    assert_ne!(
        load.requests()[0].template_range(),
        load.ambient_requests()[0].template_range()
    );
}

#[test]
fn declaration_containers_have_distinct_standalone_and_ambient_templates() {
    let facts = validate_declaration_module(
            "declare namespace Types { interface Value { ok: true; } } declare enum Mode { One } declare global { interface Window { ready: true; } }",
            SourceType::TypeScript,
        )
        .unwrap();
    let namespace = facts
        .items()
        .iter()
        .find(|item| item.kind() == DeclarationItemKind::Namespace)
        .unwrap();
    assert!(namespace.template().starts_with("declare namespace Types"));
    assert!(namespace.ambient_template().starts_with("namespace Types"));
    let enumeration = facts
        .items()
        .iter()
        .find(|item| item.kind() == DeclarationItemKind::Enum)
        .unwrap();
    assert!(enumeration.template().starts_with("declare enum Mode"));
    assert!(enumeration.ambient_template().starts_with("enum Mode"));
    let global = facts
        .items()
        .iter()
        .find(|item| item.kind() == DeclarationItemKind::Ambient)
        .unwrap();
    assert!(global.template().starts_with("declare global"));
    assert!(global.ambient_template().starts_with("global"));
}

#[test]
fn strict_allow_any_returns_policy_fact_without_reparsing() {
    let facts = validate_declaration_module_allow_any(
        "export interface Public { value: any; }",
        SourceType::TypeScript,
    )
    .unwrap();
    assert!(facts.contains_forbidden_any());
    assert!(
        validate_declaration_module(
            "export interface Public { value: any; }",
            SourceType::TypeScript,
        )
        .is_err()
    );
    assert!(
        validate_declaration_module_allow_any(
            "export const invalid: string = run();",
            SourceType::TypeScript,
        )
        .is_err()
    );

    let implicit_any = validate_declaration_module_allow_any(
            "export interface Unsafe { value; method(input); (input); new (input); } export function load(input);",
            SourceType::TypeScript,
        )
        .unwrap();
    assert!(implicit_any.contains_forbidden_any());
    assert!(
            validate_declaration_module(
                "export interface Unsafe { value; method(input); (input); new (input); } export function load(input);",
                SourceType::TypeScript,
            )
            .is_err()
        );
    let explicit = validate_declaration_module_allow_any(
            "export interface Safe { value: string; method(input: string): void; (input: string): number; new (input: string): Safe; set current(input: string); }",
            SourceType::TypeScript,
        )
        .unwrap();
    assert!(!explicit.contains_forbidden_any());
}

#[test]
fn strict_validation_rejects_unclosed_type_and_class_delimiters() {
    for source in [
        "export interface Broken { value: string;",
        "export type Broken = [string, number;",
        "export type Broken = import('./types';",
        "export class Broken { value: string;",
    ] {
        assert!(
            validate_declaration_module_allow_any(source, SourceType::TypeScript).is_err(),
            "unclosed declaration unexpectedly validated: {source}"
        );
    }

    validate_declaration_module_allow_any(
            "export interface Closed { value: string; } export type Pair = [string, number]; export type Imported = import('./types').Value; export class Complete { value: string; }",
            SourceType::TypeScript,
        )
        .unwrap();
}

#[test]
fn strict_validation_rejects_missing_required_declaration_tokens() {
    for source in [
        "export interface {}",
        "export interface MissingBody",
        "export type = string;",
        "export type MissingEquals string;",
        "export type Empty = ;",
        "export function (): void;",
        "export const : string;",
        "export type EmptyParameters<> = string;",
        "export type MissingParameter<,> = string;",
        "export type ParameterHole<T,, U> = string;",
        "export type EmptyArguments = Array<>;",
        "export type ArgumentHole = Map<string,, number>;",
        "export type MissingInfer<T> = T extends infer ? string : number;",
        "export type ExecutableImport = import(run()).Value;",
        "export type MissingNegativeLiteral = -;",
        "export type InvalidConst<const T> = T;",
        "export type OptionalIndex = { [key: string]?: boolean };",
        "export type ParameterProperty = (public value: string) => void;",
        "export type InvalidReadonlyRemoval = { -readonly value: string };",
        "export interface InvalidReadonlyAddition { +readonly value: string; }",
        "type Keys = 'key'; export type MixedMapped<T> = { [Key in Keys]: T; extra: string };",
        "type Keys = 'key'; export interface MappedInterface { [Key in Keys]: string; }",
    ] {
        assert!(
            validate_declaration_module_allow_any(source, SourceType::TypeScript).is_err(),
            "incomplete declaration unexpectedly validated: {source}"
        );
    }

    validate_declaration_module_allow_any(
            "export interface Consumer<in Input> { consume(value: Input): void; destructure({ value }: { value: Input }): void; } export interface Producer<out Output> { produce(): Output; } export declare function tuple<const Values extends readonly unknown[]>(values: Values): Values; export declare class Box<const Value> { constructor(public value: Value); map<const Output>(value: Output): Output; } export type Imported = import('pkg', { with: { 'resolution-mode': 'import' } }).Value; export type Negative = -1n; export type Destructured = ({ value }: { value: string }) => void;",
            SourceType::TypeScript,
        )
        .unwrap();
}

#[test]
fn strict_validation_rejects_balanced_invalid_type_members() {
    for source in [
        "export interface Broken { value: string = run(); }",
        "export interface Broken { load(): void { run(); } }",
        "export type Broken = { value: string = run(); };",
        "export type Broken = { load(): void { run(); } };",
        "export type Broken = { [key = run()]: string };",
        "export type Broken = [value: string = run()];",
        "export type Broken = Value[lookup()];",
    ] {
        assert!(
            validate_declaration_module_allow_any(source, SourceType::TypeScript).is_err(),
            "balanced invalid declaration unexpectedly validated: {source}"
        );
    }
}

#[test]
fn strict_validation_accepts_structured_type_members() {
    validate_declaration_module_allow_any(
        r#"
                export interface Valid<Value> {
                    readonly value?: Value;
                    readonly?: string;
                    readonly?(): void;
                    1n: string;
                    map<Output = Value>(input: Value, ...rest: readonly Value[]): Output;
                    (input: Value): Value;
                    new (input: Value): Valid<Value>;
                    [key: string]: Value;
                }
                export type Accessors<Value> = {
                    +readonly [Key in keyof Value as `get${Capitalize<string & Key>}`]-?:
                        (value: Value[Key]) => Value[Key];
                };
                export type Values<Value> = [head: Value, optional?: string, ...rest: number[]];
            "#,
        SourceType::TypeScript,
    )
    .unwrap();
}

#[test]
fn local_annotated_values_are_kept_for_exported_type_references() {
    let facts = parse_declaration_facts(
        "const internal: unique symbol = Symbol(); export type Public = typeof internal;",
        SourceType::TypeScript,
    )
    .unwrap();
    assert!(facts.items().iter().any(|item| {
        item.kind() == DeclarationItemKind::Variable
            && item.template() == "declare const internal: unique symbol;"
    }));
}

#[test]
fn strict_validation_reaches_ambient_container_members() {
    validate_declaration_module(
        "declare namespace Safe { const value: string; function load(): void; }",
        SourceType::TypeScript,
    )
    .unwrap();

    let error = validate_declaration_module(
        "declare namespace Unsafe { const value: string = run(); }",
        SourceType::TypeScript,
    )
    .unwrap_err();
    assert!(error.message().contains("must not have initializers"));

    let error = validate_declaration_module(
        "declare module 'remote' { function load(): void { run(); } }",
        SourceType::TypeScript,
    )
    .unwrap_err();
    assert!(error.message().contains("must not have implementations"));

    let error = validate_declaration_module(
        "declare global { const value: string = run(); }",
        SourceType::TypeScript,
    )
    .unwrap_err();
    assert!(error.message().contains("must not have initializers"));
}

#[test]
fn ambient_exports_accept_uninitialized_constants_only_in_declaration_bodies() {
    let source =
        "export const resolvedValue: string;\nexport function loadLazyValue(): Promise<string>;";
    let ts = SourceType::TypeScript;
    validate_declaration_module(source, ts).unwrap();
    validate_declaration_module_allow_any(source, ts).unwrap();
    assert!(parse_declaration_facts(source, ts).is_err());
    assert!(crate::parse(source, &Interner::new(), ts).has_errors());
    assert!(validate_declaration_module("export const value: number = compute();", ts).is_err());
}
