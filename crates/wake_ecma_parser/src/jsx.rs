//! JSX 解析 + 降级（DESIGN §4.3，M4）。
//!
//! 路线：**解析时直接降级**为 automatic runtime 调用，产出标准 AST（`_jsx`/`_jsxs`/`_Fragment`
//! 调用 + 对象/数组字面量），**codegen 无需任何 JSX 逻辑**。模块顶部只注入实际调用的
//! automatic-runtime binding，依赖与 CJS 互操作全走现有机制。
//!
//! 词法配合：`>`/`}` 之后的子节点文本由 [`wake_ecma_lexer::Lexer::next_jsx_child_token`] 扫描；
//! 标签内部（名字/属性/`/`/`>`）用普通词法 + 少量原始字节判断（避开 `/` 的 regex 歧义、支持连字符名）。
//!
//! 覆盖：元素/片段、intrinsic（小写→字符串）与组件（大写/成员 `A.B`）、**命名空间名 `a:b`**
//! （整体作字符串类型，同 tsc）、属性（字符串/`{表达式}`/布尔简写/`{...spread}`）、连字符属性名
//! （`data-*`/`aria-*`）、`key`（提到第 3 参）、子节点（文本/`{表达式}`/嵌套元素）、自闭合、
//! HTML 实体解码。
//! 开闭标签必须精确匹配（含成员名、命名空间和片段）；不匹配生成 parser 错误，不能视为有效源码。
//!
//! **runtime 口径**由 [`crate::ParseOptions`] 决定：
//! - `jsx_import_source`（默认 `"@crab-dev/aot-dom"`）→ 导入 `<source>/jsx-runtime`；
//! - `jsx_dev` → 改用 **dev runtime**：`_jsxDEV(type, props, key, isStaticChildren,
//!   {fileName,lineNumber,columnNumber}, this)`（对齐 tsc 的开发期 automatic JSX 转换），
//!   供开发工具显示组件栈。
//!
//! 生产模式可将原生标签中多段静态字符串展开值并入普通属性，见 fold_host_spreads。
//! 其他 AOT DOM 展开属性按源码顺序分段。例如
//! `<Box a={x} {...p} b={y}>{z}</Box>` 的第二个参数为
//! `_mergeProps({ a: x }, p, { b: y, children: z })`。相邻的展开源之间不生成空对象。
//! 只有存在展开属性时才从同一 JSX 入口按需导入 `mergeProps`。展开表达式在这里原样保留，
//! 便于后续步骤分析其依赖。自定义 JSX 来源继续使用普通对象展开及目标语法降级。
//! 默认生产模式的封闭挂载模块可整体改用 `jsxBasic`。仅当所有自动调用都只需
//! 无属性本地组件、简单 HTML、固定文本属性、子节点和直接事件函数时选择。静态挂载优先，
//! 其余具名导入 mount 的生产入口按属性需求选择写入方式。固定宿主模板单独导入 jsxTemplate。
//!
//! JSX 属性字符串使用独立的原生词法模式：允许原始换行，反斜杠不转义引号；实体仍由 JSX 解码。
//! 支持 automatic runtime，不解析 classic runtime 的 `@jsx` pragma。

use wake_common::{Atom, Span};
use wake_ecma_ast::{
    ArrayExpression, AssignmentExpression, AssignmentOperator, CallExpression, Dependency,
    DependencyKind, Expression, Ident, ImportDeclaration, ImportSpecifier, LogicalExpression,
    LogicalOperator, MemberExpression, MemberProperty, ModuleExportName, ObjectExpression,
    ObjectMember, ObjectProperty, PropertyKey, PropertyKind, SpreadElement, Statement,
    StringLiteral, Visit, walk_expression,
};
use wake_ecma_lexer::{Token, TokenKind};
use wake_transform::SyntaxTransform;
use wake_transform_jsx::{
    Automatic, AutomaticJsxBinding, AutomaticJsxCall, AutomaticJsxCallKind, AutomaticJsxRuntime,
    Jsx,
};

use crate::{Parser, SourceNodeKind, SourceTokenContext};

mod rows;
mod text;

const STATIC_DOM: &str = "@crab-dev/aot-dom/static";

// These literal attributes have the same string semantics on HTML and SVG
// parents. Exclude setters, event names, CSS, refs and arbitrary computed keys.
fn fixed_attribute(interner: &wake_common::Interner, property: &ObjectProperty<'_>) -> bool {
    matches!(property.value, Expression::StringLiteral(_))
        && scalar_attribute(interner, property, false)
}

fn scalar_attribute(
    interner: &wake_common::Interner,
    property: &ObjectProperty<'_>,
    allow_disabled: bool,
) -> bool {
    if property.computed || property.method || property.kind != PropertyKind::Init {
        return false;
    }
    let allowed = |name: &str| {
        (allow_disabled && name == "disabled")
            || matches!(name, "className" | "htmlFor" | "id" | "title" | "role")
            || name
                .strip_prefix("aria-")
                .or_else(|| name.strip_prefix("data-"))
                .is_some_and(|suffix| {
                    !suffix.is_empty()
                        && suffix
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
    };
    match property.key {
        PropertyKey::Ident(id) => interner.with_resolved(id.name, allowed),
        PropertyKey::String(key) => interner.resolve_js(key.value).as_str().is_some_and(allowed),
        _ => false,
    }
}

// Include component properties in this check. A dynamic tag can resolve to
// a string, so classification cannot rely on the tag's spelling alone.
fn simple_attribute(name: &str) -> bool {
    match name {
        "className" | "htmlFor" => true,
        "style" | "ref" | "value" | "checked" | "disabled" | "hidden" | "indeterminate"
        | "multiple" | "muted" | "open" | "required" | "selected" => false,
        _ => {
            name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                || (name.starts_with("on") && name.bytes().all(|b| b.is_ascii_alphabetic()))
        }
    }
}

#[derive(Default)]
struct HostTemplateWork {
    hosts: usize,
    static_attributes: usize,
    bytes: usize,
    record: bool,
    text_input: bool,
    event: bool,
}

// Development JSX always passes six arguments. Only the synthetic key
// placeholder (never an explicit key expression) denotes an unkeyed site.
fn unkeyed_args<'a, 'b>(args: &'b [Expression<'a>]) -> &'b [Expression<'a>] {
    match args {
        [_, _, Expression::Identifier(key), _, _, _] if key.span.is_dummy() => &args[..2],
        _ => args,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum BasicMode {
    Plain,
    Fixed,
    Fields,
    // The ordinary basic factory cannot write scalar attributes or
    // expressions. Only select this mode if the local-state proof succeeds.
    Scalar,
}

struct BasicMount<'s> {
    cell_readers: wake_common::FxHashSet<Atom>,
    interner: &'s wake_common::Interner,
    atoms: crate::JsxAtoms,
    components: wake_common::FxHashSet<Atom>,
    valid: bool,
    has_element: bool,
    has_fields: bool,
    mode: BasicMode,
}

impl BasicMount<'_> {
    fn automatic(&self, call: &CallExpression<'_>) -> bool {
        matches!(call.callee, Expression::Identifier(id) if id.span == call.span &&
            (id.name == self.atoms.jsx || id.name == self.atoms.jsxs || id.name == self.atoms.jsx_dev))
    }

    fn child(&mut self, child: Expression<'_>) -> bool {
        match child {
            Expression::Identifier(_)
            | Expression::StringLiteral(_)
            | Expression::NumberLiteral(_) => true,
            Expression::Binary(_) | Expression::Conditional(_) => {
                self.mode = BasicMode::Scalar;
                true
            }
            // A reader in child position goes through the same element/render
            // path in both factories. Never infer a scalar type from a call.
            Expression::Call(call) => {
                self.automatic(call)
                    || (!call.optional
                        && call.arguments.is_empty()
                        && matches!(call.callee, Expression::Identifier(id) if self.cell_readers.contains(&id.name)))
            }
            Expression::Array(items) => items
                .elements
                .iter()
                .all(|item| item.is_some_and(|e| self.child(e))),
            _ => false,
        }
    }

    fn accepts(&mut self, call: &CallExpression<'_>) -> bool {
        // A third argument is a key. A non-literal props argument may be a spread.
        let [tag, Expression::Object(props)] = unkeyed_args(&call.arguments) else {
            return false;
        };
        if let Expression::Identifier(id) = tag {
            return props.properties.is_empty() && self.components.contains(&id.name);
        }
        let Expression::StringLiteral(tag) = tag else {
            return false;
        };
        let field = self.interner.resolve_js(tag.value);
        let field = field.as_str();
        if !matches!(
            field,
            Some(
                "button"
                    | "input"
                    | "textarea"
                    | "div"
                    | "span"
                    | "p"
                    | "main"
                    | "section"
                    | "article"
                    | "header"
                    | "footer"
                    | "label"
                    | "output"
                    | "strong"
                    | "b"
                    | "i"
                    | "em"
                    | "ul"
                    | "li"
                    | "ol"
                    | "nav"
                    | "aside"
                    | "a"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
            )
        ) {
            return false;
        }
        let control = matches!(field, Some("input" | "textarea"));
        self.has_fields |= control;
        self.has_element = true;
        props.properties.iter().all(|member| {
            let ObjectMember::Property(p) = member else {
                return false;
            };
            if fixed_attribute(self.interner, p) {
                if self.mode == BasicMode::Plain {
                    self.mode = BasicMode::Fixed;
                }
                return true;
            }
            if control
                && let PropertyKey::Ident(id) = p.key
                && !p.computed
                && !p.method
                && p.kind == PropertyKind::Init
                && self.interner.with_resolved(id.name, |name| {
                    name == "value"
                        || (field == Some("input")
                            && (name == "checked"
                                || (name == "type"
                                    && matches!(p.value, Expression::StringLiteral(_)))))
                })
            {
                return true;
            }
            if scalar_attribute(self.interner, p, true) {
                self.mode = BasicMode::Scalar;
                return true;
            }
            let PropertyKey::Ident(key) = p.key else {
                return false;
            };
            if p.computed || p.method || p.kind != PropertyKind::Init {
                return false;
            }
            if key.name == self.atoms.children {
                return self.child(p.value);
            }
            matches!(p.value, Expression::Arrow(_) | Expression::Function(_))
                && self.interner.with_resolved(key.name, |name| {
                    name.starts_with("on")
                        && name.as_bytes().get(2).is_some_and(u8::is_ascii_alphabetic)
                })
        })
    }
}

impl<'a> Visit<'a> for BasicMount<'_> {
    fn visit_expression(&mut self, expression: &Expression<'a>) {
        if !self.valid {
            return;
        }
        if let Expression::Call(call) = expression
            && self.automatic(call)
            && !self.accepts(call)
        {
            self.valid = false;
            return;
        }
        walk_expression(self, expression);
    }
}

impl<'a, 'src, const LOWER: bool> Parser<'a, 'src, LOWER> {
    fn num_lit(&self, value: f64) -> Expression<'a> {
        Expression::NumberLiteral(self.alloc(wake_ecma_ast::NumberLiteral {
            span: Span::DUMMY,
            value,
        }))
    }

    /// 驻留任意字符串为 Atom。
    fn intern_str(&self, s: &str) -> Atom {
        self.interner.intern(s)
    }

    /// 重新以「普通词法」从 `from` 取 token 到 `cur`（regex 关闭，用于 JSX 标签内部/恢复）。
    fn jsx_relex(&mut self, from: u32) {
        self.source_token(self.cur, SourceTokenContext::JsxTag);
        self.cur = self.lexer.next_at(from, false);
        self.lookahead = None;
        self.prev_end = from;
    }

    /// 重新以「表达式起始」从 `from` 取 token 到 `cur`（regex 允许，用于 `{表达式}`）。
    fn jsx_relex_expr(&mut self, from: u32) {
        self.source_token(self.cur, SourceTokenContext::JsxTag);
        self.cur = self.lexer.next_at(from, true);
        self.lookahead = None;
        self.prev_end = from;
    }

    fn jsx_relex_attribute(&mut self, from: u32) {
        self.source_token(self.cur, SourceTokenContext::JsxTag);
        self.cur = self.lexer.next_jsx_attribute_token(from);
        self.lookahead = None;
        self.prev_end = from;
    }

    fn ident_expr_atom(&self, span: Span, name: Atom) -> Expression<'a> {
        Expression::Identifier(self.alloc(Ident::new(span, name)))
    }

    fn automatic_jsx(&self) -> bool {
        self.script
            .is_none_or(|s| s.jsx == wake_common::JsxMode::Automatic)
    }

    fn automatic_jsx_runtime(&self) -> AutomaticJsxRuntime {
        if self.options.jsx_dev {
            AutomaticJsxRuntime::Development
        } else {
            AutomaticJsxRuntime::Production
        }
    }

    /// Keep historical aliases when they cannot capture source identifiers. A source occurrence
    /// selects a deterministic Wake-owned fallback; the conservative text check also protects
    /// unresolved references which would otherwise become captured by the synthetic import.
    fn automatic_jsx_alias(&self, binding: AutomaticJsxBinding) -> Atom {
        let preferred = binding.preferred_local();
        if !self.source_alias_taken(preferred) {
            return self.interner.intern(preferred);
        }

        let fallback = match binding {
            AutomaticJsxBinding::Jsx => "__wake_jsx",
            AutomaticJsxBinding::Jsxs => "__wake_jsxs",
            AutomaticJsxBinding::JsxTemplate => "__wake_jsx_template",
            AutomaticJsxBinding::JsxRecord => "__wake_jsx_record",
            AutomaticJsxBinding::Fragment => "__wake_fragment",
            AutomaticJsxBinding::JsxDev => "__wake_jsx_dev",
            AutomaticJsxBinding::MergeProps => "__wake_merge_props",
            AutomaticJsxBinding::Derive => "__wake_derive",
            AutomaticJsxBinding::HookArgs => "__wake_hook_args",
        };
        for suffix in 0_u32.. {
            let candidate = if suffix == 0 {
                fallback.to_string()
            } else {
                format!("{fallback}{suffix}")
            };
            if !self.source_alias_taken(&candidate) {
                return self.interner.intern(&candidate);
            }
        }
        unreachable!("the finite source cannot contain every generated JSX alias")
    }

    /// JSX 常量名的惰性预驻留：首次调用按固定顺序驻留 props/source key 与基础 alias，
    /// 之后复用（Atom 为 `Copy`），省去每个 JSX 元素对固定分片的锁 + 哈希 + 查找。
    fn jsx_atoms(&self) -> crate::JsxAtoms {
        if let Some(a) = self.jsx_atoms.get() {
            return a;
        }
        let a = crate::JsxAtoms {
            children: self.interner.intern("children"),
            jsx: self.automatic_jsx_alias(AutomaticJsxBinding::Jsx),
            jsxs: self.automatic_jsx_alias(AutomaticJsxBinding::Jsxs),
            fragment: self.automatic_jsx_alias(AutomaticJsxBinding::Fragment),
            jsx_dev: self.automatic_jsx_alias(AutomaticJsxBinding::JsxDev),
            file_name: self.interner.intern("fileName"),
            line_number: self.interner.intern("lineNumber"),
            column_number: self.interner.intern("columnNumber"),
        };
        self.jsx_atoms.set(Some(a));
        a
    }

    /// JSX 入口（`parse_primary_expression` 在 jsx 模式遇到 `<` 时调用，`cur == <`）。
    /// 解析整个元素/片段并降级；结束后恢复普通词法。
    pub(crate) fn parse_jsx_root(&mut self) -> Expression<'a> {
        let el = self.parse_jsx_element_or_fragment();
        // JSX 元素是一个值：其后 `/` 视为除号（regex 关闭）。
        self.cur = self.lexer.next_at(self.prev_end, false);
        self.lookahead = None;
        el
    }

    /// 解析一个 JSX 元素或片段（`cur == <`）。返回降级后的表达式；
    /// 返回时 `self.prev_end` = 末尾 `>` 之后的字节位置，`cur` 已失效（由调用方决定后续取词方式）。
    fn parse_jsx_element_or_fragment(&mut self) -> Expression<'a> {
        let lo = self.cur.span.lo;
        let after_lt = self.cur.span.hi;
        // 取 `<` 之后的标签 token（名字，或片段的 `>`）。
        self.jsx_relex(after_lt);
        let source_kind = if self.at(TokenKind::Gt) {
            SourceNodeKind::JsxFragment
        } else {
            SourceNodeKind::JsxElement
        };
        self.source_begin(source_kind, lo);
        self.source_begin(SourceNodeKind::JsxOpeningElement, lo);

        // 片段 `<> ... </>`。
        if self.at(TokenKind::Gt) {
            if self.automatic_jsx() {
                self.jsx_runtime_usage.insert(AutomaticJsxBinding::Fragment);
            }
            self.source_token(self.cur, SourceTokenContext::JsxTag);
            self.prev_end = self.cur.span.hi;
            self.source_end(self.prev_end);
            let children = self.parse_jsx_children();
            self.parse_jsx_closing("");
            let frag = if self.automatic_jsx() {
                self.ident_expr_atom(Span::new(lo, lo), self.jsx_atoms().fragment)
            } else {
                Expression::NullLiteral(Span::DUMMY)
            };
            self.source_end(self.prev_end);
            return self.build_jsx_call(lo, frag, None, self.new_vec(), children);
        }

        // 元素名 → intrinsic 字符串 或 组件标识符/成员。
        let name = self.parse_jsx_element_name();
        self.source_leaf(SourceNodeKind::JsxName, name.span());
        // TSX JSX 类型实参只参与类型检查，运行时直接擦除：`<Form<T> ... />`。
        if self.ts && self.at_type_lt() {
            self.ts_type_arguments();
        }
        // 属性 → 对象成员 + key。
        let (members, key) = self.parse_jsx_attributes();

        if self.at(TokenKind::Slash) {
            // 自闭合 `/>`。
            let after = self.cur.span.hi;
            self.jsx_relex(after);
            if !self.at(TokenKind::Gt) {
                self.error_expected(">");
            }
            self.source_token(self.cur, SourceTokenContext::JsxTag);
            self.prev_end = self.cur.span.hi;
            self.source_end(self.prev_end);
            self.source_end(self.prev_end);
            return self.build_jsx_call(lo, name, key, members, self.new_vec());
        }

        // `>`：开标签结束。
        if !self.at(TokenKind::Gt) {
            self.error_expected(">");
        }
        self.source_token(self.cur, SourceTokenContext::JsxTag);
        self.prev_end = self.cur.span.hi;
        self.source_end(self.prev_end);
        let children = self.parse_jsx_children();
        self.parse_jsx_closing(self.slice(name.span()));
        self.source_end(self.prev_end);
        self.build_jsx_call(lo, name, key, members, children)
    }

    /// 元素名：连字符/成员链。小写简单名 → intrinsic 字符串字面量；否则组件标识符/成员表达式。
    fn parse_jsx_element_name(&mut self) -> Expression<'a> {
        let lo = self.cur.span.lo;
        let first = self.jsx_read_name_raw();

        if self.at(TokenKind::Dot) {
            // 成员组件 `Foo.Bar.Baz`。
            let mut expr = self.jsx_name_ident(first);
            while self.at(TokenKind::Dot) {
                let after_dot = self.cur.span.hi;
                self.jsx_relex(after_dot);
                if self.at(TokenKind::PrivateIdent) {
                    self.error(self.cur.span, "JSX 不能使用私有名");
                }
                let seg = self.jsx_read_name_raw();
                let prop = Ident::new(seg, self.intern_slice(seg));
                expr = Expression::Member(self.alloc(MemberExpression {
                    span: Span::new(lo, seg.hi),
                    object: expr,
                    property: MemberProperty::Ident(prop),
                    optional: false,
                }));
            }
            if self.at(TokenKind::Colon) {
                self.error(self.cur.span, "JSX 成员名不能与命名空间混用");
            }
            return expr;
        }

        // 命名空间名 `a:b`（SVG/XML 场景，如 `<xlink:href>`）：整体作为**字符串类型**，
        // 与 tsc 一致（`<a:b/>` → `_jsx("a:b", …)`）——冒号不是合法标识符字符，不可能是组件。
        if self.at(TokenKind::Colon) {
            let after_colon = self.cur.span.hi;
            self.jsx_relex(after_colon);
            let second = self.jsx_read_name_raw();
            if self.at(TokenKind::Dot) {
                self.error(self.cur.span, "JSX 命名空间不能访问成员");
            }
            let full = Span::new(first.lo, second.hi);
            return Expression::StringLiteral(self.alloc(StringLiteral {
                span: full,
                value: self.interner.intern_js(self.slice(full)),
            }));
        }

        let raw = self.slice(first);
        if is_intrinsic_name(raw) {
            Expression::StringLiteral(self.alloc(StringLiteral {
                span: first,
                value: self.interner.intern_js(self.slice(first)),
            }))
        } else {
            self.jsx_name_ident(first)
        }
    }

    fn jsx_name_ident(&mut self, span: Span) -> Expression<'a> {
        let name = self.intern_slice(span);
        self.source_identifier(
            span,
            name,
            wake_ecma_ast::SourceIdentifierRole::ValueReference,
        );
        Expression::Identifier(self.alloc(Ident::new(span, name)))
    }

    /// 从 `cur`（名字段首 token）起，按 JSX 名字规则把连字符/后续名字符纳入同一 span，
    /// 然后把 `cur` 前移到名字之后的下一个标签 token。返回名字 span。
    fn jsx_read_name_raw(&mut self) -> Span {
        let lo = self.cur.span.lo;
        let bytes = self.source.as_bytes();
        let mut end = self.cur.span.hi as usize;
        while end < bytes.len() {
            let c = bytes[end];
            if c == b'-' || c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
                end += 1;
            } else {
                break;
            }
        }
        // Commit the complete grammar-owned JSX name, including hyphens.
        if self.slice(Span::new(lo, end as u32)).contains('\\') {
            self.error(self.cur.span, "JSX 名称不允许转义");
        }
        self.cur.span.hi = end as u32;
        self.jsx_relex(end as u32);
        Span::new(lo, end as u32)
    }

    /// 属性列表 → (对象成员, key)。`cur` 停在开标签的 `/` 或 `>`。
    fn parse_jsx_attributes(
        &mut self,
    ) -> (
        wake_ecma_ast::AVec<'a, ObjectMember<'a>>,
        Option<Expression<'a>>,
    ) {
        let mut members = self.new_vec::<ObjectMember>();
        let mut key: Option<Expression<'a>> = None;
        loop {
            match self.cur.kind {
                TokenKind::Gt | TokenKind::Slash | TokenKind::Eof => break,
                TokenKind::LBrace => {
                    // 展开属性 `{...expr}`。
                    self.source_begin(SourceNodeKind::JsxSpreadAttribute, self.cur.span.lo);
                    let after = self.cur.span.hi;
                    self.jsx_relex_expr(after);
                    if !self.at(TokenKind::DotDotDot) {
                        self.error_expected("...");
                        self.source_end(self.prev_end);
                        break;
                    }
                    let after_dots = self.cur.span.hi;
                    self.jsx_relex_expr(after_dots);
                    let e = self.with_allow_in(true, |p| p.parse_assignment_expression());
                    self.jsx_expect_rbrace();
                    self.source_jsx_value(Some(e), false);
                    self.source_end(self.prev_end);
                    members.push(ObjectMember::Spread(self.alloc(SpreadElement {
                        span: e.span(),
                        argument: e,
                    })));
                }
                _ => {
                    // 属性名（可含连字符）。`slice` 返回 `&'src str`（绑源码而非 `&self`），
                    // 可跨后续 `&mut self` 调用存活，无需 `to_string`。
                    let attr_lo = self.cur.span.lo;
                    self.source_begin(SourceNodeKind::JsxAttribute, self.cur.span.lo);
                    let name_span = self.jsx_read_name_raw();
                    self.source_leaf(SourceNodeKind::JsxName, name_span);
                    let name_raw = self.slice(name_span);

                    let shorthand = !self.at(TokenKind::Eq);
                    let value = if !shorthand {
                        let after_eq = self.cur.span.hi;
                        self.jsx_relex_attribute(after_eq);
                        self.source_begin(SourceNodeKind::JsxAttributeValue, self.cur.span.lo);
                        let value = match self.cur.kind {
                            TokenKind::Str => {
                                let s_span = self.cur.span;
                                let val = self.jsx_decode_attr_string(s_span);
                                self.jsx_relex(s_span.hi);
                                Expression::StringLiteral(self.alloc(StringLiteral {
                                    span: s_span,
                                    value: self.interner.intern_js_from_atom(val),
                                }))
                            }
                            TokenKind::LBrace => {
                                self.source_begin(
                                    SourceNodeKind::JsxExpressionContainer,
                                    self.cur.span.lo,
                                );
                                let after_lb = self.cur.span.hi;
                                self.jsx_relex_expr(after_lb);
                                let e =
                                    self.with_allow_in(true, |p| p.parse_assignment_expression());
                                self.jsx_expect_rbrace();
                                self.source_end(self.prev_end);
                                e
                            }
                            _ => {
                                self.error_expected("属性值");
                                self.jsx_true(name_span)
                            }
                        };
                        self.source_end(self.prev_end);
                        value
                    } else {
                        // 布尔简写：`<input disabled />` → `disabled: true`。
                        self.jsx_true(name_span)
                    };
                    self.source_jsx_value(Some(value), shorthand);
                    self.source_callback(
                        wake_ecma_ast::SourceCallbackKind::JsxAttribute,
                        self.span_to(attr_lo),
                        value.span(),
                    );
                    self.source_end(self.prev_end);

                    if name_raw == "key" && self.automatic_jsx() {
                        key = Some(value);
                    } else {
                        let key_node = self.jsx_prop_key(name_span, name_raw);
                        let computed = matches!(key_node, PropertyKey::Computed(_));
                        let prop = self.alloc(ObjectProperty {
                            span: name_span,
                            key: key_node,
                            value,
                            kind: PropertyKind::Init,
                            method: false,
                            shorthand: false,
                            computed,
                            prototype_setter: false,
                        });
                        members.push(ObjectMember::Property(prop));
                    }
                }
            }
        }
        (members, key)
    }

    /// 属性键：合法标识符用 Ident，含连字符等用字符串键（`"data-foo"`）。
    fn jsx_prop_key(&self, span: Span, raw: &str) -> PropertyKey<'a> {
        if is_plain_ident(raw) {
            PropertyKey::Ident(Ident::new(span, self.intern_str(raw)))
        } else {
            PropertyKey::String(self.alloc(StringLiteral {
                span,
                value: self.interner.intern_js(raw),
            }))
        }
    }

    fn jsx_true(&self, span: Span) -> Expression<'a> {
        Expression::BooleanLiteral(self.alloc(wake_ecma_ast::BooleanLiteral { span, value: true }))
    }

    /// 校验 `cur == }` 并前移（用于 JSX 内嵌表达式后，按标签词法取下一 token）。
    fn jsx_expect_rbrace(&mut self) {
        if !self.at(TokenKind::RBrace) {
            self.error_expected("}");
            return;
        }
        let after = self.cur.span.hi;
        self.jsx_relex(after);
    }

    /// 解码 JSX 属性字符串（引号内原始文本 + HTML 实体，不做 JS 转义）。
    fn jsx_decode_attr_string(&self, span: Span) -> Atom {
        let inner = &self.source[(span.lo + 1) as usize..(span.hi.saturating_sub(1)) as usize];
        self.intern_str(&decode_entities(inner))
    }

    /// 子节点列表。停在闭合 `</` 处（`cur == <`）。
    fn parse_jsx_children(&mut self) -> wake_ecma_ast::AVec<'a, Expression<'a>> {
        let mut children = self.new_vec::<Expression>();
        let mut from = self.prev_end;
        loop {
            self.cur = self.lexer.next_jsx_child_token(from);
            self.lookahead = None;
            self.prev_end = from;
            match self.cur.kind {
                TokenKind::Eof => break,
                TokenKind::JsxText => {
                    self.source_token(self.cur, SourceTokenContext::JsxText);
                    self.source_begin(SourceNodeKind::JsxText, self.cur.span.lo);
                    if self.slice(self.cur.span).contains(['}', '>']) {
                        self.error(self.cur.span, "JSX 文本中的 } 或 > 需要转义");
                    }
                    let text = clean_jsx_text(self.slice(self.cur.span));
                    self.source_jsx_text(text.as_deref());
                    self.source_end(self.cur.span.hi);
                    if let Some(s) = text {
                        let atom = self.intern_str(&s);
                        children.push(Expression::StringLiteral(self.alloc(StringLiteral {
                            span: self.cur.span,
                            value: self.interner.intern_js_from_atom(atom),
                        })));
                    }
                    from = self.cur.span.hi;
                }
                TokenKind::LBrace => {
                    // `{表达式}` 子节点（`{}` / `{/*注释*/}` 跳过）。
                    self.source_begin(SourceNodeKind::JsxExpressionContainer, self.cur.span.lo);
                    let after = self.cur.span.hi;
                    self.jsx_relex_expr(after);
                    if !self.at(TokenKind::RBrace) {
                        if self.at(TokenKind::DotDotDot) {
                            let ad = self.cur.span.hi;
                            self.jsx_relex_expr(ad);
                        }
                        let e = self.with_allow_in(true, |p| p.parse_assignment_expression());
                        self.source_jsx_value(Some(e), false);
                        children.push(e);
                    } else {
                        self.source_jsx_value(None, false);
                    }
                    if !self.at(TokenKind::RBrace) {
                        self.error_expected("}");
                        self.source_end(self.prev_end);
                        break;
                    }
                    self.source_token(self.cur, SourceTokenContext::JsxTag);
                    from = self.cur.span.hi;
                    self.source_end(from);
                }
                TokenKind::Lt => {
                    // `</` → 闭合标签，交回调用方。
                    if self.lexer.byte_at(self.cur.span.hi) == Some(b'/') {
                        break;
                    }
                    let el = self.parse_jsx_element_or_fragment();
                    children.push(el);
                    from = self.prev_end;
                }
                _ => break,
            }
        }
        children
    }

    /// 消费闭合标签 `</name>` 或 `</>`（`cur == <`，其后为 `/`）。
    fn parse_jsx_closing(&mut self, expected_name: &str) {
        if !self.at(TokenKind::Lt) {
            self.error_expected("</");
            return;
        }
        self.source_begin(SourceNodeKind::JsxClosingElement, self.cur.span.lo);
        let slash_pos = self.cur.span.hi; // `/` 的位置
        self.jsx_relex(slash_pos + 1); // 跳过 `/`，取名字或 `>`
        self.source_token(
            Token::new(TokenKind::Slash, Span::new(slash_pos, slash_pos + 1), false),
            SourceTokenContext::JsxTag,
        );
        let mut closing_name = "";
        let name_lo = self.cur.span.lo;
        if !self.at(TokenKind::Gt) {
            // 闭合名（可为成员链）。
            let _ = self.jsx_read_name_raw();
            if self.at(TokenKind::Colon) {
                let after_colon = self.cur.span.hi;
                self.jsx_relex(after_colon);
                let _ = self.jsx_read_name_raw();
            }
            while self.at(TokenKind::Dot) {
                let ad = self.cur.span.hi;
                self.jsx_relex(ad);
                let _ = self.jsx_read_name_raw();
            }
            self.source_leaf(SourceNodeKind::JsxName, Span::new(name_lo, self.prev_end));
            closing_name = self.slice(Span::new(name_lo, self.prev_end));
        }
        if !closing_name
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .eq(expected_name.chars().filter(|ch| !ch.is_whitespace()))
        {
            self.error(
                Span::new(name_lo, self.prev_end.max(name_lo)),
                format!("JSX closing tag must match <{expected_name}>"),
            );
        }
        if !self.at(TokenKind::Gt) {
            self.error_expected(">");
        }
        self.source_token(self.cur, SourceTokenContext::JsxTag);
        self.prev_end = self.cur.span.hi;
        self.source_end(self.prev_end);
    }

    // mergeProps keeps the last source for each name, in the order of the
    // winning sources. Walk backwards and commit only after every source
    // has passed validation. Component props can expose the source itself.
    fn fold_host_spreads(&self, members: &mut wake_ecma_ast::AVec<'a, ObjectMember<'a>>) {
        if !members.iter().any(|m| matches!(m, ObjectMember::Spread(_))) {
            return;
        }
        let mut seen = wake_common::FxHashMap::default();
        let mut folded = self.new_vec();
        let mut group = 0;
        for member in members.iter().rev() {
            let spread = matches!(member, ObjectMember::Spread(_));
            let properties = match member {
                ObjectMember::Property(_) => std::slice::from_ref(member),
                ObjectMember::Spread(s) => {
                    let Expression::Object(object) = s.argument else {
                        return;
                    };
                    group += 1;
                    object.properties.as_slice()
                }
            };
            for field in properties.iter().rev() {
                let ObjectMember::Property(p) = field else {
                    return;
                };
                // Only literal data can move out of a spread or disappear
                // under an override. Explicit live bindings stay in place.
                let fixed = fixed_attribute(self.interner, p);
                if !fixed {
                    if spread {
                        return;
                    }
                    let click = matches!(p.key, PropertyKey::Ident(id)
                        if self.interner.with_resolved(id.name, |name| name == "onClick"))
                        && matches!(p.value, Expression::Arrow(_) | Expression::Function(_));
                    if !click && !scalar_attribute(self.interner, p, true) {
                        return;
                    }
                }
                let name = match p.key {
                    PropertyKey::Ident(id) => self.interner.intern_js_from_atom(id.name),
                    PropertyKey::String(key) => key.value,
                    _ => return,
                };
                if let Some(later) = seen.insert(name, group) {
                    // Duplicate keys in one object keep their first enumeration
                    // position, unlike overrides across source objects.
                    if !fixed || later == group {
                        return;
                    }
                } else {
                    folded.push(ObjectMember::Property(p));
                }
            }
            if spread {
                group += 1;
            }
        }
        folded.reverse();
        *members = folded;
    }

    /// 降级为 automatic runtime 调用：
    /// - children 归入 props 的 `children`（1 个直接放，≥2 个放数组用 `_jsxs`）；
    /// - `key` 作为第 3 个实参。
    fn build_jsx_call(
        &mut self,
        lo: u32,
        type_expr: Expression<'a>,
        key: Option<Expression<'a>>,
        mut members: wake_ecma_ast::AVec<'a, ObjectMember<'a>>,
        children: wake_ecma_ast::AVec<'a, Expression<'a>>,
    ) -> Expression<'a> {
        let span = self.span_to(lo);
        if let Some(pass) = self.attributes
            && let Some((index, name, value)) = pass.attribute(self.interner, &type_expr, &members)
            && index <= members.len()
        {
            let span = Span::DUMMY;
            let prop = self.alloc(ObjectProperty {
                span,
                key: self.jsx_prop_key(span, name),
                value: Expression::StringLiteral(self.alloc(StringLiteral {
                    span,
                    value: self.interner.intern_js(&value),
                })),
                kind: PropertyKind::Init,
                method: false,
                shorthand: false,
                computed: false,
                prototype_setter: false,
            });
            members.insert(index, ObjectMember::Property(prop));
        }
        if let Some(options) = self.script
            && !self.automatic_jsx()
        {
            let props = if members.is_empty() {
                Expression::NullLiteral(Span::DUMMY)
            } else if options.jsx == wake_common::JsxMode::Preserve {
                Expression::Object(self.alloc(ObjectExpression {
                    span,
                    properties: members,
                }))
            } else {
                self.jsx_props(span, members)
            };
            return Jsx {
                arena: self.arena,
                interner: self.interner,
                options,
            }
            .lower(wake_ecma_ast::JsxElement {
                span,
                tag: type_expr,
                props,
                children,
            });
        }
        if !self.options.jsx_dev
            && self.options.jsx_import_source == "@crab-dev/aot-dom"
            && matches!(type_expr, Expression::StringLiteral(_))
        {
            self.fold_host_spreads(&mut members);
        }
        let use_jsxs = wake_transform_jsx::append_children(
            self.arena,
            span,
            self.jsx_atoms().children,
            &mut members,
            children,
        );

        if !self.jsx_full_attributes
            && !self.options.jsx_dev
            && self.options.jsx_import_source == "@crab-dev/aot-dom"
        {
            self.jsx_full_attributes = members.iter().any(|member| {
                let ObjectMember::Property(p) = member else {
                    return true;
                };
                p.computed
                    || p.prototype_setter
                    || !match p.key {
                        PropertyKey::Ident(id) => {
                            self.interner.with_resolved(id.name, simple_attribute)
                        }
                        PropertyKey::String(key) => self
                            .interner
                            .resolve_js(key.value)
                            .as_str()
                            .is_some_and(simple_attribute),
                        _ => false,
                    }
            });
        }
        self.jsx_keyed_component |= key.is_some() && matches!(type_expr, Expression::Identifier(_));
        let props = self.jsx_props(span, members);
        let atoms = self.jsx_atoms();
        let mut call = AutomaticJsxCall {
            span,
            element: type_expr,
            props,
            key,
            static_children: use_jsxs,
        };
        let kind = if self.options.jsx_dev {
            AutomaticJsxCallKind::Development {
                jsx_dev: atoms.jsx_dev,
                source: self.jsx_dev_source(span, lo),
            }
        } else if key.is_none()
            && !self.ctx.top_level
            && self.options.jsx_import_source == "@crab-dev/aot-dom"
            && let Some((spec, slots, record)) = self.host_template(span, type_expr, props)
        {
            call.element = spec;
            call.props = slots;
            if record {
                AutomaticJsxCallKind::Record {
                    helper: self.automatic_jsx_alias(AutomaticJsxBinding::JsxRecord),
                }
            } else {
                AutomaticJsxCallKind::Template {
                    helper: self.automatic_jsx_alias(AutomaticJsxBinding::JsxTemplate),
                }
            }
        } else {
            AutomaticJsxCallKind::Production {
                jsx: atoms.jsx,
                jsxs: atoms.jsxs,
            }
        };
        let (expression, binding) = Automatic {
            arena: self.arena,
            interner: self.interner,
            kind,
        }
        .lower(call);
        self.jsx_runtime_usage.insert(binding);
        expression
    }

    fn host_template(
        &mut self,
        span: Span,
        tag: Expression<'a>,
        props: Expression<'a>,
    ) -> Option<(Expression<'a>, Expression<'a>, bool)> {
        // Small hosts stay on the ordinary writer.
        let budget = (span.hi - span.lo) as usize;
        if budget < 6 * 10 + 4 * 10 {
            return None;
        }
        let mut work = HostTemplateWork::default();
        let mut slots = self.new_vec();
        let tree = self.host_template_node(&mut work, &mut slots, tag, props)?;
        if work.hosts < 6 || work.bytes + 12 > budget {
            return None;
        }
        if work.record {
            // Opt into the richer protocol only for editable, event-free
            // records. Ordinary templates keep their original wire format.
            if !work.text_input || work.event {
                return None;
            }
        } else if work.static_attributes < 4 {
            return None;
        }
        // One lazy module var per site. A cyclic importer can call the component
        // before module evaluation, so avoid an eager initializer or a TDZ.
        let mut name = format!("_host{}", self.jsx_template_vars.len());
        while self.source_alias_taken(&name) {
            name.push('_');
        }
        let atom = self.interner.intern(&name);
        self.jsx_template_vars.push(atom);
        let reference = || self.ident_expr_atom(Span::DUMMY, atom);
        let spec = Expression::Logical(self.alloc(LogicalExpression {
            span: Span::DUMMY,
            operator: LogicalOperator::Or,
            left: reference(),
            right: Expression::Assignment(self.alloc(AssignmentExpression {
                span: Span::DUMMY,
                operator: AssignmentOperator::Assign,
                left: reference(),
                right: tree,
            })),
        }));
        let slots = Expression::Object(self.alloc(ObjectExpression {
            span,
            properties: slots,
        }));
        Some((spec, slots, work.record))
    }

    fn host_template_slot(
        &self,
        slots: &mut wake_ecma_ast::AVec<'a, ObjectMember<'a>>,
        value: Expression<'a>,
        child: bool,
    ) -> usize {
        // Even fields hold attributes, odd fields hold children. Sequence
        // numbers preserve evaluation order when the object is constructed.
        let index = slots.len() * 2 + usize::from(child);
        let key = PropertyKey::Ident(Ident::new(
            Span::DUMMY,
            self.interner.intern(&format!("s{index}")),
        ));
        slots.push(ObjectMember::Property(self.alloc(ObjectProperty {
            span: value.span(),
            key,
            value,
            kind: PropertyKind::Init,
            method: false,
            shorthand: false,
            computed: false,
            prototype_setter: false,
        })));
        index
    }

    fn host_template_node(
        &self,
        work: &mut HostTemplateWork,
        slots: &mut wake_ecma_ast::AVec<'a, ObjectMember<'a>>,
        tag: Expression<'a>,
        props: Expression<'a>,
    ) -> Option<Expression<'a>> {
        let (Expression::StringLiteral(tag), Expression::Object(props)) = (tag, props) else {
            return None;
        };
        let tag_name = self.interner.resolve_js(tag.value);
        let tag_name = tag_name.as_str()?;
        if work.hosts == 24
            || !matches!(
                tag_name,
                "a" | "article"
                    | "aside"
                    | "button"
                    | "div"
                    | "em"
                    | "footer"
                    | "header"
                    | "input"
                    | "li"
                    | "main"
                    | "nav"
                    | "ol"
                    | "p"
                    | "section"
                    | "span"
                    | "strong"
                    | "table"
                    | "tbody"
                    | "td"
                    | "tfoot"
                    | "th"
                    | "thead"
                    | "tr"
                    | "ul"
            )
        {
            return None;
        }
        work.hosts += 1;
        work.record |= matches!(tag_name, "input" | "button");
        work.bytes += tag_name.len() + 8;
        let mut attrs = self.new_vec();
        let text = |value: &str| {
            Expression::StringLiteral(self.alloc(StringLiteral {
                span: Span::DUMMY,
                value: self.interner.intern_js(value),
            }))
        };
        let mut children = None;
        let mut seen = Vec::new();
        let mut live_attribute = false;
        for member in &props.properties {
            let ObjectMember::Property(p) = member else {
                return None;
            };
            if p.computed || p.kind != PropertyKind::Init || p.prototype_setter {
                return None;
            }
            let name = match p.key {
                PropertyKey::Ident(id) => self.interner.resolve(id.name).to_owned(),
                PropertyKey::String(s) => self.interner.resolve_js(s.value).as_str()?.to_owned(),
                _ => return None,
            };
            if name == "children" {
                if tag_name == "input" || children.replace(p.value).is_some() {
                    return None;
                }
                continue;
            }
            // Direct children attributes which are followed by other
            // attributes may evaluate earlier than those attributes.
            if children.is_some() {
                return None;
            }
            if seen.contains(&name) {
                return None;
            }
            let named = name
                .strip_prefix("aria-")
                .or_else(|| name.strip_prefix("data-"))
                .is_some_and(|s| {
                    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                });
            let default_value = tag_name == "input" && name == "defaultValue";
            let extra = name == "role"
                || name.starts_with("data-") && named
                || tag_name == "button" && name == "type";
            work.text_input |= default_value;
            work.record |= extra;
            let is_static = name == "className" || named || extra;
            let static_value = match p.value {
                Expression::StringLiteral(value) if is_static && !live_attribute => {
                    Some(self.interner.resolve_js(value.value))
                }
                _ => None,
            };
            if let Some(value) = &static_value {
                let value = value.as_str()?;
                if !value.bytes().all(|byte| (32..=126).contains(&byte)) {
                    return None;
                }
                let attribute = if name == "className" { "class" } else { &name };
                work.bytes += attribute.len()
                    + value.len()
                    + 6
                    + value
                        .bytes()
                        .filter(|byte| matches!(byte, b'"' | b'\\'))
                        .count();
                attrs.push(Some(text(attribute)));
                attrs.push(Some(p.value));
                work.static_attributes += 1;
            } else if name == "className"
                || named
                || default_value
                || name == "role"
                || (name.strip_prefix("on").is_some_and(|s| {
                    s.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                        && s.bytes().all(|b| b.is_ascii_alphabetic())
                }) && matches!(p.value, Expression::Arrow(_) | Expression::Function(_)))
            {
                work.event |= name.starts_with("on");
                work.record |= named || default_value;
                let index = self.host_template_slot(slots, p.value, false);
                work.bytes += name.len() + 5 + index.checked_ilog10().unwrap_or(0) as usize;
                attrs.push(Some(text(&name)));
                attrs.push(Some(self.num_lit(index as f64)));
                live_attribute = true;
            } else {
                return None;
            }
            seen.push(name);
        }
        let array = |elements| {
            Expression::Array(self.alloc(ArrayExpression {
                span: Span::DUMMY,
                elements,
            }))
        };
        let branches = match children {
            None => {
                work.bytes += 1;
                self.num_lit(0.0)
            }
            Some(Expression::Array(list)) => {
                let mut branches = self.new_vec();
                work.bytes += list.elements.len() + 1;
                for child in &list.elements {
                    let (tag, props) = self.host_template_child((*child)?)?;
                    branches.push(Some(self.host_template_node(work, slots, tag, props)?));
                }
                array(branches)
            }
            Some(child) => {
                if let Some((tag, props)) = self.host_template_child(child) {
                    self.host_template_node(work, slots, tag, props)?
                } else {
                    let index = self.host_template_slot(slots, child, true);
                    work.bytes += index.ilog10() as usize + 1;
                    self.num_lit(index as f64)
                }
            }
        };
        let mut tuple = self.new_vec();
        tuple.extend([
            Some(Expression::StringLiteral(tag)),
            Some(array(attrs)),
            Some(branches),
        ]);
        Some(array(tuple))
    }

    fn host_template_child(
        &self,
        child: Expression<'a>,
    ) -> Option<(Expression<'a>, Expression<'a>)> {
        let Expression::Call(call) = child else {
            return None;
        };
        let atoms = self.jsx_atoms();
        if !matches!(call.callee, Expression::Identifier(id)
            if id.span == call.span && (id.name == atoms.jsx || id.name == atoms.jsxs))
        {
            return None;
        }
        match call.arguments.as_slice() {
            [tag @ Expression::StringLiteral(_), props] => Some((*tag, *props)),
            _ => None,
        }
    }

    fn merge_props_alias(&self) -> Atom {
        *self
            .jsx_merge_props_alias
            .get_or_init(|| self.automatic_jsx_alias(AutomaticJsxBinding::MergeProps))
    }

    fn jsx_props(
        &mut self,
        span: Span,
        members: wake_ecma_ast::AVec<'a, ObjectMember<'a>>,
    ) -> Expression<'a> {
        let has_spread = members.iter().any(|m| matches!(m, ObjectMember::Spread(_)));
        if has_spread
            && self.automatic_jsx()
            && self.options.jsx_import_source == "@crab-dev/aot-dom"
        {
            self.jsx_runtime_usage
                .insert(AutomaticJsxBinding::MergeProps);
            let mut arguments = self.new_vec();
            let mut group = self.new_vec();
            let object =
                |properties| Expression::Object(self.alloc(ObjectExpression { span, properties }));
            for member in members {
                if let ObjectMember::Spread(spread) = member {
                    if !group.is_empty() {
                        arguments.push(object(group));
                        group = self.new_vec();
                    }
                    arguments.push(spread.argument);
                } else {
                    group.push(member);
                }
            }
            if !group.is_empty() {
                arguments.push(object(group));
            }
            return Expression::Call(self.alloc(CallExpression {
                span,
                callee: self.ident_expr_atom(span, self.merge_props_alias()),
                arguments,
                optional: false,
            }));
        }

        let object = self.alloc(ObjectExpression {
            span,
            properties: members,
        });
        Expression::Object(object)
    }

    /// dev runtime 的第 5 参：`{ fileName, lineNumber, columnNumber }`（行列均 1 基，
    /// 列指向元素起始的 `<`——与 tsc 一致）。重复位置可共用模块内的构造函数，
    /// 每次调用仍创建独立的来源对象，且不得捕获用户绑定。
    fn jsx_dev_source(&mut self, span: Span, lo: u32) -> Expression<'a> {
        let (line, column) = self.line_col_1based(lo);
        let line = self.num_lit(line as f64);
        let column = self.num_lit(column as f64);
        // Skip the helper for small modules. This is only a size heuristic,
        // never a decision about JSX syntax or source positions.
        if self.bundled_dev
            && self.jsx_source_helper.is_none()
            && self.source.matches('<').nth(3).is_some()
        {
            let mut name = "__wake_src".to_owned();
            let mut i = 0;
            while self.source_alias_taken(&name) {
                i += 1;
                name = format!("__wake_src{i}");
            }
            self.jsx_source_helper = Some(self.intern_str(&name));
        }
        let Some(name) = self.jsx_source_helper else {
            return self.jsx_source_object(span, line, column);
        };
        let mut arguments = self.new_vec();
        arguments.push(line);
        arguments.push(column);
        Expression::Call(self.alloc(CallExpression {
            span,
            callee: Expression::Identifier(self.alloc(Ident::new(Span::DUMMY, name))),
            arguments,
            optional: false,
        }))
    }

    // A declaration is initialized even when a cyclic import calls a component
    // before the module body runs. Never share a mutable source object.
    pub(super) fn jsx_source_declaration(&self, name: Atom) -> Statement<'a> {
        use wake_ecma_ast::{Function, FunctionBody, Pattern, ReturnStatement};
        let span = Span::DUMMY;
        let line = self.alloc(Ident::new(span, self.intern_str("lineNumber")));
        let column = self.alloc(Ident::new(span, self.intern_str("columnNumber")));
        let mut params = self.new_vec();
        params.push(Pattern::Ident(line));
        params.push(Pattern::Ident(column));
        let mut statements = self.new_vec();
        statements.push(Statement::Return(self.alloc(ReturnStatement {
            span,
            argument: Some(self.jsx_source_object(
                span,
                Expression::Identifier(line),
                Expression::Identifier(column),
            )),
        })));
        Statement::FunctionDeclaration(self.alloc(Function {
            span,
            id: Some(Ident::new(span, name)),
            params,
            body: Some(self.alloc(FunctionBody {
                span,
                statements,
                strict: false,
            })),
            is_async: false,
            is_generator: false,
        }))
    }

    fn jsx_source_object(
        &self,
        span: Span,
        line: Expression<'a>,
        column: Expression<'a>,
    ) -> Expression<'a> {
        let atoms = self.jsx_atoms();
        let mut props = self.new_vec::<ObjectMember>();
        let mut push = |key: Atom, value: Expression<'a>| {
            props.push(ObjectMember::Property(self.alloc(ObjectProperty {
                span,
                key: PropertyKey::Ident(Ident::new(span, key)),
                value,
                kind: PropertyKind::Init,
                method: false,
                shorthand: false,
                computed: false,
                prototype_setter: false,
            })));
        };
        push(
            atoms.file_name,
            Expression::StringLiteral(self.alloc(StringLiteral {
                span,
                value: self.interner.intern_js(self.options.file_name),
            })),
        );
        push(atoms.line_number, line);
        push(atoms.column_number, column);
        Expression::Object(self.alloc(ObjectExpression {
            span,
            properties: props,
        }))
    }

    /// 字节偏移 → (行, 列)，均 **1 基**；列按 UTF-16 code unit 计。惰性构建换行表并缓存。
    fn line_col_1based(&self, offset: u32) -> (u32, u32) {
        let starts = self.line_starts.get_or_init(|| {
            let mut v = Vec::with_capacity(self.source.len() / 32 + 1);
            v.push(0u32);
            for (i, b) in self.source.bytes().enumerate() {
                if b == b'\n' {
                    v.push(i as u32 + 1);
                }
            }
            v
        });
        let idx = starts.partition_point(|&s| s <= offset).saturating_sub(1);
        let line_start = starts[idx] as usize;
        let col = self.source[line_start..offset as usize]
            .encode_utf16()
            .count()
            + 1;
        (idx as u32 + 1, col as u32)
    }

    /// With one named import and one expression statement there is exactly
    /// one binding for the mount call. No aliases escape, and no user code
    /// can observe the specialized JSX representation. Redirect the AST and
    /// its dependency record together so graph discovery sees the same ABI.
    pub(crate) fn specialize_static_mount(
        &mut self,
        body: &mut [Statement<'a>],
    ) -> Option<&'static str> {
        if (self.options.jsx_dev && !self.bundled_dev)
            || self.options.jsx_import_source != "@crab-dev/aot-dom"
        {
            return None;
        }
        let [Statement::Import(import), Statement::Expression(statement)] = body else {
            return None;
        };
        let [
            ImportSpecifier::Named {
                span,
                imported: ModuleExportName::Ident(original),
                local,
            },
        ] = import.specifiers.as_slice()
        else {
            return None;
        };
        if self.interner.resolve_js(import.source).as_str() != Some("@crab-dev/aot-dom")
            || import.attributes.is_some()
            || !self.interner.with_resolved(original.name, |s| s == "mount")
        {
            return None;
        }
        let Expression::Call(call) = statement.expression else {
            return None;
        };
        let [target, tree] = call.arguments.as_slice() else {
            return None;
        };
        let mut has_attributes = false;
        if call.optional
            || !matches!(call.callee,Expression::Identifier(id) if id.name==local.name)
            || !self.static_mount_target(*target, local.name)
            || !self.static_html_tree(*tree, &mut has_attributes)
        {
            return None;
        }
        let [dependency] = self.dependencies.as_mut_slice() else {
            return None;
        };
        if dependency.kind != DependencyKind::Import
            || dependency.specifier.as_str() != Some("@crab-dev/aot-dom")
        {
            return None;
        }
        dependency.specifier = STATIC_DOM.into();
        let mut specifiers = self.new_vec();
        specifiers.push(ImportSpecifier::Named {
            span: *span,
            local: *local,
            imported: ModuleExportName::Ident(Ident::new(
                original.span,
                self.intern_str("mountStatic"),
            )),
        });
        body[0] = Statement::Import(self.alloc(ImportDeclaration {
            span: import.span,
            specifiers,
            source: self.interner.intern_js(STATIC_DOM),
            attributes: None,
        }));
        Some(if has_attributes {
            "jsxStaticAttrs"
        } else {
            "jsxStatic"
        })
    }

    fn static_mount_target(&self, target: Expression<'a>, mount: Atom) -> bool {
        match target {
            Expression::Identifier(id) => id.name != mount,
            Expression::Member(member) if self.bundled_dev && !member.optional => {
                matches!((member.object, member.property),
                    (Expression::Identifier(doc), MemberProperty::Ident(prop))
                    if doc.name != mount && self.interner.with_resolved(doc.name, |s| s == "document")
                        && self.interner.with_resolved(prop.name, |s| s == "body"))
            }
            Expression::Call(call)
                if !call.optional
                    && matches!(call.arguments.as_slice(), [Expression::StringLiteral(_)]) =>
            {
                let Expression::Member(member) = call.callee else {
                    return false;
                };
                let (Expression::Identifier(doc), MemberProperty::Ident(method)) =
                    (member.object, member.property)
                else {
                    return false;
                };
                !member.optional
                    && doc.name != mount
                    && self.interner.with_resolved(doc.name, |s| s == "document")
                    && self.interner.with_resolved(method.name, |s| {
                        matches!(s, "getElementById" | "querySelector")
                    })
            }
            _ => false,
        }
    }

    fn static_html_tree(&self, tree: Expression<'a>, has_attributes: &mut bool) -> bool {
        let Expression::Call(call) = tree else {
            return false;
        };
        let atoms = self.jsx_atoms();
        // Generated callees cover the complete JSX span. User calls to a
        // similarly spelled function cannot satisfy this condition.
        if !matches!(call.callee, Expression::Identifier(id) if id.span==call.span && (id.name==atoms.jsx || id.name==atoms.jsxs || id.name==atoms.jsx_dev))
        {
            return false;
        }
        let [Expression::StringLiteral(tag), Expression::Object(props)] =
            unkeyed_args(&call.arguments)
        else {
            return false;
        };
        let tag = self.interner.resolve_js(tag.value);
        let Some(name) = tag.as_str() else {
            return false;
        };
        if matches!(name, "svg" | "math")
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        {
            return false;
        }
        props.properties.iter().all(|member| {
            let ObjectMember::Property(p) = member else {
                return false;
            };
            if fixed_attribute(self.interner, p) {
                *has_attributes = true;
                return true;
            }
            if p.computed
                || p.method
                || p.kind != PropertyKind::Init
                || !matches!(p.key,PropertyKey::Ident(id) if id.name==atoms.children)
            {
                return false;
            }
            // The general writer ignores children on HTML void elements, but
            // the same local name under an SVG parent can accept children.
            if matches!(
                name,
                "area"
                    | "base"
                    | "br"
                    | "col"
                    | "embed"
                    | "hr"
                    | "img"
                    | "input"
                    | "link"
                    | "meta"
                    | "source"
                    | "track"
                    | "wbr"
            ) {
                return false;
            }
            let mut child = |value| {
                matches!(
                    value,
                    Expression::StringLiteral(_) | Expression::NumberLiteral(_)
                ) || self.static_html_tree(value, has_attributes)
            };
            match p.value {
                Expression::Array(a) => a.elements.iter().all(|e| e.is_some_and(&mut child)),
                other => child(other),
            }
        })
    }

    /// A single closed mount needs one family of imported bindings either way.
    /// Reject imports, exports or JSX requiring the general DOM path before
    /// selecting the smaller implementation. No new requests or per-site code.
    fn is_basic_mount(&self, body: &[Statement<'a>], mode: &mut BasicMode) -> bool {
        if (self.options.jsx_dev && !self.bundled_dev)
            || self.options.jsx_import_source != "@crab-dev/aot-dom"
            || self.dependencies.len() != 1
        {
            return false;
        }
        let [
            Statement::Import(import),
            functions @ ..,
            Statement::Expression(entry),
        ] = body
        else {
            return false;
        };
        if functions.is_empty()
            || import.attributes.is_some()
            || self.interner.resolve_js(import.source).as_str() != Some("@crab-dev/aot-dom")
        {
            return false;
        }
        let mut mount = None;
        let mut cell = None;
        let mut state = None;
        for specifier in &import.specifiers {
            let ImportSpecifier::Named {
                imported: ModuleExportName::Ident(name),
                local,
                ..
            } = specifier
            else {
                return false;
            };
            match self.interner.resolve(name.name).as_str() {
                "mount" if mount.is_none() => mount = Some(local.name),
                "useCell" => cell = Some(local.name),
                "useState" => state = Some(local.name),
                _ => return false,
            }
        }
        let Some(mount) = mount else { return false };
        let Expression::Call(call) = entry.expression else {
            return false;
        };
        let [target, Expression::Call(tree)] = call.arguments.as_slice() else {
            return false;
        };
        if call.optional
            || !matches!(call.callee, Expression::Identifier(id) if id.name == mount)
            || !self.static_mount_target(*target, mount)
        {
            return false;
        }
        let mut check = BasicMount {
            cell_readers: Default::default(),
            interner: self.interner,
            atoms: self.jsx_atoms(),
            components: Default::default(),
            has_element: false,
            has_fields: false,
            mode: BasicMode::Plain,
            valid: true,
        };
        if !check.automatic(tree) {
            return false;
        }
        for statement in functions {
            let Statement::FunctionDeclaration(function) = statement else {
                return false;
            };
            let Some(id) = function.id else { return false };
            if !function.params.is_empty()
                || function.is_async
                || function.is_generator
                || function.body.is_none()
            {
                return false;
            }
            check.components.insert(id.name);
        }
        for statement in &body[1..] {
            // In dev, never change the factory of JSX handed to user code
            // during setup. Admit only local hook declarations and a returned
            // tree. A direct cell read is dynamic, not a scalar proof.
            check.cell_readers.clear();
            if self.bundled_dev
                && let Statement::FunctionDeclaration(function) = statement
            {
                use wake_ecma_ast::VarKind;
                let Some(block) = function.body else {
                    return false;
                };
                let [setup @ .., Statement::Return(ret)] = block.statements.as_slice() else {
                    return false;
                };
                if !matches!(ret.argument, Some(Expression::Call(call)) if check.automatic(call)) {
                    return false;
                }
                for stmt in setup {
                    let Statement::VariableDeclaration(decl) = stmt else {
                        return false;
                    };
                    if decl.kind != VarKind::Const {
                        return false;
                    }
                    for var in &decl.declarations {
                        let Some((hook, read, _)) = text::state_pair(var) else {
                            return false;
                        };
                        if Some(hook) == cell {
                            check.cell_readers.insert(read);
                        } else if Some(hook) != state {
                            return false;
                        }
                    }
                }
            }
            check.visit_statement(statement);
            if !check.valid {
                return false;
            }
        }
        *mode = if check.has_fields {
            // Controlled properties need the ordinary reactive scope. Never
            // redirect a tree containing them to a local scalar mount.
            if self.options.jsx_dev || check.mode == BasicMode::Scalar {
                return false;
            }
            BasicMode::Fields
        } else {
            check.mode
        };
        check.has_element
    }

    pub(crate) fn mount_factory(
        &mut self,
        body: &mut [Statement<'a>],
        static_mount: Option<&'static str>,
    ) -> Option<&'static str> {
        if static_mount.is_some() {
            return static_mount;
        }
        if (self.options.jsx_dev && !self.bundled_dev)
            || self.options.jsx_import_source != "@crab-dev/aot-dom"
        {
            return None;
        }
        let mut mode = BasicMode::Plain;
        if self.is_basic_mount(body, &mut mode) {
            if mode == BasicMode::Fields {
                return Some("jsxFields");
            }
            let mut factory = "jsxText";
            if self.specialize_text_mount(body, mode == BasicMode::Scalar, &mut factory) {
                return Some(factory);
            }
            match mode {
                BasicMode::Plain => return Some("jsxBasic"),
                BasicMode::Fixed => return Some("jsxBasicAttrs"),
                BasicMode::Scalar | BasicMode::Fields => {}
            }
        }
        if self.options.jsx_dev {
            return None;
        }
        // Templates are independent of the writer used by ordinary elements.
        let entry = body.iter().any(|statement| {
            matches!(statement, Statement::Import(import)
                if self.interner.resolve_js(import.source).as_str() == Some("@crab-dev/aot-dom")
                && import.specifiers.iter().any(|specifier| matches!(specifier,
                    ImportSpecifier::Named { imported: ModuleExportName::Ident(id), .. }
                    if self.interner.with_resolved(id.name, |name| name == "mount"))))
        });
        if !entry || self.jsx_full_attributes {
            return None;
        }
        Some(if self.has_fixed_rows(body) {
            "jsxRows"
        } else {
            "jsxHtml"
        })
    }

    pub(crate) fn hook_name(&self, id: Ident) -> bool {
        self.interner.with_resolved(id.name, |name| {
            name.strip_prefix("use")
                .and_then(|s| s.as_bytes().first())
                .is_some_and(u8::is_ascii_uppercase)
        })
    }

    // Reserve bindings just for eligible modules. The semantic pass decides
    // which calls and projections actually need them.
    pub(crate) fn aot_candidates(&mut self, body: &[Statement<'a>]) -> (bool, bool) {
        let jsx = !self.jsx_runtime_usage.is_empty();
        if !self.automatic_jsx()
            || self.options.jsx_import_source != "@crab-dev/aot-dom"
            || (!jsx
                && !self.jsx_derivation_candidate
                && !self.jsx_hook_declaration
                && self.jsx_array_calls.is_empty())
        {
            return (false, false);
        }
        let mut state_imports = wake_common::FxHashSet::default();
        let mut imported = false;
        let mut core = false;
        for &statement in body {
            let Statement::Import(import) = statement else {
                continue;
            };
            match self.interner.resolve_js(import.source).as_str() {
                Some("@crab-dev/aot-dom") => {
                    core = true;
                    if !self.jsx_derivation_candidate && !self.jsx_array_calls.is_empty() {
                        for spec in &import.specifiers {
                            if let ImportSpecifier::Named {
                                imported: ModuleExportName::Ident(id),
                                local,
                                ..
                            } = spec
                                && self
                                    .interner
                                    .with_resolved(id.name, |s| matches!(s, "useState" | "useCell"))
                            {
                                state_imports.insert(local.name);
                            }
                        }
                    }
                }
                Some(
                    "react"
                    | "preact/hooks"
                    | "@crab-dev/aot-dom/jsx-runtime"
                    | "@crab-dev/aot-dom/jsx-dev-runtime",
                ) => {}
                _ => {
                    imported |= import.specifiers.iter().any(|s| match s {
                        ImportSpecifier::Named {
                            imported: ModuleExportName::Ident(id),
                            ..
                        } => self.hook_name(*id),
                        ImportSpecifier::Namespace { .. } => true,
                        _ => false,
                    })
                }
            }
        }
        self.jsx_derivation_candidate |= self
            .jsx_array_calls
            .iter()
            .any(|name| !state_imports.contains(name));
        let targeted = jsx || core || (self.jsx_hook_declaration && imported);
        (
            targeted && self.jsx_derivation_candidate,
            targeted && (imported || self.jsx_hook_declaration),
        )
    }

    /// 构造并返回按需注入的 `@crab-dev/aot-dom/jsx-runtime` import（供 `parse_program` 在用到 JSX 时插入 body[0]）。
    pub(crate) fn build_jsx_runtime_import(
        &self,
        factory: Option<&'static str>,
        hooks: bool,
    ) -> (Statement<'a>, Dependency) {
        let static_mount = matches!(
            factory,
            Some("jsxStatic" | "jsxStaticAttrs" | "jsxText" | "domTemplate")
        );
        let runtime = self.automatic_jsx_runtime();
        let specifier = if static_mount {
            STATIC_DOM.to_owned()
        } else if self.bundled_dev && factory.is_some() {
            AutomaticJsxRuntime::Production.specifier(self.options.jsx_import_source)
        } else {
            runtime.specifier(self.options.jsx_import_source)
        };
        let source = self.interner.intern_js(specifier.as_str());
        let atoms = self.jsx_atoms();
        let mut specs = self.new_vec::<ImportSpecifier>();
        let mut usage = self.jsx_runtime_usage;
        // A Hook returning an inline object or tuple can need a shared
        // computation without declaring any intermediate const.
        if (self.jsx_derivation_candidate || self.jsx_hook_declaration)
            && !static_mount
            && self.options.jsx_import_source == "@crab-dev/aot-dom"
        {
            usage.insert(AutomaticJsxBinding::Derive);
        }
        if !static_mount && hooks {
            usage.insert(AutomaticJsxBinding::HookArgs);
        }
        for binding in runtime.used_imports(usage) {
            let local = match binding {
                AutomaticJsxBinding::Jsx => atoms.jsx,
                AutomaticJsxBinding::Jsxs => atoms.jsxs,
                AutomaticJsxBinding::Fragment => atoms.fragment,
                AutomaticJsxBinding::JsxDev => atoms.jsx_dev,
                AutomaticJsxBinding::MergeProps => self.merge_props_alias(),
                AutomaticJsxBinding::JsxTemplate
                | AutomaticJsxBinding::JsxRecord
                | AutomaticJsxBinding::Derive
                | AutomaticJsxBinding::HookArgs => self.automatic_jsx_alias(binding),
            };
            specs.push(ImportSpecifier::Named {
                span: Span::DUMMY,
                imported: ModuleExportName::Ident(Ident::new(
                    Span::DUMMY,
                    self.intern_str(
                        if matches!(
                            binding,
                            AutomaticJsxBinding::Jsx
                                | AutomaticJsxBinding::Jsxs
                                | AutomaticJsxBinding::JsxDev
                        ) {
                            factory.unwrap_or_else(|| binding.imported())
                        } else {
                            binding.imported()
                        },
                    ),
                )),
                local: Ident::new(Span::DUMMY, local),
            });
        }
        let statement = Statement::Import(self.alloc(ImportDeclaration {
            span: Span::DUMMY,
            specifiers: specs,
            source,
            attributes: None,
        }));
        let dependency = Dependency {
            injected_polyfill: false,
            specifier: specifier.into(),
            kind: DependencyKind::Import,
            span: Span::DUMMY,
        };
        (statement, dependency)
    }
}

/// intrinsic 元素：首字符小写 ASCII 字母（`div`、`my-element`）→ 字符串；否则组件。
fn is_intrinsic_name(raw: &str) -> bool {
    raw.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_lowercase())
}

/// 是否是可直接作对象键的普通标识符（无连字符等）。
fn is_plain_ident(raw: &str) -> bool {
    let mut bytes = raw.bytes();
    match bytes.next() {
        Some(b) if b == b'_' || b == b'$' || b.is_ascii_alphabetic() => {}
        _ => return false,
    }
    bytes.all(|b| b == b'_' || b == b'$' || b.is_ascii_alphanumeric())
}

/// JSX 子节点文本的空白折叠（对齐 Babel `cleanJSXElementLiteralChild`）+ 实体解码。
/// 返回 `None` 表示该文本折叠后为空（如仅含换行缩进的空白）。
fn clean_jsx_text(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw.split('\n').collect();
    let mut last_nonempty = 0usize;
    let mut any = false;
    for (i, line) in lines.iter().enumerate() {
        if line.bytes().any(|b| b != b' ' && b != b'\t' && b != b'\r') {
            last_nonempty = i;
            any = true;
        }
    }
    if !any {
        // 纯空白：含换行 → 丢弃；单行空白（行内元素间）→ 保留。
        return if raw.contains('\n') {
            None
        } else {
            Some(decode_entities(raw))
        };
    }
    let n = lines.len();
    let mut result = String::new();
    for (i, line) in lines.iter().enumerate() {
        let is_first = i == 0;
        let is_last = i == n - 1;
        let is_last_nonempty = i == last_nonempty;
        let mut trimmed = line.replace('\t', " ").replace('\r', "");
        if !is_first {
            trimmed = trimmed.trim_start_matches(' ').to_string();
        }
        if !is_last {
            trimmed = trimmed.trim_end_matches(' ').to_string();
        }
        if !trimmed.is_empty() {
            if !is_last_nonempty {
                trimmed.push(' ');
            }
            result.push_str(&trimmed);
        }
    }
    if result.is_empty() {
        None
    } else {
        Some(decode_entities(&result))
    }
}

/// 解码 HTML 实体：五个 XML 实体 + `nbsp/copy/reg/mdash/ndash/hellip` + 数值实体（`&#..;`/`&#x..;`）。
/// 其余未知实体原样保留。
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && let Some(ch) = decode_one_entity(&after[..semi])
        {
            out.push(ch);
            rest = &after[semi + 1..];
            continue;
        }
        // 非实体：原样保留 `&`。
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_one_entity(e: &str) -> Option<char> {
    match e {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        "copy" => Some('\u{a9}'),
        "reg" => Some('\u{ae}'),
        "mdash" => Some('\u{2014}'),
        "ndash" => Some('\u{2013}'),
        "hellip" => Some('\u{2026}'),
        _ => {
            if let Some(num) = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")) {
                u32::from_str_radix(num, 16).ok().and_then(char::from_u32)
            } else if let Some(num) = e.strip_prefix('#') {
                num.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                None
            }
        }
    }
}
