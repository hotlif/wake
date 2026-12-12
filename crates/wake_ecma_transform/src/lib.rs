//! wake_ecma_transform — ECMAScript 目标环境与转换计划。
//!
//! Browserslist 的查询和配置发现属于边缘层；本 crate 只接收稳定、已排序的浏览器目标，
//! 再把它们编译成与具体 pass 对应的 [`FeatureSet`]。这样编译核心不依赖 browserslist
//! 数据库，目标集合和兼容矩阵版本也可直接进入缓存键。

mod bindings;
mod destructuring_assignment;
mod for_of;
mod jsx;
mod optional_chain;
mod spread;

use bindings::undefined_fallback;
pub use bindings::{
    binding_pattern_needs_lowering, complex_parameter_temporary_count,
    complex_parameter_temporary_count_for_features, complex_parameters_need_iterator_helper,
    destructuring_temporary_count, lower_complex_parameters, lower_variable_destructuring,
    parameter_lowering_has_body_binding_conflict, pattern_has_object_rest,
};
pub use destructuring_assignment::{
    assignment_target_has_object_rest, destructuring_assignment_needs_lowering,
    destructuring_assignment_temporary_count, is_destructuring_assignment_target,
    lower_destructuring_assignment,
};
use destructuring_assignment::{require_object_coercible_check, to_property_key, to_string_key};
pub use for_of::{for_of_needs_lowering, lower_for_of};
pub use jsx::{
    AutomaticJsxBinding, AutomaticJsxCall, AutomaticJsxCallKind, AutomaticJsxRuntime,
    AutomaticJsxUsage, lower_automatic_jsx_call,
};
pub use optional_chain::{
    OptionalChainMode, has_call_spread, has_optional_chain, lower_optional_chain,
    lower_parenthesized_optional_callee,
};
pub use spread::{lower_array_spread, lower_call_spread, lower_new_spread, lower_object_spread};
use spread::{spread_arguments_array, to_array};

use std::{cmp::Ordering, fmt};

use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::{
    AVec, ArrowBody, ArrowFunction, AssignmentExpression, AssignmentOperator, BinaryExpression,
    BinaryOperator, CallExpression, ConditionalExpression, Expression, ExpressionStatement,
    Function, FunctionBody, Ident, IfStatement, LogicalExpression, LogicalOperator,
    MemberExpression, MemberProperty, Pattern, PropertyKey, ReturnStatement, SequenceExpression,
    Statement, StringLiteral, TemplateLiteral, UnaryExpression, UnaryOperator, VarKind,
    VariableDeclaration, VariableDeclarator, Visit,
};

/// 兼容矩阵版本。任何最低版本或判定规则变化都必须递增。
pub const COMPAT_DATA_VERSION: u32 = 3;

/// Wake 零配置和直接 API 使用的现代浏览器基线。
///
/// 边缘层仍可传入更旧或更广的 Browserslist 结果；这组最低版本只定义默认行为。
pub const MODERN_BROWSER_BASELINE: [(&str, &str); 5] = [
    ("chrome", "120"),
    ("edge", "120"),
    ("firefox", "121"),
    ("safari", "17.2"),
    ("ios", "17.2"),
];

/// 一个规范化 Browserslist 结果。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BrowserTarget {
    pub name: String,
    pub version: String,
}

impl BrowserTarget {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        let name = name.into().trim().to_ascii_lowercase();
        Self {
            name: match name.as_str() {
                "ios" | "ios_saf" | "ios-saf" | "ios safari" | "ios_safari" => "ios".to_string(),
                _ => name,
            },
            version: version.into().trim().to_ascii_lowercase(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BrowserVersion {
    major: u32,
    minor: u32,
    patch: u32,
}

impl BrowserVersion {
    const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parse the conservative lower endpoint returned by Browserslist.
    ///
    /// Browserslist can return ranges such as `15.2-15.3`; feature support must be valid for the
    /// oldest version in that range. Moving labels such as Safari Technology Preview remain
    /// unknown and therefore take the conservative compatibility path.
    fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let lower = raw.split('-').next()?;
        let mut components = lower.split('.');
        let major = components.next()?.parse().ok()?;
        let minor = components
            .next()
            .map(str::parse)
            .transpose()
            .ok()?
            .unwrap_or(0);
        let patch = components
            .next()
            .map(str::parse)
            .transpose()
            .ok()?
            .unwrap_or(0);
        if components.next().is_some() {
            return None;
        }
        Some(Self::new(major, minor, patch))
    }
}

/// 由目标浏览器决定的独立语法转换。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum EcmaFeature {
    ArrowFunction = 0,
    TemplateLiteral = 1,
    ShorthandProperties = 2,
    FunctionParameters = 3,
    ExponentiationOperator = 4,
    AsyncAwait = 5,
    ObjectRestSpread = 6,
    OptionalCatchBinding = 7,
    OptionalChaining = 8,
    NullishCoalescing = 9,
    LogicalAssignment = 10,
    ClassFields = 11,
    PrivateFields = 12,
    ClassStaticBlock = 13,
    Spread = 14,
    Destructuring = 15,
    ForOf = 16,
}

impl EcmaFeature {
    pub const ALL: [Self; 17] = [
        Self::ArrowFunction,
        Self::TemplateLiteral,
        Self::ShorthandProperties,
        Self::FunctionParameters,
        Self::ExponentiationOperator,
        Self::AsyncAwait,
        Self::ObjectRestSpread,
        Self::OptionalCatchBinding,
        Self::OptionalChaining,
        Self::NullishCoalescing,
        Self::LogicalAssignment,
        Self::ClassFields,
        Self::PrivateFields,
        Self::ClassStaticBlock,
        Self::Spread,
        Self::Destructuring,
        Self::ForOf,
    ];

    pub const fn babel_plugin(self) -> &'static str {
        match self {
            Self::ArrowFunction => "transform-arrow-functions",
            Self::TemplateLiteral => "transform-template-literals",
            Self::ShorthandProperties => "transform-shorthand-properties",
            Self::FunctionParameters => "transform-parameters",
            Self::ExponentiationOperator => "transform-exponentiation-operator",
            Self::AsyncAwait => "transform-async-to-generator",
            Self::ObjectRestSpread => "transform-object-rest-spread",
            Self::OptionalCatchBinding => "transform-optional-catch-binding",
            Self::OptionalChaining => "transform-optional-chaining",
            Self::NullishCoalescing => "transform-nullish-coalescing-operator",
            Self::LogicalAssignment => "transform-logical-assignment-operators",
            Self::ClassFields => "transform-class-properties",
            Self::PrivateFields => "transform-private-methods",
            Self::ClassStaticBlock => "transform-class-static-block",
            Self::Spread => "transform-spread",
            Self::Destructuring => "transform-destructuring",
            Self::ForOf => "transform-for-of",
        }
    }

    pub fn from_babel_plugin(name: &str) -> Option<Self> {
        let name = name
            .strip_prefix("@babel/plugin-")
            .or_else(|| name.strip_prefix("plugin-"))
            .unwrap_or(name);
        Self::ALL
            .into_iter()
            .find(|feature| feature.babel_plugin() == name)
    }
}

fn member<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    object: Expression<'a>,
    property: &str,
) -> Expression<'a> {
    Expression::Member(arena.alloc(MemberExpression {
        span,
        object,
        property: MemberProperty::Ident(Ident::new(span, interner.intern(property))),
        optional: false,
    }))
}

/// 紧凑、可复制的 pass 开关集合。
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct FeatureSet(u64);

impl FeatureSet {
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn insert(&mut self, feature: EcmaFeature) {
        self.0 |= 1 << feature as u8;
    }

    pub const fn contains(self, feature: EcmaFeature) -> bool {
        self.0 & (1 << feature as u8) != 0
    }

    pub const fn remove(&mut self, feature: EcmaFeature) {
        self.0 &= !(1 << feature as u8);
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub fn iter(self) -> impl Iterator<Item = EcmaFeature> {
        EcmaFeature::ALL
            .into_iter()
            .filter(move |feature| self.contains(*feature))
    }
}

impl fmt::Debug for FeatureSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

/// 编译核心使用的稳定目标环境。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TargetEnv {
    targets: Vec<BrowserTarget>,
    required: FeatureSet,
}

impl Default for TargetEnv {
    fn default() -> Self {
        Self::baseline()
    }
}

/// TypeScript 转换口径。类型语法由 parser 消费，值空间 lowering 由统一管线负责。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TypeScriptOptions {
    pub enabled: bool,
    /// 与 tsc/Babel 一致，仅移除类型导入；值导入仍参与模块图。
    pub only_remove_type_imports: bool,
}

/// AOT DOM JSX automatic runtime 口径。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AotDomOptions {
    pub enabled: bool,
    pub development: bool,
    pub import_source: String,
}

impl Default for AotDomOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            development: false,
            import_source: "@crab-dev/aot-dom".to_string(),
        }
    }
}

/// 一次模块转换的统一配置。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TransformOptions {
    pub target: TargetEnv,
    pub typescript: TypeScriptOptions,
    pub aot_dom: AotDomOptions,
}

impl TransformOptions {
    /// 稳定配置指纹；组合目标、TS 和 JSX 选项，供 parse/transform 任务键使用。
    pub fn fingerprint(&self) -> u64 {
        let mut hash = self.target.fingerprint();
        for byte in [
            u8::from(self.typescript.enabled),
            u8::from(self.typescript.only_remove_type_imports),
            u8::from(self.aot_dom.enabled),
            u8::from(self.aot_dom.development),
        ]
        .into_iter()
        .chain(self.aot_dom.import_source.bytes())
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }
}

/// parser 构建节点时调用的 lowering 原语。
///
/// 该入口位于 transform crate，parser 只负责确定语法结构。返回值仍分配在同一个 arena，
/// 因而在 `ModuleAst` 冻结前完成，不需要破坏 holder 的只读不变量。
pub fn lower_binary<'a>(
    arena: &'a Bump,
    interner: &Interner,
    features: FeatureSet,
    span: Span,
    operator: BinaryOperator,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    if operator != BinaryOperator::Exp || !features.contains(EcmaFeature::ExponentiationOperator) {
        return Expression::Binary(arena.alloc(BinaryExpression {
            span,
            operator,
            left,
            right,
        }));
    }

    // `a ** b` → `Math.pow(a, b)`；左右操作数的求值次数和顺序保持不变。
    let math = Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("Math"))));
    let callee = Expression::Member(arena.alloc(MemberExpression {
        span,
        object: math,
        property: MemberProperty::Ident(Ident::new(span, interner.intern("pow"))),
        optional: false,
    }));
    let mut arguments = AVec::with_capacity_in(2, arena);
    arguments.push(left);
    arguments.push(right);
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee,
        arguments,
        optional: false,
    }))
}

/// Lower assignment operators while preserving the single reference evaluation required by
/// compound and logical assignments.
///
/// Complex member targets require parser-owned temporaries in the current execution scope. When
/// no such scope is available (parameter defaults, class initializers, cover grammar and async
/// arrows), the original syntax is retained instead of leaking a binding into an outer scope.
pub fn lower_assignment<'a>(
    arena: &'a Bump,
    interner: &Interner,
    temps: Option<[Atom; 3]>,
    features: FeatureSet,
    span: Span,
    operator: AssignmentOperator,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    if operator == AssignmentOperator::Exp
        && features.contains(EcmaFeature::ExponentiationOperator)
        && matches!(left, Expression::Identifier(_))
    {
        let pow = lower_binary(
            arena,
            interner,
            features,
            span,
            BinaryOperator::Exp,
            left,
            right,
        );
        return assign(arena, span, left, pow);
    }

    if features.contains(EcmaFeature::LogicalAssignment)
        && matches!(left, Expression::Identifier(_))
    {
        match operator {
            AssignmentOperator::And | AssignmentOperator::Or => {
                let logical = if operator == AssignmentOperator::And {
                    LogicalOperator::And
                } else {
                    LogicalOperator::Or
                };
                return Expression::Logical(arena.alloc(LogicalExpression {
                    span,
                    operator: logical,
                    left,
                    right: assign(arena, span, left, right),
                }));
            }
            AssignmentOperator::Coalesce => {
                // `x ??= y` → `x !== null && x !== void 0 ? x : x = y`.
                let not_null = strict_not(arena, span, left, Expression::NullLiteral(span));
                let zero = Expression::NumberLiteral(
                    arena.alloc(wake_ecma_ast::NumberLiteral { span, value: 0.0 }),
                );
                let undefined = Expression::Unary(arena.alloc(UnaryExpression {
                    span,
                    operator: UnaryOperator::Void,
                    argument: zero,
                }));
                let not_undefined = strict_not(arena, span, left, undefined);
                let test = Expression::Logical(arena.alloc(LogicalExpression {
                    span,
                    operator: LogicalOperator::And,
                    left: not_null,
                    right: not_undefined,
                }));
                return Expression::Conditional(arena.alloc(ConditionalExpression {
                    span,
                    test,
                    consequent: left,
                    alternate: assign(arena, span, left, right),
                }));
            }
            _ => {}
        }
    }

    if let Expression::Member(member) = left {
        let needs_exponentiation = operator == AssignmentOperator::Exp
            && features.contains(EcmaFeature::ExponentiationOperator);
        let needs_logical = matches!(
            operator,
            AssignmentOperator::And | AssignmentOperator::Or | AssignmentOperator::Coalesce
        ) && features.contains(EcmaFeature::LogicalAssignment);
        if needs_exponentiation || needs_logical {
            let Some([receiver_temp, key_temp, value_temp]) = temps else {
                return Expression::Assignment(arena.alloc(AssignmentExpression {
                    span,
                    operator,
                    left,
                    right,
                }));
            };
            return lower_member_assignment(
                arena,
                interner,
                receiver_temp,
                key_temp,
                value_temp,
                features,
                span,
                operator,
                member,
                right,
            );
        }
    }

    Expression::Assignment(arena.alloc(AssignmentExpression {
        span,
        operator,
        left,
        right,
    }))
}

pub fn assignment_needs_temporaries(
    features: FeatureSet,
    operator: AssignmentOperator,
    left: Expression<'_>,
) -> bool {
    if !features.contains(EcmaFeature::ExponentiationOperator)
        && !features.contains(EcmaFeature::LogicalAssignment)
    {
        return false;
    }

    if !matches!(left, Expression::Member(_)) {
        return false;
    }
    (operator == AssignmentOperator::Exp && features.contains(EcmaFeature::ExponentiationOperator))
        || (matches!(
            operator,
            AssignmentOperator::And | AssignmentOperator::Or | AssignmentOperator::Coalesce
        ) && features.contains(EcmaFeature::LogicalAssignment))
}

/// Lower an arrow expression for the selected target.
///
/// Synchronous arrows can become function expressions; lexical `this` is preserved with
/// `.bind(this)`, while arrows that reference lexical `arguments`, `super` or `new.target` are
/// retained until the scope-capture pass is available. Async arrows remain arrows. When async,
/// arrow and native parameter syntax are all supported, unsupported destructuring inside async
/// arrow parameters can still move into the body without emulating rest through lexical
/// `arguments`.
pub fn lower_arrow<'a>(
    arena: &'a Bump,
    interner: &Interner,
    iterator_helper: Atom,
    object_helper: Atom,
    parameter_temporaries: &[Atom],
    features: FeatureSet,
    arrow: &'a ArrowFunction<'a>,
) -> Expression<'a> {
    let lower_arrow_syntax = features.contains(EcmaFeature::ArrowFunction);
    let lower_binding_parameters = arrow
        .params
        .iter()
        .copied()
        .any(|param| binding_pattern_needs_lowering(features, param));
    let lower_parameters =
        features.contains(EcmaFeature::FunctionParameters) || lower_binding_parameters;
    if arrow.is_async
        && (lower_arrow_syntax
            || features.contains(EcmaFeature::AsyncAwait)
            || features.contains(EcmaFeature::FunctionParameters)
            || !lower_binding_parameters)
    {
        return Expression::Arrow(arrow);
    }
    if !lower_arrow_syntax && !lower_parameters {
        return Expression::Arrow(arrow);
    }

    let arguments = interner.intern("arguments");
    let mut hazards = ArrowHazards {
        arguments,
        uses_this: false,
        unsupported: false,
    };
    // Arrow parameter initializers and computed binding keys execute in the same lexical
    // `this`/`arguments`/`super`/`new.target` environment as the body. Scanning only the body can
    // therefore turn a correct arrow into an observably different (or syntactically invalid)
    // ordinary function.
    for parameter in arrow.params.iter() {
        hazards.visit_pattern(parameter);
    }
    match arrow.body {
        ArrowBody::Block(body) => {
            for statement in body.statements.iter() {
                hazards.visit_statement(statement);
            }
        }
        ArrowBody::Expression(expression) => hazards.visit_expression(&expression),
    }
    if lower_arrow_syntax && hazards.unsupported {
        return Expression::Arrow(arrow);
    }

    let mut params = AVec::with_capacity_in(arrow.params.len(), arena);
    params.extend(arrow.params.iter().copied());
    let body = match arrow.body {
        ArrowBody::Block(body) => body,
        ArrowBody::Expression(expression) => {
            let mut statements = AVec::with_capacity_in(1, arena);
            statements.push(Statement::Return(arena.alloc(ReturnStatement {
                span: arrow.span,
                argument: Some(expression),
            })));
            arena.alloc(wake_ecma_ast::FunctionBody {
                span: arrow.span,
                statements,
                strict: false,
            })
        }
    };
    let function = arena.alloc(wake_ecma_ast::Function {
        span: arrow.span,
        id: None,
        params,
        body: Some(body),
        is_async: arrow.is_async,
        is_generator: false,
    });
    let function = lower_complex_parameters(
        arena,
        interner,
        iterator_helper,
        object_helper,
        features,
        function,
        parameter_temporaries,
    );
    if arrow.is_async || !lower_arrow_syntax {
        return Expression::Arrow(arena.alloc(ArrowFunction {
            span: arrow.span,
            params: {
                let mut params = AVec::with_capacity_in(function.params.len(), arena);
                params.extend(function.params.iter().copied());
                params
            },
            body: ArrowBody::Block(function.body.expect("arrow lowering creates a body")),
            is_async: arrow.is_async,
        }));
    }
    let function = Expression::Function(function);
    if !hazards.uses_this {
        return function;
    }

    let bind = Expression::Member(arena.alloc(MemberExpression {
        span: arrow.span,
        object: function,
        property: MemberProperty::Ident(Ident::new(arrow.span, interner.intern("bind"))),
        optional: false,
    }));
    let mut arguments = AVec::with_capacity_in(1, arena);
    arguments.push(Expression::This(arrow.span));
    Expression::Call(arena.alloc(CallExpression {
        span: arrow.span,
        callee: bind,
        arguments,
        optional: false,
    }))
}

/// Lower an untagged template literal through `String#concat`, avoiding the numeric-addition
/// ambiguity of a naive `"" + expr + expr` rewrite.
pub fn lower_template<'a>(
    arena: &'a Bump,
    interner: &Interner,
    features: FeatureSet,
    template: &'a TemplateLiteral<'a>,
) -> Expression<'a> {
    if !features.contains(EcmaFeature::TemplateLiteral) {
        return Expression::TemplateLiteral(template);
    }
    let first = template.quasis.first().expect("template has one quasi");
    let first_value = first
        .cooked
        .unwrap_or_else(|| interner.intern_js_from_atom(first.raw));
    let base = Expression::StringLiteral(arena.alloc(StringLiteral {
        span: first.span,
        value: first_value,
    }));
    if template.expressions.is_empty() {
        return base;
    }
    let concat = Expression::Member(arena.alloc(MemberExpression {
        span: template.span,
        object: base,
        property: MemberProperty::Ident(Ident::new(template.span, interner.intern("concat"))),
        optional: false,
    }));
    let mut arguments = AVec::with_capacity_in(template.expressions.len() * 2, arena);
    for (index, expression) in template.expressions.iter().copied().enumerate() {
        arguments.push(expression);
        let quasi = template.quasis[index + 1];
        let value = quasi
            .cooked
            .unwrap_or_else(|| interner.intern_js_from_atom(quasi.raw));
        if !interner.resolve_js(value).is_empty() {
            arguments.push(Expression::StringLiteral(arena.alloc(StringLiteral {
                span: quasi.span,
                value,
            })));
        }
    }
    Expression::Call(arena.alloc(CallExpression {
        span: template.span,
        callee: concat,
        arguments,
        optional: false,
    }))
}

pub const fn lower_object_shorthand(features: FeatureSet) -> bool {
    features.contains(EcmaFeature::ShorthandProperties)
}

/// Returns whether an object method must keep method syntax because it reads lexical `super`.
///
/// Object methods carry a `[[HomeObject]]`; rewriting one to `key: function` would either change
/// the receiver used by `super.property` or emit invalid function syntax. Parameter defaults and
/// computed binding keys share the method's lexical `super`, as do nested arrows. A nested ordinary
/// function starts a new function boundary and is deliberately not attributed to the method.
pub fn object_method_uses_lexical_super(function: &Function<'_>) -> bool {
    let mut visitor = LexicalSuperVisitor { found: false };
    for parameter in function.params.iter() {
        visitor.visit_pattern(parameter);
    }
    if let Some(body) = function.body {
        for statement in body.statements.iter() {
            visitor.visit_statement(statement);
        }
    }
    visitor.found
}

pub fn lower_optional_catch_binding<'a>(
    arena: &'a Bump,
    temp: Atom,
    features: FeatureSet,
    param: Option<Pattern<'a>>,
    span: Span,
) -> Option<Pattern<'a>> {
    if param.is_none() && features.contains(EcmaFeature::OptionalCatchBinding) {
        Some(Pattern::Ident(arena.alloc(Ident::new(span, temp))))
    } else {
        param
    }
}

/// Lower simple default parameters and identifier rest parameters by rebuilding the function and
/// injecting initialization statements after its directive prologue.
pub fn lower_function_parameters<'a>(
    arena: &'a Bump,
    interner: &Interner,
    features: FeatureSet,
    function: &'a Function<'a>,
) -> &'a Function<'a> {
    if !features.contains(EcmaFeature::FunctionParameters) || function.body.is_none() {
        return function;
    }

    let mut params = AVec::with_capacity_in(function.params.len(), arena);
    let mut initializers = AVec::new_in(arena);
    for (index, param) in function.params.iter().copied().enumerate() {
        match param {
            Pattern::Assignment(assignment) => {
                let Pattern::Ident(ident) = assignment.left else {
                    params.push(param);
                    continue;
                };
                params.push(Pattern::Ident(ident));
                initializers.push(default_parameter_statement(
                    arena,
                    assignment.span,
                    ident,
                    assignment.right,
                ));
            }
            Pattern::Rest(rest) => {
                let Pattern::Ident(ident) = rest.argument else {
                    params.push(param);
                    continue;
                };
                initializers.push(rest_parameter_statement(
                    arena, interner, rest.span, ident, index,
                ));
            }
            _ => params.push(param),
        }
    }
    if initializers.is_empty() {
        return function;
    }

    let body = function.body.expect("checked above");
    let directive_count = body
        .statements
        .iter()
        .take_while(|statement| {
            matches!(
                statement,
                Statement::Expression(expression)
                    if matches!(expression.expression, Expression::StringLiteral(_))
            )
        })
        .count();
    let mut statements = AVec::with_capacity_in(body.statements.len() + initializers.len(), arena);
    statements.extend(body.statements[..directive_count].iter().copied());
    statements.extend(initializers);
    statements.extend(body.statements[directive_count..].iter().copied());
    let body = arena.alloc(FunctionBody {
        span: body.span,
        statements,
        strict: body.strict,
    });
    arena.alloc(Function {
        span: function.span,
        id: function.id,
        params,
        body: Some(body),
        is_async: function.is_async,
        is_generator: function.is_generator,
    })
}

fn default_parameter_statement<'a>(
    arena: &'a Bump,
    span: Span,
    ident: &'a Ident,
    default: Expression<'a>,
) -> Statement<'a> {
    let value = Expression::Identifier(ident);
    let zero =
        Expression::NumberLiteral(arena.alloc(wake_ecma_ast::NumberLiteral { span, value: 0.0 }));
    let undefined = Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::Void,
        argument: zero,
    }));
    let test = Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictEq,
        left: value,
        right: undefined,
    }));
    let assignment = assign(arena, span, value, default);
    let consequent = Statement::Expression(arena.alloc(ExpressionStatement {
        span,
        expression: assignment,
    }));
    Statement::If(arena.alloc(IfStatement {
        span,
        test,
        consequent,
        alternate: None,
    }))
}

fn rest_parameter_statement<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    ident: &'a Ident,
    start: usize,
) -> Statement<'a> {
    let init = rest_parameter_value(arena, interner, span, start);
    let mut declarations = AVec::with_capacity_in(1, arena);
    declarations.push(VariableDeclarator {
        span,
        id: Pattern::Ident(ident),
        init: Some(init),
    });
    Statement::VariableDeclaration(arena.alloc(VariableDeclaration {
        span,
        kind: VarKind::Var,
        declarations,
    }))
}

fn rest_parameter_value<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    start: usize,
) -> Expression<'a> {
    let mut expression =
        Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("Array"))));
    for name in ["prototype", "slice", "call"] {
        expression = Expression::Member(arena.alloc(MemberExpression {
            span,
            object: expression,
            property: MemberProperty::Ident(Ident::new(span, interner.intern(name))),
            optional: false,
        }));
    }
    let mut arguments = AVec::with_capacity_in(2, arena);
    arguments.push(Expression::Identifier(
        arena.alloc(Ident::new(span, interner.intern("arguments"))),
    ));
    arguments.push(Expression::NumberLiteral(arena.alloc(
        wake_ecma_ast::NumberLiteral {
            span,
            value: start as f64,
        },
    )));
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee: expression,
        arguments,
        optional: false,
    }))
}

struct LexicalSuperVisitor {
    found: bool,
}

impl<'a> Visit<'a> for LexicalSuperVisitor {
    fn visit_expression(&mut self, node: &Expression<'a>) {
        if self.found {
            return;
        }
        if matches!(node, Expression::Super(_)) {
            self.found = true;
        } else {
            wake_ecma_ast::walk_expression(self, node);
        }
    }

    // Ordinary functions do not inherit the surrounding method's lexical `super`. Arrows are not
    // represented as `Function`, so the default expression walker still traverses them.
    fn visit_function(&mut self, _node: &Function<'a>) {}

    // A nested class supplies its own `super` environment to member bodies, field initializers and
    // static blocks. Its heritage, decorators and computed member names are evaluated in the
    // surrounding expression environment and therefore still belong to the object method.
    fn visit_class(&mut self, node: &wake_ecma_ast::Class<'a>) {
        for decorator in node.decorators.iter() {
            self.visit_expression(decorator);
        }
        if let Some(super_class) = node.super_class {
            self.visit_expression(&super_class);
        }
        for member in node.body.iter() {
            match member {
                wake_ecma_ast::ClassMember::Method(method) => {
                    for decorator in method.decorators.iter() {
                        self.visit_expression(decorator);
                    }
                    if let PropertyKey::Computed(key) = method.key {
                        self.visit_expression(&key);
                    }
                }
                wake_ecma_ast::ClassMember::Property(property) => {
                    for decorator in property.decorators.iter() {
                        self.visit_expression(decorator);
                    }
                    if let PropertyKey::Computed(key) = property.key {
                        self.visit_expression(&key);
                    }
                }
                wake_ecma_ast::ClassMember::StaticBlock(_) => {}
            }
        }
    }
}

struct ArrowHazards {
    arguments: Atom,
    uses_this: bool,
    unsupported: bool,
}

impl<'a> Visit<'a> for ArrowHazards {
    fn visit_expression(&mut self, node: &Expression<'a>) {
        match node {
            Expression::This(_) => self.uses_this = true,
            Expression::Super(_) | Expression::MetaProperty(_) => self.unsupported = true,
            _ => wake_ecma_ast::walk_expression(self, node),
        }
    }

    fn visit_ident(&mut self, node: &Ident) {
        if node.name == self.arguments {
            self.unsupported = true;
        }
    }

    /// Binding identifiers are declarations, not reads. Traverse only the expression-bearing
    /// portions of a parameter pattern so a parameter literally named `arguments` does not create
    /// a false lexical hazard while defaults and computed keys remain visible.
    fn visit_pattern(&mut self, node: &Pattern<'a>) {
        match node {
            Pattern::Ident(_) => {}
            Pattern::Rest(rest) => self.visit_pattern(&rest.argument),
            Pattern::Assignment(assignment) => {
                self.visit_pattern(&assignment.left);
                self.visit_expression(&assignment.right);
            }
            Pattern::Array(array) => {
                for element in array.elements.iter().flatten() {
                    self.visit_pattern(element);
                }
            }
            Pattern::Object(object) => {
                for property in object.properties.iter() {
                    if let PropertyKey::Computed(key) = property.key {
                        self.visit_expression(&key);
                    }
                    self.visit_pattern(&property.value);
                }
                if let Some(rest) = object.rest {
                    self.visit_pattern(&rest.argument);
                }
            }
        }
    }

    // A nested ordinary function owns its own `this`/`arguments`.
    fn visit_function(&mut self, _node: &wake_ecma_ast::Function<'a>) {}
}

fn lower_member_assignment<'a>(
    arena: &'a Bump,
    interner: &Interner,
    receiver_temp: Atom,
    key_temp: Atom,
    value_temp: Atom,
    features: FeatureSet,
    span: Span,
    operator: AssignmentOperator,
    member: &'a MemberExpression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    let receiver = Expression::Identifier(arena.alloc(Ident::new(span, receiver_temp)));
    let key = Expression::Identifier(arena.alloc(Ident::new(span, key_temp)));
    let value = Expression::Identifier(arena.alloc(Ident::new(span, value_temp)));
    let captures_receiver = !matches!(member.object, Expression::Super(_));
    let target_object = if captures_receiver {
        receiver
    } else {
        member.object
    };
    let property = match member.property {
        MemberProperty::Computed(_) => MemberProperty::Computed(key),
        property => property,
    };
    let target = Expression::Member(arena.alloc(MemberExpression {
        span: member.span,
        object: target_object,
        property,
        optional: false,
    }));

    let mut expressions = AVec::with_capacity_in(5, arena);
    if captures_receiver {
        expressions.push(assign(arena, span, receiver, member.object));
    }
    if let MemberProperty::Computed(raw_key) = member.property {
        // Computed property access performs ToPropertyKey while creating the reference, before
        // the getter runs. Capture the raw expression once, then overwrite the same collision-free
        // slot with its normalized string/Symbol key. Reconstructing the reference for the later
        // write can no longer invoke user conversion code a second time.
        expressions.push(assign(arena, span, key, raw_key));
        expressions.push(assign(
            arena,
            span,
            key,
            to_property_key(arena, interner, span, key),
        ));
    }
    // All four operators read the property exactly once. This capture is also important when a
    // getter rebinds the source identifier used as the receiver: the eventual write still uses the
    // receiver value captured while the original reference was evaluated.
    expressions.push(assign(arena, span, value, target));

    let core = match operator {
        AssignmentOperator::Exp => {
            let powered = lower_binary(
                arena,
                interner,
                features,
                span,
                BinaryOperator::Exp,
                value,
                right,
            );
            assign(arena, span, target, powered)
        }
        AssignmentOperator::And | AssignmentOperator::Or => {
            let logical = if operator == AssignmentOperator::And {
                LogicalOperator::And
            } else {
                LogicalOperator::Or
            };
            Expression::Logical(arena.alloc(LogicalExpression {
                span,
                operator: logical,
                left: value,
                right: assign(arena, span, target, right),
            }))
        }
        AssignmentOperator::Coalesce => {
            let fallback = assign(arena, span, target, right);
            nullish_value_or(arena, span, value, fallback)
        }
        _ => unreachable!("caller filters member assignment operators"),
    };
    expressions.push(core);
    Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }))
}

fn nullish_value_or<'a>(
    arena: &'a Bump,
    span: Span,
    value: Expression<'a>,
    fallback: Expression<'a>,
) -> Expression<'a> {
    let not_null = strict_not(arena, span, value, Expression::NullLiteral(span));
    let zero =
        Expression::NumberLiteral(arena.alloc(wake_ecma_ast::NumberLiteral { span, value: 0.0 }));
    let undefined = Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::Void,
        argument: zero,
    }));
    let not_undefined = strict_not(arena, span, value, undefined);
    let test = Expression::Logical(arena.alloc(LogicalExpression {
        span,
        operator: LogicalOperator::And,
        left: not_null,
        right: not_undefined,
    }));
    Expression::Conditional(arena.alloc(ConditionalExpression {
        span,
        test,
        consequent: value,
        alternate: fallback,
    }))
}

/// Lower nullish coalescing. Non-repeatable operands use the supplied collision-free temporary;
/// when the parser cannot safely assign one to the current execution scope, syntax is preserved.
pub fn lower_logical<'a>(
    arena: &'a Bump,
    temp: Option<Atom>,
    features: FeatureSet,
    span: Span,
    operator: LogicalOperator,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    if operator != LogicalOperator::Coalesce || !features.contains(EcmaFeature::NullishCoalescing) {
        return Expression::Logical(arena.alloc(LogicalExpression {
            span,
            operator,
            left,
            right,
        }));
    }

    if !repeatable(left) {
        let Some(temp) = temp else {
            return Expression::Logical(arena.alloc(LogicalExpression {
                span,
                operator,
                left,
                right,
            }));
        };
        let temp_ident = Ident::new(span, temp);
        let temp_expr = Expression::Identifier(arena.alloc(temp_ident));
        if features.contains(EcmaFeature::ArrowFunction) {
            let capture = Expression::Assignment(arena.alloc(AssignmentExpression {
                span,
                operator: AssignmentOperator::Assign,
                left: temp_expr,
                right: left,
            }));
            let conditional = nullish_value_or(arena, span, temp_expr, right);
            let mut expressions = AVec::with_capacity_in(2, arena);
            expressions.push(capture);
            expressions.push(conditional);
            return Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }));
        }
        // A lexical IIFE provides a scope-local temporary without changing `this`/`arguments`
        // when arrow syntax itself remains available in the output target.
        let body = nullish_value_or(arena, span, temp_expr, right);
        let mut params = AVec::with_capacity_in(1, arena);
        params.push(Pattern::Ident(arena.alloc(temp_ident)));
        let arrow = Expression::Arrow(arena.alloc(ArrowFunction {
            span,
            params,
            body: ArrowBody::Expression(body),
            is_async: false,
        }));
        let mut arguments = AVec::with_capacity_in(1, arena);
        arguments.push(left);
        return Expression::Call(arena.alloc(CallExpression {
            span,
            callee: arrow,
            arguments,
            optional: false,
        }));
    }

    let not_null = strict_not(arena, span, left, Expression::NullLiteral(span));
    let zero =
        Expression::NumberLiteral(arena.alloc(wake_ecma_ast::NumberLiteral { span, value: 0.0 }));
    let undefined = Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::Void,
        argument: zero,
    }));
    let not_undefined = strict_not(arena, span, left, undefined);
    let test = Expression::Logical(arena.alloc(LogicalExpression {
        span,
        operator: LogicalOperator::And,
        left: not_null,
        right: not_undefined,
    }));
    Expression::Conditional(arena.alloc(ConditionalExpression {
        span,
        test,
        consequent: left,
        alternate: right,
    }))
}

fn call_apply<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    function: Expression<'a>,
    receiver: Expression<'a>,
    arguments_array: Expression<'a>,
) -> Expression<'a> {
    let apply = member(arena, interner, span, function, "apply");
    let mut arguments = AVec::with_capacity_in(2, arena);
    arguments.push(receiver);
    arguments.push(arguments_array);
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee: apply,
        arguments,
        optional: false,
    }))
}

fn undefined_expression<'a>(arena: &'a Bump, span: Span) -> Expression<'a> {
    let zero =
        Expression::NumberLiteral(arena.alloc(wake_ecma_ast::NumberLiteral { span, value: 0.0 }));
    Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::Void,
        argument: zero,
    }))
}

fn nullish_conditional<'a>(
    arena: &'a Bump,
    span: Span,
    value: Expression<'a>,
    alternate: Expression<'a>,
    mode: OptionalChainMode,
) -> Expression<'a> {
    let is_null = Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictEq,
        left: value,
        right: Expression::NullLiteral(span),
    }));
    let zero =
        Expression::NumberLiteral(arena.alloc(wake_ecma_ast::NumberLiteral { span, value: 0.0 }));
    let undefined = Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::Void,
        argument: zero,
    }));
    let is_undefined = Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictEq,
        left: value,
        right: undefined,
    }));
    let test = Expression::Logical(arena.alloc(LogicalExpression {
        span,
        operator: LogicalOperator::Or,
        left: is_null,
        right: is_undefined,
    }));
    let consequent = match mode {
        OptionalChainMode::Value => undefined,
        OptionalChainMode::Delete => Expression::BooleanLiteral(
            arena.alloc(wake_ecma_ast::BooleanLiteral { span, value: true }),
        ),
    };
    Expression::Conditional(arena.alloc(ConditionalExpression {
        span,
        test,
        consequent,
        alternate,
    }))
}

fn repeatable(expression: Expression<'_>) -> bool {
    matches!(
        expression,
        Expression::Identifier(_)
            | Expression::NumberLiteral(_)
            | Expression::StringLiteral(_)
            | Expression::BooleanLiteral(_)
            | Expression::NullLiteral(_)
            | Expression::BigIntLiteral(_)
            | Expression::This(_)
    )
}

/// Whether reusing an expression duplicates no observable work.
pub fn is_repeatable(expression: Expression<'_>) -> bool {
    repeatable(expression)
}

fn assign<'a>(
    arena: &'a Bump,
    span: Span,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    Expression::Assignment(arena.alloc(AssignmentExpression {
        span,
        operator: AssignmentOperator::Assign,
        left,
        right,
    }))
}

fn strict_not<'a>(
    arena: &'a Bump,
    span: Span,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictNotEq,
        left,
        right,
    }))
}

impl TargetEnv {
    /// 构建目标，规范化浏览器别名，并将同一浏览器的单调 `>=` 结果折叠到最低版本。
    pub fn new(targets: Vec<BrowserTarget>) -> Self {
        let mut targets = targets
            .into_iter()
            .map(|target| BrowserTarget::new(target.name, target.version))
            .collect::<Vec<_>>();
        targets.sort_by(compare_browser_targets);
        targets.dedup();

        let mut normalized: Vec<BrowserTarget> = Vec::with_capacity(targets.len());
        for target in targets {
            let parsed = BrowserVersion::parse(&target.version);
            let already_has_numeric_floor = parsed.is_some()
                && normalized.last().is_some_and(|previous| {
                    previous.name == target.name
                        && BrowserVersion::parse(&previous.version).is_some()
                });
            if !already_has_numeric_floor {
                normalized.push(target);
            }
        }

        let mut required = FeatureSet::default();
        for feature in EcmaFeature::ALL {
            if normalized.iter().any(|target| !supports(target, feature)) {
                required.insert(feature);
            }
        }
        Self {
            targets: normalized,
            required,
        }
    }

    /// Wake 的零配置 Web 基线。
    pub fn baseline() -> Self {
        Self::new(
            MODERN_BROWSER_BASELINE
                .into_iter()
                .map(|(name, version)| BrowserTarget::new(name, version))
                .collect(),
        )
    }

    /// 显式 ESNext 模式：无运行时目标，不因兼容性自动启用 lowering。
    pub fn modern() -> Self {
        Self::new(Vec::new())
    }

    /// [`Self::modern`] 的语义更明确别名。
    pub fn esnext() -> Self {
        Self::modern()
    }

    pub fn targets(&self) -> &[BrowserTarget] {
        &self.targets
    }

    pub const fn required_features(&self) -> FeatureSet {
        self.required
    }

    /// 应用类似 preset-env 的 include/exclude。include 强制启用，exclude 最后生效。
    pub fn apply_overrides(
        &mut self,
        include: impl IntoIterator<Item = impl AsRef<str>>,
        exclude: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<(), String> {
        for name in include {
            let raw = name.as_ref();
            let feature = EcmaFeature::from_babel_plugin(raw)
                .ok_or_else(|| format!("未知 transform include `{raw}`"))?;
            self.required.insert(feature);
        }
        for name in exclude {
            let raw = name.as_ref();
            let feature = EcmaFeature::from_babel_plugin(raw)
                .ok_or_else(|| format!("未知 transform exclude `{raw}`"))?;
            self.required.remove(feature);
        }
        Ok(())
    }

    /// 确定性的 FNV-1a 指纹，供任务键组合；不使用进程随机种子的 `Hash`。
    pub fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        for byte in COMPAT_DATA_VERSION
            .to_le_bytes()
            .into_iter()
            .chain(self.required.bits().to_le_bytes())
            .chain(self.targets.iter().flat_map(|t| {
                t.name
                    .bytes()
                    .chain([0])
                    .chain(t.version.bytes())
                    .chain([0xff])
            }))
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }
}

fn compare_browser_targets(left: &BrowserTarget, right: &BrowserTarget) -> Ordering {
    left.name.cmp(&right.name).then_with(|| {
        match (
            BrowserVersion::parse(&left.version),
            BrowserVersion::parse(&right.version),
        ) {
            (Some(left_version), Some(right_version)) => left_version
                .cmp(&right_version)
                .then_with(|| left.version.cmp(&right.version)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => left.version.cmp(&right.version),
        }
    })
}

fn supports(target: &BrowserTarget, feature: EcmaFeature) -> bool {
    let Some(version) = BrowserVersion::parse(&target.version) else {
        return false;
    };
    if target.name == "node" && feature == EcmaFeature::ForOf {
        return version >= BrowserVersion::new(6, 5, 0);
    }
    let minimum = match (target.name.as_str(), feature) {
        ("chrome", EcmaFeature::ArrowFunction) => 45,
        ("chrome", EcmaFeature::TemplateLiteral) => 41,
        ("chrome", EcmaFeature::ShorthandProperties) => 43,
        ("chrome", EcmaFeature::FunctionParameters) => 49,
        ("chrome", EcmaFeature::ExponentiationOperator) => 52,
        ("chrome", EcmaFeature::AsyncAwait) => 55,
        ("chrome", EcmaFeature::ObjectRestSpread) => 60,
        ("chrome", EcmaFeature::OptionalCatchBinding) => 66,
        ("chrome", EcmaFeature::OptionalChaining) => 80,
        ("chrome", EcmaFeature::NullishCoalescing) => 80,
        ("chrome", EcmaFeature::LogicalAssignment) => 85,
        ("chrome", EcmaFeature::ClassFields) => 72,
        ("chrome", EcmaFeature::PrivateFields) => 74,
        ("chrome", EcmaFeature::ClassStaticBlock) => 94,
        ("chrome", EcmaFeature::Spread) => 46,
        ("chrome", EcmaFeature::Destructuring) => 49,
        ("chrome", EcmaFeature::ForOf) => 51,

        ("firefox", EcmaFeature::ArrowFunction) => 22,
        ("firefox", EcmaFeature::TemplateLiteral) => 34,
        ("firefox", EcmaFeature::ShorthandProperties) => 33,
        ("firefox", EcmaFeature::FunctionParameters) => 15,
        ("firefox", EcmaFeature::ExponentiationOperator) => 52,
        ("firefox", EcmaFeature::AsyncAwait) => 52,
        ("firefox", EcmaFeature::ObjectRestSpread) => 55,
        ("firefox", EcmaFeature::OptionalCatchBinding) => 58,
        ("firefox", EcmaFeature::OptionalChaining) => 74,
        ("firefox", EcmaFeature::NullishCoalescing) => 72,
        ("firefox", EcmaFeature::LogicalAssignment) => 79,
        ("firefox", EcmaFeature::ClassFields) => 69,
        ("firefox", EcmaFeature::PrivateFields) => 90,
        ("firefox", EcmaFeature::ClassStaticBlock) => 93,
        ("firefox", EcmaFeature::Spread) => 27,
        ("firefox", EcmaFeature::Destructuring) => 41,
        ("firefox", EcmaFeature::ForOf) => 53,

        ("safari", EcmaFeature::ArrowFunction) => 10,
        ("safari", EcmaFeature::TemplateLiteral) => 9,
        ("safari", EcmaFeature::ShorthandProperties) => 9,
        ("safari", EcmaFeature::FunctionParameters) => 10,
        ("safari", EcmaFeature::ExponentiationOperator) => 10,
        ("safari", EcmaFeature::AsyncAwait) => 11,
        ("safari", EcmaFeature::ObjectRestSpread) => 11,
        ("safari", EcmaFeature::OptionalCatchBinding) => 11,
        ("safari", EcmaFeature::OptionalChaining) => 14,
        ("safari", EcmaFeature::NullishCoalescing) => 14,
        ("safari", EcmaFeature::LogicalAssignment) => 14,
        ("safari", EcmaFeature::ClassFields) => 14,
        ("safari", EcmaFeature::PrivateFields) => 15,
        ("safari", EcmaFeature::ClassStaticBlock) => 16,
        ("safari", EcmaFeature::Spread) => 10,
        ("safari", EcmaFeature::Destructuring) => 8,
        ("safari", EcmaFeature::ForOf) => 10,

        // iOS Safari is a distinct Browserslist family (`ios_saf`). The current syntax-only
        // thresholds mirror the corresponding WebKit/Safari releases, but stay as separate rows
        // so platform-specific bugfix data can diverge without changing target normalization.
        ("ios", EcmaFeature::ArrowFunction) => 10,
        ("ios", EcmaFeature::TemplateLiteral) => 9,
        ("ios", EcmaFeature::ShorthandProperties) => 9,
        ("ios", EcmaFeature::FunctionParameters) => 10,
        ("ios", EcmaFeature::ExponentiationOperator) => 10,
        ("ios", EcmaFeature::AsyncAwait) => 11,
        ("ios", EcmaFeature::ObjectRestSpread) => 11,
        ("ios", EcmaFeature::OptionalCatchBinding) => 11,
        ("ios", EcmaFeature::OptionalChaining) => 14,
        ("ios", EcmaFeature::NullishCoalescing) => 14,
        ("ios", EcmaFeature::LogicalAssignment) => 14,
        ("ios", EcmaFeature::ClassFields) => 14,
        ("ios", EcmaFeature::PrivateFields) => 15,
        ("ios", EcmaFeature::ClassStaticBlock) => 16,
        ("ios", EcmaFeature::Spread) => 10,
        ("ios", EcmaFeature::Destructuring) => 8,
        ("ios", EcmaFeature::ForOf) => 10,

        ("edge", EcmaFeature::ArrowFunction) => 12,
        ("edge", EcmaFeature::TemplateLiteral) => 12,
        ("edge", EcmaFeature::ShorthandProperties) => 12,
        ("edge", EcmaFeature::FunctionParameters) => 14,
        ("edge", EcmaFeature::ExponentiationOperator) => 14,
        ("edge", EcmaFeature::AsyncAwait) => 15,
        ("edge", EcmaFeature::ObjectRestSpread) => 79,
        ("edge", EcmaFeature::OptionalCatchBinding) => 79,
        ("edge", EcmaFeature::OptionalChaining) => 80,
        ("edge", EcmaFeature::NullishCoalescing) => 80,
        ("edge", EcmaFeature::LogicalAssignment) => 85,
        ("edge", EcmaFeature::ClassFields) => 79,
        ("edge", EcmaFeature::PrivateFields) => 84,
        ("edge", EcmaFeature::ClassStaticBlock) => 94,
        ("edge", EcmaFeature::Spread) => 12,
        ("edge", EcmaFeature::Destructuring) => 14,
        ("edge", EcmaFeature::ForOf) => 15,

        // 除明确记录的小版本边界外，Node/V8 能力按主版本建模。
        ("node", EcmaFeature::ArrowFunction) => 6,
        ("node", EcmaFeature::TemplateLiteral) => 4,
        ("node", EcmaFeature::ShorthandProperties) => 4,
        ("node", EcmaFeature::FunctionParameters) => 6,
        ("node", EcmaFeature::ExponentiationOperator) => 7,
        ("node", EcmaFeature::AsyncAwait) => 8,
        ("node", EcmaFeature::ObjectRestSpread) => 8,
        ("node", EcmaFeature::OptionalCatchBinding) => 10,
        ("node", EcmaFeature::OptionalChaining) => 14,
        ("node", EcmaFeature::NullishCoalescing) => 14,
        ("node", EcmaFeature::LogicalAssignment) => 16,
        ("node", EcmaFeature::ClassFields) => 12,
        ("node", EcmaFeature::PrivateFields) => 14,
        ("node", EcmaFeature::ClassStaticBlock) => 16,
        ("node", EcmaFeature::Spread) => 5,
        ("node", EcmaFeature::Destructuring) => 6,
        // Node for-of 的 6.5 小版本边界在 match 之前单独处理。
        ("node", EcmaFeature::ForOf) => 6,
        // 未建模的目标必须保守地要求 pass。
        _ => return false,
    };
    version.major >= minimum
}

#[cfg(test)]
mod tests;
