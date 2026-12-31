//! Owned, typed and structurally mutable JavaScript optimization IR.
//!
//! This arena does not retain a [`wake_ecma_ast::Program`] or encode rewrites as source-span overlays. Every
//! syntax occurrence owns the data required to
//! emit it again, while stable node/list/name IDs make structural passes deterministic.
//!
//! Object assignment targets retain expression-shaped syntax. Their initialized shorthand
//! properties (`{ value = fallback }`) lower to explicit properties (`{ value: value = fallback }`),
//! so ordinary object shorthand remains identifier-only. The property key keeps its spelling while
//! the assignment target and default-value references retain their distinct semantic identities.

mod lowering;
mod template;
#[cfg(test)]
thread_local! {
    pub(crate) static DIRECTIVE_ITEMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
use crate::fingerprint::Fnv64;
pub use lowering::lower_expression_owner;
pub(crate) use template::{ProgramTemplate, SealedTemplate};

use std::collections::HashSet;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use wake_common::Span;
use wake_ecma_ast::{
    AssignmentOperator, AttributesKeyword, BinaryOperator, Expression, LogicalOperator, MethodKind,
    ObjectMember, Pattern, PropertyKey, PropertyKind, SourceType, UnaryOperator, UpdateOperator,
    VarKind,
};
use wake_ecma_semantic::{DeclKind, SymbolId};

/// Stable append-only node-arena index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

impl NodeId {
    /// Zero-based arena index.
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Stable append-only child-list arena index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ListId(u32);

impl ListId {
    /// Zero-based arena index.
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Stable append-only name-occurrence index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NameId(u32);

impl NameId {
    /// Zero-based name-arena index.
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Why a parser/lowering node is not directly source-backed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DerivedOriginKind {
    /// Parser lowering produced the node (for example JSX runtime calls).
    ParserLowering,
    /// A typed optimizer rewrite derived the node from existing syntax.
    Optimization,
}

/// Why a node with no source syntax was synthesized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntheticOriginKind {
    /// Trusted structured edit.
    TrustedEdit,
    /// Optimizer-created syntax.
    Optimization,
    /// Test or embedding API construction.
    External,
}

/// Source-map provenance for an IR node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrOrigin {
    /// Direct parser source occurrence.
    Source(Span),
    /// A lowering/rewrite derived from source syntax.
    Derived {
        /// Optional nearest source anchor.
        anchor: Option<Span>,
        /// Derivation category.
        kind: DerivedOriginKind,
    },
    /// Syntax with no direct source occurrence.
    Synthetic {
        /// Optional source-map anchor.
        anchor: Option<Span>,
        /// Synthesis category.
        kind: SyntheticOriginKind,
    },
}

impl IrOrigin {
    /// Nearest source anchor, if this node can be associated with source syntax.
    pub const fn anchor(self) -> Option<Span> {
        match self {
            Self::Source(span) => Some(span),
            Self::Derived { anchor, .. } | Self::Synthetic { anchor, .. } => anchor,
        }
    }

    fn from_parser_span(span: Span) -> Self {
        if span.is_dummy() {
            Self::Derived {
                anchor: None,
                kind: DerivedOriginKind::ParserLowering,
            }
        } else {
            Self::Source(span)
        }
    }

    fn parser_derived(anchor: Span) -> Self {
        Self::Derived {
            anchor: (!anchor.is_dummy()).then_some(anchor),
            kind: DerivedOriginKind::ParserLowering,
        }
    }
}

/// Concrete semantic position of a name occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameRole {
    Binding,
    Reference,
    AssignmentTarget,
    FunctionName,
    ClassName,
    Property,
    PrivateProperty,
    LabelDeclaration,
    LabelReference,
    ImportName,
    ImportBinding,
    ModuleSpecifier,
    ExportLocal,
    ExportedName,
    AttributeKey,
    MetaKeyword,
    MetaProperty,
}

/// Grammar used by a name occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameSyntax {
    Identifier,
    PrivateIdentifier,
    String,
    Keyword,
}

/// Owned spelling and semantic identity for one name occurrence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrName {
    original: Arc<str>,
    emitted: Arc<str>,
    role: NameRole,
    syntax: NameSyntax,
    symbol: Option<SymbolId>,
}

/// Optimizer-owned metadata for one stable semantic binding identity.
///
/// IDs are indices in [`TypedProgram::symbols`]. Imported standalone owners receive a fresh ID
/// range, so an arrow parameter parsed in a define can never alias a module binding which happened
/// to use the same parser-local integer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrSymbol {
    original_name: Arc<str>,
    emitted_name: Arc<str>,
    decl_kind: DeclKind,
}

impl IrSymbol {
    pub fn original_name(&self) -> &str {
        &self.original_name
    }

    /// Final deterministic spelling shared by every occurrence of this semantic binding.
    pub fn emitted_name(&self) -> &str {
        &self.emitted_name
    }

    pub const fn decl_kind(&self) -> DeclKind {
        self.decl_kind
    }
}

impl IrName {
    pub fn original(&self) -> &str {
        &self.original
    }

    pub fn emitted(&self) -> &str {
        &self.emitted
    }

    pub const fn role(&self) -> NameRole {
        self.role
    }

    pub const fn syntax(&self) -> NameSyntax {
        self.syntax
    }

    pub const fn symbol(&self) -> Option<SymbolId> {
        self.symbol
    }
}

/// Parent field occupied by a child or child list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChildRole {
    ProgramBody,
    DeclarationItems,
    Binding,
    Initializer,
    Expression,
    IdentifierName,
    BlockBody,
    Test,
    Consequent,
    Alternate,
    ForInitializer,
    ForTest,
    ForUpdate,
    ForLeft,
    ForRight,
    LoopBody,
    SwitchDiscriminant,
    SwitchCases,
    SwitchCaseTest,
    SwitchCaseBody,
    ReturnArgument,
    ThrowArgument,
    TryBlock,
    CatchClause,
    FinallyBlock,
    CatchParameter,
    CatchBody,
    Label,
    LabeledBody,
    WithObject,
    WithBody,
    FunctionName,
    FunctionParameters,
    FunctionBody,
    FunctionStatements,
    ArrowBody,
    ClassName,
    ClassSuper,
    ClassMembers,
    Decorators,
    MethodKey,
    MethodValue,
    PropertyKey,
    PropertyValue,
    StaticBlockBody,
    UnaryArgument,
    UpdateArgument,
    Left,
    Right,
    Callee,
    Arguments,
    Object,
    MemberProperty,
    PrivateName,
    SequenceItems,
    Tag,
    Template,
    TemplateQuasis,
    TemplateExpressions,
    SpreadArgument,
    AwaitArgument,
    YieldArgument,
    ImportSource,
    ModuleSource,
    ImportOptions,
    ArrayElements,
    ObjectMembers,
    PatternElements,
    PatternProperties,
    PatternRest,
    PatternDefault,
    ImportSpecifiers,
    ImportImported,
    ImportLocal,
    ImportAttributes,
    AttributeItems,
    AttributeKey,
    AttributeValue,
    ExportDeclaration,
    ExportSpecifiers,
    ExportLocal,
    Exported,
    ExportDefaultValue,
    ExportAllName,
    MetaKeyword,
    MetaProperty,
}

/// Parent relation carried by every attached node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParentLink {
    parent: NodeId,
    role: ChildRole,
    list: Option<ListId>,
}

impl ParentLink {
    pub const fn parent(self) -> NodeId {
        self.parent
    }

    pub const fn role(self) -> ChildRole {
        self.role
    }

    pub const fn list(self) -> Option<ListId> {
        self.list
    }
}

/// Stable structural list owned by one parent field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrList {
    id: ListId,
    parent: NodeId,
    role: ChildRole,
    items: Vec<NodeId>,
}

impl IrList {
    pub const fn id(&self) -> ListId {
        self.id
    }

    pub const fn parent(&self) -> NodeId {
        self.parent
    }

    pub const fn role(&self) -> ChildRole {
        self.role
    }

    pub fn items(&self) -> &[NodeId] {
        &self.items
    }
}

/// Function syntax context needed for re-emission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionContext {
    Declaration,
    Expression,
    ExportDefault,
    Method,
}

/// Class syntax context needed for re-emission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassContext {
    Declaration,
    Expression,
    ExportDefault,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForInitializerKind {
    Variable,
    Expression,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForLeftKind {
    Variable,
    Target,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrowBodyKind {
    Block,
    Expression,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportSpecifierKind {
    Named,
    Default,
    Namespace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportDefaultValueKind {
    Function,
    Class,
    Expression,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyKeyKind {
    Identifier,
    String,
    Number,
    Computed,
    Private,
}

/// Owned property-key syntax plus its child occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IrPropertyKey {
    pub kind: PropertyKeyKind,
    pub value: NodeId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleNameKind {
    Identifier,
    String,
}

/// Owned module import/export name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IrModuleName {
    pub kind: ModuleNameKind,
    pub value: NodeId,
}

/// Fully owned syntax payload. Every child is addressed structurally by [`NodeId`] or [`ListId`].
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum IrNodeData {
    Program {
        source_type: SourceType,
        strict: bool,
        spread_helper: Option<String>,
        object_spread_helper: Option<String>,
        for_of_helper: Option<String>,
        body: ListId,
    },
    VariableDeclaration {
        kind: VarKind,
        declarations: ListId,
    },
    VariableDeclarator {
        binding: NodeId,
        initializer: Option<NodeId>,
    },
    Function {
        context: FunctionContext,
        name: Option<NodeId>,
        parameters: ListId,
        body: Option<NodeId>,
        is_async: bool,
        is_generator: bool,
    },
    FunctionBody {
        statements: ListId,
        strict: bool,
    },
    Class {
        context: ClassContext,
        name: Option<NodeId>,
        super_class: Option<NodeId>,
        members: ListId,
        decorators: ListId,
    },
    Block {
        body: ListId,
    },
    EmptyStatement,
    DebuggerStatement,
    ExpressionStatement {
        expression: NodeId,
        /// True only for an unparenthesized string-literal directive-prologue occurrence.
        directive: bool,
    },
    IfStatement {
        test: NodeId,
        consequent: NodeId,
        alternate: Option<NodeId>,
    },
    ForStatement {
        initializer: Option<NodeId>,
        initializer_kind: Option<ForInitializerKind>,
        test: Option<NodeId>,
        update: Option<NodeId>,
        body: NodeId,
    },
    ForInStatement {
        left: NodeId,
        left_kind: ForLeftKind,
        right: NodeId,
        body: NodeId,
    },
    ForOfStatement {
        left: NodeId,
        left_kind: ForLeftKind,
        right: NodeId,
        body: NodeId,
        is_await: bool,
    },
    WhileStatement {
        test: NodeId,
        body: NodeId,
    },
    DoWhileStatement {
        body: NodeId,
        test: NodeId,
    },
    SwitchStatement {
        discriminant: NodeId,
        cases: ListId,
    },
    SwitchCase {
        test: Option<NodeId>,
        consequent: ListId,
    },
    ReturnStatement {
        argument: Option<NodeId>,
    },
    BreakStatement {
        label: Option<NodeId>,
    },
    ContinueStatement {
        label: Option<NodeId>,
    },
    ThrowStatement {
        argument: NodeId,
    },
    TryStatement {
        block: NodeId,
        handler: Option<NodeId>,
        finalizer: Option<NodeId>,
    },
    CatchClause {
        parameter: Option<NodeId>,
        body: NodeId,
    },
    LabeledStatement {
        label: NodeId,
        body: NodeId,
    },
    WithStatement {
        object: NodeId,
        body: NodeId,
    },
    NumberLiteral {
        value: f64,
    },
    StringLiteral {
        value: wake_common::JsString,
    },
    BooleanLiteral {
        value: bool,
    },
    NullLiteral,
    BigIntLiteral {
        raw: String,
    },
    RegExpLiteral {
        pattern: String,
        flags: String,
    },
    TemplateLiteral {
        quasis: ListId,
        expressions: ListId,
    },
    TemplateElement {
        cooked: Option<wake_common::JsString>,
        raw: String,
        tail: bool,
    },
    Name {
        name: NameId,
    },
    Identifier {
        name: NodeId,
    },
    ThisExpression,
    SuperExpression,
    MetaProperty {
        meta: NodeId,
        property: NodeId,
    },
    ArrayExpression {
        elements: ListId,
    },
    Elision,
    ObjectExpression {
        members: ListId,
    },
    ObjectProperty {
        key: IrPropertyKey,
        value: NodeId,
        kind: PropertyKind,
        method: bool,
        shorthand: bool,
        computed: bool,
        prototype_setter: bool,
    },
    UnaryExpression {
        operator: UnaryOperator,
        argument: NodeId,
    },
    UpdateExpression {
        operator: UpdateOperator,
        prefix: bool,
        argument: NodeId,
    },
    BinaryExpression {
        operator: BinaryOperator,
        left: NodeId,
        right: NodeId,
    },
    /// Lexical private-brand name plus a sole evaluated RHS; primitive RHS values may throw.
    /// The name participates in private-property planning and is never a variable reference.
    PrivateInExpression {
        name: NodeId,
        right: NodeId,
    },
    LogicalExpression {
        operator: LogicalOperator,
        left: NodeId,
        right: NodeId,
    },
    AssignmentExpression {
        operator: AssignmentOperator,
        left: NodeId,
        right: NodeId,
    },
    ConditionalExpression {
        test: NodeId,
        consequent: NodeId,
        alternate: NodeId,
    },
    CallExpression {
        callee: NodeId,
        arguments: ListId,
        optional: bool,
    },
    /// Tag, then an ordered list of props followed by child expressions.
    JsxElement {
        callee: NodeId,
        arguments: ListId,
    },
    NewExpression {
        callee: NodeId,
        arguments: ListId,
    },
    MemberExpression {
        object: NodeId,
        property: NodeId,
        property_kind: PropertyKeyKind,
        optional: bool,
    },
    SequenceExpression {
        expressions: ListId,
    },
    TaggedTemplateExpression {
        tag: NodeId,
        quasi: NodeId,
    },
    SpreadElement {
        argument: NodeId,
    },
    AwaitExpression {
        argument: NodeId,
    },
    YieldExpression {
        argument: Option<NodeId>,
        delegate: bool,
    },
    ImportExpression {
        source: NodeId,
        options: Option<NodeId>,
    },
    ArrowFunction {
        parameters: ListId,
        body: NodeId,
        body_kind: ArrowBodyKind,
        is_async: bool,
    },
    MethodDefinition {
        key: IrPropertyKey,
        value: NodeId,
        kind: MethodKind,
        is_static: bool,
        computed: bool,
        decorators: ListId,
    },
    PropertyDefinition {
        key: IrPropertyKey,
        value: Option<NodeId>,
        is_static: bool,
        computed: bool,
        decorators: ListId,
        accessor: bool,
    },
    StaticBlock {
        body: ListId,
    },
    ArrayPattern {
        elements: ListId,
    },
    ObjectPattern {
        properties: ListId,
        rest: Option<NodeId>,
    },
    ObjectPatternProperty {
        key: IrPropertyKey,
        value: NodeId,
        shorthand: bool,
        computed: bool,
    },
    AssignmentPattern {
        left: NodeId,
        right: NodeId,
    },
    RestPattern {
        argument: NodeId,
    },
    ImportDeclaration {
        specifiers: ListId,
        source: NodeId,
        attributes: Option<NodeId>,
    },
    ImportSpecifier {
        kind: ImportSpecifierKind,
        imported: Option<IrModuleName>,
        local: NodeId,
    },
    ImportAttributes {
        keyword: AttributesKeyword,
        items: ListId,
    },
    ImportAttribute {
        /// String keys use lossless StringLiteral nodes, not the UTF-8 module-name table.
        key: IrModuleName,
        value: NodeId,
    },
    ExportNamedDeclaration {
        declaration: Option<NodeId>,
        specifiers: ListId,
        source: Option<NodeId>,
        attributes: Option<NodeId>,
    },
    ExportSpecifier {
        local: IrModuleName,
        exported: IrModuleName,
    },
    ExportDefaultDeclaration {
        value: NodeId,
        kind: ExportDefaultValueKind,
    },
    ExportAllDeclaration {
        exported: Option<IrModuleName>,
        source: NodeId,
        attributes: Option<NodeId>,
    },
}

/// One append-only node record.
#[derive(Clone, Debug, PartialEq)]
pub struct IrNode {
    id: NodeId,
    parent: Option<ParentLink>,
    origin: IrOrigin,
    data: IrNodeData,
    tombstone: bool,
}

impl IrNode {
    pub const fn id(&self) -> NodeId {
        self.id
    }

    pub const fn parent(&self) -> Option<ParentLink> {
        self.parent
    }

    pub const fn origin(&self) -> IrOrigin {
        self.origin
    }

    pub const fn data(&self) -> &IrNodeData {
        &self.data
    }

    pub const fn is_tombstone(&self) -> bool {
        self.tombstone
    }
}

/// Structural IR error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedIrError {
    pub node: Option<NodeId>,
    pub message: String,
}

impl fmt::Display for TypedIrError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.node {
            Some(node) => write!(
                formatter,
                "typed IR node {}: {}",
                node.index(),
                self.message
            ),
            None => formatter.write_str(&self.message),
        }
    }
}

impl std::error::Error for TypedIrError {}

/// Lifetime-independent typed program arena.
#[derive(Clone, Debug, PartialEq)]
pub struct TypedProgram {
    root: NodeId,
    nodes: Vec<IrNode>,
    lists: Vec<IrList>,
    names: Vec<IrName>,
    symbols: Vec<IrSymbol>,
    revision: u64,
}

/// Parser-to-IR work which an earlier, parser-semantic proof has shown to be unnecessary.
///
/// The plan deliberately addresses top-level statements by ordinal rather than by source span:
/// spans are provenance, not stable mutation identities, and transformed syntax can share them.
/// Lowering still verifies the requested statement shape before applying an entry, so a stale or
/// otherwise mismatched plan degrades to ordinary lowering instead of deleting unrelated syntax.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TypedLoweringPlan {
    pub(crate) bundled_commonjs: bool,
    pub(crate) aot_imports: crate::LinkerAotImports,
    elided_top_level_export_functions: Vec<usize>,
    elided_top_level_export_consts: Vec<usize>,
}

impl TypedLoweringPlan {
    fn insert_ordinal(ordinals: &mut Vec<usize>, ordinal: usize) {
        match ordinals.binary_search(&ordinal) {
            Ok(_) => {}
            Err(index) => ordinals.insert(index, ordinal),
        }
    }

    pub(crate) fn elide_top_level_export_function(&mut self, ordinal: usize) {
        Self::insert_ordinal(&mut self.elided_top_level_export_functions, ordinal);
    }

    pub(crate) fn elide_top_level_export_const(&mut self, ordinal: usize) {
        Self::insert_ordinal(&mut self.elided_top_level_export_consts, ordinal);
    }

    fn elides_top_level_export_function(&self, ordinal: usize) -> bool {
        self.elided_top_level_export_functions
            .binary_search(&ordinal)
            .is_ok()
    }

    fn elides_top_level_export_const(&self, ordinal: usize) -> bool {
        self.elided_top_level_export_consts
            .binary_search(&ordinal)
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn elided_top_level_export_functions(&self) -> &[usize] {
        &self.elided_top_level_export_functions
    }

    #[cfg(test)]
    pub(crate) fn elided_top_level_export_consts(&self) -> &[usize] {
        &self.elided_top_level_export_consts
    }
}

/// Prove that evaluating and then discarding a direct export declaration is unobservable without
/// resolving a single binding. The initializer grammar is intentionally JSON-like: no property
/// lookup, coercion, iterator, accessor, computed key, spread, call, class evaluation or dynamic
/// scope can hide below it. Simple identifiers also avoid destructuring's iterator/getter work.
pub(crate) fn is_presemantic_inert_export_const(
    declaration: &wake_ecma_ast::VariableDeclaration<'_>,
) -> bool {
    declaration.kind == VarKind::Const
        && !declaration.span.is_dummy()
        && !declaration.declarations.is_empty()
        && declaration.declarations.iter().all(|declarator| {
            !declarator.span.is_dummy()
                && matches!(declarator.id, Pattern::Ident(identifier) if !identifier.span.is_dummy())
                && declarator
                    .init
                    .is_some_and(is_presemantic_inert_initializer)
        })
}

fn is_presemantic_inert_initializer(expression: Expression<'_>) -> bool {
    if expression.span().is_dummy() {
        return false;
    }
    match expression {
        Expression::NumberLiteral(_)
        | Expression::StringLiteral(_)
        | Expression::BooleanLiteral(_)
        | Expression::NullLiteral(_)
        | Expression::BigIntLiteral(_)
        | Expression::RegExpLiteral(_) => true,
        Expression::TemplateLiteral(template) => {
            template.expressions.is_empty()
                && template.quasis.iter().all(|quasi| !quasi.span.is_dummy())
        }
        Expression::Array(array) => array.elements.iter().all(|element| {
            element.is_none_or(|element| {
                !matches!(element, Expression::Spread(_))
                    && is_presemantic_inert_initializer(element)
            })
        }),
        Expression::Object(object) => object.properties.iter().all(|member| {
            let ObjectMember::Property(property) = member else {
                return false;
            };
            if property.span.is_dummy()
                || property.kind != PropertyKind::Init
                || property.method
                || property.shorthand
                || property.computed
            {
                return false;
            }
            let inert_key = match property.key {
                PropertyKey::Ident(identifier) => !identifier.span.is_dummy(),
                PropertyKey::String(literal) => !literal.span.is_dummy(),
                PropertyKey::Number(literal) => !literal.span.is_dummy(),
                PropertyKey::Computed(_) | PropertyKey::Private(_) => false,
            };
            inert_key && is_presemantic_inert_initializer(property.value)
        }),
        // JSON permits negative numbers. Constrain unary evaluation to an actual numeric literal
        // so BigInt unary-plus throws and user-defined coercion can never enter this proof.
        Expression::Unary(unary) => {
            matches!(unary.operator, UnaryOperator::Minus | UnaryOperator::Plus)
                && matches!(unary.argument, Expression::NumberLiteral(_))
        }
        Expression::Identifier(_)
        | Expression::This(_)
        | Expression::Super(_)
        | Expression::MetaProperty(_)
        | Expression::Function(_)
        | Expression::Arrow(_)
        | Expression::Class(_)
        | Expression::Update(_)
        | Expression::Binary(_)
        | Expression::PrivateIn(_)
        | Expression::Logical(_)
        | Expression::Assignment(_)
        | Expression::Conditional(_)
        | Expression::Call(_)
        | Expression::Jsx(_)
        | Expression::New(_)
        | Expression::Member(_)
        | Expression::Sequence(_)
        | Expression::TaggedTemplate(_)
        | Expression::Spread(_)
        | Expression::Await(_)
        | Expression::Yield(_)
        | Expression::Import(_) => false,
    }
}

// Most synthetic calls contain only a callee and one argument. Keep the
// common case inline, but preserve expected linear work for long lists.
struct DetachedChildren {
    inline: [NodeId; 4],
    len: usize,
    spill: Option<HashSet<NodeId>>,
}

impl DetachedChildren {
    fn new() -> Self {
        Self {
            inline: [NodeId(0); 4],
            len: 0,
            spill: None,
        }
    }

    fn insert(&mut self, child: NodeId) -> bool {
        if let Some(set) = &mut self.spill {
            return set.insert(child);
        }
        if self.inline[..self.len].contains(&child) {
            return false;
        }
        if self.len < self.inline.len() {
            self.inline[self.len] = child;
            self.len += 1;
        } else {
            self.spill = Some(self.inline.into_iter().chain([child]).collect());
        }
        true
    }
}

/// Transactional constructor for one detached compound node.
///
/// Child nodes must already be detached. Lists allocated through [`Self::list`] remain private to
/// the transaction and are committed only when the enclosing node payload references them with
/// the same role. This keeps transient half-owned lists out of the public IR API.
pub struct DetachedNodeBuilder<'program> {
    program: &'program mut TypedProgram,
    parent: NodeId,
    first_list: usize,
}

impl DetachedNodeBuilder<'_> {
    /// Allocate one list field for the node currently being built.
    pub fn list(
        &mut self,
        role: ChildRole,
        items: impl IntoIterator<Item = NodeId>,
    ) -> Result<ListId, TypedIrError> {
        debug_assert!(self.program.lists.len() >= self.first_list);
        let items = items.into_iter().collect::<Vec<_>>();
        let mut unique = DetachedChildren::new();
        for &item in &items {
            self.program.ensure_detached_builder_child(item)?;
            if !unique.insert(item) {
                return Err(error(
                    Some(item),
                    "detached node list contains the same occurrence more than once",
                ));
            }
            let category = self.program.nodes[item.index()].data.category();
            if !role_accepts(role, category) {
                return Err(error(
                    Some(item),
                    format!("{role:?} list does not accept {category:?} syntax"),
                ));
            }
        }
        let id = push_index(self.program.lists.len(), "list")?;
        let id = ListId(id);
        self.program.lists.push(IrList {
            id,
            parent: self.parent,
            role,
            items,
        });
        Ok(id)
    }
}

/// Owned standalone expression tree, suitable for validated defines and structured edits.
#[derive(Clone, Debug)]
pub struct TypedExpressionOwner {
    // Only lower_expression_owner constructs this immutable, validated tree.
    // Keep the root outside the Arc so the public const accessor stays const.
    root: NodeId,
    ir: std::sync::Arc<TypedProgram>,
    // The arena is immutable after lowering. Cloned define inputs share this
    // value across workers without caching mutable program revisions.
    fingerprint: std::sync::Arc<std::sync::OnceLock<u64>>,
}

impl PartialEq for TypedExpressionOwner {
    fn eq(&self, other: &Self) -> bool {
        self.ir == other.ir
    }
}

#[derive(Clone, Copy)]
enum ImportedOriginPolicy {
    External,
    Reanchor {
        anchor: Span,
        kind: SyntheticOriginKind,
    },
}

impl ImportedOriginPolicy {
    const fn map(self, _foreign: IrOrigin) -> IrOrigin {
        match self {
            Self::External => IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::External,
            },
            Self::Reanchor { anchor, kind } => IrOrigin::Synthetic {
                anchor: Some(anchor),
                kind,
            },
        }
    }
}

impl TypedExpressionOwner {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub fn nodes(&self) -> &[IrNode] {
        &self.ir.nodes
    }

    pub fn lists(&self) -> &[IrList] {
        &self.ir.lists
    }

    pub fn names(&self) -> &[IrName] {
        &self.ir.names
    }

    pub fn symbols(&self) -> &[IrSymbol] {
        &self.ir.symbols
    }

    pub fn node(&self, id: NodeId) -> Option<&IrNode> {
        self.ir.node(id)
    }

    pub fn fingerprint(&self) -> u64 {
        *self.fingerprint.get_or_init(|| self.ir.fingerprint())
    }

    pub fn validate(&self) -> Result<(), TypedIrError> {
        self.ir.validate_root(false)
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static CHILD_ENUMERATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static PREORDER_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl TypedProgram {
    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn nodes(&self) -> &[IrNode] {
        &self.nodes
    }

    pub fn lists(&self) -> &[IrList] {
        &self.lists
    }

    pub fn names(&self) -> &[IrName] {
        &self.names
    }

    pub fn symbols(&self) -> &[IrSymbol] {
        &self.symbols
    }

    pub fn node(&self, id: NodeId) -> Option<&IrNode> {
        self.nodes.get(id.index())
    }

    pub fn list(&self, id: ListId) -> Option<&IrList> {
        self.lists.get(id.index())
    }

    pub fn name(&self, id: NameId) -> Option<&IrName> {
        self.names.get(id.index())
    }

    pub fn symbol(&self, id: SymbolId) -> Option<&IrSymbol> {
        self.symbols.get(id as usize)
    }

    /// Allocate a stable optimizer-created binding identity.
    pub fn allocate_symbol(
        &mut self,
        original_name: impl Into<String>,
        decl_kind: DeclKind,
    ) -> Result<SymbolId, TypedIrError> {
        self.allocate_shared_symbol(original_name.into().into(), decl_kind)
    }

    pub(crate) fn reserve_symbols(&mut self, count: usize) {
        self.symbols.reserve_exact(count);
    }

    pub(crate) fn allocate_shared_symbol(
        &mut self,
        original_name: Arc<str>,
        decl_kind: DeclKind,
    ) -> Result<SymbolId, TypedIrError> {
        let id = u32::try_from(self.symbols.len())
            .map_err(|_| error(None, "typed IR symbol arena exceeded u32::MAX entries"))?;
        self.symbols.push(IrSymbol {
            emitted_name: original_name.clone(),
            original_name,
            decl_kind,
        });
        self.revision = self.revision.wrapping_add(1);
        Ok(id)
    }

    /// Update the canonical emitted spelling shared by future occurrences of a binding.
    pub(crate) fn set_symbol_emitted_name(
        &mut self,
        id: SymbolId,
        emitted: impl Into<String>,
    ) -> Result<(), TypedIrError> {
        let Some(symbol) = self.symbols.get_mut(id as usize) else {
            return Err(error(None, format!("unknown symbol id {id}")));
        };
        symbol.emitted_name = emitted.into().into();
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Change only the emitted spelling of one occurrence; the original spelling remains stable.
    pub fn set_emitted_name(
        &mut self,
        id: NameId,
        emitted: impl Into<String>,
    ) -> Result<(), TypedIrError> {
        let Some(name) = self.names.get_mut(id.index()) else {
            return Err(error(None, format!("unknown name id {}", id.index())));
        };
        name.emitted = emitted.into().into();
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Change the semantic identity attached to one name occurrence.
    pub fn set_name_symbol(
        &mut self,
        id: NameId,
        symbol: Option<SymbolId>,
    ) -> Result<(), TypedIrError> {
        if let Some(symbol) = symbol
            && self.symbol(symbol).is_none()
        {
            return Err(error(None, format!("unknown symbol id {symbol}")));
        }
        let Some(name) = self.names.get_mut(id.index()) else {
            return Err(error(None, format!("unknown name id {}", id.index())));
        };
        name.symbol = symbol;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Reassign source-map provenance without changing syntax ownership.
    pub fn set_origin(&mut self, id: NodeId, origin: IrOrigin) -> Result<(), TypedIrError> {
        self.ensure_live(id)?;
        self.nodes[id.index()].origin = origin;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Replace scalar syntax flags/operators while preserving the exact structural edge set.
    /// Rewrites which add, remove, or move children must use the detached builder plus
    /// [`Self::replace_node`] instead.
    pub fn replace_node_data(
        &mut self,
        id: NodeId,
        replacement: IrNodeData,
    ) -> Result<(), TypedIrError> {
        self.ensure_live(id)?;
        let current = &self.nodes[id.index()].data;
        if current.category() != replacement.category()
            || !same_edges(&current.edges(), &replacement.edges())
        {
            return Err(error(
                Some(id),
                "scalar payload replacement must preserve node category and structural edges",
            ));
        }
        let old = std::mem::replace(&mut self.nodes[id.index()].data, replacement);
        if let Err(error) = self.validate_grammar_ancestors(id) {
            self.nodes[id.index()].data = old;
            return Err(error);
        }
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Append a detached leaf which a later replace/splice operation can attach.
    pub fn append_detached_leaf(
        &mut self,
        data: IrNodeData,
        origin: IrOrigin,
    ) -> Result<NodeId, TypedIrError> {
        if !data.edges().is_empty() {
            return Err(error(
                None,
                "detached append currently accepts only leaf payloads",
            ));
        }
        self.append_detached_node_with(origin, |_| Ok(data))
    }

    /// Append one detached name occurrence. Optimizer-created names are independent occurrences;
    /// changing their emitted spelling never mutates another identifier with the same text.
    pub fn append_detached_name(
        &mut self,
        original: impl Into<String>,
        role: NameRole,
        syntax: NameSyntax,
        symbol: Option<SymbolId>,
        origin: IrOrigin,
    ) -> Result<NodeId, TypedIrError> {
        self.append_generated_name(&original.into(), role, syntax, symbol, origin)
    }

    pub(crate) fn append_generated_name(
        &mut self,
        spelling: &str,
        role: NameRole,
        syntax: NameSyntax,
        symbol: Option<SymbolId>,
        origin: IrOrigin,
    ) -> Result<NodeId, TypedIrError> {
        // Keep independent occurrences. Only immutable text can be shared,
        // and an alias with a distinct original spelling must stay distinct.
        let original: Arc<str> = if let Some(id) = symbol {
            let binding = self
                .symbol(id)
                .ok_or_else(|| error(None, format!("unknown symbol id {id} for detached name")))?;
            if binding.original_name() == spelling {
                binding.original_name.clone()
            } else {
                spelling.into()
            }
        } else {
            spelling.into()
        };
        let name = NameId(push_index(self.names.len(), "name")?);
        self.names.push(IrName {
            emitted: original.clone(),
            original,
            role,
            syntax,
            symbol,
        });
        match self.append_detached_leaf(IrNodeData::Name { name }, origin) {
            Ok(node) => Ok(node),
            Err(error) => {
                self.names.pop();
                Err(error)
            }
        }
    }

    /// Atomically append one detached compound node.
    ///
    /// The closure may allocate child lists through [`DetachedNodeBuilder::list`]. Every singular
    /// child and list item must already be a live detached subtree created by this program. On an
    /// error, all lists allocated by the closure are rolled back and no parent link is changed.
    pub fn append_detached_node_with(
        &mut self,
        origin: IrOrigin,
        build: impl FnOnce(&mut DetachedNodeBuilder<'_>) -> Result<IrNodeData, TypedIrError>,
    ) -> Result<NodeId, TypedIrError> {
        let parent = NodeId(push_index(self.nodes.len(), "node")?);
        let first_list = self.lists.len();
        let data = {
            let mut builder = DetachedNodeBuilder {
                program: self,
                parent,
                first_list,
            };
            match build(&mut builder) {
                Ok(data) => data,
                Err(error) => {
                    builder.program.lists.truncate(first_list);
                    return Err(error);
                }
            }
        };

        let validation = self.validate_detached_node_payload(parent, first_list, &data);
        if let Err(error) = validation {
            self.lists.truncate(first_list);
            return Err(error);
        }

        self.nodes.push(IrNode {
            id: parent,
            parent: None,
            origin,
            data,
            tombstone: false,
        });
        for edge in self.nodes[parent.index()].data.edges() {
            match edge {
                Edge::Child(role, child) => {
                    self.nodes[child.index()].parent = Some(ParentLink {
                        parent,
                        role,
                        list: None,
                    });
                }
                Edge::List(role, list) => {
                    for child in self.lists[list.index()].items.iter().copied() {
                        self.nodes[child.index()].parent = Some(ParentLink {
                            parent,
                            role,
                            list: Some(list),
                        });
                    }
                }
            }
        }
        if let Err(error) = self.validate_node_grammar(parent) {
            for child in self.child_ids_unchecked(parent) {
                self.nodes[child.index()].parent = None;
            }
            self.nodes.pop();
            self.lists.truncate(first_list);
            return Err(error);
        }
        self.revision = self.revision.wrapping_add(1);
        Ok(parent)
    }

    /// Deep-clone one live occurrence as a detached subtree. Node, list, and name identities are
    /// all fresh while syntax, emitted spellings, semantic symbols, and source origins are kept.
    /// This is the primitive used by branch promotion and proof-backed inlining.
    pub fn clone_detached_subtree(&mut self, source: NodeId) -> Result<NodeId, TypedIrError> {
        self.ensure_live(source)?;
        let node_len = self.nodes.len();
        let list_len = self.lists.len();
        let name_len = self.names.len();
        let revision = self.revision;
        match self.clone_detached_subtree_inner(source) {
            Ok(root) => {
                // A directive statement is only valid once its enclosing Program/FunctionBody
                // list exists. Deep cloning is bottom-up, so nested directives are temporarily
                // created detached before their cloned function body can adopt them. Recompute
                // directive provenance after the complete subtree has been assembled.
                self.normalize_cloned_directive_prologues(root);
                Ok(root)
            }
            Err(error) => {
                self.nodes.truncate(node_len);
                self.lists.truncate(list_len);
                self.names.truncate(name_len);
                self.revision = revision;
                Err(error)
            }
        }
    }

    /// Clone an owned expression tree into this arena as a detached subtree. All node/list/name
    /// identities are remapped; the owner may therefore be imported repeatedly without aliasing.
    pub fn import_expression_owner(
        &mut self,
        owner: &TypedExpressionOwner,
    ) -> Result<NodeId, TypedIrError> {
        self.import_expression_owner_with_policy(owner, ImportedOriginPolicy::External)
    }

    /// Import a parser-validated external expression and map all of its syntax to one trusted
    /// source occurrence in this program. Foreign 0-based parser spans are never copied into the
    /// host source-map domain.
    pub fn import_expression_owner_at(
        &mut self,
        owner: &TypedExpressionOwner,
        anchor: Span,
        kind: SyntheticOriginKind,
    ) -> Result<NodeId, TypedIrError> {
        if anchor.is_dummy() {
            return Err(error(
                None,
                "an imported expression source-map anchor must not be Span::DUMMY",
            ));
        }
        self.import_expression_owner_with_policy(
            owner,
            ImportedOriginPolicy::Reanchor { anchor, kind },
        )
    }

    fn import_expression_owner_with_policy(
        &mut self,
        owner: &TypedExpressionOwner,
        origin_policy: ImportedOriginPolicy,
    ) -> Result<NodeId, TypedIrError> {
        debug_assert!(owner.validate().is_ok());
        let node_offset = u32::try_from(self.nodes.len())
            .map_err(|_| error(None, "typed IR node arena exceeded u32::MAX entries"))?;
        let list_offset = u32::try_from(self.lists.len())
            .map_err(|_| error(None, "typed IR list arena exceeded u32::MAX entries"))?;
        let name_offset = u32::try_from(self.names.len())
            .map_err(|_| error(None, "typed IR name arena exceeded u32::MAX entries"))?;
        let symbol_offset = u32::try_from(self.symbols.len())
            .map_err(|_| error(None, "typed IR symbol arena exceeded u32::MAX entries"))?;
        checked_arena_growth(self.nodes.len(), owner.ir.nodes.len(), "node")?;
        checked_arena_growth(self.lists.len(), owner.ir.lists.len(), "list")?;
        checked_arena_growth(self.names.len(), owner.ir.names.len(), "name")?;
        checked_arena_growth(self.symbols.len(), owner.ir.symbols.len(), "symbol")?;

        self.symbols.extend(owner.ir.symbols.iter().cloned());
        self.names
            .extend(owner.ir.names.iter().cloned().map(|mut name| {
                name.symbol = name.symbol.map(|symbol| {
                    symbol
                        .checked_add(symbol_offset)
                        .expect("symbol arena growth was prevalidated")
                });
                name
            }));
        self.lists.extend(owner.ir.lists.iter().map(|list| {
            IrList {
                id: offset_list(list.id, list_offset),
                parent: offset_node(list.parent, node_offset),
                role: list.role,
                items: list
                    .items
                    .iter()
                    .map(|&node| offset_node(node, node_offset))
                    .collect(),
            }
        }));
        for node in &owner.ir.nodes {
            let mut data = node.data.clone();
            data.offset_ids(node_offset, list_offset, name_offset);
            self.nodes.push(IrNode {
                id: offset_node(node.id, node_offset),
                parent: node.parent.map(|parent| ParentLink {
                    parent: offset_node(parent.parent, node_offset),
                    role: parent.role,
                    list: parent.list.map(|list| offset_list(list, list_offset)),
                }),
                origin: origin_policy.map(node.origin),
                data,
                tombstone: node.tombstone,
            });
        }
        let root = offset_node(owner.root(), node_offset);
        debug_assert!(self.nodes[root.index()].parent.is_none());
        self.revision = self.revision.wrapping_add(1);
        self.validate()?;
        Ok(root)
    }

    /// A suspended module uses the same operand, including any recorded
    /// module request sites. Preserve node IDs and update both sides of its edge.
    pub(crate) fn suspend_await(&mut self, id: NodeId) -> Result<(), TypedIrError> {
        self.ensure_live(id)?;
        let IrNodeData::AwaitExpression { argument } = self.nodes[id.index()].data else {
            return Err(error(
                Some(id),
                "module suspension requires an await expression",
            ));
        };
        self.nodes[id.index()].data = IrNodeData::YieldExpression {
            argument: Some(argument),
            delegate: false,
        };
        self.nodes[argument.index()]
            .parent
            .as_mut()
            .expect("attached await operand")
            .role = ChildRole::YieldArgument;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Replace an attached node by a detached node ID and tombstone the removed subtree.
    pub fn replace_node(
        &mut self,
        target: NodeId,
        replacement: NodeId,
    ) -> Result<(), TypedIrError> {
        self.ensure_live(target)?;
        self.ensure_detached_live(replacement)?;
        if target == replacement {
            return Err(error(Some(target), "replacement must differ from target"));
        }
        let link = self.nodes[target.index()].parent;
        match link {
            None if target == self.root => {
                if self.nodes[replacement.index()].data.category() != NodeCategory::Program {
                    return Err(error(
                        Some(replacement),
                        "program root replacement must be Program syntax",
                    ));
                }
                self.root = replacement;
                self.nodes[replacement.index()].parent = None;
            }
            None => return Err(error(Some(target), "detached target is not the root")),
            Some(link) => {
                if !role_accepts(link.role, self.nodes[replacement.index()].data.category()) {
                    return Err(error(
                        Some(replacement),
                        format!(
                            "{:?} does not accept {:?} syntax",
                            link.role,
                            self.nodes[replacement.index()].data.category()
                        ),
                    ));
                }
                if let Some(list_id) = link.list {
                    let list = self
                        .lists
                        .get_mut(list_id.index())
                        .ok_or_else(|| error(Some(target), "parent list is missing"))?;
                    let Some(slot) = list.items.iter().position(|&item| item == target) else {
                        return Err(error(Some(target), "parent list does not contain target"));
                    };
                    list.items[slot] = replacement;
                } else {
                    let parent = &mut self.nodes[link.parent.index()];
                    if !parent.data.replace_singular(target, replacement) {
                        return Err(error(
                            Some(target),
                            "parent payload does not reference target",
                        ));
                    }
                }
                self.nodes[replacement.index()].parent = Some(link);
            }
        }
        self.nodes[target.index()].parent = None;
        self.mark_tombstone_subtree(target);
        self.revision = self.revision.wrapping_add(1);
        // The detached replacement was constructed through the typed builders (or cloned from a
        // validated subtree), and the role check above proves the changed edge. Re-validating the
        // complete arena for every local rewrite makes a pass quadratic on large modules. Validate
        // only the grammar path affected here; the scheduler still performs full-arena validation
        // at its transaction boundaries.
        self.validate_grammar_ancestors(replacement)
    }

    /// Detach a named export's declaration for insertion into the enclosing program.
    /// Its optional slot can be cleared without fabricating syntax: a validated export
    /// with a declaration has no specifiers, source or attributes, leaving an empty export.
    pub(crate) fn take_export_declaration(
        &mut self,
        export: NodeId,
    ) -> Result<NodeId, TypedIrError> {
        self.ensure_live(export)?;
        let IrNodeData::ExportNamedDeclaration { declaration, .. } =
            &mut self.nodes[export.index()].data
        else {
            return Err(error(Some(export), "expected a named export"));
        };
        let child = declaration
            .take()
            .ok_or_else(|| error(Some(export), "export has no declaration"))?;
        let node = &mut self.nodes[child.index()];
        debug_assert_eq!(
            node.parent,
            Some(ParentLink {
                parent: export,
                role: ChildRole::ExportDeclaration,
                list: None,
            })
        );
        node.parent = None;
        self.revision = self.revision.wrapping_add(1);
        Ok(child)
    }

    /// Move a validated call's arguments to a replacement expression. The original
    /// call keeps an empty argument list so replacing it only retires the old callee.
    pub(crate) fn take_call_arguments<const N: usize>(
        &mut self,
        call: NodeId,
    ) -> Result<[NodeId; N], TypedIrError> {
        self.ensure_live(call)?;
        let IrNodeData::CallExpression { arguments, .. } = self.nodes[call.index()].data else {
            return Err(error(Some(call), "expected a call expression"));
        };
        let items = &mut self.lists[arguments.index()].items;
        let children: [NodeId; N] = items
            .as_slice()
            .try_into()
            .map_err(|_| error(Some(call), "unexpected argument count"))?;
        items.clear();
        for child in children {
            let node = &mut self.nodes[child.index()];
            debug_assert_eq!(
                node.parent,
                Some(ParentLink {
                    parent: call,
                    role: ChildRole::Arguments,
                    list: Some(arguments),
                })
            );
            node.parent = None;
        }
        self.revision = self.revision.wrapping_add(1);
        Ok(children)
    }

    /// Move the expressions, retaining their IDs and every nested scope. The caller
    /// supplies disjoint runs from this statement list, without nested sequences.
    pub(crate) fn merge_expression_statements(
        &mut self,
        list: ListId,
        runs: &[Range<usize>],
        rewrite: impl Fn(IrOrigin) -> IrOrigin,
    ) -> Result<(), TypedIrError> {
        let statements = &self.lists[list.index()];
        let parent = statements.parent;
        let mut end = 0;
        for run in runs {
            if run.start < end || run.len() < 2 || run.end > statements.items.len() {
                return Err(error(Some(parent), "invalid expression run"));
            }
            for &id in &statements.items[run.clone()] {
                if !matches!(
                    self.nodes[id.index()].data,
                    IrNodeData::ExpressionStatement {
                        directive: false,
                        ..
                    }
                ) {
                    return Err(error(Some(id), "expected non-directive expression"));
                }
            }
            end = run.end;
        }
        for run in runs {
            let head = self.lists[list.index()].items[run.start];
            let sequence = NodeId(push_index(self.nodes.len(), "node")?);
            let expressions = ListId(push_index(self.lists.len(), "list")?);
            let origin = rewrite(self.nodes[head.index()].origin);
            let mut items = Vec::with_capacity(run.len());
            for &id in &self.lists[list.index()].items[run.clone()] {
                let IrNodeData::ExpressionStatement { expression, .. } =
                    self.nodes[id.index()].data
                else {
                    unreachable!()
                };
                self.nodes[expression.index()].parent = Some(ParentLink {
                    parent: sequence,
                    role: ChildRole::SequenceItems,
                    list: Some(expressions),
                });
                items.push(expression);
                if id != head {
                    let shell = &mut self.nodes[id.index()];
                    shell.data = IrNodeData::EmptyStatement;
                    shell.parent = None;
                    shell.tombstone = true;
                }
            }
            self.lists.push(IrList {
                id: expressions,
                parent: sequence,
                role: ChildRole::SequenceItems,
                items,
            });
            self.nodes.push(IrNode {
                id: sequence,
                origin,
                tombstone: false,
                parent: Some(ParentLink {
                    parent: head,
                    role: ChildRole::Expression,
                    list: None,
                }),
                data: IrNodeData::SequenceExpression { expressions },
            });
            self.nodes[head.index()].origin = origin;
            self.nodes[head.index()].data = IrNodeData::ExpressionStatement {
                expression: sequence,
                directive: false,
            };
        }
        self.lists[list.index()]
            .items
            .retain(|id| !self.nodes[id.index()].tombstone);
        self.revision = self.revision.wrapping_add(runs.len() as u64);
        self.validate_grammar_ancestors(parent)
    }

    /// Only the literal key changes. Keep the receiver and its references in place.
    pub(crate) fn simplify_member_key(
        &mut self,
        member: NodeId,
        origin: IrOrigin,
    ) -> Result<(NodeId, NameId), TypedIrError> {
        let IrNodeData::MemberExpression {
            property,
            property_kind: PropertyKeyKind::Computed,
            ..
        } = self.nodes[member.index()].data
        else {
            return Err(error(Some(member), "expected computed property"));
        };
        let IrNodeData::StringLiteral { value } = &self.nodes[property.index()].data else {
            return Err(error(Some(property), "expected string property"));
        };
        let original: Arc<str> = value
            .as_str()
            .ok_or_else(|| error(Some(property), "invalid property name"))?
            .into();
        let name = NameId(push_index(self.names.len(), "name")?);
        self.names.push(IrName {
            emitted: original.clone(),
            original,
            role: NameRole::Property,
            syntax: NameSyntax::Identifier,
            symbol: None,
        });
        self.nodes[property.index()].data = IrNodeData::Name { name };
        let node = &mut self.nodes[member.index()];
        node.origin = origin;
        let IrNodeData::MemberExpression { property_kind, .. } = &mut node.data else {
            unreachable!()
        };
        *property_kind = PropertyKeyKind::Identifier;
        self.revision = self.revision.wrapping_add(1);
        Ok((property, name))
    }

    /// Join disjoint runs of same-kind declarations. Only the redundant statement shells
    /// die. Declarators, their initializer subtrees and their source origins stay in place.
    pub(crate) fn merge_declarations(
        &mut self,
        list: ListId,
        runs: &[Range<usize>],
        rewrite: impl Fn(IrOrigin) -> IrOrigin,
    ) -> Result<(), TypedIrError> {
        let statements = &self.lists[list.index()];
        let parent = statements.parent;
        let mut end = 0;
        for run in runs {
            if run.start < end || run.len() < 2 || run.end > statements.items.len() {
                return Err(error(Some(parent), "invalid declaration run"));
            }
            let mut expected = None;
            for &id in &statements.items[run.clone()] {
                let IrNodeData::VariableDeclaration { kind, .. } = self.nodes[id.index()].data
                else {
                    return Err(error(Some(id), "expected variable declaration"));
                };
                if kind.is_using() || expected.is_some_and(|previous| previous != kind) {
                    return Err(error(Some(id), "incompatible variable declarations"));
                }
                expected = Some(kind);
            }
            end = run.end;
        }
        for run in runs {
            let head = self.lists[list.index()].items[run.start];
            let first = &mut self.nodes[head.index()];
            first.origin = rewrite(first.origin);
            let IrNodeData::VariableDeclaration {
                declarations: dest, ..
            } = first.data
            else {
                unreachable!()
            };
            let link = ParentLink {
                parent: head,
                role: ChildRole::DeclarationItems,
                list: Some(dest),
            };
            for index in run.start + 1..run.end {
                let id = self.lists[list.index()].items[index];
                let shell = &mut self.nodes[id.index()];
                let IrNodeData::VariableDeclaration { declarations, .. } = shell.data else {
                    unreachable!()
                };
                let children = std::mem::take(&mut self.lists[declarations.index()].items);
                for child in &children {
                    self.nodes[child.index()].parent = Some(link);
                }
                self.lists[dest.index()].items.extend(children);
                self.nodes[id.index()].parent = None;
                self.nodes[id.index()].tombstone = true;
            }
        }
        // Compact once even when a long block alternates between const and let runs.
        self.lists[list.index()]
            .items
            .retain(|id| !self.nodes[id.index()].tombstone);
        self.revision = self.revision.wrapping_add(runs.len() as u64);
        self.validate_grammar_ancestors(parent)
    }

    /// Move static requests ahead of user statements before lowering can merge
    /// their declarations or calls. The stable partition preserves directives,
    /// request order and all parent links, including the original source spans.
    pub(crate) fn hoist_static_requests(&mut self, body: ListId) {
        let statements = &mut self.lists[body.index()];
        debug_assert_eq!(statements.role, ChildRole::ProgramBody);
        let key = |id: &NodeId| {
            !matches!(
                self.nodes[id.index()].data,
                IrNodeData::ExpressionStatement {
                    directive: true,
                    ..
                } | IrNodeData::ImportDeclaration { .. }
                    | IrNodeData::ExportAllDeclaration { .. }
                    | IrNodeData::ExportNamedDeclaration {
                        source: Some(_),
                        ..
                    }
            )
        };
        if !statements.items.is_sorted_by_key(key) {
            statements.items.sort_by_key(key);
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Apply import expansions in source order. All positions refer to the original
    /// body, including when a namespace import expands into several statements.
    pub(crate) fn replace_imports(
        &mut self,
        body: ListId,
        edits: &[(usize, impl AsRef<[NodeId]>)],
    ) -> Result<(), TypedIrError> {
        let statements = &self.lists[body.index()];
        let parent = statements.parent;
        let role = statements.role;
        if role != ChildRole::ProgramBody || parent != self.root {
            return Err(error(Some(parent), "imports require the program body"));
        }
        let mut next = 0;
        // Fresh one-for-one replacements have increasing arena IDs. This
        // proves uniqueness without allocating a set or rebuilding the body.
        let mut last = None;
        let in_place = edits.iter().all(|(_, replacements)| {
            let [id] = replacements.as_ref() else {
                return false;
            };
            last.replace(*id).is_none_or(|prev| prev < *id)
        });
        let mut unique = HashSet::new();
        for (position, replacements) in edits {
            if *position < next || *position >= statements.items.len() {
                return Err(error(Some(parent), "invalid import position"));
            }
            let old = statements.items[*position];
            if !matches!(
                self.nodes[old.index()].data,
                IrNodeData::ImportDeclaration { .. }
            ) {
                return Err(error(Some(old), "expected an import declaration"));
            }
            next = position + 1;
            for &id in replacements.as_ref() {
                self.ensure_detached_live(id)?;
                if !role_accepts(role, self.nodes[id.index()].data.category())
                    || (!in_place && !unique.insert(id))
                {
                    return Err(error(Some(id), "expected a distinct replacement statement"));
                }
            }
        }
        let link = ParentLink {
            parent,
            role,
            list: Some(body),
        };
        if in_place {
            let mut removed = Vec::with_capacity(edits.len());
            for (position, replacements) in edits {
                let id = replacements.as_ref()[0];
                let old = std::mem::replace(&mut self.lists[body.index()].items[*position], id);
                self.nodes[id.index()].parent = Some(link);
                self.nodes[old.index()].parent = None;
                removed.push(old);
            }
            self.mark_tombstones(removed);
            self.revision = self.revision.wrapping_add(edits.len() as u64);
            return self.validate_node_grammar(parent);
        }
        let mut output = Vec::with_capacity(statements.items.len() - edits.len() + unique.len());
        let mut cursor = 0;
        for (position, replacements) in edits {
            output.extend_from_slice(&statements.items[cursor..*position]);
            output.extend_from_slice(replacements.as_ref());
            cursor = position + 1;
        }
        output.extend_from_slice(&statements.items[cursor..]);
        let original = std::mem::replace(&mut self.lists[body.index()].items, output);
        for (position, replacements) in edits {
            let old = original[*position];
            self.nodes[old.index()].parent = None;
            self.mark_tombstone_subtree(old);
            for &id in replacements.as_ref() {
                self.nodes[id.index()].parent = Some(link);
            }
        }
        self.revision = self.revision.wrapping_add(edits.len() as u64);
        self.validate_node_grammar(parent)
    }

    /// Move statements into another body without cloning their names, request sites
    /// or source origins. Only valid during a structural rewrite of the program.
    pub(crate) fn take_program_statements(&mut self, body: ListId) -> Vec<NodeId> {
        let list = &mut self.lists[body.index()];
        assert_eq!(list.parent, self.root);
        let statements = std::mem::take(&mut list.items);
        for &id in &statements {
            self.nodes[id.index()].parent = None;
        }
        self.revision = self.revision.wrapping_add(1);
        statements
    }

    /// Replace a range of a stable child list with detached node IDs.
    pub fn splice_list(
        &mut self,
        list_id: ListId,
        range: Range<usize>,
        replacements: &[NodeId],
    ) -> Result<Vec<NodeId>, TypedIrError> {
        let Some(list) = self.lists.get(list_id.index()) else {
            return Err(error(None, format!("unknown list id {}", list_id.index())));
        };
        if range.start > range.end || range.end > list.items.len() {
            return Err(error(
                None,
                format!(
                    "invalid splice range {:?} for {} items",
                    range,
                    list.items.len()
                ),
            ));
        }
        let mut unique = HashSet::new();
        for &replacement in replacements {
            self.ensure_detached_live(replacement)?;
            if replacements.len() > 1 && !unique.insert(replacement) {
                return Err(error(
                    Some(replacement),
                    "replacement list contains a duplicate node",
                ));
            }
            if !role_accepts(list.role, self.nodes[replacement.index()].data.category()) {
                return Err(error(
                    Some(replacement),
                    format!(
                        "{:?} list does not accept {:?} syntax",
                        list.role,
                        self.nodes[replacement.index()].data.category()
                    ),
                ));
            }
        }
        let parent = list.parent;
        let role = list.role;
        let removed = self.lists[list_id.index()].items[range.clone()].to_vec();
        for &node in &removed {
            self.nodes[node.index()].parent = None;
        }
        self.lists[list_id.index()]
            .items
            .splice(range, replacements.iter().copied());
        for &node in replacements {
            self.nodes[node.index()].parent = Some(ParentLink {
                parent,
                role,
                list: Some(list_id),
            });
        }
        for &node in &removed {
            self.mark_tombstone_subtree(node);
        }
        self.revision = self.revision.wrapping_add(1);
        // Parent/list ownership is established explicitly above. Only list-sensitive grammar at
        // the parent (and its ancestors) can change; whole-arena validation remains a pipeline
        // boundary invariant instead of an O(n) charge for every splice.
        self.validate_grammar_ancestors(parent)?;
        Ok(removed)
    }

    /// Tombstone a detached subtree. Attached syntax must first be removed with `splice_list` or
    /// replaced with `replace_node`, preventing mandatory child fields from becoming invalid.
    pub fn tombstone_subtree(&mut self, node: NodeId) -> Result<(), TypedIrError> {
        self.ensure_live(node)?;
        if self.nodes[node.index()].parent.is_some() || node == self.root {
            return Err(error(
                Some(node),
                "attached syntax cannot be tombstoned without a structural edit",
            ));
        }
        self.mark_tombstone_subtree(node);
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Deterministic root-first traversal of the live program.
    pub fn preorder(&self) -> Result<Vec<NodeId>, TypedIrError> {
        self.validate()?;
        self.preorder_validated()
    }

    /// Deterministic root-first traversal for an already-validated program revision.
    ///
    /// The typed scheduler validates at ownership boundaries and every mutator preserves local
    /// parent/list/grammar invariants. Internal passes use this entry so one logical traversal does
    /// not silently prepend another whole-arena validation sweep.
    pub(crate) fn preorder_validated(&self) -> Result<Vec<NodeId>, TypedIrError> {
        #[cfg(test)]
        PREORDER_WALKS.set(PREORDER_WALKS.get() + 1);
        // The arena bounds the full walk. Do not apply this reservation
        // to projected queries or walks rooted at a single expression.
        let mut nodes = Vec::with_capacity(self.nodes.len());
        self.collect_subtree(
            self.root,
            |_| true,
            |node| {
                nodes.push(node);
                None::<()>
            },
        )?;
        Ok(nodes)
    }

    /// Root-first traversal of one already-validated live subtree.
    ///
    /// Analysis rebuild validates the complete arena once at its boundary, then uses this helper
    /// for local escape and CFG queries. Re-scanning every name in the module for each expression
    /// made those queries quadratic on generated modules.
    pub(crate) fn subtree_preorder(&self, root: NodeId) -> Result<Vec<NodeId>, TypedIrError> {
        self.subtree_preorder_pruned(root, |_| true)
    }

    /// Internal current-tree traversal which omits a rejected node and its descendants. The
    /// caller owns the proof that no descendant contributes to its query; ordinary preorder
    /// always accepts every node and retains exactly the same traversal order.
    pub(crate) fn subtree_preorder_pruned(
        &self,
        root: NodeId,
        include: impl FnMut(NodeId) -> bool,
    ) -> Result<Vec<NodeId>, TypedIrError> {
        self.collect_subtree(root, include, Some)
    }

    /// Filter and project during traversal so queries need not retain every visited ID.
    pub(crate) fn collect_subtree<T>(
        &self,
        root: NodeId,
        mut include: impl FnMut(NodeId) -> bool,
        mut project: impl FnMut(NodeId) -> Option<T>,
    ) -> Result<Vec<T>, TypedIrError> {
        self.ensure_live(root)?;
        // Taking the buffer instead of holding a borrow also permits nested walks.
        thread_local! {
            static STACK: std::cell::Cell<Vec<NodeId>> = const { std::cell::Cell::new(Vec::new()) };
        }
        let mut stack = STACK.take();
        stack.push(root);
        let mut output = Vec::new();
        while let Some(node) = stack.pop() {
            if !include(node) {
                continue;
            }
            self.nodes
                .get(node.index())
                .ok_or_else(|| error(Some(node), "unknown node"))?;
            if let Some(item) = project(node) {
                output.push(item);
            }
            let start = stack.len();
            self.append_child_ids_unchecked(node, &mut stack);
            stack[start..].reverse();
        }
        if stack.capacity() <= 4096 {
            STACK.set(stack);
        }
        Ok(output)
    }

    /// Pointer-free deterministic structural fingerprint.
    pub fn fingerprint(&self) -> u64 {
        let mut hash = Fnv64::new();
        hash.write(format!("root={:?};revision={};", self.root, self.revision).as_bytes());
        for name in &self.names {
            hash.write(format!("name={name:?};").as_bytes());
        }
        for symbol in &self.symbols {
            hash.write(format!("symbol={symbol:?};").as_bytes());
        }
        for list in &self.lists {
            hash.write(format!("list={list:?};").as_bytes());
        }
        for node in &self.nodes {
            hash.write(format!("node={node:?};").as_bytes());
        }
        hash.finish()
    }

    /// Check ownership, parent-role, list and reachability invariants.
    pub fn validate(&self) -> Result<(), TypedIrError> {
        self.validate_root(true)
    }

    fn validate_root(&self, require_program: bool) -> Result<(), TypedIrError> {
        self.validate_with_symbols(require_program, |_| {})
    }

    /// Observe symbol occurrences in the program tree during the mandatory
    /// reachability check. Detached trees are validated but never emitted.
    pub(crate) fn validate_with_symbols(
        &self,
        require_program: bool,
        mut visit: impl FnMut(SymbolId),
    ) -> Result<(), TypedIrError> {
        let Some(root) = self.nodes.get(self.root.index()) else {
            return Err(error(None, "root node is missing"));
        };
        if root.tombstone || root.parent.is_some() {
            return Err(error(Some(self.root), "root must be live and detached"));
        }
        if require_program && !matches!(root.data, IrNodeData::Program { .. }) {
            return Err(error(
                Some(self.root),
                "program root must contain Program syntax",
            ));
        }
        // Take ownership rather than borrowing across the visitor. Nested
        // validation gets its own buffers and oversized modules release theirs.
        // Record the already checked child IDs in arena order. Reachability
        // still has to detect duplicates and cycles, including detached trees,
        // but it need not decode every syntax variant and list a second time.
        #[derive(Default)]
        struct Scratch {
            reachable: Vec<bool>,
            stack: Vec<NodeId>,
            offsets: Vec<usize>,
            children: Vec<NodeId>,
        }
        thread_local! {
            static SCRATCH: std::cell::Cell<Scratch> = const { std::cell::Cell::new(Scratch {
                reachable: Vec::new(), stack: Vec::new(), offsets: Vec::new(), children: Vec::new(),
            }) };
        }
        let mut scratch = SCRATCH.take();
        let Scratch {
            reachable,
            stack,
            offsets,
            children,
        } = &mut scratch;
        offsets.reserve(self.nodes.len() + 1);
        children.reserve(self.nodes.len());
        offsets.push(0);
        let mut live = 0usize;
        let mut has_templates = false;
        for (index, node) in self.nodes.iter().enumerate() {
            if node.id.index() != index {
                return Err(error(
                    Some(node.id),
                    "node ID does not match arena position",
                ));
            }
            if let IrNodeData::Name { name } = node.data
                && self.names.get(name.index()).is_none()
            {
                return Err(error(
                    Some(node.id),
                    "name node references an unknown NameId",
                ));
            }
            if let IrNodeData::Name { name } = node.data
                && let Some(symbol) = self.names[name.index()].symbol
                && self.symbols.get(symbol as usize).is_none()
            {
                return Err(error(
                    Some(node.id),
                    format!("name occurrence references unknown symbol id {symbol}"),
                ));
            }
            for &edge in node.data.edges().iter() {
                match edge {
                    Edge::Child(role, child) => {
                        let Some(record) = self.nodes.get(child.index()) else {
                            return Err(error(
                                Some(node.id),
                                format!("child {} is missing", child.index()),
                            ));
                        };
                        if !role_accepts(role, record.data.category()) {
                            return Err(error(
                                Some(child),
                                format!(
                                    "{role:?} does not accept {:?} syntax",
                                    record.data.category()
                                ),
                            ));
                        }
                        let expected = ParentLink {
                            parent: node.id,
                            role,
                            list: None,
                        };
                        if record.parent != Some(expected) {
                            return Err(error(
                                Some(child),
                                format!("singular parent link mismatch for {role:?}"),
                            ));
                        }
                        if !node.tombstone && record.tombstone {
                            return Err(error(
                                Some(child),
                                "live node references a tombstone child",
                            ));
                        }
                        if !node.tombstone {
                            children.push(child);
                        }
                    }
                    Edge::List(role, list_id) => {
                        let Some(list) = self.lists.get(list_id.index()) else {
                            return Err(error(
                                Some(node.id),
                                format!("child list {} is missing", list_id.index()),
                            ));
                        };
                        if list.id != list_id || list.parent != node.id || list.role != role {
                            return Err(error(
                                Some(node.id),
                                format!("list ownership mismatch for {role:?}"),
                            ));
                        }
                        if !node.tombstone {
                            children.extend_from_slice(&list.items);
                        }
                        for &child in &list.items {
                            let Some(record) = self.nodes.get(child.index()) else {
                                return Err(error(
                                    Some(node.id),
                                    format!("list child {} is missing", child.index()),
                                ));
                            };
                            if !role_accepts(role, record.data.category()) {
                                return Err(error(
                                    Some(child),
                                    format!(
                                        "{role:?} list does not accept {:?} syntax",
                                        record.data.category()
                                    ),
                                ));
                            }
                            let expected = ParentLink {
                                parent: node.id,
                                role,
                                list: Some(list_id),
                            };
                            if record.parent != Some(expected) {
                                return Err(error(
                                    Some(child),
                                    format!("list parent link mismatch for {role:?}"),
                                ));
                            }
                            if !node.tombstone && record.tombstone {
                                return Err(error(
                                    Some(child),
                                    "live list contains a tombstone child",
                                ));
                            }
                        }
                    }
                }
            }
            offsets.push(children.len());
            has_templates |= matches!(node.data, IrNodeData::TemplateLiteral { .. });
            if !node.tombstone {
                live += 1;
                if node.parent.is_none() {
                    stack.push(node.id);
                }
                self.validate_node_grammar(node.id)?;
            }
        }
        for (index, list) in self.lists.iter().enumerate() {
            if list.id.index() != index {
                return Err(error(
                    None,
                    format!("list ID {} does not match arena position", list.id.index()),
                ));
            }
        }
        if has_templates {
            for node in &self.nodes {
                if let IrNodeData::TemplateLiteral {
                    quasis,
                    expressions,
                } = node.data
                {
                    self.validate_template_lengths(node.id, quasis, expressions)?;
                }
            }
        }
        reachable.resize(self.nodes.len(), false);
        let mut visited = 0;
        let mut in_program = false;
        while let Some(node) = stack.pop() {
            if std::mem::replace(&mut reachable[node.index()], true) {
                return Err(error(
                    Some(node),
                    "live structure contains a cycle or duplicate child",
                ));
            }
            visited += 1;
            let record = &self.nodes[node.index()];
            if record.parent.is_none() {
                in_program = node == self.root;
            }
            if in_program
                && let IrNodeData::Name { name } = record.data
                && let Some(symbol) = self.names[name.index()].symbol
            {
                visit(symbol);
            }
            stack.extend_from_slice(&children[offsets[node.index()]..offsets[node.index() + 1]]);
        }
        if visited != live {
            for node in &self.nodes {
                if !node.tombstone && !reachable[node.id.index()] {
                    return Err(error(
                        Some(node.id),
                        "live node is unreachable from every detached root",
                    ));
                }
            }
        }
        if reachable.capacity() <= 16384
            && stack.capacity() <= 4096
            && children.capacity() <= 16384
            && offsets.capacity() <= 16384
        {
            reachable.clear();
            offsets.clear();
            children.clear();
            SCRATCH.set(scratch);
        }
        Ok(())
    }

    fn validate_template_lengths(
        &self,
        node: NodeId,
        quasis: ListId,
        expressions: ListId,
    ) -> Result<(), TypedIrError> {
        let q = self
            .lists
            .get(quasis.index())
            .map_or(0, |list| list.items.len());
        let e = self
            .lists
            .get(expressions.index())
            .map_or(0, |list| list.items.len());
        if q != e + 1 {
            return Err(error(
                Some(node),
                format!("template must have expressions + 1 quasis, found {q} and {e}"),
            ));
        }
        Ok(())
    }

    fn child_ids_unchecked(&self, node: NodeId) -> Vec<NodeId> {
        let mut children = Vec::new();
        self.append_child_ids_unchecked(node, &mut children);
        children
    }

    fn append_child_ids_unchecked(&self, node: NodeId, children: &mut Vec<NodeId>) {
        #[cfg(test)]
        CHILD_ENUMERATIONS.set(CHILD_ENUMERATIONS.get() + 1);
        // Tree walks only need the child IDs. Feed them straight to the traversal stack
        // without materializing the role table for every visited node, including leaves.
        self.nodes[node.index()]
            .data
            .for_each_edge(|edge| match edge {
                Edge::Child(_, child) => children.push(child),
                Edge::List(_, list) => children.extend_from_slice(&self.lists[list.index()].items),
            });
    }

    fn validate_node_grammar(&self, node: NodeId) -> Result<(), TypedIrError> {
        let invalid = |message: &str| error(Some(node), message);
        match self.nodes[node.index()].data() {
            IrNodeData::Program { body, .. } => self.validate_directive_list(*body, node)?,
            IrNodeData::VariableDeclaration { declarations, .. } => {
                if self.lists[declarations.index()].items.is_empty() {
                    return Err(invalid("variable declaration must contain a declarator"));
                }
            }
            IrNodeData::VariableDeclarator { .. } => {}
            IrNodeData::Function {
                context,
                name,
                parameters,
                ..
            } => {
                if *context == FunctionContext::Declaration && name.is_none() {
                    return Err(invalid("function declaration must have a name"));
                }
                if *context == FunctionContext::Method && name.is_some() {
                    return Err(invalid(
                        "method function payload cannot carry a function name",
                    ));
                }
                if let Some(parent) = self.nodes[node.index()].parent {
                    let expected = match context {
                        FunctionContext::Declaration | FunctionContext::Expression => None,
                        FunctionContext::ExportDefault => Some(ChildRole::ExportDefaultValue),
                        FunctionContext::Method => Some(ChildRole::MethodValue),
                    };
                    if expected.is_some_and(|role| parent.role != role) {
                        return Err(invalid(
                            "function context does not match its structural role",
                        ));
                    }
                }
                self.validate_rest_is_last(*parameters, node)?;
            }
            IrNodeData::FunctionBody { statements, .. } => {
                self.validate_directive_list(*statements, node)?;
            }
            IrNodeData::Class { context, name, .. } => {
                if *context == ClassContext::Declaration && name.is_none() {
                    return Err(invalid("class declaration must have a name"));
                }
                if let Some(parent) = self.nodes[node.index()].parent
                    && *context == ClassContext::ExportDefault
                    && parent.role != ChildRole::ExportDefaultValue
                {
                    return Err(invalid("class context does not match its structural role"));
                }
            }
            IrNodeData::Block { .. }
            | IrNodeData::EmptyStatement
            | IrNodeData::DebuggerStatement
            | IrNodeData::WhileStatement { .. }
            | IrNodeData::DoWhileStatement { .. }
            | IrNodeData::ReturnStatement { .. }
            | IrNodeData::BreakStatement { .. }
            | IrNodeData::ContinueStatement { .. }
            | IrNodeData::ThrowStatement { .. }
            | IrNodeData::LabeledStatement { .. }
            | IrNodeData::WithStatement { .. }
            | IrNodeData::NumberLiteral { .. }
            | IrNodeData::StringLiteral { .. }
            | IrNodeData::BooleanLiteral { .. }
            | IrNodeData::NullLiteral
            | IrNodeData::BigIntLiteral { .. }
            | IrNodeData::RegExpLiteral { .. }
            | IrNodeData::ThisExpression
            | IrNodeData::SuperExpression
            | IrNodeData::UnaryExpression { .. }
            | IrNodeData::UpdateExpression { .. }
            | IrNodeData::BinaryExpression { .. }
            | IrNodeData::LogicalExpression { .. }
            | IrNodeData::AssignmentExpression { .. }
            | IrNodeData::CallExpression { .. }
            | IrNodeData::JsxElement { .. }
            | IrNodeData::NewExpression { .. }
            | IrNodeData::TaggedTemplateExpression { .. }
            | IrNodeData::SpreadElement { .. }
            | IrNodeData::AwaitExpression { .. }
            | IrNodeData::YieldExpression { .. }
            | IrNodeData::ImportExpression { .. }
            | IrNodeData::StaticBlock { .. }
            | IrNodeData::AssignmentPattern { .. }
            | IrNodeData::RestPattern { .. }
            | IrNodeData::ImportAttributes { .. }
            | IrNodeData::ImportAttribute { .. }
            | IrNodeData::ExportSpecifier { .. } => {}
            IrNodeData::ExpressionStatement {
                expression,
                directive,
            } => {
                if *directive
                    && (!matches!(
                        self.nodes[expression.index()].data,
                        IrNodeData::StringLiteral { .. }
                    ) || self.nodes[node.index()].parent.is_none_or(|parent| {
                        !matches!(
                            parent.role,
                            ChildRole::ProgramBody | ChildRole::FunctionStatements
                        )
                    }))
                {
                    return Err(invalid(
                        "directive flag requires a string literal in a directive-prologue list",
                    ));
                }
            }
            IrNodeData::IfStatement {
                consequent,
                alternate,
                ..
            } => {
                if self.nodes[consequent.index()].data.category() != NodeCategory::Statement
                    || alternate.is_some_and(|alternate| {
                        self.nodes[alternate.index()].data.category() != NodeCategory::Statement
                    })
                {
                    return Err(invalid("if branches must be statement syntax"));
                }
            }
            IrNodeData::ForStatement {
                initializer,
                initializer_kind,
                ..
            } => match (initializer, initializer_kind) {
                (None, None) => {}
                (Some(initializer), Some(ForInitializerKind::Variable))
                    if matches!(
                        self.nodes[initializer.index()].data,
                        IrNodeData::VariableDeclaration { .. }
                    ) => {}
                (Some(initializer), Some(ForInitializerKind::Expression))
                    if matches!(
                        self.nodes[initializer.index()].data.category(),
                        NodeCategory::Expression | NodeCategory::Identifier
                    ) => {}
                _ => {
                    return Err(invalid(
                        "for initializer kind must match the optional initializer syntax",
                    ));
                }
            },
            IrNodeData::ForInStatement {
                left, left_kind, ..
            }
            | IrNodeData::ForOfStatement {
                left, left_kind, ..
            } => match left_kind {
                ForLeftKind::Variable
                    if matches!(
                        self.nodes[left.index()].data,
                        IrNodeData::VariableDeclaration { .. }
                    ) => {}
                ForLeftKind::Target
                    if matches!(
                        self.nodes[left.index()].data.category(),
                        NodeCategory::Expression | NodeCategory::Identifier
                    ) => {}
                _ => return Err(invalid("for-left kind does not match its child syntax")),
            },
            IrNodeData::SwitchStatement { cases, .. } => {
                let defaults = self.lists[cases.index()]
                    .items
                    .iter()
                    .filter(|case| {
                        matches!(
                            self.nodes[case.index()].data,
                            IrNodeData::SwitchCase { test: None, .. }
                        )
                    })
                    .count();
                if defaults > 1 {
                    return Err(invalid(
                        "switch statement cannot contain multiple default cases",
                    ));
                }
            }
            IrNodeData::SwitchCase { .. } => {}
            IrNodeData::TryStatement {
                block,
                handler,
                finalizer,
            } => {
                if handler.is_none() && finalizer.is_none() {
                    return Err(invalid("try statement requires a catch or finally clause"));
                }
                if !matches!(self.nodes[block.index()].data, IrNodeData::Block { .. })
                    || finalizer.is_some_and(|finalizer| {
                        !matches!(self.nodes[finalizer.index()].data, IrNodeData::Block { .. })
                    })
                {
                    return Err(invalid("try and finally children must be block statements"));
                }
            }
            IrNodeData::CatchClause { body, .. } => {
                if !matches!(self.nodes[body.index()].data, IrNodeData::Block { .. }) {
                    return Err(invalid("catch body must be a block statement"));
                }
            }
            IrNodeData::TemplateLiteral {
                quasis,
                expressions,
            } => {
                self.validate_template_lengths(node, *quasis, *expressions)?;
                let items = &self.lists[quasis.index()].items;
                for (index, quasi) in items.iter().enumerate() {
                    let IrNodeData::TemplateElement { tail, .. } = self.nodes[quasi.index()].data
                    else {
                        return Err(invalid("template quasi list contains non-quasi syntax"));
                    };
                    if tail != (index + 1 == items.len()) {
                        return Err(invalid("template tail flag does not match quasi position"));
                    }
                }
            }
            IrNodeData::TemplateElement { .. } => {}
            IrNodeData::Name { name } => {
                let name = &self.names[name.index()];
                let valid = match name.role {
                    NameRole::PrivateProperty => name.syntax == NameSyntax::PrivateIdentifier,
                    NameRole::ModuleSpecifier => name.syntax == NameSyntax::String,
                    NameRole::MetaKeyword => name.syntax == NameSyntax::Keyword,
                    NameRole::MetaProperty
                    | NameRole::Binding
                    | NameRole::Reference
                    | NameRole::AssignmentTarget
                    | NameRole::FunctionName
                    | NameRole::ClassName
                    | NameRole::LabelDeclaration
                    | NameRole::LabelReference
                    | NameRole::ImportBinding => name.syntax == NameSyntax::Identifier,
                    NameRole::Property
                    | NameRole::ImportName
                    | NameRole::ExportLocal
                    | NameRole::ExportedName
                    | NameRole::AttributeKey => {
                        matches!(name.syntax, NameSyntax::Identifier | NameSyntax::String)
                    }
                };
                if !valid {
                    return Err(invalid("name role and syntax are inconsistent"));
                }
            }
            IrNodeData::Identifier { name } => {
                if !self.name_node_has_syntax(*name, NameSyntax::Identifier) {
                    return Err(invalid("identifier must own an identifier-syntax name"));
                }
            }
            IrNodeData::PrivateInExpression { name, .. } => {
                if !self.name_node_has_syntax(*name, NameSyntax::PrivateIdentifier) {
                    return Err(invalid("private-brand check must own a private name"));
                }
            }
            IrNodeData::MetaProperty { meta, property } => {
                if !self.name_node_has_syntax(*meta, NameSyntax::Keyword)
                    || !self.name_node_has_syntax(*property, NameSyntax::Identifier)
                {
                    return Err(invalid("meta-property names have invalid syntax"));
                }
            }
            IrNodeData::ArrayExpression { .. } | IrNodeData::Elision => {}
            IrNodeData::ObjectExpression { .. } => {}
            IrNodeData::ObjectProperty {
                key,
                value,
                kind,
                method,
                shorthand,
                computed,
                prototype_setter,
            } => {
                self.validate_property_key(node, *key, *computed)?;
                if (*method || *kind != PropertyKind::Init)
                    && !matches!(self.nodes[value.index()].data, IrNodeData::Function { .. })
                {
                    return Err(invalid("method/accessor property value must be a function"));
                }
                if *shorthand
                    && (*method
                        || *computed
                        || *kind != PropertyKind::Init
                        || key.kind != PropertyKeyKind::Identifier
                        || !matches!(
                            self.nodes[value.index()].data,
                            IrNodeData::Identifier { .. }
                        ))
                {
                    return Err(invalid("object shorthand has incompatible syntax"));
                }
                if *prototype_setter
                    && (*computed
                        || *method
                        || *shorthand
                        || *kind != PropertyKind::Init
                        || !matches!(
                            key.kind,
                            PropertyKeyKind::Identifier | PropertyKeyKind::String
                        ))
                {
                    return Err(invalid("prototype-setter flags are inconsistent"));
                }
            }
            IrNodeData::MemberExpression {
                property,
                property_kind,
                ..
            } => self.validate_member_property(node, *property, *property_kind)?,
            IrNodeData::ConditionalExpression {
                consequent,
                alternate,
                ..
            } => {
                if !matches!(
                    self.nodes[consequent.index()].data.category(),
                    NodeCategory::Expression | NodeCategory::Identifier
                ) || !matches!(
                    self.nodes[alternate.index()].data.category(),
                    NodeCategory::Expression | NodeCategory::Identifier
                ) {
                    return Err(invalid("conditional branches must be expression syntax"));
                }
            }
            IrNodeData::SequenceExpression { expressions } => {
                if self.lists[expressions.index()].items.is_empty() {
                    return Err(invalid("sequence expression must not be empty"));
                }
            }
            IrNodeData::ArrowFunction { parameters, .. } => {
                self.validate_rest_is_last(*parameters, node)?;
            }
            IrNodeData::MethodDefinition {
                key,
                value,
                kind,
                computed,
                ..
            } => {
                self.validate_property_key(node, *key, *computed)?;
                if !matches!(
                    self.nodes[value.index()].data,
                    IrNodeData::Function {
                        context: FunctionContext::Method,
                        ..
                    }
                ) {
                    return Err(invalid(
                        "class method value must use method function context",
                    ));
                }
                if matches!(kind, MethodKind::Get | MethodKind::Set) {
                    let IrNodeData::Function { parameters, .. } = self.nodes[value.index()].data
                    else {
                        unreachable!()
                    };
                    let expected = usize::from(*kind == MethodKind::Set);
                    if self.lists[parameters.index()].items.len() != expected {
                        return Err(invalid("getter/setter parameter count is invalid"));
                    }
                }
            }
            IrNodeData::PropertyDefinition { key, computed, .. } => {
                self.validate_property_key(node, *key, *computed)?;
            }
            IrNodeData::ArrayPattern { elements } => {
                self.validate_rest_is_last(*elements, node)?;
            }
            IrNodeData::ObjectPattern { rest, .. } => {
                if rest.is_some_and(|rest| {
                    !matches!(
                        self.nodes[rest.index()].data,
                        IrNodeData::RestPattern { .. }
                    )
                }) {
                    return Err(invalid("object pattern rest child must be a rest pattern"));
                }
            }
            IrNodeData::ObjectPatternProperty {
                key,
                value,
                shorthand,
                computed,
            } => {
                self.validate_property_key(node, *key, *computed)?;
                let shorthand_value_is_compatible = match self.nodes[value.index()].data {
                    IrNodeData::Identifier { .. } => true,
                    IrNodeData::AssignmentPattern { left, .. } => {
                        matches!(self.nodes[left.index()].data, IrNodeData::Identifier { .. })
                    }
                    _ => false,
                };
                if *shorthand
                    && (*computed
                        || key.kind != PropertyKeyKind::Identifier
                        || !shorthand_value_is_compatible)
                {
                    return Err(invalid("object-pattern shorthand has incompatible syntax"));
                }
            }
            IrNodeData::ImportDeclaration { source, .. } => {
                if !self.module_source_node(*source) {
                    return Err(invalid("import source must be a string value"));
                }
            }
            IrNodeData::ImportSpecifier {
                kind,
                imported,
                local,
            } => {
                if (*kind == ImportSpecifierKind::Named) != imported.is_some() {
                    return Err(invalid(
                        "named import requires imported name; default/namespace forbid it",
                    ));
                }
                if !self.name_node_has_syntax(*local, NameSyntax::Identifier) {
                    return Err(invalid("import local must be an identifier-syntax name"));
                }
                if let Some(imported) = imported {
                    self.validate_module_name(node, *imported)?;
                }
            }
            IrNodeData::ExportNamedDeclaration {
                declaration,
                specifiers,
                source,
                attributes,
            } => {
                if declaration.is_some()
                    && (!self.lists[specifiers.index()].items.is_empty()
                        || source.is_some()
                        || attributes.is_some())
                {
                    return Err(invalid(
                        "export declaration cannot also contain specifiers/source/attributes",
                    ));
                }
                if source.is_none() && attributes.is_some() {
                    return Err(invalid("export attributes require a module source"));
                }
                if source.is_some_and(|source| !self.module_source_node(source)) {
                    return Err(invalid("export source must be a string value"));
                }
            }
            IrNodeData::ExportDefaultDeclaration { value, kind } => {
                let valid = match kind {
                    ExportDefaultValueKind::Function => matches!(
                        self.nodes[value.index()].data,
                        IrNodeData::Function {
                            context: FunctionContext::ExportDefault,
                            ..
                        }
                    ),
                    ExportDefaultValueKind::Class => matches!(
                        self.nodes[value.index()].data,
                        IrNodeData::Class {
                            context: ClassContext::ExportDefault,
                            ..
                        }
                    ),
                    ExportDefaultValueKind::Expression => matches!(
                        self.nodes[value.index()].data.category(),
                        NodeCategory::Expression | NodeCategory::Identifier
                    ),
                };
                if !valid {
                    return Err(invalid("export-default kind does not match its value"));
                }
            }
            IrNodeData::ExportAllDeclaration {
                exported, source, ..
            } => {
                if !self.module_source_node(*source) {
                    return Err(invalid("export-all source must be a string value"));
                }
                if let Some(exported) = exported {
                    self.validate_module_name(node, *exported)?;
                }
            }
        }
        Ok(())
    }

    fn normalize_cloned_directive_prologues(&mut self, root: NodeId) {
        let mut stack = vec![root];
        let mut directive_lists = Vec::new();
        while let Some(node) = stack.pop() {
            match self.nodes[node.index()].data {
                IrNodeData::Program { body, .. } => directive_lists.push(body),
                IrNodeData::FunctionBody { statements, .. } => {
                    directive_lists.push(statements);
                }
                _ => {}
            }
            self.append_child_ids_unchecked(node, &mut stack);
        }
        for list in directive_lists {
            self.mark_directive_prefix(list);
        }
    }

    fn mark_directive_prefix(&mut self, list: ListId) {
        for &statement in &self.lists[list.index()].items {
            let IrNodeData::ExpressionStatement { expression, .. } =
                self.nodes[statement.index()].data
            else {
                break;
            };
            let candidate = matches!(
                self.nodes[expression.index()].data,
                IrNodeData::StringLiteral { .. }
            ) && matches!(
                (
                    self.nodes[statement.index()].origin,
                    self.nodes[expression.index()].origin
                ),
                (IrOrigin::Source(statement), IrOrigin::Source(expression))
                    if statement.lo == expression.lo
            );
            if !candidate {
                break;
            }
            let IrNodeData::ExpressionStatement { directive, .. } =
                &mut self.nodes[statement.index()].data
            else {
                unreachable!()
            };
            *directive = true;
        }
    }

    fn validate_grammar_ancestors(&self, node: NodeId) -> Result<(), TypedIrError> {
        let mut current = Some(node);
        let direct_parent = self.nodes[node.index()].parent.map(ParentLink::parent);
        while let Some(id) = current {
            let record = &self.nodes[id.index()];
            // The only grammar check at these two owners reads the directive
            // flags of immediate statements. A deeper edit cannot change them.
            if id == node
                || Some(id) == direct_parent
                || !matches!(
                    record.data,
                    IrNodeData::Program { .. } | IrNodeData::FunctionBody { .. }
                )
            {
                self.validate_node_grammar(id)?;
            }
            current = record.parent.map(ParentLink::parent);
        }
        Ok(())
    }

    fn name_node_has_syntax(&self, node: NodeId, syntax: NameSyntax) -> bool {
        matches!(
            self.nodes.get(node.index()).map(IrNode::data),
            Some(IrNodeData::Name { name }) if self.names[name.index()].syntax == syntax
        )
    }

    fn module_source_node(&self, node: NodeId) -> bool {
        self.name_node_has_syntax(node, NameSyntax::String)
            || matches!(
                self.nodes.get(node.index()).map(IrNode::data),
                Some(IrNodeData::StringLiteral { .. })
            )
    }

    fn validate_property_key(
        &self,
        owner: NodeId,
        key: IrPropertyKey,
        computed: bool,
    ) -> Result<(), TypedIrError> {
        let valid = match key.kind {
            PropertyKeyKind::Identifier => {
                !computed && self.name_node_has_syntax(key.value, NameSyntax::Identifier)
            }
            PropertyKeyKind::String => {
                !computed
                    && (self.name_node_has_syntax(key.value, NameSyntax::String)
                        || matches!(
                            self.nodes[key.value.index()].data,
                            IrNodeData::StringLiteral { .. }
                        ))
            }
            PropertyKeyKind::Number => {
                !computed
                    && matches!(
                        self.nodes[key.value.index()].data,
                        IrNodeData::NumberLiteral { .. }
                    )
            }
            PropertyKeyKind::Computed => {
                computed
                    && matches!(
                        self.nodes[key.value.index()].data.category(),
                        NodeCategory::Expression | NodeCategory::Identifier
                    )
            }
            PropertyKeyKind::Private => {
                !computed && self.name_node_has_syntax(key.value, NameSyntax::PrivateIdentifier)
            }
        };
        if valid {
            Ok(())
        } else {
            Err(error(
                Some(owner),
                "property-key kind/computed flag does not match its child syntax",
            ))
        }
    }

    fn validate_member_property(
        &self,
        owner: NodeId,
        property: NodeId,
        kind: PropertyKeyKind,
    ) -> Result<(), TypedIrError> {
        let valid = match kind {
            PropertyKeyKind::Identifier => {
                self.name_node_has_syntax(property, NameSyntax::Identifier)
            }
            PropertyKeyKind::Computed => matches!(
                self.nodes[property.index()].data.category(),
                NodeCategory::Expression | NodeCategory::Identifier
            ),
            PropertyKeyKind::Private => {
                self.name_node_has_syntax(property, NameSyntax::PrivateIdentifier)
            }
            PropertyKeyKind::String | PropertyKeyKind::Number => false,
        };
        if valid {
            Ok(())
        } else {
            Err(error(
                Some(owner),
                "member-property kind does not match its child syntax",
            ))
        }
    }

    fn validate_module_name(&self, owner: NodeId, name: IrModuleName) -> Result<(), TypedIrError> {
        let syntax = match name.kind {
            ModuleNameKind::Identifier => NameSyntax::Identifier,
            ModuleNameKind::String => NameSyntax::String,
        };
        if self.name_node_has_syntax(name.value, syntax) {
            Ok(())
        } else {
            Err(error(
                Some(owner),
                "module-name kind does not match its child syntax",
            ))
        }
    }

    fn validate_rest_is_last(&self, list: ListId, owner: NodeId) -> Result<(), TypedIrError> {
        let items = &self.lists[list.index()].items;
        if items.iter().enumerate().any(|(index, item)| {
            matches!(
                self.nodes[item.index()].data,
                IrNodeData::RestPattern { .. }
            ) && index + 1 != items.len()
        }) {
            Err(error(
                Some(owner),
                "rest pattern must be the final list item",
            ))
        } else {
            Ok(())
        }
    }

    fn validate_directive_list(&self, list: ListId, owner: NodeId) -> Result<(), TypedIrError> {
        #[cfg(test)]
        DIRECTIVE_ITEMS.set(DIRECTIVE_ITEMS.get() + self.lists[list.index()].items.len());
        let mut ended = false;
        for statement in &self.lists[list.index()].items {
            let directive = matches!(
                self.nodes[statement.index()].data,
                IrNodeData::ExpressionStatement {
                    directive: true,
                    ..
                }
            );
            if directive && ended {
                return Err(error(
                    Some(owner),
                    "directive statements must form one contiguous list prefix",
                ));
            }
            ended |= !directive;
        }
        Ok(())
    }

    fn ensure_live(&self, node: NodeId) -> Result<(), TypedIrError> {
        let Some(record) = self.nodes.get(node.index()) else {
            return Err(error(Some(node), "unknown node"));
        };
        if record.tombstone {
            return Err(error(Some(node), "node is tombstoned"));
        }
        Ok(())
    }

    fn ensure_detached_builder_child(&self, node: NodeId) -> Result<(), TypedIrError> {
        self.ensure_live(node)?;
        if node == self.root {
            return Err(error(
                Some(node),
                "the active program root cannot become a detached builder child",
            ));
        }
        if self.nodes[node.index()].parent.is_some() {
            return Err(error(
                Some(node),
                "compound-node children must be detached live subtrees",
            ));
        }
        Ok(())
    }

    fn validate_detached_node_payload(
        &self,
        parent: NodeId,
        first_list: usize,
        data: &IrNodeData,
    ) -> Result<(), TypedIrError> {
        let mut children = DetachedChildren::new();
        // NodeEdges contains at most four fields, independent of list length.
        let edges = data.edges();
        let references = |fields: &[Edge], id: ListId| {
            fields
                .iter()
                .any(|edge| matches!(edge, Edge::List(_, list) if *list == id))
        };
        for (index, edge) in edges.iter().copied().enumerate() {
            match edge {
                Edge::Child(role, child) => {
                    self.ensure_detached_builder_child(child)?;
                    let category = self.nodes[child.index()].data.category();
                    if !role_accepts(role, category) {
                        return Err(error(
                            Some(child),
                            format!("{role:?} does not accept {category:?} syntax"),
                        ));
                    }
                    if !children.insert(child) {
                        return Err(error(
                            Some(child),
                            "compound node cannot own one occurrence through multiple fields",
                        ));
                    }
                }
                Edge::List(role, list_id) => {
                    if list_id.index() < first_list || list_id.index() >= self.lists.len() {
                        return Err(error(
                            Some(parent),
                            "compound node references a list outside its builder transaction",
                        ));
                    }
                    if references(&edges[..index], list_id) {
                        return Err(error(
                            Some(parent),
                            "compound node references the same list through multiple fields",
                        ));
                    }
                    let list = &self.lists[list_id.index()];
                    if list.parent != parent || list.role != role {
                        return Err(error(
                            Some(parent),
                            format!("builder list ownership mismatch for {role:?}"),
                        ));
                    }
                    for &child in &list.items {
                        self.ensure_detached_builder_child(child)?;
                        if !children.insert(child) {
                            return Err(error(
                                Some(child),
                                "compound node cannot own one occurrence through multiple fields",
                            ));
                        }
                    }
                }
            }
        }
        for index in first_list..self.lists.len() {
            let list = ListId(u32::try_from(index).map_err(|_| {
                error(
                    Some(parent),
                    "typed IR list arena exceeded u32::MAX entries",
                )
            })?);
            if !references(&edges, list) {
                return Err(error(
                    Some(parent),
                    format!(
                        "builder list {} is not referenced by its node payload",
                        index
                    ),
                ));
            }
        }
        Ok(())
    }

    fn clone_detached_subtree_inner(&mut self, source: NodeId) -> Result<NodeId, TypedIrError> {
        let record = self
            .nodes
            .get(source.index())
            .cloned()
            .ok_or_else(|| error(Some(source), "unknown source subtree"))?;
        if record.tombstone {
            return Err(error(Some(source), "cannot clone a tombstoned subtree"));
        }

        if let IrNodeData::Name { name } = record.data {
            let cloned_name = self
                .names
                .get(name.index())
                .cloned()
                .ok_or_else(|| error(Some(source), "name node references an unknown NameId"))?;
            let new_name = NameId(push_index(self.names.len(), "name")?);
            self.names.push(cloned_name);
            return match self
                .append_detached_leaf(IrNodeData::Name { name: new_name }, record.origin)
            {
                Ok(node) => Ok(node),
                Err(error) => {
                    self.names.pop();
                    Err(error)
                }
            };
        }

        let mut data = record.data;
        if let IrNodeData::ExpressionStatement { directive, .. } = &mut data {
            *directive = false;
        }
        let edges = data.edges();
        let mut cloned_lists = Vec::new();
        for edge in edges {
            match edge {
                Edge::Child(_, old) => {
                    let new = self.clone_detached_subtree_inner(old)?;
                    if !data.replace_singular(old, new) {
                        return Err(error(
                            Some(source),
                            "failed to remap a singular child while cloning",
                        ));
                    }
                }
                Edge::List(role, old) => {
                    let items = self
                        .lists
                        .get(old.index())
                        .ok_or_else(|| error(Some(source), "source subtree list is missing"))?
                        .items
                        .clone();
                    let mut cloned = Vec::with_capacity(items.len());
                    for item in items {
                        cloned.push(self.clone_detached_subtree_inner(item)?);
                    }
                    cloned_lists.push((role, old, cloned));
                }
            }
        }

        self.append_detached_node_with(record.origin, move |builder| {
            for (role, old, items) in cloned_lists {
                let new = builder.list(role, items)?;
                if !data.replace_list(old, new) {
                    return Err(error(
                        Some(source),
                        "failed to remap a child list while cloning",
                    ));
                }
            }
            Ok(data)
        })
    }

    fn ensure_detached_live(&self, node: NodeId) -> Result<(), TypedIrError> {
        self.ensure_live(node)?;
        if self.nodes[node.index()].parent.is_some() || node == self.root {
            return Err(error(Some(node), "replacement node must be detached"));
        }
        Ok(())
    }

    fn mark_tombstone_subtree(&mut self, root: NodeId) {
        self.mark_tombstones(vec![root]);
    }

    fn mark_tombstones(&mut self, mut stack: Vec<NodeId>) {
        while let Some(node) = stack.pop() {
            self.append_child_ids_unchecked(node, &mut stack);
            self.nodes[node.index()].tombstone = true;
        }
    }
}

fn error(node: Option<NodeId>, message: impl Into<String>) -> TypedIrError {
    TypedIrError {
        node,
        message: message.into(),
    }
}

fn push_index(len: usize, kind: &str) -> Result<u32, TypedIrError> {
    u32::try_from(len).map_err(|_| {
        error(
            None,
            format!("typed IR {kind} arena exceeded u32::MAX entries"),
        )
    })
}

fn checked_arena_growth(current: usize, added: usize, kind: &str) -> Result<(), TypedIrError> {
    let last = current
        .checked_add(added)
        .ok_or_else(|| error(None, format!("typed IR {kind} arena size overflow")))?;
    u32::try_from(last).map_err(|_| {
        error(
            None,
            format!("typed IR {kind} arena exceeded u32::MAX entries"),
        )
    })?;
    Ok(())
}

fn offset_node(id: NodeId, offset: u32) -> NodeId {
    NodeId(
        id.0.checked_add(offset)
            .expect("node offset was prevalidated"),
    )
}

fn offset_list(id: ListId, offset: u32) -> ListId {
    ListId(
        id.0.checked_add(offset)
            .expect("list offset was prevalidated"),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Child(ChildRole, NodeId),
    List(ChildRole, ListId),
}

/// A node has at most four structural fields. Variable-length children live in the referenced
/// lists, so enumerating fields needs no heap allocation regardless of module/list size.
struct NodeEdges {
    items: [Edge; 4],
    len: usize,
}

impl NodeEdges {
    fn new() -> Self {
        Self {
            items: [Edge::List(ChildRole::ProgramBody, ListId(0)); 4],
            len: 0,
        }
    }

    fn push(&mut self, edge: Edge) {
        self.items[self.len] = edge;
        self.len += 1;
    }
}

impl std::ops::Deref for NodeEdges {
    type Target = [Edge];

    fn deref(&self) -> &[Edge] {
        &self.items[..self.len]
    }
}

impl IntoIterator for NodeEdges {
    type Item = Edge;
    type IntoIter = std::iter::Take<std::array::IntoIter<Edge, 4>>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter().take(self.len)
    }
}

fn same_edges(left: &[Edge], right: &[Edge]) -> bool {
    left == right
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeCategory {
    Program,
    Statement,
    Expression,
    Identifier,
    Pattern,
    Name,
    VariableDeclarator,
    FunctionBody,
    FunctionValue,
    ExportDefaultValue,
    ClassMember,
    SwitchCase,
    CatchClause,
    TemplateElement,
    Elision,
    ObjectMember,
    Spread,
    PatternProperty,
    ImportSpecifier,
    ImportAttributes,
    ImportAttribute,
    ExportSpecifier,
}

impl IrNodeData {
    fn category(&self) -> NodeCategory {
        match self {
            Self::Program { .. } => NodeCategory::Program,
            Self::Function { context, .. } => match context {
                FunctionContext::Declaration => NodeCategory::Statement,
                FunctionContext::Expression => NodeCategory::Expression,
                FunctionContext::ExportDefault => NodeCategory::ExportDefaultValue,
                FunctionContext::Method => NodeCategory::FunctionValue,
            },
            Self::Class { context, .. } => match context {
                ClassContext::Declaration => NodeCategory::Statement,
                ClassContext::Expression => NodeCategory::Expression,
                ClassContext::ExportDefault => NodeCategory::ExportDefaultValue,
            },
            Self::VariableDeclaration { .. }
            | Self::Block { .. }
            | Self::EmptyStatement
            | Self::DebuggerStatement
            | Self::ExpressionStatement { .. }
            | Self::IfStatement { .. }
            | Self::ForStatement { .. }
            | Self::ForInStatement { .. }
            | Self::ForOfStatement { .. }
            | Self::WhileStatement { .. }
            | Self::DoWhileStatement { .. }
            | Self::SwitchStatement { .. }
            | Self::ReturnStatement { .. }
            | Self::BreakStatement { .. }
            | Self::ContinueStatement { .. }
            | Self::ThrowStatement { .. }
            | Self::TryStatement { .. }
            | Self::LabeledStatement { .. }
            | Self::WithStatement { .. }
            | Self::ImportDeclaration { .. }
            | Self::ExportNamedDeclaration { .. }
            | Self::ExportDefaultDeclaration { .. }
            | Self::ExportAllDeclaration { .. } => NodeCategory::Statement,
            Self::VariableDeclarator { .. } => NodeCategory::VariableDeclarator,
            Self::FunctionBody { .. } => NodeCategory::FunctionBody,
            Self::NumberLiteral { .. }
            | Self::StringLiteral { .. }
            | Self::BooleanLiteral { .. }
            | Self::NullLiteral
            | Self::BigIntLiteral { .. }
            | Self::RegExpLiteral { .. }
            | Self::TemplateLiteral { .. }
            | Self::ThisExpression
            | Self::SuperExpression
            | Self::MetaProperty { .. }
            | Self::ArrayExpression { .. }
            | Self::ObjectExpression { .. }
            | Self::UnaryExpression { .. }
            | Self::UpdateExpression { .. }
            | Self::BinaryExpression { .. }
            | Self::PrivateInExpression { .. }
            | Self::LogicalExpression { .. }
            | Self::AssignmentExpression { .. }
            | Self::ConditionalExpression { .. }
            | Self::CallExpression { .. }
            | Self::JsxElement { .. }
            | Self::NewExpression { .. }
            | Self::MemberExpression { .. }
            | Self::SequenceExpression { .. }
            | Self::TaggedTemplateExpression { .. }
            | Self::AwaitExpression { .. }
            | Self::YieldExpression { .. }
            | Self::ImportExpression { .. }
            | Self::ArrowFunction { .. } => NodeCategory::Expression,
            Self::Identifier { .. } => NodeCategory::Identifier,
            Self::SpreadElement { .. } => NodeCategory::Spread,
            Self::Name { .. } => NodeCategory::Name,
            Self::TemplateElement { .. } => NodeCategory::TemplateElement,
            Self::Elision => NodeCategory::Elision,
            Self::ObjectProperty { .. } => NodeCategory::ObjectMember,
            Self::MethodDefinition { .. }
            | Self::PropertyDefinition { .. }
            | Self::StaticBlock { .. } => NodeCategory::ClassMember,
            Self::ArrayPattern { .. }
            | Self::ObjectPattern { .. }
            | Self::AssignmentPattern { .. }
            | Self::RestPattern { .. } => NodeCategory::Pattern,
            Self::ObjectPatternProperty { .. } => NodeCategory::PatternProperty,
            Self::SwitchCase { .. } => NodeCategory::SwitchCase,
            Self::CatchClause { .. } => NodeCategory::CatchClause,
            Self::ImportSpecifier { .. } => NodeCategory::ImportSpecifier,
            Self::ImportAttributes { .. } => NodeCategory::ImportAttributes,
            Self::ImportAttribute { .. } => NodeCategory::ImportAttribute,
            Self::ExportSpecifier { .. } => NodeCategory::ExportSpecifier,
        }
    }
}

fn role_accepts(role: ChildRole, category: NodeCategory) -> bool {
    use ChildRole as R;
    use NodeCategory as C;
    match role {
        R::ProgramBody
        | R::BlockBody
        | R::FunctionStatements
        | R::SwitchCaseBody
        | R::StaticBlockBody
        | R::LoopBody
        | R::LabeledBody
        | R::WithBody
        | R::TryBlock
        | R::FinallyBlock
        | R::CatchBody
        | R::ExportDeclaration => category == C::Statement,
        R::Consequent | R::Alternate => {
            matches!(category, C::Statement | C::Expression | C::Identifier)
        }
        R::DeclarationItems => category == C::VariableDeclarator,
        R::Binding | R::CatchParameter | R::FunctionParameters | R::PatternRest => {
            matches!(category, C::Pattern | C::Identifier)
        }
        R::PatternElements => matches!(category, C::Pattern | C::Identifier | C::Elision),
        R::Expression
        | R::Initializer
        | R::Test
        | R::ForTest
        | R::ForUpdate
        | R::ForRight
        | R::SwitchDiscriminant
        | R::SwitchCaseTest
        | R::ReturnArgument
        | R::ThrowArgument
        | R::WithObject
        | R::ClassSuper
        | R::Decorators
        | R::PropertyValue
        | R::UnaryArgument
        | R::UpdateArgument
        | R::Left
        | R::Right
        | R::Callee
        | R::Arguments
        | R::Object
        | R::SequenceItems
        | R::Tag
        | R::TemplateExpressions
        | R::SpreadArgument
        | R::AwaitArgument
        | R::YieldArgument
        | R::ImportSource
        | R::ImportOptions
        | R::PatternDefault => matches!(category, C::Expression | C::Identifier | C::Spread),
        R::ForInitializer | R::ForLeft => matches!(
            category,
            C::Statement | C::Expression | C::Identifier | C::Pattern
        ),
        R::FunctionName
        | R::ClassName
        | R::IdentifierName
        | R::Label
        | R::ImportImported
        | R::ImportLocal
        | R::AttributeKey
        | R::AttributeValue
        | R::ExportLocal
        | R::Exported
        | R::ExportAllName
        | R::MetaKeyword
        | R::MetaProperty
        | R::ModuleSource => matches!(category, C::Name | C::Expression),
        R::PrivateName => category == C::Name,
        R::FunctionBody => category == C::FunctionBody,
        R::ArrowBody => matches!(category, C::FunctionBody | C::Expression | C::Identifier),
        R::ClassMembers => category == C::ClassMember,
        R::MethodKey | R::PropertyKey | R::MemberProperty => {
            matches!(category, C::Name | C::Expression | C::Identifier)
        }
        R::MethodValue => category == C::FunctionValue,
        R::SwitchCases => category == C::SwitchCase,
        R::CatchClause => category == C::CatchClause,
        R::Template => category == C::Expression,
        R::TemplateQuasis => category == C::TemplateElement,
        R::ArrayElements => matches!(
            category,
            C::Expression | C::Identifier | C::Spread | C::Elision
        ),
        R::ObjectMembers => matches!(category, C::ObjectMember | C::Spread),
        R::PatternProperties => category == C::PatternProperty,
        R::ImportSpecifiers => category == C::ImportSpecifier,
        R::ImportAttributes => category == C::ImportAttributes,
        R::AttributeItems => category == C::ImportAttribute,
        R::ExportSpecifiers => category == C::ExportSpecifier,
        R::ExportDefaultValue => matches!(
            category,
            C::ExportDefaultValue | C::Expression | C::Identifier
        ),
    }
}

impl IrNodeData {
    fn edges(&self) -> NodeEdges {
        let mut edges = NodeEdges::new();
        self.for_each_edge(|edge| edges.push(edge));
        edges
    }

    fn for_each_edge(&self, mut visit: impl FnMut(Edge)) {
        use ChildRole as R;
        macro_rules! child {
            ($role:expr, $value:expr) => {
                visit(Edge::Child($role, $value))
            };
        }
        macro_rules! optional {
            ($role:expr, $value:expr) => {
                if let Some(value) = $value {
                    visit(Edge::Child($role, value));
                }
            };
        }
        macro_rules! list {
            ($role:expr, $value:expr) => {
                visit(Edge::List($role, $value))
            };
        }
        macro_rules! key {
            ($role:expr, $value:expr) => {
                child!($role, $value.value);
            };
        }
        match *self {
            Self::Program { body, .. } => list!(R::ProgramBody, body),
            Self::VariableDeclaration { declarations, .. } => {
                list!(R::DeclarationItems, declarations);
            }
            Self::VariableDeclarator {
                binding,
                initializer,
            } => {
                child!(R::Binding, binding);
                optional!(R::Initializer, initializer);
            }
            Self::Function {
                name,
                parameters,
                body,
                ..
            } => {
                optional!(R::FunctionName, name);
                list!(R::FunctionParameters, parameters);
                optional!(R::FunctionBody, body);
            }
            Self::FunctionBody { statements, .. } => list!(R::FunctionStatements, statements),
            Self::Class {
                name,
                super_class,
                members,
                decorators,
                ..
            } => {
                optional!(R::ClassName, name);
                optional!(R::ClassSuper, super_class);
                list!(R::ClassMembers, members);
                list!(R::Decorators, decorators);
            }
            Self::Block { body } => list!(R::BlockBody, body),
            Self::ExpressionStatement { expression, .. } => child!(R::Expression, expression),
            Self::IfStatement {
                test,
                consequent,
                alternate,
            } => {
                child!(R::Test, test);
                child!(R::Consequent, consequent);
                optional!(R::Alternate, alternate);
            }
            Self::ForStatement {
                initializer,
                test,
                update,
                body,
                ..
            } => {
                optional!(R::ForInitializer, initializer);
                optional!(R::ForTest, test);
                optional!(R::ForUpdate, update);
                child!(R::LoopBody, body);
            }
            Self::ForInStatement {
                left, right, body, ..
            }
            | Self::ForOfStatement {
                left, right, body, ..
            } => {
                child!(R::ForLeft, left);
                child!(R::ForRight, right);
                child!(R::LoopBody, body);
            }
            Self::WhileStatement { test, body } => {
                child!(R::Test, test);
                child!(R::LoopBody, body);
            }
            Self::DoWhileStatement { body, test } => {
                child!(R::LoopBody, body);
                child!(R::Test, test);
            }
            Self::SwitchStatement {
                discriminant,
                cases,
            } => {
                child!(R::SwitchDiscriminant, discriminant);
                list!(R::SwitchCases, cases);
            }
            Self::SwitchCase { test, consequent } => {
                optional!(R::SwitchCaseTest, test);
                list!(R::SwitchCaseBody, consequent);
            }
            Self::ReturnStatement { argument } => optional!(R::ReturnArgument, argument),
            Self::BreakStatement { label } | Self::ContinueStatement { label } => {
                optional!(R::Label, label);
            }
            Self::ThrowStatement { argument } => child!(R::ThrowArgument, argument),
            Self::TryStatement {
                block,
                handler,
                finalizer,
            } => {
                child!(R::TryBlock, block);
                optional!(R::CatchClause, handler);
                optional!(R::FinallyBlock, finalizer);
            }
            Self::CatchClause { parameter, body } => {
                optional!(R::CatchParameter, parameter);
                child!(R::CatchBody, body);
            }
            Self::LabeledStatement { label, body } => {
                child!(R::Label, label);
                child!(R::LabeledBody, body);
            }
            Self::WithStatement { object, body } => {
                child!(R::WithObject, object);
                child!(R::WithBody, body);
            }
            Self::TemplateLiteral {
                quasis,
                expressions,
            } => {
                list!(R::TemplateQuasis, quasis);
                list!(R::TemplateExpressions, expressions);
            }
            Self::Identifier { name } => child!(R::IdentifierName, name),
            Self::MetaProperty { meta, property } => {
                child!(R::MetaKeyword, meta);
                child!(R::MetaProperty, property);
            }
            Self::ArrayExpression { elements } => list!(R::ArrayElements, elements),
            Self::ObjectExpression { members } => list!(R::ObjectMembers, members),
            Self::ObjectProperty {
                key: property_key,
                value,
                ..
            } => {
                key!(R::PropertyKey, property_key);
                child!(R::PropertyValue, value);
            }
            Self::UnaryExpression { argument, .. } => child!(R::UnaryArgument, argument),
            Self::UpdateExpression { argument, .. } => child!(R::UpdateArgument, argument),
            Self::BinaryExpression { left, right, .. }
            | Self::LogicalExpression { left, right, .. }
            | Self::AssignmentExpression { left, right, .. } => {
                child!(R::Left, left);
                child!(R::Right, right);
            }
            Self::PrivateInExpression { name, right } => {
                child!(R::PrivateName, name);
                child!(R::Right, right);
            }
            Self::ConditionalExpression {
                test,
                consequent,
                alternate,
            } => {
                child!(R::Test, test);
                child!(R::Consequent, consequent);
                child!(R::Alternate, alternate);
            }
            Self::CallExpression {
                callee, arguments, ..
            }
            | Self::JsxElement { callee, arguments }
            | Self::NewExpression { callee, arguments } => {
                child!(R::Callee, callee);
                list!(R::Arguments, arguments);
            }
            Self::MemberExpression {
                object, property, ..
            } => {
                child!(R::Object, object);
                child!(R::MemberProperty, property);
            }
            Self::SequenceExpression { expressions } => list!(R::SequenceItems, expressions),
            Self::TaggedTemplateExpression { tag, quasi } => {
                child!(R::Tag, tag);
                child!(R::Template, quasi);
            }
            Self::SpreadElement { argument } => child!(R::SpreadArgument, argument),
            Self::AwaitExpression { argument } => child!(R::AwaitArgument, argument),
            Self::YieldExpression { argument, .. } => optional!(R::YieldArgument, argument),
            Self::ImportExpression { source, options } => {
                child!(R::ImportSource, source);
                optional!(R::ImportOptions, options);
            }
            Self::ArrowFunction {
                parameters, body, ..
            } => {
                list!(R::FunctionParameters, parameters);
                child!(R::ArrowBody, body);
            }
            Self::MethodDefinition {
                key: property_key,
                value,
                decorators,
                ..
            } => {
                key!(R::MethodKey, property_key);
                child!(R::MethodValue, value);
                list!(R::Decorators, decorators);
            }
            Self::PropertyDefinition {
                key: property_key,
                value,
                decorators,
                ..
            } => {
                key!(R::PropertyKey, property_key);
                optional!(R::PropertyValue, value);
                list!(R::Decorators, decorators);
            }
            Self::StaticBlock { body } => list!(R::StaticBlockBody, body),
            Self::ArrayPattern { elements } => list!(R::PatternElements, elements),
            Self::ObjectPattern { properties, rest } => {
                list!(R::PatternProperties, properties);
                optional!(R::PatternRest, rest);
            }
            Self::ObjectPatternProperty {
                key: property_key,
                value,
                ..
            } => {
                key!(R::PropertyKey, property_key);
                child!(R::Binding, value);
            }
            Self::AssignmentPattern { left, right } => {
                child!(R::Binding, left);
                child!(R::PatternDefault, right);
            }
            Self::RestPattern { argument } => child!(R::Binding, argument),
            Self::ImportDeclaration {
                specifiers,
                source,
                attributes,
            } => {
                list!(R::ImportSpecifiers, specifiers);
                child!(R::ModuleSource, source);
                optional!(R::ImportAttributes, attributes);
            }
            Self::ImportSpecifier {
                imported, local, ..
            } => {
                if let Some(imported) = imported {
                    child!(R::ImportImported, imported.value);
                }
                child!(R::ImportLocal, local);
            }
            Self::ImportAttributes { items, .. } => list!(R::AttributeItems, items),
            Self::ImportAttribute {
                key: attribute_key,
                value,
            } => {
                child!(R::AttributeKey, attribute_key.value);
                child!(R::AttributeValue, value);
            }
            Self::ExportNamedDeclaration {
                declaration,
                specifiers,
                source,
                attributes,
            } => {
                optional!(R::ExportDeclaration, declaration);
                list!(R::ExportSpecifiers, specifiers);
                optional!(R::ModuleSource, source);
                optional!(R::ImportAttributes, attributes);
            }
            Self::ExportSpecifier { local, exported } => {
                child!(R::ExportLocal, local.value);
                child!(R::Exported, exported.value);
            }
            Self::ExportDefaultDeclaration { value, .. } => child!(R::ExportDefaultValue, value),
            Self::ExportAllDeclaration {
                exported,
                source,
                attributes,
            } => {
                if let Some(exported) = exported {
                    child!(R::ExportAllName, exported.value);
                }
                child!(R::ModuleSource, source);
                optional!(R::ImportAttributes, attributes);
            }
            Self::NumberLiteral { .. }
            | Self::StringLiteral { .. }
            | Self::BooleanLiteral { .. }
            | Self::NullLiteral
            | Self::BigIntLiteral { .. }
            | Self::RegExpLiteral { .. }
            | Self::TemplateElement { .. }
            | Self::Name { .. }
            | Self::ThisExpression
            | Self::SuperExpression
            | Self::Elision
            | Self::EmptyStatement
            | Self::DebuggerStatement => {}
        }
    }

    fn replace_singular(&mut self, old: NodeId, new: NodeId) -> bool {
        let mut replaced = false;
        macro_rules! slot {
            ($value:expr) => {
                if *$value == old {
                    *$value = new;
                    replaced = true;
                }
            };
        }
        macro_rules! optional_slot {
            ($value:expr) => {
                if let Some(value) = $value.as_mut() {
                    slot!(value);
                }
            };
        }
        macro_rules! key_slot {
            ($value:expr) => {
                slot!(&mut $value.value);
            };
        }
        match self {
            Self::VariableDeclarator {
                binding,
                initializer,
            } => {
                slot!(binding);
                optional_slot!(initializer);
            }
            Self::Function { name, body, .. } => {
                optional_slot!(name);
                optional_slot!(body);
            }
            Self::Class {
                name, super_class, ..
            } => {
                optional_slot!(name);
                optional_slot!(super_class);
            }
            Self::ExpressionStatement { expression, .. } => slot!(expression),
            Self::IfStatement {
                test,
                consequent,
                alternate,
            } => {
                slot!(test);
                slot!(consequent);
                optional_slot!(alternate);
            }
            Self::ForStatement {
                initializer,
                test,
                update,
                body,
                ..
            } => {
                optional_slot!(initializer);
                optional_slot!(test);
                optional_slot!(update);
                slot!(body);
            }
            Self::ForInStatement {
                left, right, body, ..
            }
            | Self::ForOfStatement {
                left, right, body, ..
            } => {
                slot!(left);
                slot!(right);
                slot!(body);
            }
            Self::WhileStatement { test, body } => {
                slot!(test);
                slot!(body);
            }
            Self::DoWhileStatement { body, test } => {
                slot!(body);
                slot!(test);
            }
            Self::SwitchStatement { discriminant, .. } => slot!(discriminant),
            Self::SwitchCase { test, .. } => optional_slot!(test),
            Self::ReturnStatement { argument } | Self::YieldExpression { argument, .. } => {
                optional_slot!(argument)
            }
            Self::BreakStatement { label } | Self::ContinueStatement { label } => {
                optional_slot!(label)
            }
            Self::ThrowStatement { argument }
            | Self::UnaryExpression { argument, .. }
            | Self::UpdateExpression { argument, .. }
            | Self::SpreadElement { argument }
            | Self::AwaitExpression { argument }
            | Self::RestPattern { argument } => slot!(argument),
            Self::TryStatement {
                block,
                handler,
                finalizer,
            } => {
                slot!(block);
                optional_slot!(handler);
                optional_slot!(finalizer);
            }
            Self::CatchClause { parameter, body } => {
                optional_slot!(parameter);
                slot!(body);
            }
            Self::LabeledStatement { label, body } => {
                slot!(label);
                slot!(body);
            }
            Self::WithStatement { object, body } => {
                slot!(object);
                slot!(body);
            }
            Self::Identifier { name } => slot!(name),
            Self::MetaProperty { meta, property } => {
                slot!(meta);
                slot!(property);
            }
            Self::ObjectProperty { key, value, .. } => {
                key_slot!(key);
                slot!(value);
            }
            Self::BinaryExpression { left, right, .. }
            | Self::LogicalExpression { left, right, .. }
            | Self::AssignmentExpression { left, right, .. }
            | Self::AssignmentPattern { left, right } => {
                slot!(left);
                slot!(right);
            }
            Self::PrivateInExpression { name, right } => {
                slot!(name);
                slot!(right);
            }
            Self::ConditionalExpression {
                test,
                consequent,
                alternate,
            } => {
                slot!(test);
                slot!(consequent);
                slot!(alternate);
            }
            Self::CallExpression { callee, .. }
            | Self::JsxElement { callee, .. }
            | Self::NewExpression { callee, .. } => {
                slot!(callee)
            }
            Self::MemberExpression {
                object, property, ..
            } => {
                slot!(object);
                slot!(property);
            }
            Self::TaggedTemplateExpression { tag, quasi } => {
                slot!(tag);
                slot!(quasi);
            }
            Self::ImportExpression { source, options } => {
                slot!(source);
                optional_slot!(options);
            }
            Self::ArrowFunction { body, .. } => slot!(body),
            Self::MethodDefinition { key, value, .. } => {
                key_slot!(key);
                slot!(value);
            }
            Self::PropertyDefinition { key, value, .. } => {
                key_slot!(key);
                optional_slot!(value);
            }
            Self::ObjectPattern { rest, .. } => optional_slot!(rest),
            Self::ObjectPatternProperty { key, value, .. } => {
                key_slot!(key);
                slot!(value);
            }
            Self::ImportDeclaration {
                source, attributes, ..
            } => {
                slot!(source);
                optional_slot!(attributes);
            }
            Self::ImportSpecifier {
                imported, local, ..
            } => {
                if let Some(imported) = imported.as_mut() {
                    slot!(&mut imported.value);
                }
                slot!(local);
            }
            Self::ImportAttribute { key, value } => {
                slot!(&mut key.value);
                slot!(value);
            }
            Self::ExportNamedDeclaration {
                declaration,
                source,
                attributes,
                ..
            } => {
                optional_slot!(declaration);
                optional_slot!(source);
                optional_slot!(attributes);
            }
            Self::ExportSpecifier { local, exported } => {
                slot!(&mut local.value);
                slot!(&mut exported.value);
            }
            Self::ExportDefaultDeclaration { value, .. } => slot!(value),
            Self::ExportAllDeclaration {
                exported,
                source,
                attributes,
                ..
            } => {
                if let Some(exported) = exported.as_mut() {
                    slot!(&mut exported.value);
                }
                slot!(source);
                optional_slot!(attributes);
            }
            Self::Program { .. }
            | Self::VariableDeclaration { .. }
            | Self::FunctionBody { .. }
            | Self::Block { .. }
            | Self::EmptyStatement
            | Self::DebuggerStatement
            | Self::NumberLiteral { .. }
            | Self::StringLiteral { .. }
            | Self::BooleanLiteral { .. }
            | Self::NullLiteral
            | Self::BigIntLiteral { .. }
            | Self::RegExpLiteral { .. }
            | Self::TemplateLiteral { .. }
            | Self::TemplateElement { .. }
            | Self::Name { .. }
            | Self::ThisExpression
            | Self::SuperExpression
            | Self::ArrayExpression { .. }
            | Self::Elision
            | Self::ObjectExpression { .. }
            | Self::SequenceExpression { .. }
            | Self::StaticBlock { .. }
            | Self::ArrayPattern { .. }
            | Self::ImportAttributes { .. } => {}
        }
        replaced
    }

    fn replace_list(&mut self, old: ListId, new: ListId) -> bool {
        let mut replaced = false;
        macro_rules! list_slot {
            ($value:expr) => {
                if *$value == old {
                    *$value = new;
                    replaced = true;
                }
            };
        }
        match self {
            Self::Program { body, .. } => list_slot!(body),
            Self::VariableDeclaration { declarations, .. } => list_slot!(declarations),
            Self::Function { parameters, .. } | Self::ArrowFunction { parameters, .. } => {
                list_slot!(parameters);
            }
            Self::FunctionBody { statements, .. } => list_slot!(statements),
            Self::Class {
                members,
                decorators,
                ..
            } => {
                list_slot!(members);
                list_slot!(decorators);
            }
            Self::Block { body } => list_slot!(body),
            Self::SwitchStatement { cases, .. } => list_slot!(cases),
            Self::SwitchCase { consequent, .. } => list_slot!(consequent),
            Self::TemplateLiteral {
                quasis,
                expressions,
            } => {
                list_slot!(quasis);
                list_slot!(expressions);
            }
            Self::ArrayExpression { elements } | Self::ArrayPattern { elements } => {
                list_slot!(elements);
            }
            Self::ObjectExpression { members } => list_slot!(members),
            Self::CallExpression { arguments, .. }
            | Self::JsxElement { arguments, .. }
            | Self::NewExpression { arguments, .. } => {
                list_slot!(arguments);
            }
            Self::SequenceExpression { expressions } => list_slot!(expressions),
            Self::MethodDefinition { decorators, .. }
            | Self::PropertyDefinition { decorators, .. } => list_slot!(decorators),
            Self::StaticBlock { body } => list_slot!(body),
            Self::ObjectPattern { properties, .. } => list_slot!(properties),
            Self::ImportDeclaration { specifiers, .. } => list_slot!(specifiers),
            Self::ImportAttributes { items, .. } => list_slot!(items),
            Self::ExportNamedDeclaration { specifiers, .. } => list_slot!(specifiers),
            Self::VariableDeclarator { .. }
            | Self::EmptyStatement
            | Self::DebuggerStatement
            | Self::ExpressionStatement { .. }
            | Self::IfStatement { .. }
            | Self::ForStatement { .. }
            | Self::ForInStatement { .. }
            | Self::ForOfStatement { .. }
            | Self::WhileStatement { .. }
            | Self::DoWhileStatement { .. }
            | Self::ReturnStatement { .. }
            | Self::BreakStatement { .. }
            | Self::ContinueStatement { .. }
            | Self::ThrowStatement { .. }
            | Self::TryStatement { .. }
            | Self::CatchClause { .. }
            | Self::LabeledStatement { .. }
            | Self::WithStatement { .. }
            | Self::NumberLiteral { .. }
            | Self::StringLiteral { .. }
            | Self::BooleanLiteral { .. }
            | Self::NullLiteral
            | Self::BigIntLiteral { .. }
            | Self::RegExpLiteral { .. }
            | Self::TemplateElement { .. }
            | Self::Name { .. }
            | Self::Identifier { .. }
            | Self::ThisExpression
            | Self::SuperExpression
            | Self::MetaProperty { .. }
            | Self::Elision
            | Self::ObjectProperty { .. }
            | Self::UnaryExpression { .. }
            | Self::UpdateExpression { .. }
            | Self::BinaryExpression { .. }
            | Self::PrivateInExpression { .. }
            | Self::LogicalExpression { .. }
            | Self::AssignmentExpression { .. }
            | Self::ConditionalExpression { .. }
            | Self::MemberExpression { .. }
            | Self::TaggedTemplateExpression { .. }
            | Self::SpreadElement { .. }
            | Self::AwaitExpression { .. }
            | Self::YieldExpression { .. }
            | Self::ImportExpression { .. }
            | Self::ObjectPatternProperty { .. }
            | Self::AssignmentPattern { .. }
            | Self::RestPattern { .. }
            | Self::ImportSpecifier { .. }
            | Self::ImportAttribute { .. }
            | Self::ExportSpecifier { .. }
            | Self::ExportDefaultDeclaration { .. }
            | Self::ExportAllDeclaration { .. } => {}
        }
        replaced
    }

    fn offset_ids(&mut self, node_offset: u32, list_offset: u32, name_offset: u32) {
        let edges = self.edges();
        // Remap descending so a positive offset can never turn an already-rewritten low ID into
        // an unprocessed old ID (for example old list 0 -> 1 while old list 1 still exists).
        let mut child_ids = edges
            .iter()
            .filter_map(|edge| match edge {
                Edge::Child(_, child) => Some(*child),
                Edge::List(_, _) => None,
            })
            .collect::<Vec<_>>();
        child_ids.sort_unstable_by(|left, right| right.cmp(left));
        child_ids.dedup();
        for old in child_ids {
            let new = offset_node(old, node_offset);
            let replaced = self.replace_singular(old, new);
            debug_assert!(replaced);
        }
        let mut list_ids = edges
            .iter()
            .filter_map(|edge| match edge {
                Edge::Child(_, _) => None,
                Edge::List(_, list) => Some(*list),
            })
            .collect::<Vec<_>>();
        list_ids.sort_unstable_by(|left, right| right.cmp(left));
        list_ids.dedup();
        for old in list_ids {
            let new = offset_list(old, list_offset);
            let replaced = self.replace_list(old, new);
            debug_assert!(replaced);
        }
        if let Self::Name { name } = self {
            name.0 = name
                .0
                .checked_add(name_offset)
                .expect("name offset was prevalidated");
        }
    }
}

#[cfg(test)]
mod tests;
