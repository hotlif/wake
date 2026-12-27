//! 语句 / 声明 / 函数 / 类 / 模式 / 模块（import·export）解析 + ASI + 依赖提取。DESIGN §4.4

use wake_common::Span;
use wake_ecma_ast::*;
use wake_ecma_lexer::{Keyword, TokenKind};
use wake_transform_typescript::param_prop_name;

use crate::{DeclarationItemKind, DeclarationRequestRole, Parser, ts::TsTypeParameterContext};

impl<'a, 'src, const LOWER: bool> Parser<'a, 'src, LOWER> {
    // ==================================================================
    // 语句分派
    // ==================================================================

    pub(crate) fn parse_statement(&mut self) -> Statement<'a> {
        self.parse_statement_item(false)
    }
    pub(super) fn parse_statement_item(&mut self, module_item: bool) -> Statement<'a> {
        let lo = self.start();
        let kind = self.cur.kind;
        match kind {
            TokenKind::LBrace => Statement::Block(self.parse_block()),
            TokenKind::Semicolon => {
                let s = self.cur.span;
                self.bump();
                Statement::Empty(s)
            }
            TokenKind::Keyword(Keyword::Var) => {
                let d = self.parse_var_declaration(VarKind::Var, true);
                Statement::VariableDeclaration(d)
            }
            TokenKind::Keyword(Keyword::Const) => {
                // TS：`const enum E {..}` → 值转换（IIFE）。
                if self.ts && self.peek().kind == TokenKind::Keyword(Keyword::Enum) {
                    self.bump(); // const
                    return self.parse_enum(lo);
                }
                let d = self.parse_var_declaration(VarKind::Const, true);
                Statement::VariableDeclaration(d)
            }
            TokenKind::Keyword(Keyword::Let) if self.let_is_declaration() => {
                let d = self.parse_var_declaration(VarKind::Let, true);
                Statement::VariableDeclaration(d)
            }
            TokenKind::Keyword(Keyword::Function) => {
                self.parse_function_declaration_statement(lo, false)
            }
            TokenKind::Keyword(Keyword::Async)
                if self.peek().kind == TokenKind::Keyword(Keyword::Function)
                    && !self.peek().newline_before =>
            {
                self.bump(); // async
                self.parse_function_declaration_statement(lo, true)
            }
            TokenKind::Keyword(Keyword::Class) => {
                Statement::ClassDeclaration(self.parse_class(lo, false))
            }
            TokenKind::Keyword(Keyword::If) => self.parse_if(lo),
            TokenKind::Keyword(Keyword::For) => self.parse_for(lo, &[]),
            TokenKind::Keyword(Keyword::While) => self.parse_while(lo),
            TokenKind::Keyword(Keyword::Do) => self.parse_do_while(lo),
            TokenKind::Keyword(Keyword::Switch) => self.parse_switch(lo),
            TokenKind::Keyword(Keyword::Return) => self.parse_return(lo),
            TokenKind::Keyword(Keyword::Break) => self.parse_break_continue(lo, true),
            TokenKind::Keyword(Keyword::Continue) => self.parse_break_continue(lo, false),
            TokenKind::Keyword(Keyword::Throw) => self.parse_throw(lo),
            TokenKind::Keyword(Keyword::Try) => self.parse_try(lo),
            TokenKind::Keyword(Keyword::With) => self.parse_with(lo),
            TokenKind::Keyword(Keyword::Debugger) => {
                self.bump();
                self.semicolon();
                Statement::Debugger(self.span_to(lo))
            }
            TokenKind::Keyword(Keyword::Import) if !self.import_is_expression() => {
                if self.script_goal && module_item || !module_item && !self.ts {
                    self.error(self.cur.span, "import 声明必须在模块顶层");
                }
                self.parse_import_declaration(lo)
            }
            TokenKind::Keyword(Keyword::Export) => {
                if self.script_goal && module_item || !module_item && !self.ts {
                    self.error(self.cur.span, "export 声明必须在模块顶层");
                }
                self.parse_export(lo)
            }
            // 装饰器 `@dec class C {}` / `@dec export class C {}`（TC39 Stage-3）：解析后
            // 显式转交给被装饰的类，不能在越过 `export` 时丢失。
            TokenKind::At => {
                let decs = self.parse_decorators();
                if self.at_keyword(Keyword::Class) {
                    let clo = self.start();
                    Statement::ClassDeclaration(self.parse_class_with_decorators(clo, decs, false))
                } else if self.at_keyword(Keyword::Export) {
                    let export_lo = self.start();
                    self.parse_export_with_decorators(export_lo, Some(decs))
                } else {
                    self.error_expected("被装饰的 class 声明");
                    self.parse_statement()
                }
            }
            // TS：`interface X { .. }` 整体擦除。
            TokenKind::Keyword(Keyword::Interface) if self.ts => self.skip_interface(lo),
            // TS：`enum E { .. }` → 值转换（IIFE）。
            TokenKind::Keyword(Keyword::Enum) if self.ts => self.parse_enum(lo),
            _ => {
                // TC39 显式资源管理：`using x = e;` / `await using x = e;`。非 TS-only，纯 JS 同样合法。
                if let Some(kind) = self.using_decl_here() {
                    let d = self.parse_var_declaration(kind, true);
                    return Statement::VariableDeclaration(d);
                }
                if self.ts {
                    // `type X = ..;` 类型别名擦除（`type` 后接绑定名，区别于 `type` 作变量）。
                    if self.at_contextual("type")
                        && !self.peek().newline_before
                        && self.peek_is_binding_name()
                    {
                        return self.skip_type_alias(lo);
                    }
                    // `declare ...` 环境声明 → 整体擦除。
                    if self.at_contextual("declare") && self.ts_declare_is_declaration() {
                        return self.parse_declare(lo);
                    }
                    // `abstract class ..` → 消费 abstract 后按 class 解析。
                    if self.at_contextual("abstract")
                        && self.peek().kind == TokenKind::Keyword(Keyword::Class)
                        && !self.peek().newline_before
                    {
                        self.bump();
                        self.abstract_class = Some(self.start()); // abstract
                        return Statement::ClassDeclaration(self.parse_class(self.start(), false));
                    }
                    // `namespace N { .. }` / `module N { .. }` → 值转换（IIFE）。
                    if (self.at_contextual("namespace") || self.at_contextual("module"))
                        && self.ts_namespace_is_declaration()
                    {
                        return self.parse_namespace(lo);
                    }
                }
                // 标签语句：ident `:`。
                if self.at_ident_name() && self.peek().kind == TokenKind::Colon {
                    return self.parse_labeled_statement(lo);
                }
                self.parse_expression_statement(lo)
            }
        }
    }

    /// Parse labels together so a labeled continue still targets its loop.
    fn parse_labeled_statement(&mut self, lo: u32) -> Statement<'a> {
        let mut labels = Vec::new();
        loop {
            let label = self.parse_ident_name();
            if !self.interner_eq(label.name, "arguments") {
                self.check_name(label, false);
            }
            labels.push(label);
            self.expect(TokenKind::Colon);
            if !(self.at_ident_name() && self.peek().kind == TokenKind::Colon) {
                break;
            }
        }

        let base = self.labels.len();
        let iteration = matches!(
            self.cur.kind,
            TokenKind::Keyword(Keyword::For | Keyword::While | Keyword::Do)
        );
        for id in &labels {
            if self.labels[self.ctx.jumps.base..]
                .iter()
                .any(|l| l.0 == id.name)
            {
                self.error(id.span, "标签重复");
            }
            self.labels.push((id.name, iteration));
        }
        let result = if self.at_keyword(Keyword::For) {
            self.parse_for(self.start(), &labels)
        } else {
            let body = self.parse_statement_body(true, true);
            self.wrap_statement_labels(body, &labels, lo)
        };
        self.labels.truncate(base);
        result
    }

    fn wrap_statement_labels(
        &self,
        mut body: Statement<'a>,
        labels: &[Ident],
        fallback_lo: u32,
    ) -> Statement<'a> {
        for label in labels.iter().rev() {
            let lo = if label.span.is_dummy() {
                fallback_lo
            } else {
                label.span.lo
            };
            body = Statement::Labeled(self.alloc(LabeledStatement {
                span: Span::new(lo, body.span().hi),
                label: *label,
                body,
            }));
        }
        body
    }

    /// `let` 是否作为声明起始（后跟 `[`/`{`/标识符名）。
    fn let_is_declaration(&mut self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::LBracket | TokenKind::LBrace | TokenKind::Ident
        ) || matches!(self.peek().kind, TokenKind::Keyword(kw) if !kw.is_reserved())
    }

    /// `import` 是否是表达式（`import(...)` / `import.meta`）而非声明。
    fn import_is_expression(&mut self) -> bool {
        matches!(self.peek().kind, TokenKind::LParen | TokenKind::Dot)
    }

    /// 当前位置是否起始一个 `using` / `await using` 声明（TC39 显式资源管理）。
    ///
    /// `using` 是**上下文关键字**：只有同一行紧跟一个可作绑定名的标识符时才是声明。这样
    /// `using = 1` / `using.foo()` / `using(x)` / `using` + 换行（ASI）里的 `using` 仍是普通
    /// 标识符。规范也不允许解构模式（`using {a} = o` 非法），故只认标识符。
    pub(crate) fn using_decl_here(&mut self) -> Option<VarKind> {
        if self.at_contextual("using") {
            return self.using_binding_follows().then_some(VarKind::Using);
        }
        // `await using`：需要 2 个 token 的前瞻，用 checkpoint 试探后回退。
        // （`await usingFoo()` / `await using(x)` 都不是声明，必须能正确回退。）
        //
        // 只在 async 上下文里识别——与 `await` 运算符的口径一致（expr.rs 亦要求 `in_async`）。
        // 模块顶层即 async 上下文（ES2022 顶层 await），故顶层 `await using` 合法；但它**必须**
        // 一并把模块标成 async 子图的种子——否则 bundler 会把它包进非 async 的
        // `function(module, exports, __wake_require__)`，产物加载即抛 SyntaxError。
        // `await` 运算符走 expr.rs 的分支置位，`await using` 声明不经那条路径，故在此补。
        if self.at_keyword(Keyword::Await) && self.ctx.in_async {
            let cp = self.checkpoint();
            self.bump(); // await
            let ok = !self.newline_before()
                && self.at_contextual("using")
                && self.using_binding_follows();
            self.rewind(cp);
            if ok && self.ctx.top_level {
                self.has_top_level_await = true;
            }
            return ok.then_some(VarKind::AwaitUsing);
        }
        None
    }

    /// `using` 之后是否**同行**紧跟一个可作绑定名的标识符。
    fn using_binding_follows(&mut self) -> bool {
        let p = self.peek();
        // `using` 与绑定名之间不允许换行（否则 ASI 将 `using` 断成表达式语句）。
        if p.newline_before {
            return false;
        }
        matches!(p.kind, TokenKind::Ident)
            || matches!(p.kind, TokenKind::Keyword(kw) if !kw.is_reserved())
    }

    fn parse_expression_statement(&mut self, lo: u32) -> Statement<'a> {
        let expression = self.parse_expression();
        // The compiled expression can have erased assertions and parentheses. Type queries own
        // the complete grammar range consumed here, including those original wrappers.
        self.source_expression_statement(self.span_to(lo), self.span_to(lo));
        self.semicolon();
        Statement::Expression(self.alloc(ExpressionStatement {
            span: self.span_to(lo),
            expression,
        }))
    }

    // Check the call shape before resolving its decoded name. Ordinary ESM
    // files never need to allocate a directory just for the require atom.
    pub(super) fn require_argument<'b>(
        &self,
        call: &CallExpression<'b>,
    ) -> Option<&'b StringLiteral> {
        if let Expression::Identifier(id) = call.callee
            && let [Expression::StringLiteral(s)] = call.arguments.as_slice()
            && self
                .interner
                .with_resolved(id.name, |name| name == "require")
        {
            Some(*s)
        } else {
            None
        }
    }
    /// `require("x")` 依赖提取——在每处 CallExpression 构建后调用（覆盖任意位置）。
    pub(crate) fn maybe_record_require(&mut self, call: &CallExpression<'a>) {
        if let Some(s) = self.require_argument(call)
            && let Some(specifier) = self.interner.resolve_js(s.value).as_str()
        {
            self.record_dependency(Dependency {
                injected_polyfill: false,
                specifier: specifier.into(),
                kind: DependencyKind::Require,
                span: call.span,
            });
        }
    }

    // ==================================================================
    // 块 / 变量声明
    // ==================================================================

    pub(crate) fn parse_block(&mut self) -> &'a BlockStatement<'a> {
        self.parse_block_with_bindings(&[])
    }

    fn parse_block_with_bindings(
        &mut self,
        bindings: &[wake_common::Atom],
    ) -> &'a BlockStatement<'a> {
        let lo = self.start();
        self.source_begin(SourceNodeKind::JsBlock, lo);
        self.expect(TokenKind::LBrace);
        let mut body = self.new_vec::<Statement>();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            let before = self.cur.span.lo;
            body.push(self.parse_statement());
            if self.cur.span.lo == before && !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof)
            {
                self.bump();
            }
        }
        self.expect(TokenKind::RBrace);
        self.source_end(self.prev_end);
        self.check_declarations(&body, bindings, true);
        if self.ts && !self.ts_bindings.is_empty() {
            let mut enums = wake_common::FxHashSet::default();
            for stmt in &mut body {
                if let Some(&(name, super::early::TsBinding::Enum(_))) =
                    self.ts_bindings.get(&stmt.span().lo)
                {
                    *stmt = self.typescript().block_enum(*stmt, enums.insert(name));
                }
            }
        }
        self.finish_resource_scope(&mut body, self.span_to(lo));
        self.lower_class_scope(&mut body, self.span_to(lo), true);
        self.alloc(BlockStatement {
            span: self.span_to(lo),
            body,
        })
    }

    fn parse_var_declaration(
        &mut self,
        kind: VarKind,
        need_semi: bool,
    ) -> &'a VariableDeclaration<'a> {
        let lo = self.start();
        if kind.is_using()
            && self
                .options
                .transform_features
                .contains(wake_transform_ecma_env::EcmaFeature::ExplicitResourceManagement)
        {
            self.saw_resource = true;
        }
        self.bump(); // var / let / const / using / await
        if kind == VarKind::AwaitUsing {
            self.bump(); // using（`await` 已在上一行消费）
        }
        let mut declarations = self.new_vec::<VariableDeclarator>();
        loop {
            let dlo = self.start();
            let id = self.with_allow_in(true, |p| p.parse_binding_pattern());
            let source_kind = match kind {
                VarKind::Var => wake_ecma_ast::SourceValueBindingKind::Var,
                VarKind::Let => wake_ecma_ast::SourceValueBindingKind::Let,
                VarKind::Const => wake_ecma_ast::SourceValueBindingKind::Const,
                VarKind::Using | VarKind::AwaitUsing => {
                    wake_ecma_ast::SourceValueBindingKind::Using
                }
            };
            if kind == VarKind::Var || self.source_syntax.is_some() {
                self.mark_source_pattern_bindings(id, source_kind);
            }
            let mut definite = false;
            let annotation = if self.ts {
                if !self.newline_before() {
                    definite = self.eat(TokenKind::Bang);
                } // 明确赋值断言 `let x!: T`
                if self.at(TokenKind::Colon) {
                    let cp = self.checkpoint();
                    self.bump();
                    let predicate = self.at_ident_name() && self.peek_contextual("is");
                    self.rewind(cp);
                    if predicate {
                        self.error(self.cur.span, "类型谓词只能用于返回类型");
                    }
                }
                self.ts_type_annotation() // `: T`
            } else {
                None
            };
            self.record_annotation(id.span(), annotation);
            let mut init_span = None;
            let init = if self.eat(TokenKind::Eq) {
                let init_lo = self.start();
                let init = self.parse_assignment_expression();
                init_span = Some(self.span_to(init_lo));
                Some(init)
            } else {
                None
            };
            if definite
                && (self.ctx.ambient
                    || kind == VarKind::Const
                    || kind.is_using()
                    || annotation.is_none()
                    || init.is_some()
                    || !matches!(id, Pattern::Ident(_)))
            {
                self.error(id.span(), "确定赋值断言仅允许用于带类型且未初始化的变量");
            }
            if self.ts && self.ctx.ambient && init.is_some() && kind != VarKind::Const {
                self.error(id.span(), "环境变量声明不允许此绑定或初始化器");
            }
            // Declaration bodies (including unwrapped federation modules)
            // may omit the initializer. The collector checks their signatures.
            if self.ts
                && kind == VarKind::Const
                && !self.ctx.ambient
                && need_semi
                && init.is_none()
                && !self.declaration_requires_strict_type_syntax()
            {
                self.error(id.span(), "const 声明需要初始化器");
            }
            if !self.ts {
                let iteration =
                    !need_semi && (self.at_keyword(Keyword::Of) || self.at_keyword(Keyword::In));
                if !iteration
                    && init.is_none()
                    && (kind == VarKind::Const
                        || kind.is_using()
                        || !matches!(id, Pattern::Ident(_)))
                {
                    self.error(id.span(), "声明缺少初始化表达式");
                }
                if kind.is_using()
                    && (!matches!(id, Pattern::Ident(_))
                        || iteration && self.at_keyword(Keyword::In))
                {
                    self.error(id.span(), "using 声明的绑定无效");
                }
                if kind != VarKind::Var
                    && matches!(id,Pattern::Ident(i) if self.interner_eq(i.name,"let"))
                {
                    self.error(id.span(), "词法声明不能绑定 let");
                }
            }
            let declarator = VariableDeclarator {
                span: self.span_to(dlo),
                id,
                init,
            };
            // Liveness is resolved after parsing. Reserve the alias before semantic analysis.
            if kind == VarKind::Const
                && let Some(value) = init
            {
                if let Pattern::Ident(name) = id
                    && matches!(value, Expression::Arrow(_))
                {
                    self.jsx_hook_declaration |= self.hook_name(*name);
                }
                if !self.ctx.top_level && !self.jsx_derivation_candidate {
                    if let (Pattern::Array(_), Expression::Call(call)) = (id, value)
                        && let Expression::Identifier(callee) = call.callee
                    {
                        // An aliased state import may be declared later in the module.
                        self.jsx_array_calls.push(callee.name);
                    } else {
                        self.jsx_derivation_candidate = true;
                    }
                }
            }
            if init.is_some() {
                self.source_assignment(
                    wake_ecma_ast::SourceAssignmentKind::Variable,
                    declarator.span,
                    declarator.id.span(),
                    init_span.expect("initializer span"),
                );
            }
            let (name_span, name) = match id {
                Pattern::Ident(identifier) => (Some(identifier.span), Some(identifier.name)),
                _ => (None, None),
            };
            self.declaration_record_variable(declarator.span, name_span, name, annotation);
            declarations.push(declarator);
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        if need_semi {
            self.semicolon();
        }
        self.alloc(VariableDeclaration {
            span: self.span_to(lo),
            kind,
            declarations,
        })
    }

    fn mark_source_pattern_bindings(
        &mut self,
        pattern: Pattern<'a>,
        kind: wake_ecma_ast::SourceValueBindingKind,
    ) {
        match pattern {
            Pattern::Ident(identifier) => {
                if kind == wake_ecma_ast::SourceValueBindingKind::Var {
                    self.hoisted.push(*identifier);
                }
                self.source_binding_kind(identifier.span, kind);
            }
            Pattern::Assignment(assignment) => {
                self.mark_source_pattern_bindings(assignment.left, kind)
            }
            Pattern::Rest(rest) => self.mark_source_pattern_bindings(rest.argument, kind),
            Pattern::Array(array) => {
                for element in array.elements.iter().flatten() {
                    self.mark_source_pattern_bindings(*element, kind);
                }
            }
            Pattern::Object(object) => {
                for property in object.properties.iter() {
                    self.mark_source_pattern_bindings(property.value, kind);
                }
                if let Some(rest) = object.rest {
                    self.mark_source_pattern_bindings(rest.argument, kind);
                }
            }
        }
    }

    // ==================================================================
    // TypeScript 声明擦除（DESIGN §4.1）——仅 ts 模式。类型语法的结构化消费在 `ts.rs`。
    // 本节：interface / type 别名 / declare 的整体擦除（值语义的 enum/namespace 见 `parse_enum`/`parse_namespace`）。
    // ==================================================================

    /// `interface X<..> extends A, B { .. }` → 整体擦除为空语句（语法结构化消费）。
    fn skip_interface(&mut self, lo: u32) -> Statement<'a> {
        self.source_begin(SourceNodeKind::TsInterface, lo);
        self.bump();
        if self.newline_before() && (self.ctx.ambient || self.ctx.strict && !self.script_comments) {
            self.error(self.cur.span, "interface 后不能换行");
        } // interface
        let name_span = if self.at_ident_name() {
            let span = self.cur.span;
            self.ts_bindings.insert(
                lo,
                (self.intern_ident(span), super::early::TsBinding::Interface),
            );
            self.erased_names.push(self.intern_ident(span));
            self.source_type_declaration_name(span, self.intern_ident(span), false);
            self.bump(); // 名字
            Some(span)
        } else {
            self.error_expected("接口名");
            None
        };
        let type_scope = self.declaration_type_scope_mark();
        self.ts_type_parameters(TsTypeParameterContext::Interface); // <T ..>
        if self.eat_keyword(Keyword::Extends) {
            loop {
                self.source_begin(SourceNodeKind::TsHeritageType, self.start());
                self.ts_type();
                self.source_end(self.prev_end);
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
        }
        if self.at(TokenKind::LBrace) {
            self.declaration_begin_type();
            self.ts_declaration_interface_body();
            self.declaration_end_type();
        } else {
            self.error_expected("接口成员体");
        }
        self.declaration_restore_type_scope(type_scope);
        let span = self.span_to(lo);
        self.declaration_record_source_item(DeclarationItemKind::Interface, span, name_span);
        self.source_end(span.hi);
        Statement::Empty(span)
    }

    /// `type X<..> = Type;` → 整体擦除为空语句（RHS 用完整类型文法消费）。
    fn skip_type_alias(&mut self, lo: u32) -> Statement<'a> {
        self.source_begin(SourceNodeKind::TsTypeAlias, lo);
        self.bump();
        if self.newline_before() {
            self.error(self.cur.span, "type 后不能换行");
        } // type
        let name_span = if self.at_ident_name() {
            let span = self.cur.span;
            self.ts_bindings.insert(
                lo,
                (self.intern_ident(span), super::early::TsBinding::Alias),
            );
            self.erased_names.push(self.intern_ident(span));
            self.source_type_declaration_name(span, self.intern_ident(span), false);
            self.bump(); // 别名名
            Some(span)
        } else {
            self.error_expected("类型别名名");
            None
        };
        let type_scope = self.declaration_type_scope_mark();
        self.ts_type_parameters(TsTypeParameterContext::TypeDeclaration);
        if self.eat(TokenKind::Eq) {
            self.ts_type();
        } else {
            self.error_expected("`=`");
        }
        self.declaration_restore_type_scope(type_scope);
        self.semicolon();
        let span = self.span_to(lo);
        self.declaration_record_source_item(DeclarationItemKind::TypeAlias, span, name_span);
        self.source_end(span.hi);
        Statement::Empty(span)
    }

    /// 当前是否为上下文关键字 `name`（Ident 且文本相符）。
    pub(crate) fn at_contextual(&self, name: &str) -> bool {
        self.cur.kind == TokenKind::Ident && self.slice(self.cur.span) == name
    }

    /// 前瞻是否为可作绑定名的标识符（Ident 或非保留关键字）。
    fn peek_is_binding_name(&mut self) -> bool {
        matches!(self.peek().kind, TokenKind::Ident)
            || matches!(self.peek().kind, TokenKind::Keyword(kw) if !kw.is_reserved())
    }

    // ==================================================================
    // 控制流
    // ==================================================================

    fn parse_loop_body(&mut self) -> Statement<'a> {
        self.ctx.jumps.loops += 1;
        let body = self.parse_statement_body(false, false);
        self.ctx.jumps.loops -= 1;
        body
    }

    fn parse_statement_body(
        &mut self,
        function_allowed: bool,
        labelled_function_allowed: bool,
    ) -> Statement<'a> {
        if self.ts
            && (self.at_keyword(Keyword::Interface)
                || self.at_contextual("type") && self.peek_is_binding_name())
        {
            self.error(self.cur.span, "类型声明需要语句列表");
        }
        let function_start = self.at_keyword(Keyword::Function)
            || (self.at_keyword(Keyword::Async)
                && self.peek().kind == TokenKind::Keyword(Keyword::Function));
        if self.at_keyword(Keyword::Let)
            && self.peek().newline_before
            && self.peek().kind != TokenKind::LBracket
            && !self.ctx.strict
        {
            return self.parse_expression_statement(self.start());
        }
        if !self.ts
            && (self.at_keyword(Keyword::Class)
                || self.at_keyword(Keyword::Const)
                || self.at_keyword(Keyword::Let) && self.let_is_declaration()
                || self.using_decl_here().is_some())
        {
            self.error(self.cur.span, "词法声明必须在语句列表中");
        }
        let statement = self.parse_statement();
        let mut terminal = statement;
        let mut labelled = false;
        while let Statement::Labeled(label) = terminal {
            labelled = true;
            terminal = label.body;
        }
        let invalid = match terminal {
            Statement::FunctionDeclaration(function) => {
                self.ctx.strict
                    || !function_allowed
                    || function.is_async
                    || function.is_generator
                    || (labelled && !labelled_function_allowed)
            }
            Statement::Empty(_) if function_start => self.ctx.strict || !function_allowed,
            _ => false,
        };
        if invalid {
            self.error(statement.span(), "函数声明在此语句位置不合法；请使用显式块");
        }
        statement
    }

    fn parse_if(&mut self, lo: u32) -> Statement<'a> {
        self.bump(); // if
        self.expect(TokenKind::LParen);
        let test = self.with_allow_in(true, |p| p.parse_expression());
        self.expect(TokenKind::RParen);
        let consequent = self.parse_statement_body(true, false);
        let alternate = if self.eat_keyword(Keyword::Else) {
            Some(self.parse_statement_body(true, false))
        } else {
            None
        };
        let statement = Statement::If(self.alloc(IfStatement {
            span: self.span_to(lo),
            test,
            consequent,
            alternate,
        }));
        self.source_condition(
            wake_ecma_ast::SourceConditionKind::If,
            statement.span(),
            test.span(),
        );
        statement
    }

    fn parse_while(&mut self, lo: u32) -> Statement<'a> {
        self.bump(); // while
        self.expect(TokenKind::LParen);
        let test = self.with_allow_in(true, |p| p.parse_expression());
        self.expect(TokenKind::RParen);
        let body = self.parse_loop_body();
        let statement = Statement::While(self.alloc(WhileStatement {
            span: self.span_to(lo),
            test,
            body,
        }));
        self.source_condition(
            wake_ecma_ast::SourceConditionKind::While,
            statement.span(),
            test.span(),
        );
        statement
    }

    fn parse_do_while(&mut self, lo: u32) -> Statement<'a> {
        self.bump(); // do
        let body = self.parse_loop_body();
        self.expect(TokenKind::Keyword(Keyword::While));
        self.expect(TokenKind::LParen);
        let test = self.with_allow_in(true, |p| p.parse_expression());
        self.expect(TokenKind::RParen);
        self.statement_terminator(true);
        let statement = Statement::DoWhile(self.alloc(DoWhileStatement {
            span: self.span_to(lo),
            body,
            test,
        }));
        self.source_condition(
            wake_ecma_ast::SourceConditionKind::DoWhile,
            statement.span(),
            test.span(),
        );
        statement
    }

    fn parse_for(&mut self, lo: u32, labels: &[Ident]) -> Statement<'a> {
        self.bump(); // for
        let is_await = self.eat_keyword(Keyword::Await);
        if is_await && !self.ctx.in_async && !self.ts {
            self.error(self.span_to(lo), "for await 需要异步上下文");
        }
        if is_await && self.ctx.top_level {
            self.has_top_level_await = true;
        }
        self.expect(TokenKind::LParen);

        // 初始化：可能是变量声明或表达式，或空。
        let init: Option<ForInit<'a>> = if self.at(TokenKind::Semicolon) {
            None
        } else if let Some(kind) = self.for_head_var_kind() {
            // for-init 内禁 `in` 运算符。
            let decl = self.with_allow_in(false, |p| p.parse_var_declaration_no_semi(kind));
            Some(ForInit::Variable(decl))
        } else {
            let bare_async = !is_await && self.at_keyword(Keyword::Async);
            let bare_let = self.at_keyword(Keyword::Let);
            if self.ctx.strict && self.at_keyword(Keyword::Let) {
                self.error(self.cur.span, "严格模式不能用 let 作循环变量");
            }
            let previous_for_head = self.in_for_head_init;
            self.in_for_head_init = true;
            let expr = self.with_allow_in(false, |p| p.parse_expression());
            self.in_for_head_init = previous_for_head;
            if bare_let && self.at_keyword(Keyword::Of) {
                self.error(expr.span(), "for-of 的目标不能以 let 开头");
            }
            if bare_async
                && self.at_keyword(Keyword::Of)
                && matches!(expr, Expression::Identifier(_))
            {
                self.error(expr.span(), "for-of 的 async 目标需要括号");
            }
            Some(ForInit::Expression(expr))
        };

        if is_await && !self.at_keyword(Keyword::Of) {
            self.error(self.cur.span, "for await 需要 of");
        }
        // for-in / for-of。
        if self.at_keyword(Keyword::In) || self.at_keyword(Keyword::Of) {
            let is_of = self.at_keyword(Keyword::Of);
            self.bump();
            let left = match init {
                Some(ForInit::Variable(d)) => {
                    if d.declarations.len() != 1
                        || is_of && d.declarations.iter().any(|v| v.init.is_some())
                    {
                        self.error(d.span, "for-in/of 只允许单个无初始化的绑定");
                    }
                    if !is_of
                        && d.declarations.iter().any(|decl| decl.init.is_some())
                        && (self.ctx.strict
                            || d.kind != VarKind::Var
                            || !matches!(d.declarations[0].id, Pattern::Ident(_)))
                    {
                        self.error(d.span, "for-in 仅允许非严格模式的 var 标识符初始化");
                    }
                    ForLeft::Variable(d)
                }
                Some(ForInit::Expression(e)) => {
                    self.check_target(e, true);
                    ForLeft::Target(e)
                }
                None => {
                    self.error(self.cur.span, "for-in/of 缺少左侧");
                    ForLeft::Target(Expression::NullLiteral(self.cur.span))
                }
            };
            let right = if is_of {
                self.with_allow_in(true, |p| p.parse_assignment_expression())
            } else {
                self.with_allow_in(true, |p| p.parse_expression())
            };
            self.expect(TokenKind::RParen);
            let body = self.parse_loop_body();
            if let ForLeft::Variable(d) = left {
                self.check_loop_names(d, body);
            }
            return if is_of {
                let statement = self.alloc(ForOfStatement {
                    span: self.span_to(lo),
                    left,
                    right,
                    body,
                    is_await,
                });
                self.wrap_statement_labels(Statement::ForOf(statement), labels, lo)
            } else {
                let statement = Statement::ForIn(self.alloc(ForInStatement {
                    span: self.span_to(lo),
                    left,
                    right,
                    body,
                }));
                self.wrap_statement_labels(statement, labels, lo)
            };
        }

        // 传统 for(init; test; update)。
        self.expect(TokenKind::Semicolon);
        let test = if self.at(TokenKind::Semicolon) {
            None
        } else {
            Some(self.with_allow_in(true, |p| p.parse_expression()))
        };
        self.expect(TokenKind::Semicolon);
        let update = if self.at(TokenKind::RParen) {
            None
        } else {
            Some(self.with_allow_in(true, |p| p.parse_expression()))
        };
        self.expect(TokenKind::RParen);
        let body = self.parse_loop_body();
        if let Some(ForInit::Variable(d)) = init {
            self.check_loop_names(d, body);
        }
        let statement = Statement::For(self.alloc(ForStatement {
            span: self.span_to(lo),
            init,
            test,
            update,
            body,
        }));
        if let Some(test) = test {
            self.source_condition(
                wake_ecma_ast::SourceConditionKind::For,
                statement.span(),
                test.span(),
            );
        }
        self.wrap_statement_labels(statement, labels, lo)
    }

    fn var_kind_here(&mut self) -> Option<VarKind> {
        match self.cur.kind {
            TokenKind::Keyword(Keyword::Var) => Some(VarKind::Var),
            TokenKind::Keyword(Keyword::Const) => Some(VarKind::Const),
            TokenKind::Keyword(Keyword::Let) => self.let_is_declaration().then_some(VarKind::Let),
            _ => None,
        }
    }

    /// for-head 的声明种类：var/let/const，外加 `using` / `await using`（`for (using x of xs)`）。
    ///
    /// 例外：`for (using of xs)` 中的 `using` 是**循环变量名**而非声明——规范为消除这处歧义
    /// 显式禁止了 `for (using of ...)` 形态的 using 声明。
    fn for_head_var_kind(&mut self) -> Option<VarKind> {
        if let Some(k) = self.var_kind_here() {
            return Some(k);
        }
        let kind = self.using_decl_here()?;
        // `of` 词法上是 `Keyword::Of`（非 `Ident`），故不能用 `peek_contextual`。
        if kind == VarKind::Using && self.peek().kind == TokenKind::Keyword(Keyword::Of) {
            let cp = self.checkpoint();
            self.bump();
            let binding = matches!(self.peek().kind, TokenKind::Eq | TokenKind::Comma)
                || (self.ts && self.peek().kind == TokenKind::Colon);
            self.rewind(cp);
            if binding {
                return Some(kind);
            }
            return None;
        }
        Some(kind)
    }

    fn parse_var_declaration_no_semi(&mut self, kind: VarKind) -> &'a VariableDeclaration<'a> {
        self.parse_var_declaration(kind, false)
    }

    fn parse_switch(&mut self, lo: u32) -> Statement<'a> {
        self.bump(); // switch
        self.expect(TokenKind::LParen);
        let discriminant = self.with_allow_in(true, |p| p.parse_expression());
        self.expect(TokenKind::RParen);
        self.source_begin(SourceNodeKind::JsSwitchBody, self.cur.span.lo);
        self.expect(TokenKind::LBrace);
        self.ctx.jumps.switches += 1;
        let mut cases = self.new_vec::<SwitchCase>();
        let mut source_cases = Vec::new();
        let mut source_case_spans = Vec::new();
        let mut source_case_clause_spans = Vec::new();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            let clo = self.start();
            let test = if self.eat_keyword(Keyword::Case) {
                let t = self.with_allow_in(true, |p| p.parse_expression());
                source_cases.push(crate::source::source_primitive(self.interner, t));
                source_case_spans.push(t.span());
                Some(t)
            } else {
                self.expect(TokenKind::Keyword(Keyword::Default));
                None
            };
            self.expect(TokenKind::Colon);
            let mut consequent = self.new_vec::<Statement>();
            while !self.at(TokenKind::RBrace)
                && !self.at_keyword(Keyword::Case)
                && !self.at_keyword(Keyword::Default)
                && !self.at(TokenKind::Eof)
            {
                let stmt = self.parse_statement();
                if matches!(stmt,Statement::VariableDeclaration(d) if d.kind.is_using()) {
                    self.error(stmt.span(), "switch 分支中 using 需要显式块");
                }
                consequent.push(stmt);
            }
            if test.is_some() {
                source_case_clause_spans.push(self.span_to(clo));
            }
            cases.push(SwitchCase {
                span: self.span_to(clo),
                test,
                consequent,
            });
        }
        self.expect(TokenKind::RBrace);
        self.source_end(self.prev_end);
        self.ctx.jumps.switches -= 1;
        let defaults = cases.iter().filter(|case| case.test.is_none()).count();
        let has_default = defaults != 0;
        if defaults > 1 {
            self.error(self.span_to(lo), "switch 有多个 default");
        }
        if !self.ts {
            let statements: Vec<_> = cases
                .iter()
                .flat_map(|c| c.consequent.iter().copied())
                .collect();
            self.check_declarations(&statements, &[], true);
        }
        let statement = Statement::Switch(self.alloc(SwitchStatement {
            span: self.span_to(lo),
            discriminant,
            cases,
        }));
        self.source_switch(
            statement.span(),
            discriminant.span(),
            has_default,
            source_cases,
            source_case_spans,
            source_case_clause_spans,
        );
        statement
    }

    fn parse_return(&mut self, lo: u32) -> Statement<'a> {
        if (self.ctx.top_level || self.ctx.env.static_block) && !self.ts {
            self.error(self.cur.span, "return 必须在函数中");
        }
        self.bump(); // return
        let argument = if self.newline_before() || self.at_statement_end() {
            None
        } else {
            Some(self.with_allow_in(true, |p| p.parse_expression()))
        };
        self.semicolon();
        if let Some(argument) = argument {
            self.source_return(self.span_to(lo), argument.span());
        }
        Statement::Return(self.alloc(ReturnStatement {
            span: self.span_to(lo),
            argument,
        }))
    }

    fn parse_break_continue(&mut self, lo: u32, is_break: bool) -> Statement<'a> {
        self.bump(); // break/continue
        let label = if !self.newline_before() && self.at_ident_name() {
            Some(self.parse_ident_name())
        } else {
            None
        };
        self.semicolon();
        let span = self.span_to(lo);
        let jumps = self.ctx.jumps;
        let valid = match label {
            Some(id) => self.labels[jumps.base..]
                .iter()
                .any(|(name, iteration)| *name == id.name && (is_break || *iteration)),
            None => jumps.loops != 0 || is_break && jumps.switches != 0,
        };
        if !valid {
            self.error(span, "找不到合法跳转目标");
        }
        if is_break {
            Statement::Break(self.alloc(BreakStatement { span, label }))
        } else {
            Statement::Continue(self.alloc(ContinueStatement { span, label }))
        }
    }

    fn parse_throw(&mut self, lo: u32) -> Statement<'a> {
        self.bump(); // throw
        if self.newline_before() {
            self.error(self.cur.span, "`throw` 后不能换行");
        }
        let argument = self.with_allow_in(true, |p| p.parse_expression());
        self.semicolon();
        Statement::Throw(self.alloc(ThrowStatement {
            span: self.span_to(lo),
            argument,
        }))
    }

    fn parse_try(&mut self, lo: u32) -> Statement<'a> {
        self.bump(); // try
        let block = self.parse_block();
        let handler = if self.eat_keyword(Keyword::Catch) {
            let clo = self.span_to(lo).lo;
            let param = if self.eat(TokenKind::LParen) {
                let p = self.parse_binding_pattern();
                self.ts_type_annotation();
                self.expect(TokenKind::RParen);
                Some(p)
            } else {
                None
            };
            let mut names = vec![];
            if let Some(pattern) = param {
                collect_pattern_bindings(&pattern, &mut names);
                if names
                    .iter()
                    .enumerate()
                    .any(|(i, n)| names[..i].contains(n))
                {
                    self.error(pattern.span(), "catch 参数重复");
                }
            }
            let body = self.parse_block_with_bindings(&names);
            if !matches!(param, None | Some(Pattern::Ident(_))) {
                self.check_hoisted(body.span, &names);
            }
            Some(self.alloc(CatchClause {
                span: self.span_to(clo),
                param,
                body,
            }))
        } else {
            None
        };
        let finalizer = if self.eat_keyword(Keyword::Finally) {
            Some(self.parse_block())
        } else {
            None
        };
        if handler.is_none() && finalizer.is_none() {
            self.error(self.span_to(lo), "`try` 需要 catch 或 finally");
        }
        Statement::Try(self.alloc(TryStatement {
            span: self.span_to(lo),
            block,
            handler,
            finalizer,
        }))
    }

    fn parse_with(&mut self, lo: u32) -> Statement<'a> {
        if self.ctx.strict && !self.ts {
            self.error(self.cur.span, "严格模式禁止 with");
        }
        self.bump(); // with
        self.expect(TokenKind::LParen);
        let object = self.with_allow_in(true, |p| p.parse_expression());
        self.expect(TokenKind::RParen);
        let body = self.parse_statement_body(false, false);
        Statement::With(self.alloc(WithStatement {
            span: self.span_to(lo),
            object,
            body,
        }))
    }

    // ==================================================================
    // 函数 / 类
    // ==================================================================

    pub(crate) fn parse_function_expression(&mut self, lo: u32, is_async: bool) -> Expression<'a> {
        let saved = self.ctx;
        self.ctx.in_async = is_async;
        self.ctx.in_generator = self.peek().kind == TokenKind::Star;
        self.ctx.env = Default::default();
        let function = self.parse_function(lo, is_async);
        self.ctx = saved;
        Expression::Function(function)
    }

    /// 函数声明允许 TypeScript 重载签名以 `;` 结束；签名是纯类型声明，擦除为空语句。
    fn parse_function_declaration_statement(&mut self, lo: u32, is_async: bool) -> Statement<'a> {
        let function = self.parse_function_with_overload(lo, is_async, true);
        if self.ctx.ambient
            && function.body.is_some()
            && !self.declaration_is_collecting()
            && self.source_syntax.is_none()
        {
            self.error(function.span, "环境函数不能包含实现");
        }
        if function.id.is_none() && self.ts && function.body.is_none() {
            self.error(function.span, "函数签名需要名称");
        }
        if function.body.is_some() {
            Statement::FunctionDeclaration(function)
        } else {
            if let Some(name) = function.id {
                self.erased_names.push(name.name);
            }
            self.declaration_record_function_overload(function.span, function.params.as_slice());
            Statement::Empty(function.span)
        }
    }

    /// `function` 声明/表达式共用（`function` 关键字尚未消费；async 已由调用方消费）。
    pub(crate) fn parse_function(&mut self, lo: u32, is_async: bool) -> &'a Function<'a> {
        self.parse_function_with_overload(lo, is_async, false)
    }

    fn parse_function_with_overload(
        &mut self,
        lo: u32,
        is_async: bool,
        allow_overload: bool,
    ) -> &'a Function<'a> {
        let keyword_span = self.cur.span;
        self.expect(TokenKind::Keyword(Keyword::Function));
        let is_generator = self.eat(TokenKind::Star);
        let id = if self.at_ident_name() {
            Some(self.parse_binding_ident())
        } else {
            None
        };
        self.jsx_hook_declaration |= id.is_some_and(|name| self.hook_name(name));
        let type_scope = self.declaration_type_scope_mark();
        self.ts_type_parameters(TsTypeParameterContext::FunctionLike); // `function foo<T>(...)`

        let saved = self.ctx;
        self.ctx.env = super::early::Environment {
            new_target: true,
            ..Default::default()
        };
        self.ctx.in_async = is_async;
        self.ctx.in_generator = is_generator;
        let var_mark = self.hoisted.len();
        self.enter_function_jumps();
        self.ctx.top_level = false;
        self.push_transform_temp_scope(false);
        let value_scope = self.declaration_value_scope_mark();
        let params = self.parse_params();
        let return_type = self.ts_type_annotation(); // 返回类型 `): T {`（类型文法遇 `{` 自然停）
        if return_type.is_none() && self.declaration_requires_strict_type_syntax() {
            self.declaration_record_implicit_any(self.cur.span);
        }
        let _ = self.pop_transform_temp_scope();
        let body = if allow_overload && self.ts && !self.at(TokenKind::LBrace) {
            self.semicolon();
            None
        } else {
            Some(self.parse_function_body())
        };
        if !self.ts
            && body.is_some_and(|b| b.strict)
            && let Some(name) = id
        {
            self.ctx.strict = true;
            self.check_name(name, true);
        }

        self.check_params(
            self.span_to(lo),
            &params,
            body,
            is_async || is_generator,
            is_async,
            is_generator,
        );
        self.hoisted.truncate(var_mark);
        self.ctx = saved;

        let function = self.alloc(Function {
            span: self.span_to(lo),
            id,
            params,
            body,
            is_async,
            is_generator,
        });
        self.record_annotation(function.span, return_type);
        self.source_function(
            function.span,
            keyword_span.lo,
            function.body.map(|body| body.span),
            false,
        );
        if let Some(identifier) = function.id {
            self.source_binding_kind(
                identifier.span,
                wake_ecma_ast::SourceValueBindingKind::Function,
            );
        }
        self.declaration_record_function(
            function.span,
            keyword_span,
            function.id.map(|identifier| identifier.span),
            function.id.map(|identifier| identifier.name),
            return_type,
            function.body.map(|body| body.span),
            is_async,
        );
        self.declaration_restore_value_scope(value_scope);
        self.declaration_restore_type_scope(type_scope);
        function
    }

    pub(crate) fn parse_method_function(
        &mut self,
        lo: u32,
        is_async: bool,
        is_generator: bool,
        allow_parameter_properties: bool,
        requires_return_type: bool,
    ) -> (&'a Function<'a>, Option<Span>) {
        let scope_lo = self.cur.span.lo;
        let type_scope = self.declaration_type_scope_mark();
        self.ts_type_parameters(TsTypeParameterContext::FunctionLike); // 方法泛型 `m<T>()`
        let saved = self.ctx;
        self.ctx.env = super::early::Environment {
            super_property: true,
            super_call: allow_parameter_properties && self.ctx.derived,
            new_target: true,
            ..Default::default()
        };
        self.ctx.in_async = is_async;
        self.ctx.in_generator = is_generator;
        let var_mark = self.hoisted.len();
        self.enter_function_jumps();
        self.ctx.top_level = false;
        self.push_transform_temp_scope(false);
        let value_scope = self.declaration_value_scope_mark();
        let (params, param_props) = self.parse_params_collecting(allow_parameter_properties);
        let return_type = self.ts_type_annotation(); // 方法返回类型（含类型谓词）
        if return_type.is_none()
            && requires_return_type
            && self.declaration_requires_strict_type_syntax()
        {
            self.declaration_record_implicit_any(self.cur.span);
        }
        let _ = self.pop_transform_temp_scope();
        // 无函数体 → 重载签名 / abstract / declare 方法：body 置 None，供 class 层擦除。
        let body = if self.at(TokenKind::LBrace) {
            let b = self.parse_function_body();
            // TS 参数属性：在 `super(...)` 之后（或体首）注入 `this.x = x`（仅构造函数会有 props）。
            if param_props.is_empty() {
                Some(b)
            } else {
                Some(self.typescript().inject_param_props(b, &param_props))
            }
        } else {
            if !self.ts || !param_props.is_empty() && !self.ctx.ambient {
                self.error(self.cur.span, "此方法需要实现");
            }
            self.semicolon();
            None
        };
        self.check_params(
            self.span_to(lo),
            &params,
            body,
            true,
            is_async,
            is_generator,
        );
        self.hoisted.truncate(var_mark);
        self.ctx = saved;
        let function = self.alloc(Function {
            span: self.span_to(lo),
            id: None,
            params,
            body,
            is_async,
            is_generator,
        });
        self.declaration_restore_value_scope(value_scope);
        self.declaration_restore_type_scope(type_scope);
        self.record_annotation(function.span, return_type);
        self.source_function(
            function.span,
            scope_lo,
            function.body.map(|body| body.span),
            false,
        );
        (function, return_type)
    }

    fn parse_params(&mut self) -> AVec<'a, Pattern<'a>> {
        let (params, _props) = self.parse_params_collecting(false);
        params
    }

    pub(crate) fn declaration_activate_parameter_bindings(
        &mut self,
        reference_mark: Option<usize>,
        params: &[Pattern<'a>],
    ) {
        if reference_mark.is_none() {
            return;
        }
        let mut bindings = Vec::new();
        for parameter in params {
            collect_pattern_bindings(parameter, &mut bindings);
        }
        self.declaration_activate_value_bindings_since(reference_mark, &bindings);
    }

    /// 解析形参，并返回「参数属性」名字（带修饰符的简单标识符参数）——供构造函数注入 `this.x = x`。
    fn parse_params_collecting(
        &mut self,
        allow_parameter_properties: bool,
    ) -> (AVec<'a, Pattern<'a>>, Vec<(wake_common::Atom, Span)>) {
        let value_reference_mark = self.declaration_value_reference_mark();
        let source_list = self.source_list_start(SourceListKind::Parameters);
        self.expect(TokenKind::LParen);
        let mut params = self.new_vec::<Pattern>();
        let mut param_props: Vec<(wake_common::Atom, Span)> = Vec::new();
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
            // 参数装饰器 `@dec` —— 消费（暂不应用到参数）。
            if self.ts {
                self.skip_decorators();
            }
            // TS：`this` 参数（`function f(this: T, ..)`）—— 纯类型，擦除。
            if self.ts
                && params.is_empty()
                && self.at_keyword(Keyword::This)
                && matches!(
                    self.peek().kind,
                    TokenKind::Colon | TokenKind::RParen | TokenKind::Comma
                )
            {
                self.bump(); // this
                self.ts_type_annotation(); // : T
                if !self.eat(TokenKind::Comma) {
                    break;
                }
                continue;
            }
            // TS：参数属性/修饰符（public/private/protected/readonly/override）。
            let parameter_modifier_span = self.cur.span;
            let is_param_prop = self.ts && self.ts_skip_param_modifiers();
            if self.ts
                && self.ctx.strict
                && !is_param_prop
                && matches!(
                    self.cur.kind,
                    TokenKind::Keyword(
                        Keyword::Private | Keyword::Public | Keyword::Protected | Keyword::Static
                    )
                )
            {
                self.error(self.cur.span, "保留字不能作为参数名");
            }
            if is_param_prop && allow_parameter_properties {
                self.check_erasable(parameter_modifier_span);
            }
            if is_param_prop
                && (!allow_parameter_properties
                    || matches!(self.cur.kind, TokenKind::LBrace | TokenKind::LBracket))
            {
                self.error(
                    parameter_modifier_span,
                    "参数属性修饰符仅允许用于类构造函数参数",
                );
            }
            if self.at(TokenKind::DotDotDot) {
                let rlo = self.start();
                self.bump();
                let argument = self.parse_binding_pattern();
                let annotation = if self.ts {
                    self.ts_type_annotation() // `...args: T[]`
                } else {
                    None
                };
                if annotation.is_none() && self.declaration_requires_strict_type_syntax() {
                    self.declaration_record_implicit_any(argument.span());
                }
                params.push(Pattern::Rest(self.alloc(RestElement {
                    span: self.span_to(rlo),
                    argument,
                })));
                if self.ts && self.ctx.ambient {
                    self.eat(TokenKind::Comma);
                }
                break;
            }
            let param = self.parse_parameter_binding_element();
            if is_param_prop && let Some(name_span) = param_prop_name(&param) {
                param_props.push(name_span);
            }
            params.push(param);
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.source_list_finish(
            source_list,
            !matches!(params.last(), Some(Pattern::Rest(_))),
        );
        self.expect(TokenKind::RParen);
        self.declaration_activate_parameter_bindings(value_reference_mark, params.as_slice());
        (params, param_props)
    }

    fn parse_parameter_binding_element(&mut self) -> Pattern<'a> {
        let lo = self.start();
        let pattern = self.parse_binding_pattern();
        if self.ts
            && self.eat(TokenKind::Question)
            && !self.ctx.ambient
            && !matches!(pattern, Pattern::Ident(_))
            && self.at(TokenKind::Comma)
        {
            self.error(pattern.span(), "绑定模式参数不能是可选的");
        }
        let annotation = self.ts_type_annotation();
        self.record_annotation(pattern.span(), annotation);
        if annotation.is_none() && self.declaration_requires_strict_type_syntax() {
            self.declaration_record_implicit_any(pattern.span());
        }
        if self.eat(TokenKind::Eq) {
            if self.declaration_requires_strict_type_syntax() {
                self.error(self.cur.span, "声明签名参数不能包含初始化器");
            }
            let right = self.parse_assignment_expression();
            Pattern::Assignment(self.alloc(AssignmentPattern {
                span: self.span_to(lo),
                left: pattern,
                right,
            }))
        } else {
            pattern
        }
    }

    /// `declare ...` 环境声明 → 整体擦除为空语句。
    fn parse_declare(&mut self, lo: u32) -> Statement<'a> {
        self.source_begin(SourceNodeKind::TsDeclare, lo);
        let dependency_mark = self.dependencies.len();
        let top_level_await = self.has_top_level_await;
        let check = self.ts_transform.erasable_only;
        self.ts_transform.erasable_only = false;
        let ambient = self.ctx.ambient;
        self.ctx.ambient = true;
        let statement = self.parse_declare_inner(lo);
        self.ctx.ambient = ambient;
        self.ts_transform.erasable_only = check;
        self.source_end(self.prev_end);
        if !self.declaration_is_collecting() {
            // Source collection must not turn an erased ambient import into a runtime edge.
            self.dependencies.truncate(dependency_mark);
            self.has_top_level_await = top_level_await;
        }
        statement
    }

    fn parse_declare_inner(&mut self, lo: u32) -> Statement<'a> {
        self.bump(); // declare
        if (self.at_contextual("abstract")
            || self.at_contextual("type")
            || self.at_contextual("namespace")
            || self.at_contextual("module"))
            && self.peek().newline_before
        {
            self.error(self.cur.span, "声明中的关键字和名称不能换行");
        }
        self.parse_ambient_item(lo, &mut Default::default())
    }
    pub(super) fn parse_ambient_item(
        &mut self,
        lo: u32,
        lexical: &mut wake_common::FxHashSet<wake_common::Atom>,
    ) -> Statement<'a> {
        let item_mark = self.declaration_item_mark();
        if self.at_contextual("global") {
            self.source_begin(SourceNodeKind::TsGlobalAugmentation, self.cur.span.lo);
            self.bump(); // global
            let previous = self.ctx.global;
            self.ctx.global = true;
            self.expect(TokenKind::LBrace);
            while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                let before = self.cur.span.lo;
                let declaration = self.parse_statement();
                if let Statement::ExportNamed(e) = declaration
                    && let Some(Statement::VariableDeclaration(d)) = e.declaration
                {
                    for v in &d.declarations {
                        if let Pattern::Ident(id) = v.id {
                            self.erased_names.push(id.name);
                        }
                    }
                }
                if let Statement::ExportNamed(e) = declaration
                    && let Some(Statement::VariableDeclaration(d)) = e.declaration
                {
                    for v in &d.declarations {
                        if let Pattern::Ident(id) = v.id
                            && self.namespace_exports.contains(&id.name)
                        {
                            self.error(id.span, "全局名称与命名空间导出冲突");
                        }
                    }
                }
                self.check_ambient_lexical(declaration, lexical);
                self.declaration_record_declared_statement(declaration);
                if self.cur.span.lo == before && !self.at(TokenKind::RBrace) {
                    self.bump();
                }
            }
            self.expect(TokenKind::RBrace);
            self.ctx.global = previous;
            self.source_end(self.prev_end);
            let span = self.span_to(lo);
            self.declaration_discard_items_since(item_mark);
            self.declaration_record_source_item(DeclarationItemKind::Ambient, span, None);
            self.declaration_mark_declared_since(item_mark, lo);
            return Statement::Empty(span);
        }
        let declaration = self.parse_statement();
        self.declaration_record_declared_statement(declaration);
        self.declaration_mark_declared_since(item_mark, lo);
        Statement::Empty(self.span_to(lo))
    }

    pub(crate) fn parse_function_body(&mut self) -> &'a FunctionBody<'a> {
        self.parse_function_body_with_transform_temps(true)
    }

    pub(crate) fn parse_function_body_with_transform_temps(
        &mut self,
        enable_transform_temps: bool,
    ) -> &'a FunctionBody<'a> {
        let lo = self.start();
        self.source_begin(SourceNodeKind::JsFunctionBody, lo);
        // Once a function/method/arrow body starts, an enclosing parenthesized cover no longer
        // makes expressions inside this independent scope ambiguous arrow parameters. Restore the
        // outer flag after the body so the containing cover can still finish conservatively.
        let previous_cover = self.in_cover_paren;
        self.in_cover_paren = false;
        self.push_transform_temp_scope(enable_transform_temps);
        self.expect(TokenKind::LBrace);
        let mut statements = self.new_vec::<Statement>();
        let strict = self.parse_directive_prologue(&mut statements);
        let saved_strict = self.ctx.strict;
        if strict {
            self.ctx.strict = true;
        }
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            let before = self.cur.span.lo;
            statements.push(self.parse_statement());
            if self.cur.span.lo == before && !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof)
            {
                self.bump();
            }
        }
        self.expect(TokenKind::RBrace);
        self.ctx.strict = saved_strict;
        let transform_temps = self.pop_transform_temp_scope();
        self.in_cover_paren = previous_cover;
        self.finish_resource_scope(&mut statements, self.span_to(lo));
        self.lower_class_scope(&mut statements, self.span_to(lo), false);
        let statements = self.inject_transform_temp_declaration(statements, &transform_temps);
        self.source_end(self.prev_end);
        self.alloc(FunctionBody {
            span: self.span_to(lo),
            statements,
            strict,
        })
    }

    pub(crate) fn parse_class(&mut self, lo: u32, is_expression: bool) -> &'a Class<'a> {
        let decorators = self.new_vec::<Expression>();
        self.parse_class_with_decorators(lo, decorators, is_expression)
    }

    /// 同上，但带已解析的**类装饰器**（`@dec class C {}`）。
    pub(crate) fn parse_class_with_decorators(
        &mut self,
        lo: u32,
        class_decorators: wake_ecma_ast::AVec<'a, Expression<'a>>,
        is_expression: bool,
    ) -> &'a Class<'a> {
        let is_abstract = self.abstract_class.take() == Some(self.start());
        self.last_class = Some(lo);
        let keyword_span = self.cur.span;
        self.source_begin(SourceNodeKind::JsClass, keyword_span.lo);
        self.expect(TokenKind::Keyword(Keyword::Class));
        let class_strict = self.ctx.strict;
        self.ctx.strict = true;
        let id = if self.at_ident_name()
            && !self.at_keyword(Keyword::Extends)
            && !(self.ts && self.at_keyword(Keyword::Implements))
        {
            Some(self.parse_binding_ident())
        } else {
            None
        };
        let type_scope = self.declaration_type_scope_mark();
        if let Some(id) = id {
            if self.ts
                && self
                    .interner
                    .with_resolved(id.name, |s| matches!(s, "eval" | "arguments"))
            {
                self.error(id.span, "非法的类名");
            }
            self.source_type_declaration_name(id.span, id.name, is_expression);
        }
        self.ts_type_parameters(TsTypeParameterContext::Class); // class C<T>
        let super_class = if self.eat_keyword(Keyword::Extends) {
            let start = self.start();
            let sc = self.parse_lhs_expression();
            if matches!(sc,Expression::Arrow(a) if a.span.lo==start) {
                self.error(sc.span(), "extends 后的箭头表达式必须分组");
            }
            // TS：`extends Base<T>` 的超类类型实参擦除。
            if self.ts && self.at_type_lt() {
                self.ts_type_arguments();
            }
            Some(sc)
        } else {
            None
        };
        // TS：`implements I, J<K>` 擦除。
        if self.ts && self.at_keyword(Keyword::Implements) {
            self.bump();
            loop {
                self.source_begin(SourceNodeKind::TsHeritageType, self.start());
                self.ts_type();
                self.source_end(self.prev_end);
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
        }
        let body_open = self.cur.span;
        self.expect(TokenKind::LBrace);
        let derived = self.ctx.derived;
        self.ctx.derived = super_class.is_some();
        let saved_strict = class_strict;
        self.push_transform_temp_scope(false);
        let private_mark = self.private_uses.len();
        let mut body = self.new_vec::<ClassMember>();
        let mut constructor = false;
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if self.eat(TokenKind::Semicolon) {
                continue;
            }
            let before = self.cur.span.lo;
            if let Some(member) = self.parse_class_member(is_abstract) {
                if self.ts
                    && let ClassMember::Method(m) = member
                    && m.kind == MethodKind::Constructor
                    && m.value.body.is_some()
                    && std::mem::replace(&mut constructor, true)
                {
                    self.error(m.span, "重复构造函数实现");
                }
                body.push(member);
            }
            if self.cur.span.lo == before && !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof)
            {
                self.bump();
            }
        }
        let _ = self.pop_transform_temp_scope();
        let body_close = self.cur.span;
        self.expect(TokenKind::RBrace);
        super::private_names::resolve(&mut self.private_uses, private_mark, &body);
        if !self.ts {
            self.check_class_members(&body);
        }
        self.ctx.derived = derived;
        self.ctx.strict = saved_strict;
        if self.lowers(wake_transform_ecma_env::EcmaFeature::ClassFields)
            && class_decorators.is_empty()
        {
            wake_transform_ecma_env::lower_instance_fields(
                self.arena,
                self.interner,
                &mut body,
                super_class.is_some(),
                self.span_to(lo),
            );
        }
        let class = self.alloc(Class {
            decorators: class_decorators,
            span: self.span_to(lo),
            id,
            super_class,
            body,
        });
        self.declaration_record_class(
            class.span,
            keyword_span,
            class.id.map(|identifier| identifier.span),
            body_open,
            body_close,
        );
        self.declaration_restore_type_scope(type_scope);
        self.source_end(self.prev_end);
        class
    }

    fn parse_class_member(&mut self, is_abstract: bool) -> Option<ClassMember<'a>> {
        let lo = self.start();

        // 成员装饰器 `@dec method() {}` / `@dec prop = 1`（TC39 Stage-3）。
        let mut member_decorators = self.new_vec::<Expression>();
        if self.at(TokenKind::At) {
            member_decorators = self.parse_decorators();
        }
        let signature_lo = self.start();

        // —— 成员修饰符（含 TS：public/private/protected/readonly/abstract/override/declare/accessor）——
        // 某词仅在其后不是「成员终止符」时才算修饰符，否则它本身是成员名（如 `private() {}`）。
        let mut is_static = false;
        let mut declare = false;
        let mut modifiers = 0u8;
        let mut erase_member = false; // abstract / declare 成员 → 擦除
        // `accessor x = 1`（auto-accessor，TC39）：需单独记录以便降级为私有存储 + get/set 对。
        let mut is_accessor = false;
        loop {
            if self.at_keyword(Keyword::Static) && !self.peek_is_member_terminator() {
                if is_static && self.newline_before() {
                    break;
                }
                if is_static || modifiers & 2 != 0 {
                    self.error(self.cur.span, "static 修饰符重复或顺序错误");
                }
                self.bump();
                is_static = true;
                continue;
            }
            if matches!(
                self.cur.kind,
                TokenKind::Keyword(Keyword::Public)
                    | TokenKind::Keyword(Keyword::Private)
                    | TokenKind::Keyword(Keyword::Protected)
            ) && !self.peek_is_member_terminator()
            {
                if modifiers != 0 || is_static {
                    self.error(self.cur.span, "可见性修饰符重复或顺序错误");
                }
                modifiers |= 1;
                self.bump();
                continue;
            }
            // `accessor` 不是 TS-only：TC39 auto-accessor 在纯 JS 中同样合法。
            if self.at_contextual("accessor") && !self.peek_is_member_terminator() {
                self.bump();
                if self.disable_decorators {
                    self.error(self.span_to(lo), "自动访问器语法未启用");
                }
                is_accessor = true;
                continue;
            }
            if self.ts
                && (self.at_contextual("readonly") || self.at_contextual("override"))
                && !self.peek_is_member_terminator()
            {
                let flag = if self.at_contextual("readonly") { 2 } else { 4 };
                if modifiers & flag != 0 {
                    self.error(self.cur.span, "修饰符重复");
                }
                modifiers |= flag;
                self.bump();
                continue;
            }
            if self.ts
                && (self.at_contextual("abstract") || self.at_contextual("declare"))
                && !self.peek_is_member_terminator()
            {
                declare = self.at_contextual("declare");
                if !declare && !is_abstract {
                    self.error(self.cur.span, "抽象成员只能声明在抽象类中");
                }
                if erase_member {
                    self.error(self.cur.span, "重复或冲突的声明修饰符");
                }
                self.bump();
                erase_member = true;
                continue;
            }
            break;
        }

        if erase_member && (declare && modifiers & 4 != 0 || !declare && is_static) {
            self.error(self.span_to(lo), "类修饰符不兼容");
        }
        // static 块。
        if is_static && self.at(TokenKind::LBrace) {
            if modifiers != 0 || erase_member || is_accessor {
                self.error(self.span_to(lo), "静态块不允许其他修饰符");
            }
            // Keep the source container aligned with the StaticBlock AST span. The semantic
            // resolver enters the class static-block scope with that full span; starting at the
            // opening brace would make erased declarations inside it unreachable to source facts.
            self.source_begin(SourceNodeKind::JsBlock, lo);
            self.bump(); // {
            // static 块不是 async 上下文，也不再是模块顶层（规范禁止其中出现 `await`）。
            let saved = self.ctx;
            self.ctx.env = super::early::Environment::initializer(true);
            self.ctx.in_generator = false;
            self.ctx.in_async = false;
            let var_mark = self.hoisted.len();
            self.enter_function_jumps();
            self.ctx.top_level = false;
            let mut body = self.new_vec::<Statement>();
            while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                let before = self.cur.span.lo;
                body.push(self.parse_statement());
                if self.cur.span.lo == before && !self.at(TokenKind::RBrace) {
                    self.bump();
                }
            }
            self.check_declarations(&body, &[], false);
            self.hoisted.truncate(var_mark);
            self.ctx = saved;
            self.expect(TokenKind::RBrace);
            self.source_end(self.prev_end);
            let span = self.span_to(lo);
            self.declaration_record_class_static_block(span, signature_lo);
            self.finish_resource_scope(&mut body, span);
            if LOWER
                && wake_transform_ecma_env::can_lower_static_block(self.options.transform_features)
            {
                let name = self.fresh_transform_atom();
                return Some(wake_transform_ecma_env::lower_static_block(
                    self.arena, span, body, name,
                ));
            }
            let block = self.alloc(StaticBlock { span, body });
            return Some(ClassMember::StaticBlock(block));
        }

        // TS 索引签名 `[k: T]: U;` → 擦除。
        if self.ts && self.at(TokenKind::LBracket) && self.is_index_signature() {
            if erase_member || modifiers & 5 != 0 {
                self.error(self.span_to(lo), "索引签名修饰符无效");
            }
            self.ts_class_index_signature(); // [ ... ]
            self.ts_type_annotation(); // : U
            self.semicolon();
            self.declaration_record_class_index(self.span_to(lo), signature_lo);
            return None;
        }

        let mut kind = MethodKind::Method;
        let mut is_async = false;
        let mut async_span = None;
        let mut is_generator = false;

        if self.at_keyword(Keyword::Get) && !self.peek_is_member_terminator() {
            self.bump();
            kind = MethodKind::Get;
        } else if self.at_keyword(Keyword::Set) && !self.peek_is_member_terminator() {
            self.bump();
            kind = MethodKind::Set;
        } else {
            if self.at_keyword(Keyword::Async)
                && !self.peek_is_member_terminator()
                && !self.peek().newline_before
            {
                async_span = Some(self.cur.span);
                self.bump();
                is_async = true;
            }
            if self.at(TokenKind::Star) {
                self.bump();
                is_generator = true;
            }
        }

        let (key, computed) = self.parse_property_key();

        // TS：成员名后的可选 `?` / 明确赋值 `!`。
        if self.ts {
            let optional = self.eat(TokenKind::Question);
            if self.eat(TokenKind::Bang) && optional {
                self.error(self.span_to(lo), "字段不能同时可选和确定赋值");
            }
            if matches!(key, PropertyKey::Private(_)) && modifiers & 1 != 0 {
                self.error(self.span_to(lo), "私有名称不能有此修饰符");
            }
        }

        // 方法（含泛型方法 `m<T>()`）。
        if self.at(TokenKind::LParen)
            || (self.ts && self.at(TokenKind::Lt))
            || matches!(kind, MethodKind::Get | MethodKind::Set)
            || is_async
            || is_generator
        {
            let is_ctor = !is_static
                && !computed
                && matches!(kind, MethodKind::Method)
                && self.key_is_named(&key, "constructor");
            if modifiers & 2 != 0 || declare || is_ctor && modifiers & 4 != 0 {
                self.error(self.span_to(lo), "方法修饰符无效");
            }
            if is_ctor && self.at(TokenKind::Lt) {
                self.error(self.cur.span, "构造函数不能有类型参数");
            }
            let mkind = if is_ctor {
                MethodKind::Constructor
            } else {
                kind
            };
            let (value, return_type) = self.parse_method_function(
                lo,
                is_async,
                is_generator,
                is_ctor,
                !matches!(mkind, MethodKind::Constructor | MethodKind::Set),
            );
            if mkind == MethodKind::Get && !value.params.is_empty()
                || mkind == MethodKind::Set
                    && (value.params.len() != 1
                        || matches!(value.params.first(), Some(Pattern::Rest(_))))
            {
                self.error(value.span, "访问器形参数量错误");
            }
            self.declaration_record_class_method(
                value.span,
                lo,
                property_key_atom(self.interner, &key),
                mkind,
                return_type,
                value.body.map(|body| body.span),
                async_span,
                value.params.as_slice(),
            );
            // 无函数体（重载签名 / abstract / declare 方法）→ 擦除。
            if value.body.is_some() && (erase_member || self.ctx.ambient) {
                self.error(value.span, "声明方法不能有实现");
            }
            value.body?;
            return Some(ClassMember::Method(self.alloc(MethodDefinition {
                span: self.span_to(lo),
                key,
                value,
                kind: mkind,
                is_static,
                computed,
                decorators: member_decorators,
            })));
        }

        // 字段（class property）：TS 类型注解已随 `?`/`!` 之后消费。
        let annotation = self.ts_type_annotation();
        let initializer_eq = self.at(TokenKind::Eq).then_some(self.cur.span);
        let value = if self.eat(TokenKind::Eq) {
            let saved = self.ctx;
            self.ctx.env = super::early::Environment::initializer(false);
            self.ctx.in_async = false;
            self.ctx.in_generator = false;
            let init = self.parse_assignment_expression();
            self.ctx = saved;
            Some(init)
        } else {
            None
        };
        self.semicolon();
        // A bare contextual field name can become a modifier/accessor prefix for the next
        // member after deletion, even across a newline. Preserve that grammar boundary.
        if self.source_syntax.is_some()
            && value.is_none()
            && annotation.is_none()
            && !computed
            && !matches!(self.cur.kind, TokenKind::RBrace | TokenKind::Eof)
            && matches!(key, PropertyKey::Ident(id) if self.interner.with_resolved(id.name, |name| matches!(name,
                "static" | "get" | "set" | "async" | "accessor" | "public" | "private"
                | "protected" | "readonly" | "override" | "abstract" | "declare")))
            && let Some(terminator) = self
                .source_syntax
                .as_mut()
                .and_then(|source| source.terminators.last_mut())
        {
            terminator.can_omit = false;
        }
        self.declaration_record_class_property(
            self.span_to(lo),
            signature_lo,
            annotation,
            initializer_eq,
        );
        // abstract / declare 字段 → 擦除（无运行时）。
        if (erase_member || self.ctx.ambient)
            && value.is_some()
            && (modifiers & 2 == 0 || annotation.is_some() || !declare)
        {
            self.error(self.span_to(lo), "声明字段不能有初始化器");
        }
        if erase_member && !declare && matches!(key, PropertyKey::Private(_)) {
            self.error(self.span_to(lo), "抽象字段不能是私有名称");
        }
        if self.ts && !is_static && self.key_is_named(&key, "constructor") {
            self.error(self.span_to(lo), "类字段不能名为 constructor");
        }
        if erase_member {
            return None;
        }
        Some(ClassMember::Property(self.alloc(PropertyDefinition {
            span: self.span_to(lo),
            key,
            value,
            is_static,
            computed,
            decorators: member_decorators,
            accessor: is_accessor,
        })))
    }

    /// 试探判断 `[` 是否为 TS 索引签名 `[ident: type]`（而非计算成员名 `[expr]`）。
    fn is_index_signature(&mut self) -> bool {
        // `[` 后紧跟 标识符 + `:`。用 checkpoint 试探。
        let cp = self.checkpoint();
        self.bump(); // [
        let yes = self.at_ident_name() && self.peek().kind == TokenKind::Colon;
        self.rewind(cp);
        yes
    }

    fn key_is_named(&self, key: &PropertyKey<'a>, name: &str) -> bool {
        matches!(key, PropertyKey::Ident(id) if self.interner_eq(id.name, name))
    }

    /// 比较一个 Atom 是否等于给定字符串（冷路径：类/对象属性名判定）。热路径应预驻留 Atom 后比 u32。
    fn interner_eq(&self, atom: wake_common::Atom, s: &str) -> bool {
        self.interner.with_resolved(atom, |resolved| resolved == s)
    }

    fn peek_is_member_terminator(&mut self) -> bool {
        if self.ts
            && self.peek().newline_before
            && (self.at_contextual("readonly")
                || self.at_contextual("override")
                || matches!(
                    self.cur.kind,
                    TokenKind::Keyword(Keyword::Private | Keyword::Public | Keyword::Protected)
                ))
        {
            return true;
        }
        if self.ts
            && matches!(
                self.peek().kind,
                TokenKind::Lt | TokenKind::Question | TokenKind::Bang
            )
        {
            return true;
        }
        if self.peek().newline_before
            && self.peek().kind == TokenKind::Star
            && (self.at_keyword(Keyword::Get) || self.at_keyword(Keyword::Set))
        {
            return true;
        }
        matches!(
            self.peek().kind,
            TokenKind::LParen
                | TokenKind::Eq
                | TokenKind::Semicolon
                | TokenKind::RBrace
                | TokenKind::Colon
        )
    }

    // ==================================================================
    // 模式（绑定 / 解构）
    // ==================================================================

    pub(crate) fn parse_binding_ident(&mut self) -> Ident {
        let span = self.cur.span;
        if self.at_ident_name() {
            let name = if self.at(TokenKind::Ident) {
                self.checked_ident(span, true)
            } else {
                let name = self.intern_ident(span);
                self.check_name(Ident::new(span, name), true);
                name
            };
            self.source_identifier(span, name, SourceIdentifierRole::ValueBinding);
            self.bump();
            Ident::new(span, name)
        } else {
            self.error(span, "期望绑定标识符");
            Ident::new(span, self.interner.intern("__error__"))
        }
    }

    /// 标识符名（成员/属性/标签用，接受任意关键字作名字）。
    pub(crate) fn parse_ident_name(&mut self) -> Ident {
        let span = self.cur.span;
        match self.cur.kind {
            TokenKind::Ident | TokenKind::Keyword(_) => {
                let name = self.intern_ident(span);
                self.bump();
                Ident::new(span, name)
            }
            _ => {
                self.error(span, "期望标识符名");
                Ident::new(span, self.interner.intern("__error__"))
            }
        }
    }

    pub(crate) fn parse_binding_pattern(&mut self) -> Pattern<'a> {
        match self.cur.kind {
            TokenKind::LBracket => self.parse_array_pattern(),
            TokenKind::LBrace => self.parse_object_pattern(),
            _ => {
                let id = self.parse_binding_ident();
                Pattern::Ident(self.alloc(id))
            }
        }
    }

    fn parse_binding_element(&mut self) -> Pattern<'a> {
        let lo = self.start();
        let pat = self.parse_binding_pattern();
        if self.eat(TokenKind::Eq) {
            let right = self.parse_assignment_expression();
            Pattern::Assignment(self.alloc(AssignmentPattern {
                span: self.span_to(lo),
                left: pat,
                right,
            }))
        } else {
            pat
        }
    }

    fn parse_array_pattern(&mut self) -> Pattern<'a> {
        let lo = self.start();
        let source_list = self.source_list_start(SourceListKind::ArrayPattern);
        self.bump(); // [
        let mut elements = self.new_vec::<Option<Pattern>>();
        while !self.at(TokenKind::RBracket) && !self.at(TokenKind::Eof) {
            if self.at(TokenKind::Comma) {
                self.bump();
                elements.push(None);
                continue;
            }
            if self.at(TokenKind::DotDotDot) {
                let rlo = self.start();
                self.bump();
                let argument = self.parse_binding_pattern();
                elements.push(Some(Pattern::Rest(self.alloc(RestElement {
                    span: self.span_to(rlo),
                    argument,
                }))));
                break;
            }
            elements.push(Some(self.parse_binding_element()));
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.source_list_finish(
            source_list,
            !matches!(elements.last(), Some(Some(Pattern::Rest(_))) | Some(None)),
        );
        self.expect(TokenKind::RBracket);
        Pattern::Array(self.alloc(ArrayPattern {
            span: self.span_to(lo),
            elements,
        }))
    }

    fn parse_object_pattern(&mut self) -> Pattern<'a> {
        let lo = self.start();
        let source_list = self.source_list_start(SourceListKind::ObjectPattern);
        self.bump(); // {
        let mut properties = self.new_vec::<ObjectPatternProperty>();
        let mut rest = None;
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if self.at(TokenKind::DotDotDot) {
                let rlo = self.start();
                self.bump();
                let argument = self.parse_binding_pattern();
                if !matches!(argument, Pattern::Ident(_)) {
                    self.error(argument.span(), "对象剩余绑定必须是标识符");
                }
                rest = Some(self.alloc(RestElement {
                    span: self.span_to(rlo),
                    argument,
                }));
                break;
            }
            let plo = self.start();
            let (key, computed) = self.parse_property_key();
            if matches!(key, PropertyKey::Private(_)) {
                self.error(self.span_to(plo), "对象模式不允许私有名");
            }
            let has_colon = self.eat(TokenKind::Colon);
            let value = if has_colon {
                self.parse_binding_element()
            } else {
                // 简写 `{ x }` 或 `{ x = default }`。
                let id = match key {
                    PropertyKey::Ident(id) => id,
                    _ => {
                        self.error(self.span_to(plo), "解构简写需要标识符");
                        Ident::new(self.span_to(plo), self.interner.intern("__error__"))
                    }
                };
                self.check_name(id, true);
                self.source_identifier(id.span, id.name, SourceIdentifierRole::ValueBinding);
                if self.eat(TokenKind::Eq) {
                    let right = self.parse_assignment_expression();
                    Pattern::Assignment(self.alloc(AssignmentPattern {
                        span: self.span_to(plo),
                        left: Pattern::Ident(self.alloc(id)),
                        right,
                    }))
                } else {
                    Pattern::Ident(self.alloc(id))
                }
            };
            properties.push(ObjectPatternProperty {
                span: self.span_to(plo),
                key,
                value,
                shorthand: !computed && !has_colon,
                computed,
            });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.source_list_finish(source_list, rest.is_none());
        self.expect(TokenKind::RBrace);
        Pattern::Object(self.alloc(ObjectPattern {
            span: self.span_to(lo),
            properties,
            rest,
        }))
    }

    // ==================================================================
    // 模块：import / export（含依赖提取）
    // ==================================================================

    fn parse_import_declaration(&mut self, lo: u32) -> Statement<'a> {
        self.source_import_begin(lo);
        let statement = self.parse_import_declaration_body(lo);
        self.source_import_end(self.span_to(lo).hi);
        statement
    }

    fn parse_import_declaration_body(&mut self, lo: u32) -> Statement<'a> {
        let mut named_types = Vec::new();
        let checking = self.script.is_some_and(|s| !s.no_check);
        self.bump(); // import
        if self.at_contextual("defer") && self.peek().kind == TokenKind::Star {
            self.bump();
        }

        // TS：`import type ...`（类型-only 导入）→ 整体擦除，不产生运行时依赖。
        // 区分 `import type from '...'`（`type` 是默认绑定名，非类型导入）。
        if self.ts && self.at_contextual("type") {
            let p = self.peek();
            let type_only = match p.kind {
                TokenKind::LBrace | TokenKind::Star => true,
                TokenKind::Ident => self.slice(p.span) != "from",
                TokenKind::Keyword(kw) if !kw.is_reserved() => self.slice(p.span) != "from",
                _ => false,
            };
            if type_only {
                self.source_import_type_only();
                self.bump(); // type
                // `import type A = require('m')` / `import type A = N.B`：右侧按表达式消费
                // （其中的 `require('m')` 会被 `maybe_record_require` 记为依赖，故解析后
                // 截断依赖列表——类型-only 导入不产生任何运行时依赖）。
                if self.at_ident_name() && self.peek().kind == TokenKind::Eq {
                    let binding = self.parse_binding_ident();
                    self.source_import_specifier(
                        SourceImportBindingKind::Equals,
                        binding.span.lo,
                        binding,
                        None,
                        true,
                    );
                    self.bump(); // =
                    let dep_mark = self.dependencies.len();
                    let init = self.with_allow_in(true, |p| p.parse_assignment_expression());
                    if !matches!(init,Expression::Call(c) if self.require_argument(c).is_some()) {
                        self.error(init.span(), "纯类型导入别名需要 require");
                    }
                    self.source_import_equals_target(init);
                    self.declaration_record_import_equals_request(
                        init,
                        DeclarationRequestRole::ImportType,
                    );
                    self.dependencies.truncate(dep_mark);
                    self.semicolon();
                    let span = self.span_to(lo);
                    self.declaration_record_import(span, [binding.name], false, true);
                    self.declaration_record_source_item(DeclarationItemKind::Import, span, None);
                    return Statement::Empty(span);
                }

                let mut bindings = Vec::new();
                // `import type X from 'm'`.
                if self.at_ident_name() {
                    let local = self.parse_binding_ident();
                    self.source_import_specifier(
                        SourceImportBindingKind::Default,
                        local.span.lo,
                        local,
                        None,
                        true,
                    );
                    bindings.push(local.name);
                    if self.eat(TokenKind::Comma) {
                        self.error(self.span_to(lo), "纯类型导入不能组合默认与命名导入");
                    }
                }
                // `import type { A, B as C } from 'm'` / `import type * as N from 'm'`.
                if self.at(TokenKind::Star) {
                    let slo = self.start();
                    self.bump();
                    self.expect(TokenKind::Keyword(Keyword::As));
                    let local = self.parse_binding_ident();
                    self.source_import_specifier(
                        SourceImportBindingKind::Namespace,
                        slo,
                        local,
                        None,
                        true,
                    );
                    bindings.push(local.name);
                } else if self.at(TokenKind::LBrace) {
                    let source_list = self.source_list_start(SourceListKind::Imports);
                    self.bump();
                    while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                        let slo = self.start();
                        let imported = self.parse_module_export_name();
                        let local = if self.eat_keyword(Keyword::As) {
                            self.parse_binding_ident()
                        } else {
                            match imported {
                                ModuleExportName::Ident(id) => id,
                                ModuleExportName::String(_) => {
                                    self.error(self.cur.span, "字符串导入名需 `as` 本地绑定");
                                    Ident::new(self.cur.span, self.interner.intern("__error__"))
                                }
                            }
                        };
                        self.source_import_specifier(
                            SourceImportBindingKind::Named,
                            slo,
                            local,
                            Some(imported),
                            true,
                        );
                        if checking && let ModuleExportName::Ident(imported) = imported {
                            named_types.push((imported, local));
                        }
                        bindings.push(local.name);
                        if !self.eat(TokenKind::Comma) {
                            break;
                        }
                    }
                    self.source_list_finish(source_list, true);
                    self.expect(TokenKind::RBrace);
                }
                self.expect(TokenKind::Keyword(Keyword::From));
                let request = if self.at(TokenKind::Str) {
                    let request_span = self.cur.span;
                    self.declaration_record_request(
                        request_span,
                        DeclarationRequestRole::ImportType,
                    );
                    self.bump();
                    Some(request_span)
                } else {
                    None
                };
                let attributes = self.parse_import_attributes();
                if let Some(request_span) = request {
                    for (imported, local) in named_types {
                        self.annotations.push(wake_ecma_ast::TypeFact::Import {
                            request: request_span,
                            imported,
                            local,
                        });
                    }
                    self.source_import_module(request_span, attributes);
                }
                self.semicolon();
                let span = self.span_to(lo);
                self.declaration_record_import(span, bindings, false, true);
                self.declaration_record_source_item(DeclarationItemKind::Import, span, None);
                return Statement::Empty(span);
            }
        }

        // TS：`import x = require('m')` / `import A = N.B.C`（import-equals）。
        // 放在 default 导入分支之前——两者都以标识符起始，靠其后的 `=` 区分。
        if self.ts && self.at_ident_name() && self.peek().kind == TokenKind::Eq {
            self.check_erasable(wake_common::Span::new(lo, self.cur.span.hi));
            return self.parse_import_equals(lo);
        }

        let mut specifiers = self.new_vec::<ImportSpecifier>();
        let mut saw_inline_type_specifier = false;
        let mut inline_type_bindings = Vec::new();

        // import 'side-effect';
        if self.at(TokenKind::Str) {
            let source = self.module_source_atom(self.cur.span);
            let sp = self.cur.span;
            self.declaration_record_request(sp, DeclarationRequestRole::ImportValue);
            self.bump();
            let attributes = self.parse_import_attributes();
            self.source_import_module(sp, attributes);
            self.semicolon();
            self.record_dependency(Dependency {
                injected_polyfill: false,
                specifier: self.interner.resolve_js(source),
                kind: DependencyKind::Import,
                span: sp,
            });
            let span = self.span_to(lo);
            self.declaration_record_import(span, [], false, false);
            self.declaration_record_source_item(DeclarationItemKind::Import, span, None);
            return Statement::Import(self.alloc(ImportDeclaration {
                span,
                specifiers,
                source,
                attributes,
            }));
        }

        // default 导入。
        if self.at_ident_name() {
            let slo = self.start();
            let local = self.parse_binding_ident();
            self.source_import_specifier(SourceImportBindingKind::Default, slo, local, None, false);
            specifiers.push(ImportSpecifier::Default {
                span: self.span_to(slo),
                local,
            });
            let comma = self.eat(TokenKind::Comma);
            if comma != matches!(self.cur.kind, TokenKind::Star | TokenKind::LBrace) {
                self.error(self.cur.span, "默认导入与其他导入间需要逗号");
            }
        }

        // namespace 或 named。
        if self.at(TokenKind::Star) {
            let slo = self.start();
            self.bump();
            self.expect(TokenKind::Keyword(Keyword::As));
            let local = self.parse_binding_ident();
            self.source_import_specifier(
                SourceImportBindingKind::Namespace,
                slo,
                local,
                None,
                false,
            );
            specifiers.push(ImportSpecifier::Namespace {
                span: self.span_to(slo),
                local,
            });
        } else if self.at(TokenKind::LBrace) {
            let source_list = self.source_list_start(SourceListKind::Imports);
            self.bump();
            while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                let slo = self.start();
                // TS：内联类型说明符 `import { type A, B }` → 跳过该说明符（`type` 后接名字且非 `as`）。
                if self.ts && self.at_contextual("type") && self.ts_inline_type_specifier_ahead() {
                    saw_inline_type_specifier = true;
                    self.bump(); // type
                    let binding_allowed = self.at_ident_name();
                    let imported = self.parse_module_export_name();
                    let local = if self.eat_keyword(Keyword::As) {
                        self.parse_binding_ident()
                    } else {
                        match imported {
                            ModuleExportName::Ident(id) => {
                                if !binding_allowed {
                                    self.error(id.span, "导入保留字需要本地别名");
                                }
                                id
                            }
                            ModuleExportName::String(_) => {
                                self.error(self.span_to(slo), "字符串导入名需 `as` 本地绑定");
                                Ident::new(self.span_to(slo), self.interner.intern("__error__"))
                            }
                        }
                    };
                    self.source_import_specifier(
                        SourceImportBindingKind::Named,
                        slo,
                        local,
                        Some(imported),
                        true,
                    );
                    if checking && let ModuleExportName::Ident(imported) = imported {
                        named_types.push((imported, local));
                    }
                    inline_type_bindings.push(local.name);
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                    continue;
                }
                let imported = self.parse_module_export_name();
                let local = if self.eat_keyword(Keyword::As) {
                    self.parse_binding_ident()
                } else {
                    match imported {
                        ModuleExportName::Ident(id) => {
                            self.check_name(id, true);
                            id
                        }
                        ModuleExportName::String(_) => {
                            self.error(self.span_to(slo), "字符串导入名需 `as` 本地绑定");
                            Ident::new(self.span_to(slo), self.interner.intern("__error__"))
                        }
                    }
                };
                self.source_import_specifier(
                    SourceImportBindingKind::Named,
                    slo,
                    local,
                    Some(imported),
                    false,
                );
                specifiers.push(ImportSpecifier::Named {
                    span: self.span_to(slo),
                    imported,
                    local,
                });
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.source_list_finish(source_list, true);
            self.expect(TokenKind::RBrace);
        }

        // from 'source'
        self.expect(TokenKind::Keyword(Keyword::From));
        let request_span = self.at(TokenKind::Str).then_some(self.cur.span);
        let source = self.expect_string_specifier();
        if let Some(request_span) = request_span {
            for (imported, local) in named_types {
                self.annotations.push(wake_ecma_ast::TypeFact::Import {
                    request: request_span,
                    imported,
                    local,
                });
            }
            let role = if saw_inline_type_specifier && specifiers.is_empty() {
                DeclarationRequestRole::ImportType
            } else {
                DeclarationRequestRole::ImportValue
            };
            self.declaration_record_request(request_span, role);
        }
        let attributes = self.parse_import_attributes();
        if let Some(request_span) = request_span {
            self.source_import_module(request_span, attributes);
        }
        self.semicolon();
        // Inline type specifiers erase bindings only. The empty request still runs.
        if request_span.is_some() {
            self.record_dependency(Dependency {
                injected_polyfill: false,
                specifier: self.interner.resolve_js(source),
                kind: DependencyKind::Import,
                span: self.span_to(lo),
            });
        }
        let span = self.span_to(lo);
        self.declaration_record_import(
            span,
            specifiers
                .iter()
                .map(import_specifier_local_binding)
                .chain(inline_type_bindings),
            false,
            saw_inline_type_specifier && specifiers.is_empty(),
        );
        self.declaration_record_source_item(DeclarationItemKind::Import, span, None);
        Statement::Import(self.alloc(ImportDeclaration {
            span,
            specifiers,
            source,
            attributes,
        }))
    }

    /// TS `import x = require('m');` / `import A = N.B.C;` → `const x = require('m');` /
    /// `var A = N.B.C;`（对齐 tsc 的 CommonJS emit）。
    ///
    /// 右侧**直接按表达式解析**：`require('m')` 天然构成 CallExpression，依赖由
    /// [`Parser::maybe_record_require`] 在构建时自动记为 [`DependencyKind::Require`]，
    /// codegen 的 `emit_require_call` 再把它改写成 `__wake_require__(id)`——整条链路复用既有
    /// CJS 机制，bundler 无需改动。实体名 `N.B.C` 则天然构成成员链。
    ///
    /// kind 的选择对齐 tsc：`require` 形态用 `const`（不可变导入绑定，且避免 `var` 让模块失去
    /// `{}` 块隔离资格）；实体名别名用 `var`，因为命名空间声明合并允许在别名之后才补齐段，
    /// `var` 的提升语义可避免 TDZ。
    fn parse_import_equals(&mut self, lo: u32) -> Statement<'a> {
        let name = self.parse_binding_ident();
        self.source_import_specifier(
            SourceImportBindingKind::Equals,
            name.span.lo,
            name,
            None,
            false,
        );
        self.expect(TokenKind::Eq);
        if self.at_keyword(Keyword::This)
            || self.at_contextual("module") && self.peek().kind == TokenKind::LParen
        {
            self.error(self.cur.span, "import 别名需要实体名或 require 调用");
        }
        let init = self.with_allow_in(true, |p| p.parse_assignment_expression());
        if !matches!(init, Expression::Identifier(_) | Expression::Member(_))
            && !matches!(init,Expression::Call(c) if self.require_argument(c).is_some())
        {
            self.error(init.span(), "非法的 import 别名目标");
        }
        self.source_import_equals_target(init);
        self.declaration_record_import_equals_request(init, DeclarationRequestRole::ImportValue);
        self.semicolon();
        let span = self.span_to(lo);
        self.declaration_record_import(span, [name.name], false, false);
        self.declaration_record_source_item(DeclarationItemKind::Import, span, Some(name.span));
        if !self.ctx.ambient && matches!(init, Expression::Identifier(_) | Expression::Member(_)) {
            self.import_aliases.push((span.lo, name.name));
        }
        self.typescript().import_equals(span, name, init)
    }

    fn declaration_record_import_equals_request(
        &mut self,
        expression: Expression<'a>,
        role: DeclarationRequestRole,
    ) {
        if let Expression::Call(call) = expression
            && let Some(literal) = self.require_argument(call)
        {
            self.declaration_record_request(literal.span, role);
        }
    }

    /// 模块说明符之后的引入属性子句 `with { type: "json" }`（或已废弃的 `assert { .. }`）。
    ///
    /// `with {` 允许跨行，旧式 `assert` 仍受换行限制。
    fn parse_import_attributes(&mut self) -> Option<&'a ImportAttributes<'a>> {
        if self.newline_before()
            && !(self.at_keyword(Keyword::With) && self.peek().kind == TokenKind::LBrace)
        {
            return None;
        }
        let keyword = if self.at_keyword(Keyword::With) {
            AttributesKeyword::With
        } else if self.at_contextual("assert") {
            AttributesKeyword::Assert
        } else {
            return None;
        };
        let lo = self.start();
        self.bump(); // with / assert
        let source_list = self.source_list_start(SourceListKind::ImportAttributes);
        self.expect(TokenKind::LBrace);
        let mut items = self.new_vec::<ImportAttribute>();
        let mut keys = wake_common::FxHashSet::default();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            let ilo = self.start();
            let key_span = self.cur.span;
            let key = if self.at(TokenKind::Str) {
                let value = self
                    .interner
                    .intern_js(self.lexer.string_value(self.cur.span));
                self.bump();
                ImportAttributeKey::String(value)
            } else {
                ImportAttributeKey::Ident(self.parse_ident_name())
            };
            let key_value = match key {
                ImportAttributeKey::Ident(id) => self.interner.intern_js_from_atom(id.name),
                ImportAttributeKey::String(value) => value,
            };
            if !keys.insert(key_value) {
                self.error(key_span, "重复的引入属性键");
            }
            self.expect(TokenKind::Colon);
            // 属性值只能是字符串字面量（规范限定）。
            let value = if self.at(TokenKind::Str) {
                let a = self
                    .interner
                    .intern_js(self.lexer.string_value(self.cur.span));
                self.bump();
                a
            } else {
                self.error_expected("引入属性值（字符串字面量）");
                self.interner.intern_js("")
            };
            items.push(ImportAttribute {
                span: self.span_to(ilo),
                key,
                value,
            });
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.source_list_finish(source_list, true);
        self.expect(TokenKind::RBrace);
        Some(self.alloc(ImportAttributes {
            span: self.span_to(lo),
            keyword,
            items: items.into_bump_slice(),
        }))
    }

    fn record_type_exports(
        &mut self,
        names: Vec<(ModuleExportName, ModuleExportName)>,
        request: Option<Span>,
    ) {
        if request.is_none()
            && names
                .iter()
                .any(|(name, _)| matches!(name, ModuleExportName::String(_)))
        {
            self.error(self.cur.span, "字符串类型导出需要 from");
        }
        if !self.script.is_some_and(|s| !s.no_check) {
            return;
        }
        let name = |n| match n {
            ModuleExportName::Ident(i) => i.name,
            ModuleExportName::String(s) => s,
        };
        for (local, exported) in names {
            self.annotations.push(TypeFact::TypeExport {
                implicit: None,
                request,
                local: name(local),
                exported: name(exported),
            });
        }
    }

    fn parse_export(&mut self, lo: u32) -> Statement<'a> {
        self.parse_export_with_decorators(lo, None)
    }

    fn parse_export_with_decorators(
        &mut self,
        lo: u32,
        class_decorators: Option<wake_ecma_ast::AVec<'a, Expression<'a>>>,
    ) -> Statement<'a> {
        self.source_export_begin(lo);
        let declaration = self.parse_export_body(lo, class_decorators);
        self.source_export_end(self.span_to(lo).hi);
        declaration
    }

    fn parse_export_body(
        &mut self,
        lo: u32,
        mut class_decorators: Option<wake_ecma_ast::AVec<'a, Expression<'a>>>,
    ) -> Statement<'a> {
        // Only exported aliases escape a global augmentation block.
        if self.ctx.global && self.peek().kind == TokenKind::Keyword(Keyword::Import) {
            let cp = self.checkpoint();
            self.bump();
            self.bump();
            let alias = (self.at_ident_name() && self.peek().kind == TokenKind::Eq)
                .then_some(self.cur.span);
            self.rewind(cp);
            if let Some(span) = alias
                && !self.global_aliases.insert(self.intern_ident(span))
            {
                self.error(span, "全局导入别名重复");
            }
        }
        self.bump(); // export

        // Decorators before `export` may target only the exported class. Diagnose other export
        // forms instead of silently consuming and discarding their decorator expressions.
        if class_decorators.is_some()
            && !self.at_keyword(Keyword::Class)
            && !(self.at_keyword(Keyword::Default)
                && self.peek().kind == TokenKind::Keyword(Keyword::Class))
            && !(self.ts
                && self.at_contextual("abstract")
                && self.peek().kind == TokenKind::Keyword(Keyword::Class))
        {
            self.error_expected("被装饰的 class 导出");
            class_decorators = None;
        }

        // TS：`export = expr;`（CommonJS 整体导出）→ `module.exports = expr;`，对齐 tsc 的
        // commonjs emit。typed module planning 按 SymbolId 绑定自由 `module` 引用；linker 的
        // CommonJS/concat block fact 会让可整体替换 exports 的模块保留独立 factory 所有权，
        // 无需从生成文本猜测这一语义，也无需额外运行时支持。
        // 降级结果不含任何 ESM 语句 → `program_is_esm` 为假 → 不打 `__esModule` 标记，
        // 默认导入 interop 因而拿到整个 exports 对象，与 TS 的 `export =` 语义一致。
        if self.ts && self.at(TokenKind::Eq) {
            self.bump(); // =
            let value = self.with_allow_in(true, |p| p.parse_assignment_expression());
            self.check_erasable(self.span_to(lo));
            self.source_export_form(SourceExportKind::Assignment, false, Some(value.span()));
            self.semicolon();
            let span = self.span_to(lo);
            self.declaration_record_export_assignment(span, value);
            return self.typescript().module_exports_assign(span, value);
        }

        // TS：`export as namespace X;`（UMD 全局声明）→ 纯类型，擦除。
        if self.ts && self.at_keyword(Keyword::As) && self.peek_contextual("namespace") {
            self.source_export_form(SourceExportKind::Namespace, false, None);
            self.bump(); // as
            self.bump(); // namespace
            if self.at_ident_name() {
                let name = self.parse_ident_name();
                self.namespace_exports.push(name.name);
                self.source_export_name(ModuleExportName::Ident(name), name.span);
            }
            self.semicolon();
            let span = self.span_to(lo);
            self.declaration_record_export_item(DeclarationItemKind::Ambient, span);
            return Statement::Empty(span);
        }

        // TS：`export type { .. } (from '..')?` / `export type * from '..'` → 整体擦除（无运行时）。
        if self.ts
            && self.at_contextual("type")
            && matches!(self.peek().kind, TokenKind::LBrace | TokenKind::Star)
        {
            self.bump(); // type
            self.source_export_form(SourceExportKind::Named, true, None);
            let mut type_exports = Vec::new();
            let mut local_bindings = Vec::new();
            let mut requires_source = false;
            let mut export_all_types = false;
            if self.at(TokenKind::LBrace) {
                let source_list = self.source_list_start(SourceListKind::Exports);
                self.bump();
                while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                    let slo = self.start();
                    let local_span = self.cur.span;
                    let local = self.parse_module_export_name();
                    if let ModuleExportName::Ident(identifier) = local {
                        local_bindings.push(identifier.name);
                    }
                    let (exported, exported_span) = if self.eat_keyword(Keyword::As) {
                        let span = self.cur.span;
                        (self.parse_module_export_name(), span)
                    } else {
                        (local, local_span)
                    };
                    if matches!(local, ModuleExportName::String(_))
                        || self.script.is_some_and(|s| !s.no_check)
                    {
                        type_exports.push((local, exported));
                    }
                    self.source_export_specifier(
                        slo,
                        local,
                        local_span,
                        exported,
                        exported_span,
                        true,
                    );
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                }
                self.source_list_finish(source_list, true);
                self.expect(TokenKind::RBrace);
            } else if self.eat(TokenKind::Star) {
                self.source_export_form(SourceExportKind::All, true, None);
                requires_source = true;
                if self.eat_keyword(Keyword::As) {
                    let span = self.cur.span;
                    let name = self.parse_module_export_name();
                    self.source_export_name(name, span);
                } else {
                    export_all_types = true;
                }
            }
            let has_source = self.eat_keyword(Keyword::From);
            let mut source = None;
            if has_source && self.at(TokenKind::Str) {
                let request_span = self.cur.span;
                source = Some(request_span);
                if export_all_types && self.script.is_some_and(|s| !s.no_check) {
                    self.annotations.push(TypeFact::TypeExportAll {
                        request: request_span,
                    });
                }
                self.declaration_record_request(request_span, DeclarationRequestRole::ExportType);
                self.bump(); // 类型-only：不记录运行时依赖
            } else if requires_source || has_source {
                self.error_expected("`from` 类型导出来源");
            }
            if let Some(span) = source {
                let attributes = self.parse_import_attributes();
                self.source_export_module(span, attributes);
            }
            self.record_type_exports(type_exports, source);
            if !has_source {
                for binding in local_bindings {
                    self.declaration_record_type_reference(binding);
                }
            }
            self.semicolon();
            let span = self.span_to(lo);
            self.declaration_record_export_item(DeclarationItemKind::ReExport, span);
            return Statement::Empty(span);
        }

        // export default ...
        if self.eat_keyword(Keyword::Default) {
            let target_lo = self.start();
            if self.ts && self.at_keyword(Keyword::Interface) {
                let item = self.skip_interface(target_lo);
                self.source_export_form(
                    SourceExportKind::Default,
                    true,
                    Some(self.span_to(target_lo)),
                );
                self.declaration_wrap_last_item(self.span_to(lo));

                return item;
            }
            if self.ts
                && self.at_contextual("abstract")
                && self.peek().kind == TokenKind::Keyword(Keyword::Class)
            {
                self.bump();
                self.abstract_class = Some(self.start());
            }
            let declaration = if self.at_keyword(Keyword::Function) {
                let f = self.parse_function_with_overload(self.start(), false, true);
                if f.body.is_none() {
                    self.source_export_form(SourceExportKind::Default, true, Some(f.span));
                    self.declaration_record_function_overload(f.span, f.params.as_slice());
                    return Statement::Empty(self.span_to(lo));
                }
                ExportDefaultKind::Function(f)
            } else if self.at_keyword(Keyword::Async)
                && self.peek().kind == TokenKind::Keyword(Keyword::Function)
            {
                self.bump();
                ExportDefaultKind::Function(self.parse_function(self.start(), true))
            } else if self.at_keyword(Keyword::Class) {
                let class_lo = self.start();
                let class = if let Some(decorators) = class_decorators.take() {
                    self.parse_class_with_decorators(class_lo, decorators, false)
                } else {
                    self.parse_class(class_lo, false)
                };
                ExportDefaultKind::Class(class)
            } else {
                let e = self.with_allow_in(true, |p| p.parse_assignment_expression());
                self.semicolon();
                ExportDefaultKind::Expression(e)
            };
            let target = match declaration {
                ExportDefaultKind::Expression(expression) => expression.span(),
                _ => self.span_to(target_lo),
            };
            self.source_export_form(SourceExportKind::Default, false, Some(target));
            return Statement::ExportDefault(self.alloc(ExportDefaultDeclaration {
                span: self.span_to(lo),
                declaration,
            }));
        }

        // export * (as ns)? from '...'
        if self.at(TokenKind::Star) {
            self.source_export_form(SourceExportKind::All, false, None);
            self.bump();
            let exported = if self.eat_keyword(Keyword::As) {
                let span = self.cur.span;
                let name = self.parse_module_export_name();
                self.source_export_name(name, span);
                Some(name)
            } else {
                None
            };
            self.expect(TokenKind::Keyword(Keyword::From));
            let request_span = self.at(TokenKind::Str).then_some(self.cur.span);
            let source = self.expect_string_specifier();
            if let Some(request_span) = request_span {
                self.declaration_record_request(request_span, DeclarationRequestRole::ExportValue);
            }
            let attributes = self.parse_import_attributes();
            if let Some(request_span) = request_span {
                self.source_export_module(request_span, attributes);
            }
            self.semicolon();
            if request_span.is_some() {
                self.record_dependency(Dependency {
                    injected_polyfill: false,
                    specifier: self.interner.resolve_js(source),
                    kind: DependencyKind::ExportFrom,
                    span: self.span_to(lo),
                });
            }
            self.declaration_record_export_item(DeclarationItemKind::ReExport, self.span_to(lo));
            return Statement::ExportAll(self.alloc(ExportAllDeclaration {
                span: self.span_to(lo),
                exported,
                source,
                attributes,
            }));
        }

        // export { a, b as c } (from '...')?
        if self.at(TokenKind::LBrace) {
            let source_list = self.source_list_start(SourceListKind::Exports);
            self.bump();
            let mut type_exports = Vec::new();
            let mut specifiers = self.new_vec::<ExportSpecifier>();
            let mut saw_inline_type_specifier = false;
            while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                let slo = self.start();
                // TS：内联类型说明符 `export { type A, B }` → 跳过该说明符。
                if self.ts && self.at_contextual("type") && self.ts_inline_type_specifier_ahead() {
                    saw_inline_type_specifier = true;
                    self.bump(); // type
                    let local_span = self.cur.span;
                    let local = self.parse_module_export_name();
                    if let ModuleExportName::Ident(identifier) = local {
                        self.declaration_record_type_reference(identifier.name);
                    }
                    let (exported, exported_span) = if self.eat_keyword(Keyword::As) {
                        let span = self.cur.span;
                        (self.parse_module_export_name(), span)
                    } else {
                        (local, local_span)
                    };
                    if matches!(local, ModuleExportName::String(_))
                        || self.script.is_some_and(|s| !s.no_check)
                    {
                        type_exports.push((local, exported));
                    }
                    self.source_export_specifier(
                        slo,
                        local,
                        local_span,
                        exported,
                        exported_span,
                        true,
                    );
                    if !self.eat(TokenKind::Comma) {
                        break;
                    }
                    continue;
                }
                let local_span = self.cur.span;
                let local = self.parse_module_export_name();
                let (exported, exported_span) = if self.eat_keyword(Keyword::As) {
                    let span = self.cur.span;
                    (self.parse_module_export_name(), span)
                } else {
                    (local, local_span)
                };
                self.source_export_specifier(
                    slo,
                    local,
                    local_span,
                    exported,
                    exported_span,
                    false,
                );
                specifiers.push(ExportSpecifier {
                    span: self.span_to(slo),
                    local,
                    exported,
                });
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            self.source_list_finish(source_list, true);
            self.expect(TokenKind::RBrace);
            let mut attributes = None;
            let mut request_span = None;
            let source = if self.eat_keyword(Keyword::From) {
                request_span = self.at(TokenKind::Str).then_some(self.cur.span);
                let s = self.expect_string_specifier();
                if let Some(request_span) = request_span {
                    let role = if saw_inline_type_specifier && specifiers.is_empty() {
                        DeclarationRequestRole::ExportType
                    } else {
                        DeclarationRequestRole::ExportValue
                    };
                    self.declaration_record_request(request_span, role);
                }
                attributes = self.parse_import_attributes();
                if let Some(request_span) = request_span {
                    self.source_export_module(request_span, attributes);
                }
                Some(s)
            } else {
                None
            };
            self.record_type_exports(type_exports, request_span);
            self.semicolon();
            if let Some(source) = source
                && request_span.is_some()
            {
                self.record_dependency(Dependency {
                    injected_polyfill: false,
                    specifier: self.interner.resolve_js(source),
                    kind: DependencyKind::ExportFrom,
                    span: self.span_to(lo),
                });
            }
            self.declaration_record_export_item(DeclarationItemKind::Export, self.span_to(lo));
            return Statement::ExportNamed(self.alloc(ExportNamedDeclaration {
                span: self.span_to(lo),
                declaration: None,
                specifiers,
                source,
                attributes,
            }));
        }

        // export <declaration>
        let target_lo = self.start();
        let declaration = if let Some(decorators) = class_decorators.take() {
            if self.ts
                && self.at_contextual("abstract")
                && self.peek().kind == TokenKind::Keyword(Keyword::Class)
            {
                self.bump();
                self.abstract_class = Some(self.start()); // abstract
            }
            let class_lo = self.start();
            Statement::ClassDeclaration(
                self.parse_class_with_decorators(class_lo, decorators, false),
            )
        } else {
            self.parse_statement()
        };
        if !self.ts
            && !match declaration {
                Statement::VariableDeclaration(d) => !d.kind.is_using(),
                Statement::ClassDeclaration(c) => c.id.is_some(),
                Statement::FunctionDeclaration(f) => f.id.is_some(),
                _ => false,
            }
        {
            self.error(declaration.span(), "export 必须跟声明");
        }
        self.source_export_form(
            SourceExportKind::Declaration,
            false,
            Some(self.span_to(target_lo)),
        );
        if self.ts && matches!(declaration, Statement::Empty(_)) {
            if self.script.is_some_and(|s| !s.no_check) {
                self.annotations.push(wake_ecma_ast::TypeFact::Export {
                    declaration: declaration.span(),
                });
            }
            self.declaration_wrap_last_item(self.span_to(lo));
            return declaration;
        }
        Statement::ExportNamed(self.alloc(ExportNamedDeclaration {
            span: self.span_to(lo),
            declaration: Some(declaration),
            specifiers: self.new_vec(),
            source: None,
            attributes: None,
        }))
    }

    fn parse_module_export_name(&mut self) -> ModuleExportName {
        if self.at(TokenKind::Str) {
            let atom = self.string_atom(self.cur.span);
            self.bump();
            ModuleExportName::String(atom)
        } else {
            ModuleExportName::Ident(self.parse_ident_name())
        }
    }

    /// 期望一个字符串说明符并返回保留 UTF-16 码元的驻留值（用于 from 子句）。
    fn expect_string_specifier(&mut self) -> wake_common::JsAtom {
        if self.at(TokenKind::Str) {
            let atom = self.module_source_atom(self.cur.span);
            self.bump();
            atom
        } else {
            self.error_expected("模块说明符字符串");
            self.interner.intern_js("")
        }
    }

    fn module_source_atom(&self, span: Span) -> wake_common::JsAtom {
        self.interner.intern_js(self.lexer.string_value(span))
    }

    fn string_atom(&mut self, span: Span) -> wake_common::Atom {
        let value = self.utf8_string_value(span);
        self.interner.intern(&value)
    }

    // ==================================================================
    // ASI
    // ==================================================================

    /// 消费语句结尾分号（ASI：换行 / `}` / EOF 处可省略）。
    fn semicolon(&mut self) {
        self.statement_terminator(false);
    }

    fn statement_terminator(&mut self, do_while: bool) {
        let explicit = self.at(TokenKind::Semicolon);
        let span = if explicit {
            let span = self.cur.span;
            self.bump();
            span
        } else {
            Span::new(self.prev_end, self.prev_end)
        };
        let asi_boundary = do_while
            || self.newline_before()
            || self.at(TokenKind::RBrace)
            || self.at(TokenKind::Eof);
        if !explicit && !asi_boundary {
            self.error_expected("`;`");
            return;
        }
        if self.source_syntax.is_none() {
            return;
        }
        // A whitelist avoids promising omission in ambiguous expression/class-field grammar.
        // Calls, computed keys, templates, regex/division and operators may join the previous
        // expression even across a line break. Do-while has an independent optional terminator.
        let cannot_continue = match self.cur.kind {
            TokenKind::Eof
            | TokenKind::RBrace
            | TokenKind::LBrace
            | TokenKind::PrivateIdent
            | TokenKind::Str
            | TokenKind::Number
            | TokenKind::BigInt
            | TokenKind::Tilde
            | TokenKind::PlusPlus
            | TokenKind::MinusMinus => true,
            TokenKind::Ident => !self.at_contextual("satisfies"),
            TokenKind::Keyword(keyword) => {
                !matches!(keyword, Keyword::In | Keyword::Instanceof | Keyword::As)
            }
            _ => false,
        };
        self.source_syntax
            .as_mut()
            .unwrap()
            .terminators
            .push(wake_ecma_ast::SourceTerminator {
                span,
                explicit,
                can_omit: !explicit || do_while || (asi_boundary && cannot_continue),
            });
    }

    fn at_statement_end(&self) -> bool {
        matches!(
            self.cur.kind,
            TokenKind::Semicolon | TokenKind::RBrace | TokenKind::Eof
        )
    }
}

pub(super) fn collect_pattern_bindings(
    pattern: &Pattern<'_>,
    bindings: &mut Vec<wake_common::Atom>,
) {
    each_binding(pattern, &mut |name| bindings.push(name));
}

pub(super) fn each_binding(pattern: &Pattern<'_>, bindings: &mut impl FnMut(wake_common::Atom)) {
    match pattern {
        Pattern::Ident(identifier) => bindings(identifier.name),
        Pattern::Array(array) => {
            for element in array.elements.iter().flatten() {
                each_binding(element, bindings);
            }
        }
        Pattern::Object(object) => {
            for property in object.properties.iter() {
                each_binding(&property.value, bindings);
            }
            if let Some(rest) = object.rest {
                each_binding(&rest.argument, bindings);
            }
        }
        Pattern::Assignment(assignment) => each_binding(&assignment.left, bindings),
        Pattern::Rest(rest) => each_binding(&rest.argument, bindings),
    }
}

fn property_key_atom(
    interner: &wake_common::Interner,
    key: &PropertyKey<'_>,
) -> Option<wake_common::Atom> {
    match key {
        PropertyKey::Ident(identifier) | PropertyKey::Private(identifier) => Some(identifier.name),
        PropertyKey::String(value) => interner
            .resolve_js(value.value)
            .as_str()
            .map(|name| interner.intern(name)),
        PropertyKey::Number(_) | PropertyKey::Computed(_) => None,
    }
}

pub(super) fn import_specifier_local_binding(specifier: &ImportSpecifier) -> wake_common::Atom {
    match specifier {
        ImportSpecifier::Named { local, .. }
        | ImportSpecifier::Default { local, .. }
        | ImportSpecifier::Namespace { local, .. } => local.name,
    }
}
