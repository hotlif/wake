//! Lower TypeScript constructs as their syntax is consumed. Only JS nodes
//! live in the caller's arena. No token stream or second module walk is needed.
use bumpalo::Bump;
use wake_common::{Atom, Interner, JsAtom, Span};
use wake_ecma_ast::*;

/// Decide how to lower TypeScript syntax once per module.
#[derive(Clone, Copy, Default)]
pub struct TransformOptions {
    pub erasable_only: bool,
}

impl TransformOptions {
    pub fn resolve(script: &wake_common::ScriptOptions) -> Self {
        Self {
            erasable_only: script.erasable_syntax_only && !script.no_check,
        }
    }
}

#[derive(Clone, Copy)]
pub struct TypeScript<'a, 'src> {
    arena: &'a Bump,
    interner: &'src Interner,
}

pub struct EnumBuilder<'a, 'src> {
    ts: TypeScript<'a, 'src>,
    name: Ident,
    parameter: Ident,
    body: AVec<'a, Statement<'a>>,
    next_number: Option<f64>,
}

impl<'a> EnumBuilder<'a, '_> {
    pub fn member(&mut self, key: JsAtom, initializer: Option<Expression<'a>>) {
        let value = initializer.unwrap_or_else(|| match self.next_number {
            Some(n) => self.ts.num_lit(n),
            None => self.ts.undefined_expr(),
        });
        self.next_number = match value {
            Expression::NumberLiteral(n) => Some(n.value + 1.0),
            _ => None,
        };
        let forward = self
            .ts
            .assign(self.ts.member_str(self.parameter, key), value);
        // Numeric members also populate the reverse mapping E[E["A"] = 0] = "A".
        let assignment = if self.next_number.is_some() {
            let slot = self.ts.member_expr_computed(self.parameter, forward);
            self.ts.assign(slot, self.ts.str_lit(key))
        } else {
            forward
        };
        self.body.push(self.ts.expr_stmt(assignment));
    }
}
impl<'a> wake_transform::SyntaxTransform<Span> for EnumBuilder<'a, '_> {
    type Output = Statement<'a>;
    fn lower(mut self, span: Span) -> Statement<'a> {
        self.body
            .push(Statement::Return(self.ts.alloc(ReturnStatement {
                span: Span::DUMMY,
                argument: Some(self.ts.ident_ref_at(self.parameter)),
            })));
        let init = self.ts.or_assign_ident(self.name);
        self.ts
            .build_value_iife(span, self.name, self.parameter, self.body, init)
    }
}

pub struct NamespaceBuilder<'a, 'src> {
    parameter: Ident,
    ts: TypeScript<'a, 'src>,
    segments: Vec<Ident>,
    body: AVec<'a, Statement<'a>>,
}

impl<'a> NamespaceBuilder<'a, '_> {
    pub fn has_runtime_members(&self) -> bool {
        !self.body.is_empty()
    }

    fn inner(&self) -> Ident {
        self.parameter
    }

    pub fn avoid_shadowing(&mut self, members: &[Statement], mut fresh: impl FnMut() -> Atom) {
        let mut used = wake_common::FxHashSet::default();
        for &stmt in members {
            let decl = unwrap_export(stmt);
            used.extend(declared_names(&decl).into_iter().map(|id| id.name));
        }
        while used.contains(&self.parameter.name) {
            self.parameter.name = fresh();
        }
    }

    pub fn member(&mut self, statement: Statement<'a>) {
        self.ts
            .lower_namespace_member(statement, self.inner(), &mut self.body);
    }
}
impl<'a> wake_transform::SyntaxTransform<Span> for NamespaceBuilder<'a, '_> {
    type Output = Statement<'a>;
    fn lower(self, span: Span) -> Statement<'a> {
        let inner_binding = self.inner();
        let Self {
            ts,
            segments,
            parameter: _,
            mut body,
        } = self;
        body.push(Statement::Return(ts.alloc(ReturnStatement {
            span: Span::DUMMY,
            argument: Some(ts.ident_ref_at(inner_binding)),
        })));

        // 由内向外逐层包裹：最内层的初始化实参是 `<父段>.<本段> || (<父段>.<本段> = {})`，
        // 最外层是 `A || (A = {})`——`||` 即 TS 的**声明合并**机制：同名 namespace 再次出现时
        // 复用已存在的对象，而非新建。
        let mut current = body;
        for depth in (0..segments.len()).rev() {
            let seg = segments[depth];
            let init = if depth == 0 {
                // 顶层：`A || (A = {})`
                ts.or_assign_ident(seg)
            } else {
                // 嵌套：`Parent.Seg || (Parent.Seg = {})`
                ts.or_assign_member(transformed_parameter(segments[depth - 1]), seg.name)
            };
            // **每层必须用各自的 span**：压缩器的侧表以 span 为键，若各层共用同一 span，
            // 对某一层的「未用绑定消除」判定会连带命中其它层，把整个嵌套削平
            // （曾致 `namespace A.B.C` 的第二个声明块被整体消除、合并失效）。
            // 段标识符在源码中位置互不相同，天然可作唯一键；最外层用整条语句的 span。
            let decl_span = if depth == 0 { span } else { seg.span };
            let iife = ts.build_value_iife(
                decl_span,
                seg,
                if depth + 1 == segments.len() {
                    inner_binding
                } else {
                    transformed_parameter(seg)
                },
                current,
                init,
            );
            if depth == 0 {
                return iife;
            }
            // 外层函数体：`var Seg = <iife>;` + `return Parent;`
            let mut outer = ts.new_vec::<Statement>();
            outer.push(iife);
            outer.push(Statement::Return(ts.alloc(ReturnStatement {
                span: Span::DUMMY,
                argument: Some(ts.ident_ref_at(transformed_parameter(segments[depth - 1]))),
            })));
            current = outer;
        }
        unreachable!("segments 非空，depth==0 时已 return")
    }
}

impl<'a, 'src> TypeScript<'a, 'src> {
    pub fn new(arena: &'a Bump, interner: &'src Interner) -> Self {
        Self { arena, interner }
    }
    fn alloc<T>(&self, value: T) -> &'a T {
        self.arena.alloc(value)
    }
    fn new_vec<T>(&self) -> AVec<'a, T> {
        AVec::new_in(self.arena)
    }

    /// A block enum must not hoist its name out of the block. Supply the
    /// first IIFE with an empty object without reading its own uninitialized let.
    pub fn block_enum(self, statement: Statement<'a>, first: bool) -> Statement<'a> {
        let Statement::VariableDeclaration(d) = statement else {
            return statement;
        };
        let [v] = d.declarations.as_slice() else {
            return statement;
        };
        let Some(Expression::Call(call)) = v.init else {
            return statement;
        };
        if !first {
            return self.expr_stmt(Expression::Call(call));
        }
        let mut arguments = self.new_vec();
        arguments.push(self.empty_object());
        let init = Expression::Call(self.alloc(CallExpression {
            span: call.span,
            callee: call.callee,
            arguments,
            optional: false,
        }));
        let mut declarations = self.new_vec();
        declarations.push(VariableDeclarator {
            span: v.span,
            id: v.id,
            init: Some(init),
        });
        Statement::VariableDeclaration(self.alloc(VariableDeclaration {
            span: d.span,
            kind: VarKind::Let,
            declarations,
        }))
    }
    pub fn enumeration(self, name: Ident) -> EnumBuilder<'a, 'src> {
        EnumBuilder {
            ts: self,
            name,
            parameter: transformed_parameter(name),
            body: self.new_vec(),
            next_number: Some(0.0),
        }
    }

    /// Reuse an existing value when TypeScript merges a namespace into a class
    /// or function. The IIFE mutates the value, so it needs no second binding.
    pub fn merge_namespaces(&self, stmts: &mut [Statement<'a>]) {
        let mut values = wake_common::FxHashMap::default();
        for stmt in stmts {
            let exported = matches!(stmt, Statement::ExportNamed(_));
            let decl = unwrap_export(*stmt);
            let id = match decl {
                Statement::FunctionDeclaration(f) => f.id,
                Statement::ClassDeclaration(c) => c.id,
                _ => None,
            };
            if let Some(id) = id {
                values.insert(id.name, (exported, true));
                continue;
            }
            if let Statement::VariableDeclaration(d) = decl
                && d.kind == VarKind::Var
                && let [v] = d.declarations.as_slice()
                && let Pattern::Ident(name) = v.id
                && let Some(Expression::Call(call)) = v.init
                && call.span.is_dummy()
                && matches!(call.callee,Expression::Function(f) if f.span.is_dummy())
            {
                if let Some(&(already_exported, lexical)) = values.get(&name.name) {
                    if exported && !already_exported || !exported && !lexical {
                        continue;
                    }
                } else {
                    values.insert(name.name, (exported, false));
                    continue;
                }
                *stmt = Statement::Expression(self.alloc(ExpressionStatement {
                    span: d.span,
                    expression: Expression::Call(call),
                }));
            }
        }
    }
    pub fn namespace(self, segments: Vec<Ident>) -> NamespaceBuilder<'a, 'src> {
        assert!(!segments.is_empty(), "namespace has a root");
        NamespaceBuilder {
            parameter: transformed_parameter(*segments.last().unwrap()),
            ts: self,
            segments,
            body: self.new_vec(),
        }
    }

    pub fn import_equals(&self, span: Span, name: Ident, init: Expression<'a>) -> Statement<'a> {
        let kind = if matches!(init, Expression::Call(_)) {
            VarKind::Const
        } else {
            VarKind::Var
        };
        let mut declarations = self.new_vec::<VariableDeclarator>();
        declarations.push(VariableDeclarator {
            span,
            id: Pattern::Ident(self.alloc(name)),
            init: Some(init),
        });
        Statement::VariableDeclaration(self.alloc(VariableDeclaration {
            span,
            kind,
            declarations,
        }))
    }

    /// 在函数体的 `super(...)` 之后（无则体首）注入参数属性赋值 `this.name = name`。
    pub fn inject_param_props(
        &self,
        body: &'a FunctionBody<'a>,
        props: &[(wake_common::Atom, Span)],
    ) -> &'a FunctionBody<'a> {
        // 找到 super 调用语句的位置（其后插入）。
        let insert_at = body
            .statements
            .iter()
            .position(is_super_call_stmt)
            .map(|i| i + 1)
            .unwrap_or(0);
        let mut stmts = self.new_vec::<Statement>();
        for (i, s) in body.statements.iter().enumerate() {
            if i == insert_at {
                for &(name, span) in props {
                    stmts.push(self.this_assign_stmt(name, span));
                }
            }
            stmts.push(*s);
        }
        // super 在末尾或空体：补在最后。
        if insert_at >= body.statements.len() {
            for &(name, span) in props {
                stmts.push(self.this_assign_stmt(name, span));
            }
        }
        self.alloc(FunctionBody {
            span: body.span,
            statements: stmts,
            strict: body.strict,
        })
    }

    /// 构造 `this.name = name;` 语句。
    ///
    /// 属性名与右值标识符复用参数在源码中的真实 span（`name_span`），让 lowering 为两个独立
    /// `NodeId` 保留同一源码来源，并让右值按初始语义模型绑定到参数的 `SymbolId`。Span 只表示
    /// 来源，不再是优化或改名键。外层 Member/Assign/Statement 使用 DUMMY，进入 typed IR 后作为
    /// 明确的 synthetic origin 发射。
    fn this_assign_stmt(&self, name: wake_common::Atom, name_span: Span) -> Statement<'a> {
        let member = Expression::Member(self.alloc(MemberExpression {
            span: Span::DUMMY,
            object: Expression::This(Span::DUMMY),
            property: MemberProperty::Ident(Ident::new(name_span, name)),
            optional: false,
        }));
        let rhs = Expression::Identifier(self.alloc(Ident::new(name_span, name)));
        let assign = Expression::Assignment(self.alloc(AssignmentExpression {
            span: Span::DUMMY,
            operator: AssignmentOperator::Assign,
            left: member,
            right: rhs,
        }));
        Statement::Expression(self.alloc(ExpressionStatement {
            span: Span::DUMMY,
            expression: assign,
        }))
    }

    /// `X || (X = {})`——命名空间/枚举的**声明合并**初始化式。
    fn or_assign_ident(&self, binding: Ident) -> Expression<'a> {
        let assign = Expression::Assignment(self.alloc(AssignmentExpression {
            span: Span::DUMMY,
            operator: AssignmentOperator::Assign,
            left: self.ident_ref_at(binding),
            right: self.empty_object(),
        }));
        Expression::Logical(self.alloc(LogicalExpression {
            span: Span::DUMMY,
            operator: LogicalOperator::Or,
            left: self.ident_ref_at(binding),
            right: assign,
        }))
    }

    /// `Obj.Prop || (Obj.Prop = {})`。
    fn or_assign_member(&self, obj: Ident, prop: Atom) -> Expression<'a> {
        let assign = Expression::Assignment(self.alloc(AssignmentExpression {
            span: Span::DUMMY,
            operator: AssignmentOperator::Assign,
            left: self.member_dot(obj, prop),
            right: self.empty_object(),
        }));
        Expression::Logical(self.alloc(LogicalExpression {
            span: Span::DUMMY,
            operator: LogicalOperator::Or,
            left: self.member_dot(obj, prop),
            right: assign,
        }))
    }

    fn empty_object(&self) -> Expression<'a> {
        Expression::Object(self.alloc(ObjectExpression {
            span: Span::DUMMY,
            properties: self.new_vec(),
        }))
    }

    /// 命名空间成员降级：`export` 声明 → 声明 + `N.name = name`；其余保持局部；空语句（类型）丢弃。
    fn lower_namespace_member(
        &self,
        s: Statement<'a>,
        namespace: Ident,
        out: &mut wake_ecma_ast::AVec<'a, Statement<'a>>,
    ) {
        match s {
            Statement::ExportNamed(e) => {
                if let Some(decl) = e.declaration {
                    out.push(decl);
                    for name in declared_names(&decl) {
                        out.push(self.expr_stmt(self.dot_assign(namespace, name)));
                    }
                } else {
                    // export { a, b as c } → N.c = a ...
                    for spec in e.specifiers.iter() {
                        if let (ModuleExportName::Ident(local), ModuleExportName::Ident(exported)) =
                            (spec.local, spec.exported)
                        {
                            let assign = Expression::Assignment(self.alloc(AssignmentExpression {
                                span: Span::DUMMY,
                                operator: AssignmentOperator::Assign,
                                left: self.member_dot(namespace, exported.name),
                                right: self.ident_ref_at(local),
                            }));
                            out.push(self.expr_stmt(assign));
                        }
                    }
                }
            }
            Statement::Empty(_) => {} // 类型/接口等已擦除
            other => out.push(other),
        }
    }

    /// `N.name = name`。
    fn dot_assign(&self, obj: Ident, name: Ident) -> Expression<'a> {
        Expression::Assignment(self.alloc(AssignmentExpression {
            span: Span::DUMMY,
            operator: AssignmentOperator::Assign,
            left: self.member_dot(obj, name.name),
            right: self.ident_ref_at(name),
        }))
    }

    /// `obj.name`（非计算成员）。
    fn member_dot(&self, obj: Ident, name: Atom) -> Expression<'a> {
        Expression::Member(self.alloc(MemberExpression {
            span: Span::DUMMY,
            object: self.ident_ref_at(obj),
            property: MemberProperty::Ident(Ident::new(Span::DUMMY, name)),
            optional: false,
        }))
    }

    /// 构造 `var Name = function (Name) { <stmts> }(<init>);`（enum/namespace 共用）。
    ///
    /// `init` 通常是 `Name || (Name = {})`——即 TS 的**声明合并**：同名 enum/namespace 再次
    /// 出现时复用已有对象。传 `{}` 则每次新建（不合并）。
    fn build_value_iife(
        &self,
        decl_span: Span,
        name: Ident,
        parameter: Ident,
        stmts: wake_ecma_ast::AVec<'a, Statement<'a>>,
        init: Expression<'a>,
    ) -> Statement<'a> {
        let mut params = self.new_vec::<Pattern>();
        params.push(Pattern::Ident(self.alloc(parameter)));
        let body = self.alloc(FunctionBody {
            span: Span::DUMMY,
            statements: stmts,
            strict: false,
        });
        let func = self.alloc(Function {
            span: Span::DUMMY,
            id: None,
            params,
            body: Some(body),
            is_async: false,
            is_generator: false,
        });
        let mut args = self.new_vec::<Expression>();
        args.push(init);
        let iife = Expression::Call(self.alloc(CallExpression {
            span: Span::DUMMY,
            callee: Expression::Function(func),
            arguments: args,
            optional: false,
        }));
        let mut decls = self.new_vec::<VariableDeclarator>();
        decls.push(VariableDeclarator {
            span: decl_span,
            id: Pattern::Ident(self.alloc(name)),
            init: Some(iife),
        });
        Statement::VariableDeclaration(self.alloc(VariableDeclaration {
            span: decl_span,
            kind: VarKind::Var,
            declarations: decls,
        }))
    }

    /// TS `export = value;` 的降级：`module.exports = value;`（对齐 tsc 的 commonjs emit）。
    ///
    /// 这里保留标准 CommonJS AST 形状；bundled typed module planning 会按 SymbolId 绑定自由
    /// `module` 引用，并把最终运行时参数名作为 codegen metadata 交给包装器，生成文本不再被扫描。
    pub fn module_exports_assign(&self, span: Span, value: Expression<'a>) -> Statement<'a> {
        let target = Expression::Member(self.alloc(MemberExpression {
            span: Span::DUMMY,
            object: self.ident_ref(self.interner.intern("module")),
            property: MemberProperty::Ident(Ident::new(
                Span::DUMMY,
                self.interner.intern("exports"),
            )),
            optional: false,
        }));
        Statement::Expression(self.alloc(ExpressionStatement {
            span,
            expression: self.assign(target, value),
        }))
    }

    // —— 小构造器 ——

    fn ident_ref(&self, name: Atom) -> Expression<'a> {
        Expression::Identifier(self.alloc(Ident::new(Span::DUMMY, name)))
    }

    fn ident_ref_at(&self, ident: Ident) -> Expression<'a> {
        Expression::Identifier(self.alloc(ident))
    }

    fn str_lit(&self, value: JsAtom) -> Expression<'a> {
        Expression::StringLiteral(self.alloc(StringLiteral {
            span: Span::DUMMY,
            value,
        }))
    }

    fn num_lit(&self, value: f64) -> Expression<'a> {
        Expression::NumberLiteral(self.alloc(NumberLiteral {
            span: Span::DUMMY,
            value,
        }))
    }

    fn undefined_expr(&self) -> Expression<'a> {
        self.ident_ref(self.interner.intern("undefined"))
    }

    /// `E["member"]`（计算成员，键为字符串字面量）。
    fn member_str(&self, obj: Ident, member: JsAtom) -> Expression<'a> {
        let key = self.str_lit(member);
        self.member_expr_computed(obj, key)
    }

    /// `E[<key_expr>]`（计算成员）。
    fn member_expr_computed(&self, obj: Ident, key: Expression<'a>) -> Expression<'a> {
        Expression::Member(self.alloc(MemberExpression {
            span: Span::DUMMY,
            object: self.ident_ref_at(obj),
            property: MemberProperty::Computed(key),
            optional: false,
        }))
    }

    fn assign(&self, left: Expression<'a>, right: Expression<'a>) -> Expression<'a> {
        Expression::Assignment(self.alloc(AssignmentExpression {
            span: Span::DUMMY,
            operator: AssignmentOperator::Assign,
            left,
            right,
        }))
    }

    fn expr_stmt(&self, expression: Expression<'a>) -> Statement<'a> {
        Statement::Expression(self.alloc(ExpressionStatement {
            span: Span::DUMMY,
            expression,
        }))
    }
}

/// 提取声明语句引入的名字（简单标识符）——用于命名空间 `export` 成员改写为 `N.name`。
fn unwrap_export(stmt: Statement<'_>) -> Statement<'_> {
    if let Statement::ExportNamed(e) = stmt
        && let Some(decl) = e.declaration
    {
        decl
    } else {
        stmt
    }
}

fn declared_names(s: &Statement) -> Vec<Ident> {
    let mut names = Vec::new();
    match s {
        Statement::VariableDeclaration(d) => {
            for decl in d.declarations.iter() {
                if let Pattern::Ident(id) = &decl.id {
                    names.push(**id);
                }
            }
        }
        Statement::FunctionDeclaration(f) => {
            if let Some(id) = f.id {
                names.push(id);
            }
        }
        Statement::ClassDeclaration(c) => {
            if let Some(id) = c.id {
                names.push(id);
            }
        }
        _ => {}
    }
    names
}

/// Give a parser-generated parameter a stable semantic occurrence distinct from the source
/// declaration which contributed its spelling. The zero-width end anchor is deterministic,
/// source-map safe, and remains unique for repeated/dotted namespace segments.
fn transformed_parameter(source: Ident) -> Ident {
    Ident::new(
        if source.span.is_dummy() {
            Span::DUMMY
        } else {
            Span::at(source.span.hi)
        },
        source.name,
    )
}
/// 参数属性名：简单标识符参数（含带默认值 `private x = 1`）的名字；解构参数不作参数属性。
/// 参数属性的名字 + 其在源码中的真实 span（用于为注入的 `this.x = x` 保留来源与绑定）。
pub fn param_prop_name(pat: &Pattern) -> Option<(wake_common::Atom, Span)> {
    match pat {
        Pattern::Ident(id) => Some((id.name, id.span)),
        Pattern::Assignment(a) => param_prop_name(&a.left),
        _ => None,
    }
}
/// 语句是否为 `super(...)` 调用（参数属性注入的锚点）。
fn is_super_call_stmt(s: &Statement) -> bool {
    if let Statement::Expression(es) = s
        && let Expression::Call(c) = &es.expression
    {
        return matches!(c.callee, Expression::Super(_));
    }
    false
}
