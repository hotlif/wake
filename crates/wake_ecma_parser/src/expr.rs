//! 表达式解析（Pratt 优先级爬升）+ 主表达式 + cover grammar 箭头 + 模式转换。DESIGN §4.4

use wake_common::{Atom, JsString, Span};
use wake_ecma_ast::*;
use wake_ecma_lexer::{Keyword, TokenKind, decode_template_value};
use wake_transform_jsx::AutomaticJsxUsage;

use crate::{Context, Parser, ParserCheckpoint, ts::TsTypeParameterContext};

/// cover 括号：可能是箭头参数，也可能是括号/序列表达式。
struct CoverParen<'a> {
    generic: bool,
    typed: bool,
    parenthesized: bool,
    trailing_comma: bool,
    items: AVec<'a, Expression<'a>>,
    rest: Option<&'a RestElement<'a>>,
    value_reference_mark: Option<usize>,
    source_list: Option<usize>,
}

/// 泛型箭头完整试探的输出状态快照。
///
/// 普通 [`ParserCheckpoint`] 只服务无语义副作用的 token/type 前瞻。泛型箭头需要按 cover
/// grammar 解析参数才能确认 `=>`，失败时还必须撤销 JSX、依赖、顶层 await 和 transform 状态。
struct GenericArrowCheckpoint {
    parser: ParserCheckpoint,
    ctx: Context,
    dependency_len: usize,
    jsx_runtime_usage: AutomaticJsxUsage,
    jsx_template_count: usize,
    has_top_level_await: bool,
    transform_temp: u32,
    transform_temp_scopes: Vec<Option<Vec<Atom>>>,
    in_cover_paren: bool,
    preserve_optional_chain_tail: bool,
    suppress_optional_chain_in_delete_cover: bool,
    in_for_head_init: bool,
    grouped_binding: Option<u32>,
    arrow_colon: Option<u32>,
    invalid_arrow_cover: bool,
}

#[inline]
pub(super) fn has_optional_chain(expression: Expression<'_>) -> bool {
    match expression {
        Expression::Member(member) => member.optional || has_optional_chain(member.object),
        Expression::Call(call) => call.optional || has_optional_chain(call.callee),
        _ => false,
    }
}

impl<'a, 'src, const LOWER: bool> Parser<'a, 'src, LOWER> {
    // ==================================================================
    // 顶层表达式
    // ==================================================================

    /// 完整表达式（含逗号序列）。
    pub(crate) fn parse_expression(&mut self) -> Expression<'a> {
        let lo = self.start();
        let first = self.parse_assignment_expression();
        let expression = if !self.at(TokenKind::Comma) {
            first
        } else {
            let mut exprs = self.new_vec::<Expression>();
            exprs.push(first);
            while self.eat(TokenKind::Comma) {
                exprs.push(self.parse_assignment_expression());
            }
            Expression::Sequence(self.alloc(SequenceExpression {
                span: self.span_to(lo),
                expressions: exprs,
            }))
        };
        self.source_condition_expression(expression);
        expression
    }

    /// 赋值表达式（含箭头、yield、赋值运算符）。
    pub(crate) fn parse_assignment_expression(&mut self) -> Expression<'a> {
        let lo = self.start();

        // A delimited identifier cannot have a member, operator or arrow tail.
        // Use the normal primary parser for escape checks and source recording.
        if self.at(TokenKind::Ident)
            && matches!(
                self.peek().kind,
                TokenKind::Comma
                    | TokenKind::RParen
                    | TokenKind::RBracket
                    | TokenKind::RBrace
                    | TokenKind::Semicolon
            )
        {
            return self.parse_primary_expression();
        }

        // yield（生成器内）。
        if self.ctx.in_generator && self.at_keyword(Keyword::Yield) {
            return self.parse_yield(lo);
        }

        // async 函数 / async 箭头。
        if self.at_keyword(Keyword::Async) && !self.peek().newline_before {
            let p = self.peek();
            match p.kind {
                TokenKind::Keyword(Keyword::Function) => {}
                TokenKind::LParen => {
                    let checkpoint = self.generic_arrow_checkpoint();
                    self.bump(); // async
                    let top = self.ctx.top_level;
                    self.ctx.top_level = false;
                    let cover = self.parse_cover_paren();
                    self.ctx.top_level = top;
                    let return_type = self.skip_arrow_return_type_if_arrow();
                    if self.at(TokenKind::Arrow) && !self.newline_before() {
                        return self.finish_arrow(lo, cover, true, return_type);
                    }
                    // 普通调用必须继续经过完整的 Pratt / call-member 路径。
                    self.rewind_generic_arrow(checkpoint);
                }
                TokenKind::Lt if self.ts => {
                    if let Some(arrow) = self.try_parse_ts_generic_arrow(lo, true) {
                        return arrow;
                    }
                }
                _ if is_ident_name_kind(p.kind) => {
                    let cp = self.checkpoint();
                    self.bump();
                    if self.peek().kind == TokenKind::Arrow && !self.peek().newline_before {
                        let id = self.parse_binding_ident();
                        return self.finish_single_arrow(lo, id, true);
                    }
                    self.rewind(cp);
                }
                _ => {}
            }
        }

        // 同步 TS/TSX 泛型箭头必须在普通 JSX primary / TS 类型断言之前试探。
        if self.ts
            && self.at(TokenKind::Lt)
            && let Some(arrow) = self.try_parse_ts_generic_arrow(lo, false)
        {
            return arrow;
        }

        // 单标识符箭头 `x => ...`。
        if self.at_ident_name()
            && self.peek().kind == TokenKind::Arrow
            && !self.peek().newline_before
        {
            let id = self.parse_binding_ident();
            return self.finish_single_arrow(lo, id, false);
        }

        let left = self.parse_conditional_expression();

        if self.at(TokenKind::SlashEq)
            && self.newline_before()
            && (matches!(left,Expression::Arrow(a) if a.span.lo == lo)
                || matches!(left,Expression::Conditional(c) if c.span.lo==lo))
        {
            return left;
        }
        if let Some(op) = assignment_op(self.cur.kind) {
            if matches!(left, Expression::Call(_))
                && matches!(
                    op,
                    AssignmentOperator::And | AssignmentOperator::Or | AssignmentOperator::Coalesce
                )
            {
                self.error(left.span(), "逻辑赋值目标不能是调用");
            }
            self.check_target(left, op == AssignmentOperator::Assign);
            self.bump();
            // In cover grammar only the left side may later become an arrow binding pattern. The
            // initializer/RHS is an ordinary expression and can safely run its own transforms.
            let previous_cover = self.in_cover_paren;
            self.in_cover_paren = false;
            let right = self.parse_assignment_expression();
            self.in_cover_paren = previous_cover;
            let span = self.span_to(lo);
            self.source_assignment(
                wake_ecma_ast::SourceAssignmentKind::Expression,
                span,
                left.span(),
                right.span(),
            );
            if !LOWER {
                return Expression::Assignment(self.alloc(AssignmentExpression {
                    span,
                    operator: op,
                    left,
                    right,
                }));
            }
            return self.lower_assignment(span, op, left, right);
        }
        left
    }

    fn lower_assignment(
        &mut self,
        span: Span,
        op: AssignmentOperator,
        left: Expression<'a>,
        right: Expression<'a>,
    ) -> Expression<'a> {
        let features = self.options.transform_features;
        let temps = wake_transform_ecma_env::assignment_needs_temporaries(features, op, left)
            .then_some(())
            .and_then(|()| {
                Some([
                    self.fresh_scoped_transform_atom()?,
                    self.fresh_scoped_transform_atom()?,
                    self.fresh_scoped_transform_atom()?,
                ])
            });
        wake_transform_ecma_env::lower_assignment(
            self.arena,
            self.interner,
            temps,
            features,
            span,
            op,
            left,
            right,
        )
    }

    fn parse_yield(&mut self, lo: u32) -> Expression<'a> {
        self.bump(); // yield
        let delegate = !self.newline_before() && self.eat(TokenKind::Star);
        // yield 无参数：遇到表达式结束标记或换行。
        let argument = if !delegate
            && (self.newline_before()
                || self.at_expression_end()
                || (!self.ctx.allow_in && self.at_keyword(Keyword::In)))
        {
            None
        } else {
            Some(self.parse_assignment_expression())
        };
        Expression::Yield(self.alloc(YieldExpression {
            span: self.span_to(lo),
            argument,
            delegate,
        }))
    }

    /// 三元条件。
    fn parse_conditional_expression(&mut self) -> Expression<'a> {
        let lo = self.start();
        let test = self.parse_binary_expression(1);
        if !self.eat(TokenKind::Question) {
            return test;
        }
        // `?:` 的两个分支：consequent 里 `in` 允许，用 assignment 级。
        let consequent = if self.ts {
            // A return annotation may have consumed the separator in a ? (b) : c => d.
            let cp = self.generic_arrow_checkpoint();
            let saved = self.arrow_colon.take();
            let invalid = std::mem::take(&mut self.invalid_arrow_cover);
            let mut value = self.with_allow_in(true, |p| p.parse_assignment_expression());
            if (!self.at(TokenKind::Colon) || self.invalid_arrow_cover)
                && let Some(colon) = self.arrow_colon
            {
                self.rewind_generic_arrow(cp);
                // Remember separators across enclosing retries, otherwise a chain
                // of nested conditional arrows causes exponential reparsing.
                self.conditional_colons.insert(colon);
                value = self.with_allow_in(true, |p| p.parse_assignment_expression());
            }
            self.arrow_colon = saved;
            self.invalid_arrow_cover = invalid;
            value
        } else {
            self.with_allow_in(true, |p| p.parse_assignment_expression())
        };
        self.expect(TokenKind::Colon);
        let alternate = self.parse_assignment_expression();
        let expression = Expression::Conditional(self.alloc(ConditionalExpression {
            span: self.span_to(lo),
            test,
            consequent,
            alternate,
        }));
        self.source_condition_expression(expression);
        expression
    }

    // ==================================================================
    // Pratt 二元 / 逻辑
    // ==================================================================

    fn parse_binary_expression(&mut self, min_prec: u8) -> Expression<'a> {
        let lo = self.start();
        let mut left = if self.at(TokenKind::PrivateIdent) && min_prec <= 8 && self.ctx.allow_in {
            self.parse_private_in_expression()
        } else {
            self.parse_unary_expression()
        };

        if matches!(left,Expression::Arrow(a) if a.span.lo==lo) {
            if min_prec > 1 || self.at(TokenKind::Question) {
                self.error(left.span(), "箭头表达式需要分组");
            }
            return left;
        }
        let features = self.options.transform_features;
        let mut left_precedence = u8::MAX;
        loop {
            // TS：`expr as Type` / `expr satisfies Type`（同行）→ 擦除类型，保留表达式。
            if self.ts
                && min_prec <= 8
                && !self.cur.newline_before
                && (self.at_keyword(Keyword::As) || self.at_contextual("satisfies"))
            {
                let kind = if self.at_keyword(Keyword::As) {
                    SourceAssertionKind::As
                } else {
                    SourceAssertionKind::Satisfies
                };
                let operand = self.span_to(lo);
                let keyword = self.cur.span;
                self.bump(); // as / satisfies
                if matches!(kind, SourceAssertionKind::Satisfies) && self.at_keyword(Keyword::Const)
                {
                    self.error(self.cur.span, "satisfies 需要类型");
                }
                let type_lo = self.start();
                let const_span = self.at_keyword(Keyword::Const).then_some(self.cur.span);
                // `as const` 也是类型位置；`const` 是保留字，由 ts_primary 显式消费。
                self.ts_type();
                let type_span = self.span_to(type_lo);
                if self
                    .peek_binary_op()
                    .is_some_and(|(_, prec, _)| prec > left_precedence)
                {
                    self.error(type_span, "擦除类型断言会改变运算优先级，请添加括号");
                }
                if self.at(TokenKind::Eq) {
                    self.error(type_span, "赋值目标的类型断言需要括号");
                }
                if self.in_cover_paren {
                    self.grouped_targets.push(left.span());
                }
                if self.script.is_some_and(|s| !s.no_check) && const_span != Some(type_span) {
                    let expression = left.span();
                    self.annotations.push(if kind == SourceAssertionKind::As {
                        wake_ecma_ast::TypeFact::Assertion {
                            expression,
                            ty: type_span,
                        }
                    } else {
                        wake_ecma_ast::TypeFact::Satisfies {
                            keyword,
                            expression,
                            ty: type_span,
                        }
                    });
                }
                self.source_assertion(
                    kind,
                    self.span_to(lo),
                    operand,
                    Some(type_span),
                    kind == SourceAssertionKind::As && const_span == Some(type_span),
                );
                continue;
            }
            let Some((op, prec, logical)) = self.peek_binary_op() else {
                break;
            };
            if prec < min_prec {
                break;
            }
            left_precedence = prec;
            self.bump(); // 运算符
            // 指数右结合；其余左结合。
            let right_assoc = matches!(op, BinOp::Binary(BinaryOperator::Exp));
            let next_min = if right_assoc { prec } else { prec + 1 };
            let right_lo = self.start();
            let right = self.parse_binary_expression(next_min);
            if let BinOp::Logical(operator) = op {
                for (e, start) in [(left, lo), (right, right_lo)] {
                    if let Expression::Logical(child) = e
                        && child.span.lo == start
                        && (operator == LogicalOperator::Coalesce)
                            != (child.operator == LogicalOperator::Coalesce)
                    {
                        self.error(child.span, "?? 与 && 或 || 混用需要括号");
                    }
                }
            }
            if right_assoc
                && matches!(left, Expression::Unary(_) | Expression::Await(_))
                && left.span().lo == lo
            {
                self.error(left.span(), "幂运算左侧的一元表达式需要括号");
            }
            let span = self.span_to(lo);
            if !LOWER {
                left = match op {
                    BinOp::Binary(operator) => Expression::Binary(self.alloc(BinaryExpression {
                        span,
                        operator,
                        left,
                        right,
                    })),
                    BinOp::Logical(operator) => {
                        let expression = Expression::Logical(self.alloc(LogicalExpression {
                            span,
                            operator,
                            left,
                            right,
                        }));
                        self.source_condition_expression(expression);
                        expression
                    }
                };
                continue;
            }
            left = match op {
                BinOp::Binary(b) => Expression::Binary(self.alloc(BinaryExpression {
                    span,
                    operator: b,
                    left,
                    right,
                })),
                BinOp::Logical(l) => {
                    // Source facts must describe the original condition even when this parser
                    // lowers the logical expression for an older target. Keep the original node
                    // ranges before handing the operands to the lowering transform.
                    let original = Expression::Logical(self.alloc(LogicalExpression {
                        span,
                        operator: l,
                        left,
                        right,
                    }));
                    self.source_condition_expression(original);
                    // A nested arrow cannot suspend its enclosing async function or generator.
                    let scoped = self.ctx.in_generator
                        || (self.ctx.in_async && (!self.ctx.top_level || self.has_top_level_await));
                    let temp = if l == LogicalOperator::Coalesce
                        && features
                            .contains(wake_transform_ecma_env::EcmaFeature::NullishCoalescing)
                        && !wake_transform_ecma_env::is_repeatable(left)
                    {
                        if scoped {
                            self.fresh_scoped_transform_atom()
                        } else {
                            Some(self.fresh_transform_atom())
                        }
                    } else {
                        None
                    };
                    wake_transform_ecma_env::lower_logical(
                        self.arena, temp, features, scoped, span, l, left, right,
                    )
                }
            };
            let _ = logical;
        }
        left
    }

    /// `PrivateIdentifier in ShiftExpression` is only a relational-expression production.
    /// Keeping it out of primary/unary parsing rejects bare names and higher-precedence uses.
    fn parse_private_in_expression(&mut self) -> Expression<'a> {
        let span = self.cur.span;
        self.bump();
        let name = self.intern_ident(Span::new(span.lo + 1, span.hi));
        self.private_uses.push(Ident::new(span, name));
        self.expect(TokenKind::Keyword(Keyword::In));
        let start = self.start();
        let right = self.parse_binary_expression(9);
        if matches!(right,Expression::Arrow(a) if a.span.lo==start) {
            self.error(right.span(), "in 右侧的箭头表达式必须分组");
        }
        Expression::PrivateIn(self.alloc(PrivateInExpression {
            span: self.span_to(span.lo),
            name: Ident::new(span, name),
            right,
        }))
    }

    /// 读取当前 token 对应的二元/逻辑运算符与优先级。`in` 在 `!allow_in` 时不作运算符。
    fn peek_binary_op(&self) -> Option<(BinOp, u8, bool)> {
        use TokenKind as T;
        let (op, prec, logical) = match self.cur.kind {
            T::Keyword(Keyword::Instanceof) => {
                (BinOp::Binary(BinaryOperator::Instanceof), 8, false)
            }
            T::Keyword(Keyword::In) if self.ctx.allow_in => {
                (BinOp::Binary(BinaryOperator::In), 8, false)
            }
            T::QuestionQuestion => (BinOp::Logical(LogicalOperator::Coalesce), 1, true),
            T::PipePipe => (BinOp::Logical(LogicalOperator::Or), 2, true),
            T::AmpAmp => (BinOp::Logical(LogicalOperator::And), 3, true),
            T::Pipe => (BinOp::Binary(BinaryOperator::BitOr), 4, false),
            T::Caret => (BinOp::Binary(BinaryOperator::BitXor), 5, false),
            T::Amp => (BinOp::Binary(BinaryOperator::BitAnd), 6, false),
            T::EqEq => (BinOp::Binary(BinaryOperator::Eq), 7, false),
            T::NotEq => (BinOp::Binary(BinaryOperator::NotEq), 7, false),
            T::EqEqEq => (BinOp::Binary(BinaryOperator::StrictEq), 7, false),
            T::NotEqEq => (BinOp::Binary(BinaryOperator::StrictNotEq), 7, false),
            T::Lt => (BinOp::Binary(BinaryOperator::Lt), 8, false),
            T::Gt => (BinOp::Binary(BinaryOperator::Gt), 8, false),
            T::LtEq => (BinOp::Binary(BinaryOperator::LtEq), 8, false),
            T::GtEq => (BinOp::Binary(BinaryOperator::GtEq), 8, false),
            T::Shl => (BinOp::Binary(BinaryOperator::Shl), 9, false),
            T::Shr => (BinOp::Binary(BinaryOperator::Shr), 9, false),
            T::Ushr => (BinOp::Binary(BinaryOperator::Ushr), 9, false),
            T::Plus => (BinOp::Binary(BinaryOperator::Add), 10, false),
            T::Minus => (BinOp::Binary(BinaryOperator::Sub), 10, false),
            T::Star => (BinOp::Binary(BinaryOperator::Mul), 11, false),
            T::Slash => (BinOp::Binary(BinaryOperator::Div), 11, false),
            T::Percent => (BinOp::Binary(BinaryOperator::Rem), 11, false),
            T::StarStar => (BinOp::Binary(BinaryOperator::Exp), 12, false),
            _ => return None,
        };
        Some((op, prec, logical))
    }

    // ==================================================================
    // 一元 / 更新
    // ==================================================================

    fn parse_unary_expression(&mut self) -> Expression<'a> {
        let lo = self.start();

        // TS 类型断言 `<Type>expr`（仅 .ts；.tsx 用 `as`，且 `<` 在 .tsx 是 JSX）。
        if self.ts && !self.jsx && self.at(TokenKind::Lt) {
            self.check_erasable(self.cur.span);
            self.bump(); // <
            let type_lo = self.start();
            let const_span = self.at_keyword(Keyword::Const).then_some(self.cur.span);
            self.ts_type();
            let type_span = self.span_to(type_lo);
            self.consume_type_gt(); // >
            let operand_lo = self.start();
            let expression = self.parse_unary_expression();
            if self.at(TokenKind::Eq) {
                self.error(type_span, "赋值目标的类型断言需要括号");
            }
            if self.in_cover_paren {
                self.grouped_targets.push(expression.span());
            }
            self.source_assertion(
                SourceAssertionKind::Angle,
                self.span_to(lo),
                self.span_to(operand_lo),
                Some(type_span),
                const_span == Some(type_span),
            );
            return expression;
        }

        // 前缀更新 ++ --。
        if matches!(self.cur.kind, TokenKind::PlusPlus | TokenKind::MinusMinus) {
            let operator = if self.at(TokenKind::PlusPlus) {
                UpdateOperator::Increment
            } else {
                UpdateOperator::Decrement
            };
            self.bump();
            let argument = self.parse_unary_expression();
            self.check_target(argument, false);
            return Expression::Update(self.alloc(UpdateExpression {
                span: self.span_to(lo),
                operator,
                prefix: true,
                argument,
            }));
        }

        // 一元运算符。
        if let Some(operator) = unary_op(self.cur.kind) {
            self.bump();
            if operator == UnaryOperator::Delete
                && !(self.ts && !self.jsx && self.at(TokenKind::Lt))
                && !matches!(self.cur.kind, TokenKind::PlusPlus | TokenKind::MinusMinus)
                && unary_op(self.cur.kind).is_none()
                && !(self.at_keyword(Keyword::Await) && self.ctx.in_async)
            {
                let argument_lo = self.start();
                let (mut argument, mut optional_delete_lowered) = self
                    .parse_lhs_expression_with_optional_mode(
                        wake_transform_ecma_env::OptionalChainMode::Delete,
                    );
                if matches!(argument,Expression::Member(m) if matches!(m.property,MemberProperty::Private(_)))
                    || self.ctx.strict && matches!(argument, Expression::Identifier(_))
                {
                    self.error(argument.span(), "不允许删除此引用");
                }
                if matches!(self.cur.kind, TokenKind::PlusPlus | TokenKind::MinusMinus)
                    && !self.newline_before()
                {
                    let update_operator = if self.at(TokenKind::PlusPlus) {
                        UpdateOperator::Increment
                    } else {
                        UpdateOperator::Decrement
                    };
                    self.bump();
                    argument = Expression::Update(self.alloc(UpdateExpression {
                        span: self.span_to(argument_lo),
                        operator: update_operator,
                        prefix: false,
                        argument,
                    }));
                    optional_delete_lowered = false;
                }
                if optional_delete_lowered {
                    return argument;
                }
                return Expression::Unary(self.alloc(UnaryExpression {
                    span: self.span_to(lo),
                    operator,
                    argument,
                }));
            }
            let start = self.start();
            let argument = self.parse_unary_expression();
            if matches!(argument,Expression::Arrow(a) if a.span.lo==start) {
                self.error(argument.span(), "一元运算符后的箭头表达式需要分组");
            }
            return Expression::Unary(self.alloc(UnaryExpression {
                span: self.span_to(lo),
                operator,
                argument,
            }));
        }

        // await（async 内，或模块顶层）。
        if self.at_keyword(Keyword::Await)
            && self.ctx.in_async
            && !(self.allow_await_identifier
                && self.ctx.top_level
                && matches!(self.peek().kind, TokenKind::RParen | TokenKind::RBracket))
        {
            if self.ctx.top_level {
                self.has_top_level_await = true;
            }
            self.bump();
            let start = self.start();
            let argument = self.parse_unary_expression();
            if matches!(argument,Expression::Arrow(a) if a.span.lo==start) {
                self.error(argument.span(), "await 后箭头函数需要分组");
            }
            self.source_await(self.span_to(lo), argument.span());
            return Expression::Await(self.alloc(AwaitExpression {
                span: self.span_to(lo),
                argument,
            }));
        }

        // 后缀更新。
        let expr = self.parse_lhs_expression();
        if matches!(self.cur.kind, TokenKind::PlusPlus | TokenKind::MinusMinus)
            && !self.newline_before()
        {
            let operator = if self.at(TokenKind::PlusPlus) {
                UpdateOperator::Increment
            } else {
                UpdateOperator::Decrement
            };
            self.bump();
            self.check_target(expr, false);
            return Expression::Update(self.alloc(UpdateExpression {
                span: self.span_to(lo),
                operator,
                prefix: false,
                argument: expr,
            }));
        }
        expr
    }

    // ==================================================================
    // 左值 / 调用 / 成员 / new
    // ==================================================================

    pub(crate) fn parse_lhs_expression(&mut self) -> Expression<'a> {
        self.parse_lhs_expression_with_optional_mode(
            wake_transform_ecma_env::OptionalChainMode::Value,
        )
        .0
    }

    /// Parse the restricted Stage-3 decorator expression grammar.
    ///
    /// An unparenthesized computed member tail is intentionally excluded: in
    /// `@decorate [key] = value`, `[key]` starts the decorated class element rather than extending
    /// the decorator expression. Arbitrary decorator expressions remain available through the
    /// standard `@(expression)` escape hatch.
    pub(crate) fn parse_decorator_expression(&mut self) -> Expression<'a> {
        let lo = self.start();
        let expr = if self.at_keyword(Keyword::New) {
            self.parse_new_expression()
        } else {
            self.parse_primary_expression()
        };
        self.parse_call_member_tail(
            lo,
            expr,
            wake_transform_ecma_env::OptionalChainMode::Value,
            false,
        )
        .0
    }

    fn parse_lhs_expression_with_optional_mode(
        &mut self,
        mode: wake_transform_ecma_env::OptionalChainMode,
    ) -> (Expression<'a>, bool) {
        let lo = self.start();
        let delete_cover = mode == wake_transform_ecma_env::OptionalChainMode::Delete
            && self.at(TokenKind::LParen);
        let previous_delete_cover = self.suppress_optional_chain_in_delete_cover;
        if delete_cover {
            self.suppress_optional_chain_in_delete_cover = true;
        }
        let expr = if self.at_keyword(Keyword::New) {
            self.parse_new_expression()
        } else {
            self.parse_primary_expression()
        };
        self.suppress_optional_chain_in_delete_cover = previous_delete_cover;
        if let Expression::Arrow(a) = expr
            && a.span.lo == lo
        {
            return (expr, false);
        }
        self.parse_call_member_tail(lo, expr, mode, true)
    }

    /// A constructor's member expression includes tagged templates and erased TS non-null tails.
    /// Consume those before deciding which argument list belongs to `new`; ordinary calls remain
    /// in the outer call/member parser so constructing a value never introduces an extra call.
    fn parse_new_expression(&mut self) -> Expression<'a> {
        let lo = self.start();
        self.bump(); // new
        // new.target
        if self.at(TokenKind::Dot) {
            self.bump();
            let prop = self.parse_ident_name();
            if self.slice(prop.span) != "target" || !self.ctx.env.new_target {
                self.error(prop.span, "无效的 new.target");
            }
            return Expression::MetaProperty(self.alloc(MetaProperty {
                span: self.span_to(lo),
                meta: self.interner.intern("new"),
                property: prop.name,
            }));
        }
        // callee：member 表达式（不含调用）。
        let callee_lo = self.start();
        let direct_import = self.at_keyword(Keyword::Import);
        let mut callee_base = if self.at_keyword(Keyword::New) {
            self.parse_new_expression()
        } else {
            self.parse_primary_expression()
        };
        if direct_import
            && !matches!(callee_base,Expression::MetaProperty(m) if self.interner.with_resolved(m.property,|s|s=="meta"))
        {
            self.error(callee_base.span(), "不能用 new 构造动态 import");
        }
        if std::mem::take(&mut self.preserve_optional_chain_tail) {
            // `new (obj?.Ctor)()` has the same parenthesized chain boundary as an ordinary
            // call, but constructor invocation does not consume a Reference receiver. Lower the
            // inner value when possible and retain explicit grouping in every target mode.
            if self.lowers(wake_transform_ecma_env::EcmaFeature::OptionalChaining) {
                callee_base = self.lower_optional_chain_expression(
                    callee_base,
                    wake_transform_ecma_env::OptionalChainMode::Value,
                );
            }
            callee_base = self.parenthesized_expression(callee_base);
        }
        if matches!(callee_base,Expression::Arrow(a) if a.span.lo==callee_lo)
            || matches!(callee_base, Expression::Super(_)) && self.at(TokenKind::LParen)
        {
            self.error(callee_base.span(), "非法的构造函数表达式");
        }
        let callee = self.parse_member_tail_no_call(lo, callee_lo, callee_base);
        if self.at(TokenKind::QuestionDot) {
            self.error(self.cur.span, "new 后不能直接使用可选链");
        }
        // Constructors can omit their argument list: `new C<T>` still owns the type arguments.
        if self.ts && self.at_type_lt() {
            self.try_ts_constructor_type_arguments();
        }
        let arguments = if self.at(TokenKind::LParen) {
            self.parse_arguments(lo, callee_lo, SourceCallKind::Construct, false)
        } else {
            self.source_call(
                SourceCallKind::Construct,
                self.span_to(lo),
                self.span_to(callee_lo),
                false,
                Vec::new(),
            );
            self.new_vec()
        };
        let new = self.alloc(NewExpression {
            span: self.span_to(lo),
            callee,
            arguments,
        });
        Expression::New(new)
    }

    /// Parse a constructor member expression, including tags and erased TS non-null assertions,
    /// without consuming an ordinary argument list (which belongs to the surrounding `new`).
    fn parse_member_tail_no_call(
        &mut self,
        lo: u32,
        source_lo: u32,
        mut expr: Expression<'a>,
    ) -> Expression<'a> {
        loop {
            match self.cur.kind {
                TokenKind::Lt if self.ts => {
                    // A generic tag remains inside the constructor's member expression. Other
                    // type lists belong to the enclosing `new`, including its omitted arguments.
                    let checkpoint = self.checkpoint();
                    if self.try_ts_type_arguments()
                        && matches!(
                            self.cur.kind,
                            TokenKind::TemplateNoSub | TokenKind::TemplateHead
                        )
                    {
                        continue;
                    }
                    self.rewind(checkpoint);
                    break;
                }
                TokenKind::Bang if self.ts && !self.cur.newline_before => {
                    let operand = self.span_to(source_lo);
                    self.source_leaf(crate::SourceNodeKind::TsNonNullAssertion, self.cur.span);
                    self.bump();
                    self.source_assertion(
                        SourceAssertionKind::NonNull,
                        self.span_to(source_lo),
                        operand,
                        None,
                        false,
                    );
                }
                TokenKind::TemplateNoSub | TokenKind::TemplateHead => {
                    let head = self.span_to(source_lo);
                    let Expression::TemplateLiteral(quasi) = self.parse_template_literal(true)
                    else {
                        unreachable!("template parser always produces a template literal")
                    };
                    self.source_tagged_call(self.span_to(source_lo), head, quasi.span);
                    expr = Expression::TaggedTemplate(self.alloc(TaggedTemplateExpression {
                        span: self.span_to(lo),
                        tag: expr,
                        quasi,
                    }));
                }
                TokenKind::Dot => {
                    let object = self.span_to(source_lo);
                    self.bump();
                    let property = self.parse_source_member_property(source_lo, object, false);
                    expr = Expression::Member(self.alloc(MemberExpression {
                        span: self.span_to(lo),
                        object: expr,
                        property,
                        optional: false,
                    }));
                }
                TokenKind::LBracket => {
                    let object = self.span_to(source_lo);
                    let property = self.parse_source_member_property(source_lo, object, false);
                    expr = Expression::Member(self.alloc(MemberExpression {
                        span: self.span_to(lo),
                        object: expr,
                        property,
                        optional: false,
                    }));
                }
                _ => break,
            }
        }
        expr
    }

    fn parse_call_member_tail(
        &mut self,
        lo: u32,
        mut expr: Expression<'a>,
        mode: wake_transform_ecma_env::OptionalChainMode,
        allow_computed_tail: bool,
    ) -> (Expression<'a>, bool) {
        let mut preserve_optional_chain = std::mem::take(&mut self.preserve_optional_chain_tail);
        let defer_parenthesized_invocation = preserve_optional_chain
            && (matches!(
                self.cur.kind,
                TokenKind::LParen | TokenKind::TemplateNoSub | TokenKind::TemplateHead
            ) || self.ts_parenthesized_optional_invocation_ahead());
        let has_outer_tail = matches!(
            self.cur.kind,
            TokenKind::Dot
                | TokenKind::QuestionDot
                | TokenKind::LParen
                | TokenKind::TemplateNoSub
                | TokenKind::TemplateHead
        ) || (allow_computed_tail && self.cur.kind == TokenKind::LBracket)
            || (self.ts
                && matches!(
                    self.cur.kind,
                    TokenKind::Bang | TokenKind::Lt | TokenKind::Shl
                ));
        if !defer_parenthesized_invocation
            && preserve_optional_chain
            && has_outer_tail
            && self.lowers(wake_transform_ecma_env::EcmaFeature::OptionalChaining)
        {
            // Parentheses end an optional chain. Lower the inner chain before rebuilding an outer
            // `.x`/`()` tail so codegen cannot accidentally merge the two chain units.
            expr = self.lower_optional_chain_expression(
                expr,
                wake_transform_ecma_env::OptionalChainMode::Value,
            );
            preserve_optional_chain = wake_transform_ecma_env::has_optional_chain(expr);
        } else if preserve_optional_chain && has_outer_tail && !defer_parenthesized_invocation {
            expr = self.parenthesized_expression(expr);
            preserve_optional_chain = false;
        } else if preserve_optional_chain
            && mode == wake_transform_ecma_env::OptionalChainMode::Delete
        {
            // Arrow-capable targets can use a lexical capture after the cover has been resolved.
            // This makes `delete (get()?.x)` delete `x`, rather than deleting a conditional value.
            preserve_optional_chain = false;
        }
        loop {
            match self.cur.kind {
                TokenKind::Dot => {
                    let object = self.span_to(lo);
                    self.bump();
                    if self.at(TokenKind::LBracket) {
                        self.error(self.cur.span, "点号后不能跟方括号");
                    }
                    let property = self.parse_source_member_property(lo, object, false);
                    expr = Expression::Member(self.alloc(MemberExpression {
                        span: self.span_to(lo),
                        object: expr,
                        property,
                        optional: false,
                    }));
                }
                TokenKind::QuestionDot => {
                    let object = self.span_to(lo);
                    self.bump();
                    // TS type arguments after `?.` unambiguously belong to an optional call;
                    // erasing them must preserve receiver binding and argument short-circuiting.
                    match self.cur.kind {
                        TokenKind::Lt if self.ts => {
                            self.ts_type_arguments();
                            let arguments =
                                self.parse_arguments(lo, lo, SourceCallKind::Call, true);
                            expr = Expression::Call(self.alloc(CallExpression {
                                span: self.span_to(lo),
                                callee: expr,
                                arguments,
                                optional: true,
                            }));
                        }
                        TokenKind::LParen => {
                            let arguments =
                                self.parse_arguments(lo, lo, SourceCallKind::Call, true);
                            expr = Expression::Call(self.alloc(CallExpression {
                                span: self.span_to(lo),
                                callee: expr,
                                arguments,
                                optional: true,
                            }));
                        }
                        TokenKind::LBracket => {
                            let property = self.parse_source_member_property(lo, object, true);
                            expr = Expression::Member(self.alloc(MemberExpression {
                                span: self.span_to(lo),
                                object: expr,
                                property,
                                optional: true,
                            }));
                        }
                        _ => {
                            let property = self.parse_source_member_property(lo, object, true);
                            expr = Expression::Member(self.alloc(MemberExpression {
                                span: self.span_to(lo),
                                object: expr,
                                property,
                                optional: true,
                            }));
                        }
                    }
                }
                TokenKind::LBracket if allow_computed_tail => {
                    let object = self.span_to(lo);
                    let property = self.parse_source_member_property(lo, object, false);
                    expr = Expression::Member(self.alloc(MemberExpression {
                        span: self.span_to(lo),
                        object: expr,
                        property,
                        optional: false,
                    }));
                }
                // TS：非空断言 `expr!`（同行）→ 擦除，继续 member 链（`a!.b`）。
                TokenKind::Bang if self.ts && !self.cur.newline_before => {
                    if self.in_cover_paren {
                        self.grouped_targets.push(expr.span());
                    }
                    let operand = self.span_to(lo);
                    self.source_leaf(crate::SourceNodeKind::TsNonNullAssertion, self.cur.span);
                    self.bump();
                    self.source_assertion(
                        SourceAssertionKind::NonNull,
                        self.span_to(lo),
                        operand,
                        None,
                        false,
                    );
                }
                // TS type arguments may form a call/tag or a standalone instantiation.
                // Failed or comparison-shaped probes rewind before Pratt consumes `<`.
                TokenKind::Lt | TokenKind::Shl if self.ts => {
                    // Keep a complete, unambiguous type list; otherwise parse a comparison.
                    if !self.try_ts_type_arguments() {
                        break;
                    }
                    if self.at(TokenKind::Eq) {
                        self.error(self.cur.span, "实例化表达式不能作为赋值目标");
                    }
                    // Continue with a call/tag/optional call, or finish the standalone value.
                }
                TokenKind::LParen => {
                    if preserve_optional_chain {
                        (expr, _) = self.prepare_parenthesized_optional_callee(expr);
                        preserve_optional_chain = false;
                    }
                    let arguments = self.parse_arguments(lo, lo, SourceCallKind::Call, false);
                    if matches!(expr,Expression::MetaProperty(m) if self.interner.with_resolved(m.property,|s|matches!(s,"source"|"defer")))
                        && (arguments.len() > 2
                            || arguments.iter().any(|e| matches!(e, Expression::Spread(_))))
                    {
                        self.error(expr.span(), "动态 import 参数无效");
                    }
                    let call = self.alloc(CallExpression {
                        span: self.span_to(lo),
                        callee: expr,
                        arguments,
                        optional: false,
                    });
                    self.maybe_record_require(call);
                    expr = Expression::Call(call);
                }
                // 标签模板 `` tag`...` ``。
                TokenKind::TemplateNoSub | TokenKind::TemplateHead => {
                    if preserve_optional_chain {
                        let (prepared, _) = self.prepare_parenthesized_optional_callee(expr);
                        expr = prepared;
                        preserve_optional_chain = false;
                    }
                    if has_optional_chain(expr) {
                        self.error(expr.span(), "可选链不能用作模板标签");
                    }
                    let head = self.span_to(lo);
                    let quasi = self.parse_template_literal(true);
                    if let Expression::TemplateLiteral(q) = quasi {
                        self.source_tagged_call(self.span_to(lo), head, q.span);
                        expr = Expression::TaggedTemplate(self.alloc(TaggedTemplateExpression {
                            span: self.span_to(lo),
                            tag: expr,
                            quasi: q,
                        }));
                    }
                }
                _ => break,
            }
        }
        if !preserve_optional_chain
            && self.lowers(wake_transform_ecma_env::EcmaFeature::OptionalChaining)
            && wake_transform_ecma_env::has_optional_chain(expr)
        {
            let lowered = self.lower_optional_chain_expression(expr, mode);
            let delete_lowered = mode == wake_transform_ecma_env::OptionalChainMode::Delete
                && !wake_transform_ecma_env::has_optional_chain(lowered);
            (lowered, delete_lowered)
        } else {
            (expr, false)
        }
    }

    fn lower_optional_chain_expression(
        &mut self,
        expression: Expression<'a>,
        mode: wake_transform_ecma_env::OptionalChainMode,
    ) -> Expression<'a> {
        let needs_scope = self.ctx.in_generator
            || (self.ctx.in_async && (!self.ctx.top_level || self.has_top_level_await));
        let force_sequence_capture = needs_scope && self.has_scoped_transform_temp_scope();
        let temporaries = if needs_scope {
            if force_sequence_capture {
                Some([
                    self.fresh_scoped_transform_atom()
                        .expect("enabled optional-spread temp scope"),
                    self.fresh_scoped_transform_atom()
                        .expect("enabled optional-spread temp scope"),
                ])
            } else {
                None
            }
        } else {
            self.optional_chain_temporaries()
        };
        wake_transform_ecma_env::lower_optional_chain(
            self.arena,
            temporaries,
            force_sequence_capture,
            self.interner.intern("call"),
            self.options.transform_features,
            mode,
            expression,
        )
    }

    fn lower_parenthesized_optional_callee_expression(
        &mut self,
        expression: Expression<'a>,
    ) -> Expression<'a> {
        let temporaries = [
            self.fresh_scoped_transform_atom()
                .expect("enabled parenthesized optional-call temp scope"),
            self.fresh_scoped_transform_atom()
                .expect("enabled parenthesized optional-call temp scope"),
        ];
        wake_transform_ecma_env::lower_parenthesized_optional_callee(
            self.arena,
            self.interner,
            temporaries,
            self.interner.intern("call"),
            self.options.transform_features,
            expression,
        )
    }

    fn prepare_parenthesized_optional_callee(
        &mut self,
        expression: Expression<'a>,
    ) -> (Expression<'a>, bool) {
        if self.lowers(wake_transform_ecma_env::EcmaFeature::OptionalChaining)
            && self.has_scoped_transform_temp_scope()
        {
            // Parentheses preserve a Member Reference when it is immediately invoked:
            // `(obj?.method)()` must use `obj` as `this`, while a nullish base must still
            // evaluate the outer arguments before throwing. Lower the inner chain to a
            // forwarding callable rather than flattening the outer invocation into that chain.
            (
                self.lower_parenthesized_optional_callee_expression(expression),
                false,
            )
        } else {
            // A single-item sequence is emitted with parentheses in callee/tag position. It is
            // used as an AST-level grouping marker for modern targets and conservative regions,
            // whose optional syntax must remain native without merging the outer invocation.
            (self.parenthesized_expression(expression), true)
        }
    }

    fn ts_parenthesized_optional_invocation_ahead(&mut self) -> bool {
        if !self.ts
            || !matches!(
                self.cur.kind,
                TokenKind::Bang | TokenKind::Lt | TokenKind::Shl
            )
        {
            return false;
        }
        let checkpoint = self.checkpoint();
        while self.at(TokenKind::Bang) && !self.newline_before() {
            self.bump();
        }
        let follows = if matches!(
            self.cur.kind,
            TokenKind::LParen | TokenKind::TemplateNoSub | TokenKind::TemplateHead
        ) {
            true
        } else if self.at(TokenKind::Lt) {
            self.try_ts_type_arguments()
        } else {
            false
        };
        self.rewind(checkpoint);
        follows
    }

    fn parenthesized_expression(&mut self, expression: Expression<'a>) -> Expression<'a> {
        let mut expressions = self.new_vec::<Expression>();
        expressions.push(expression);
        Expression::Sequence(self.alloc(SequenceExpression {
            span: expression.span(),
            expressions,
        }))
    }

    fn optional_chain_temporaries(&mut self) -> Option<[wake_common::Atom; 2]> {
        if self.suppress_optional_chain_in_delete_cover {
            return None;
        }
        if self.in_cover_paren
            && self.at(TokenKind::RParen)
            && (matches!(
                self.peek().kind,
                TokenKind::LParen | TokenKind::TemplateNoSub | TokenKind::TemplateHead
            ) || (self.ts
                && matches!(
                    self.peek().kind,
                    TokenKind::Bang | TokenKind::Lt | TokenKind::Shl
                )))
        {
            // Defer `(chain?.member)(...)` until the cover has closed. Lowering the member to a
            // lexical-IIFE value here would discard the Reference receiver before the parser can
            // see that the parenthesized expression is immediately called.
            return None;
        }
        Some([self.fresh_transform_atom(), self.fresh_transform_atom()])
    }

    fn parse_source_member_property(
        &mut self,
        lo: u32,
        object: Span,
        optional: bool,
    ) -> MemberProperty<'a> {
        let (property, span, kind) = if self.eat(TokenKind::LBracket) {
            let property_lo = self.start();
            let expression = self.with_allow_in(true, |p| p.parse_expression());
            let span = self.span_to(property_lo);
            self.expect(TokenKind::RBracket);
            (
                MemberProperty::Computed(expression),
                span,
                SourceMemberKind::Computed,
            )
        } else {
            let property = self.parse_member_property();
            let (span, kind) = match property {
                MemberProperty::Ident(ident) => (ident.span, SourceMemberKind::Named),
                MemberProperty::Private(ident) => (ident.span, SourceMemberKind::Private),
                MemberProperty::Computed(_) => unreachable!("named property parser"),
            };
            (property, span, kind)
        };
        self.source_member(SourceMember {
            span: self.span_to(lo),
            object,
            property: span,
            kind,
            optional,
        });
        property
    }

    fn parse_member_property(&mut self) -> MemberProperty<'a> {
        if self.at(TokenKind::PrivateIdent) {
            let span = self.cur.span;
            self.bump();
            // 名字去掉前导 `#`（`#` 是语法记号，不入名字）。
            let name = self.intern_ident(Span::new(span.lo + 1, span.hi));
            self.private_uses.push(Ident::new(span, name));
            MemberProperty::Private(Ident::new(span, name))
        } else {
            let id = self.parse_ident_name();
            MemberProperty::Ident(id)
        }
    }

    /// 解析调用实参 `( ... )`（含 `...spread`）。
    fn parse_arguments(
        &mut self,
        call_lo: u32,
        head_lo: u32,
        kind: SourceCallKind,
        optional: bool,
    ) -> AVec<'a, Expression<'a>> {
        let head = self.span_to(head_lo);
        let mut source_arguments = Vec::new();
        let source_list = self.source_list_start(SourceListKind::Arguments);
        self.expect(TokenKind::LParen);
        let mut args = self.new_vec::<Expression>();
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
            let argument_lo = self.start();
            if self.at(TokenKind::DotDotDot) {
                let lo = self.start();
                self.bump();
                let argument = self.parse_assignment_expression();
                args.push(Expression::Spread(self.alloc(SpreadElement {
                    span: self.span_to(lo),
                    argument,
                })));
            } else {
                args.push(self.with_allow_in(true, |p| p.parse_assignment_expression()));
            }
            if self.source_syntax.is_some() {
                source_arguments.push(self.span_to(argument_lo));
            }
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.source_list_finish(
            source_list,
            !matches!(args.last(), Some(Expression::Spread(_))),
        );
        self.expect(TokenKind::RParen);
        self.source_call(
            kind,
            self.span_to(call_lo),
            head,
            optional,
            source_arguments,
        );
        args
    }

    // ==================================================================
    // 主表达式
    // ==================================================================

    fn parse_primary_expression(&mut self) -> Expression<'a> {
        // The grammar knows this is an operand, even after a control-head `)` which the
        // lexer's local heuristic treats like a value. No slash token was consumed yet.
        if matches!(self.cur.kind, TokenKind::Slash | TokenKind::SlashEq) {
            let newline_before = self.cur.newline_before;
            self.cur = self.lexer.next_at(self.cur.span.lo, true);
            self.cur.newline_before = newline_before;
            self.lookahead = None;
        }
        let lo = self.start();
        let span = self.cur.span;
        if self.at_keyword(Keyword::Async)
            && self.peek().kind == TokenKind::Keyword(Keyword::Function)
            && !self.peek().newline_before
        {
            self.bump(); // async
            return self.parse_function_expression(lo, true);
        }
        match self.cur.kind {
            // JSX：表达式起始处的 `<` 解析为 JSX 元素（仅 .jsx/.tsx，DESIGN §4.3）。
            TokenKind::Lt if self.jsx => self.parse_jsx_root(),
            TokenKind::Number => {
                let value = self.lexer_number(span);
                self.bump();
                Expression::NumberLiteral(self.alloc(NumberLiteral { span, value }))
            }
            TokenKind::Str => {
                let value = self.intern_string(span);
                self.bump();
                Expression::StringLiteral(self.alloc(StringLiteral { span, value }))
            }
            TokenKind::BigInt => {
                self.check_number(span, true);
                self.bump();
                let digits = self.slice(Span::new(span.lo, span.hi.saturating_sub(1)));
                let raw = wake_transform_ecma_env::bigint_digits(
                    self.interner,
                    self.options.transform_features,
                    digits,
                );
                Expression::BigIntLiteral(self.alloc(BigIntLiteral { span, raw }))
            }
            TokenKind::Regex => {
                self.bump();
                self.regex_expression(span)
            }
            TokenKind::TemplateNoSub | TokenKind::TemplateHead => {
                let template = self.parse_template_literal(false);
                template
            }
            TokenKind::Keyword(Keyword::True) => {
                self.bump();
                Expression::BooleanLiteral(self.alloc(BooleanLiteral { span, value: true }))
            }
            TokenKind::Keyword(Keyword::False) => {
                self.bump();
                Expression::BooleanLiteral(self.alloc(BooleanLiteral { span, value: false }))
            }
            TokenKind::Keyword(Keyword::Null) => {
                self.bump();
                Expression::NullLiteral(span)
            }
            TokenKind::Keyword(Keyword::This) => {
                self.bump();
                Expression::This(span)
            }
            TokenKind::Keyword(Keyword::Super) => {
                self.bump();
                if self.at(TokenKind::Dot) && self.peek().kind == TokenKind::PrivateIdent {
                    self.error(span, "super 不允许访问私有名");
                }
                if match self.cur.kind {
                    TokenKind::LParen => !self.ctx.env.super_call,
                    TokenKind::LBracket | TokenKind::Dot => !self.ctx.env.super_property,
                    _ => true,
                } {
                    self.error(span, "此处不能使用 super");
                }
                Expression::Super(span)
            }
            TokenKind::Keyword(Keyword::Function) => self.parse_function_expression(lo, false),
            TokenKind::At | TokenKind::Keyword(Keyword::Class) => {
                let class = if self.at(TokenKind::At) {
                    let decorators = self.parse_decorators();
                    self.parse_class_with_decorators(lo, decorators, true)
                } else {
                    self.parse_class(lo, true)
                };
                if LOWER
                    && self.options.transform_features
                        != wake_transform_ecma_env::FeatureSet::default()
                {
                    self.with_class_transform(|l| l.lower_class(class))
                        .unwrap_or(Expression::Class(class))
                } else {
                    Expression::Class(class)
                }
            }
            TokenKind::Keyword(Keyword::Import) => self.parse_import_expression(lo),
            TokenKind::LParen => {
                let cover = self.parse_cover_paren();
                let return_type = self.skip_arrow_return_type_if_arrow();
                if self.at(TokenKind::Arrow) && !self.newline_before() {
                    return self.finish_arrow(lo, cover, false, return_type);
                }
                self.cover_to_expression(lo, cover)
            }
            TokenKind::LBracket => self.parse_array_expression(),
            TokenKind::LBrace => self.parse_object_expression(),
            TokenKind::Ident => {
                self.bump();
                let name = self.checked_ident(span, false);
                self.source_identifier(span, name, SourceIdentifierRole::ValueReference);
                Expression::Identifier(self.alloc(Ident::new(span, name)))
            }
            TokenKind::Keyword(kw) if !kw.is_reserved() => {
                // 上下文关键字作标识符（async/of/let/...）。
                self.bump();
                let name = self.intern_ident(span);
                self.check_name(Ident::new(span, name), false);
                self.source_identifier(span, name, SourceIdentifierRole::ValueReference);
                Expression::Identifier(self.alloc(Ident::new(span, name)))
            }
            _ => {
                self.error(span, "期望一个表达式");
                self.bump();
                // 恢复：返回一个占位标识符。
                Expression::Identifier(
                    self.alloc(Ident::new(span, self.interner.intern("__error__"))),
                )
            }
        }
    }

    fn parse_import_expression(&mut self, lo: u32) -> Expression<'a> {
        self.bump(); // import
        // import.meta
        if self.at(TokenKind::Dot) {
            self.bump();
            let prop = self.parse_ident_name();
            match self.slice(prop.span) {
                "meta" if self.source_type.is_module() => {}
                "source" | "defer" if self.at(TokenKind::LParen) => {
                    if matches!(self.peek().kind, TokenKind::RParen | TokenKind::DotDotDot) {
                        self.error(prop.span, "import 需要模块说明符");
                    }
                }
                _ => self.error(prop.span, "无效的 import 属性"),
            }
            return Expression::MetaProperty(self.alloc(MetaProperty {
                span: self.span_to(lo),
                meta: self.interner.intern("import"),
                property: prop.name,
            }));
        }
        // 动态 import(specifier)
        let head = self.span_to(lo);
        let mut source_arguments = Vec::new();
        self.expect(TokenKind::LParen);
        let source_lo = self.start();
        let source = self.with_allow_in(true, |p| p.parse_assignment_expression());
        if self.source_syntax.is_some() {
            source_arguments.push(self.span_to(source_lo));
        }
        if self.legacy_import_call && self.at(TokenKind::Comma) {
            self.error(
                self.cur.span,
                "当前模块目标的动态 import 只允许一个参数且不能有尾逗号",
            );
        }
        let options = if self.eat(TokenKind::Comma) && !self.at(TokenKind::RParen) {
            let option_lo = self.start();
            let options = self.with_allow_in(true, |parser| parser.parse_assignment_expression());
            if self.source_syntax.is_some() {
                source_arguments.push(self.span_to(option_lo));
            }
            self.eat(TokenKind::Comma);
            Some(options)
        } else {
            None
        };
        self.expect(TokenKind::RParen);
        self.source_call(
            SourceCallKind::DynamicImport,
            self.span_to(lo),
            head,
            false,
            source_arguments,
        );
        // 依赖提取：字符串字面量的动态 import。
        if let Expression::StringLiteral(s) = source
            && let Some(specifier) = self.interner.resolve_js(s.value).as_str()
        {
            self.record_dependency(Dependency {
                injected_polyfill: false,
                specifier: specifier.into(),
                kind: DependencyKind::DynamicImport,
                span: self.span_to(lo),
            });
        }
        Expression::Import(self.alloc(ImportExpression {
            span: self.span_to(lo),
            source,
            options,
        }))
    }

    fn parse_array_expression(&mut self) -> Expression<'a> {
        let lo = self.start();
        let source_list = self.source_list_start(SourceListKind::Array);
        // Only eager lowering needs to know in advance whether nested spreads
        // are assignment targets. Otherwise check_target validates the completed
        // expression. Actual parenthesized covers still track arrow bindings.
        let previous_cover = self.in_cover_paren;
        if LOWER
            && !previous_cover
            && self.delimited_expression_needs_cover(TokenKind::LBracket, TokenKind::RBracket)
        {
            self.in_cover_paren = true;
        }
        self.bump(); // [
        let mut elements = self.new_vec::<Option<Expression>>();
        while !self.at(TokenKind::RBracket) && !self.at(TokenKind::Eof) {
            if self.at(TokenKind::Comma) {
                self.bump(); // 空位 elision
                elements.push(None);
                continue;
            }
            if self.at(TokenKind::DotDotDot) {
                let slo = self.start();
                self.bump();
                let argument = self.parse_assignment_expression();
                elements.push(Some(Expression::Spread(self.alloc(SpreadElement {
                    span: self.span_to(slo),
                    argument,
                }))));
            } else {
                elements.push(Some(
                    self.with_allow_in(true, |p| p.parse_assignment_expression()),
                ));
            }
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.source_list_finish(
            source_list,
            !matches!(
                elements.last(),
                Some(Some(Expression::Spread(_))) | Some(None)
            ),
        );
        self.expect(TokenKind::RBracket);
        self.in_cover_paren = previous_cover;
        let array = self.alloc(ArrayExpression {
            span: self.span_to(lo),
            elements,
        });
        self.source_array(array);
        Expression::Array(array)
    }

    fn delimited_expression_needs_cover(&mut self, open: TokenKind, close: TokenKind) -> bool {
        let checkpoint = self.checkpoint();
        let mut depth = 0usize;
        loop {
            if self.cur.kind == open {
                depth += 1;
            } else if self.cur.kind == close {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                self.bump();
                if depth == 0 {
                    break;
                }
                continue;
            } else if self.at(TokenKind::Eof) {
                break;
            }
            self.bump();
        }
        let followed = depth == 0
            && (self.at(TokenKind::Eq)
                || (self.in_for_head_init
                    && (self.at_keyword(Keyword::In) || self.at_keyword(Keyword::Of))));
        self.rewind(checkpoint);
        followed
    }

    fn parse_object_expression(&mut self) -> Expression<'a> {
        let lo = self.start();
        let source_list = self.source_list_start(SourceListKind::Object);
        let previous_cover = self.in_cover_paren;
        if LOWER
            && !previous_cover
            && self.delimited_expression_needs_cover(TokenKind::LBrace, TokenKind::RBrace)
        {
            self.in_cover_paren = true;
        }
        self.bump(); // {
        let mut properties = self.new_vec::<ObjectMember>();
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            if self.at(TokenKind::DotDotDot) {
                let slo = self.start();
                self.bump();
                let argument = self.parse_assignment_expression();
                properties.push(ObjectMember::Spread(self.alloc(SpreadElement {
                    span: self.span_to(slo),
                    argument,
                })));
            } else {
                let prop = self.parse_object_property();
                properties.push(ObjectMember::Property(prop));
            }
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.source_list_finish(
            source_list,
            !matches!(properties.last(), Some(ObjectMember::Spread(_))),
        );
        self.expect(TokenKind::RBrace);
        self.in_cover_paren = previous_cover;
        let object = self.alloc(ObjectExpression {
            span: self.span_to(lo),
            properties,
        });
        let destructuring_cover = self.at(TokenKind::Eq)
            || (self.in_for_head_init
                && (self.at_keyword(Keyword::In) || self.at_keyword(Keyword::Of)));
        if !destructuring_cover {
            let mut prototype = false;
            for member in object.properties.iter() {
                if let ObjectMember::Property(p) = member {
                    if p.prototype_setter && std::mem::replace(&mut prototype, true) {
                        self.cover_errors
                            .push((object.span, "对象字面量重复设置原型"));
                    }
                    if p.shorthand && matches!(p.value, Expression::Assignment(_)) {
                        self.cover_errors
                            .push((object.span, "只有解构模式可使用简写默认值"));
                    }
                }
                if let ObjectMember::Property(property) = member {
                    self.source_callback(
                        wake_ecma_ast::SourceCallbackKind::ObjectProperty,
                        property.span,
                        property.value.span(),
                    );
                }
            }
        }
        Expression::Object(object)
    }

    /// Object methods can start their TypeScript signature with type parameters before `(`.
    /// This includes computed keys and ordinary methods named `async`, `get`, or `set`;
    /// a colon still starts a property value expression, where `<` remains an operator.
    fn parse_object_property(&mut self) -> &'a ObjectProperty<'a> {
        let lo = self.start();

        // getter / setter / async / generator 方法。
        let mut kind = PropertyKind::Init;
        let mut is_async = false;
        let mut is_generator = false;

        if self.at_keyword(Keyword::Get) && !self.peek_is_key_terminator() {
            self.bump();
            kind = PropertyKind::Get;
        } else if self.at_keyword(Keyword::Set) && !self.peek_is_key_terminator() {
            self.bump();
            kind = PropertyKind::Set;
        } else {
            if self.at_keyword(Keyword::Async)
                && !self.peek_is_key_terminator()
                && !self.peek().newline_before
            {
                self.bump();
                is_async = true;
            }
            if self.at(TokenKind::Star) {
                self.bump();
                is_generator = true;
            }
        }

        let (key, computed) = self.parse_property_key();
        if matches!(key, PropertyKey::Private(_)) {
            self.error(self.span_to(lo), "对象字面量不允许私有名");
        }

        // 方法（含 get/set/async/generator）。
        if self.at(TokenKind::LParen)
            || (self.ts && self.at(TokenKind::Lt))
            || kind != PropertyKind::Init
            || is_async
            || is_generator
        {
            let (func, _) = self.parse_method_function(
                lo,
                is_async,
                is_generator,
                false,
                kind != PropertyKind::Set,
            );
            if func.body.is_none() {
                self.error(func.span, "对象方法需要实现");
            }
            if kind == PropertyKind::Get && !func.params.is_empty()
                || kind == PropertyKind::Set
                    && (func.params.len() != 1
                        || matches!(func.params.first(), Some(Pattern::Rest(_))))
            {
                self.error(func.span, "访问器形参数量错误");
            }
            return self.alloc(ObjectProperty {
                span: self.span_to(lo),
                key,
                value: Expression::Function(func),
                kind,
                method: kind == PropertyKind::Init,
                shorthand: false,
                computed,
                prototype_setter: false,
            });
        }

        // `key: value`
        if self.eat(TokenKind::Colon) {
            let value = self.with_allow_in(true, |p| p.parse_assignment_expression());
            let prototype_setter = !computed
                && match key {
                    PropertyKey::Ident(ident) => self
                        .interner
                        .with_resolved(ident.name, |name| name == "__proto__"),
                    PropertyKey::String(string) => {
                        self.interner.resolve_js(string.value) == "__proto__"
                    }
                    _ => false,
                };
            return self.alloc(ObjectProperty {
                span: self.span_to(lo),
                key,
                value,
                kind: PropertyKind::Init,
                method: false,
                shorthand: false,
                computed,
                prototype_setter,
            });
        }

        // 简写 `{ x }` 或 `{ x = default }`（后者仅解构合法，这里宽松接受）。
        let ident = match key {
            PropertyKey::Ident(id) => {
                self.check_name(id, false);
                self.source_identifier(id.span, id.name, SourceIdentifierRole::ValueReference);
                Expression::Identifier(self.alloc(id))
            }
            _ => {
                self.error(self.span_to(lo), "对象属性缺少值");
                Expression::NullLiteral(self.span_to(lo))
            }
        };
        let value = if self.eat(TokenKind::Eq) {
            let right = self.with_allow_in(true, |p| p.parse_assignment_expression());
            Expression::Assignment(self.alloc(AssignmentExpression {
                span: self.span_to(lo),
                operator: AssignmentOperator::Assign,
                left: ident,
                right,
            }))
        } else {
            ident
        };
        self.alloc(ObjectProperty {
            span: self.span_to(lo),
            key,
            value,
            kind: PropertyKind::Init,
            method: false,
            shorthand: true,
            computed,
            prototype_setter: false,
        })
    }

    /// 属性键：标识符名 / 字符串 / 数字 / `[computed]` / `#private`。
    pub(crate) fn parse_property_key(&mut self) -> (PropertyKey<'a>, bool) {
        let span = self.cur.span;
        match self.cur.kind {
            TokenKind::LBracket => {
                self.bump();
                let e = self.with_allow_in(true, |p| p.parse_assignment_expression());
                self.expect(TokenKind::RBracket);
                (PropertyKey::Computed(e), true)
            }
            TokenKind::BigInt => (PropertyKey::Computed(self.parse_primary_expression()), true),
            TokenKind::Str => {
                let value = self.intern_string(span);
                self.bump();
                (
                    PropertyKey::String(self.alloc(StringLiteral { span, value })),
                    false,
                )
            }
            TokenKind::Number => {
                let value = self.lexer_number(span);
                self.bump();
                (
                    PropertyKey::Number(self.alloc(NumberLiteral { span, value })),
                    false,
                )
            }
            TokenKind::PrivateIdent => {
                self.bump();
                let name = self.intern_ident(Span::new(span.lo + 1, span.hi));
                (PropertyKey::Private(Ident::new(span, name)), false)
            }
            _ => {
                let id = self.parse_ident_name();
                (PropertyKey::Ident(id), false)
            }
        }
    }

    // ==================================================================
    // 模板
    // ==================================================================

    fn parse_template_literal(&mut self, tagged: bool) -> Expression<'a> {
        let lo = self.start();
        let mut quasis = self.new_vec::<TemplateElement>();
        let mut expressions = self.new_vec::<Expression>();
        let mut source_expressions = Vec::new();

        if self.at(TokenKind::TemplateNoSub) {
            let span = self.cur.span;
            quasis.push(self.template_element(span, true, tagged));
            self.bump();
        } else {
            // Head
            let span = self.cur.span;
            quasis.push(self.template_element(span, false, tagged));
            self.bump();
            loop {
                let expression_lo = self.start();
                expressions.push(self.with_allow_in(true, |p| p.parse_expression()));
                if self.source_syntax.is_some() {
                    source_expressions.push(self.span_to(expression_lo));
                }
                match self.cur.kind {
                    TokenKind::TemplateMiddle => {
                        let s = self.cur.span;
                        quasis.push(self.template_element(s, false, tagged));
                        self.bump();
                    }
                    TokenKind::TemplateTail => {
                        let s = self.cur.span;
                        quasis.push(self.template_element(s, true, tagged));
                        self.bump();
                        break;
                    }
                    _ => {
                        self.error(self.cur.span, "未闭合的模板字符串");
                        break;
                    }
                }
            }
        }

        self.source_template(self.span_to(lo), tagged, source_expressions);
        Expression::TemplateLiteral(self.alloc(TemplateLiteral {
            span: self.span_to(lo),
            quasis,
            expressions,
        }))
    }

    fn template_element(&mut self, span: Span, tail: bool, tagged: bool) -> TemplateElement {
        // raw remains source spelling for emission, not the runtime tagged-template TRV.
        let raw = self.interner.intern(self.template_raw(span, tail));
        let cooked = self
            .template_value(span, tail, tagged)
            .map(|value| self.interner.intern_js(value));
        TemplateElement {
            span,
            cooked,
            raw,
            tail,
        }
    }

    fn template_raw(&self, span: Span, tail: bool) -> &'src str {
        let raw = self.slice(span);
        // NoSub/Tail end in a backtick; Head/Middle end in an interpolation opener.
        &raw[1..raw.len() - if tail { 1 } else { 2 }]
    }

    pub(super) fn template_value(
        &mut self,
        span: Span,
        tail: bool,
        tagged: bool,
    ) -> Option<JsString> {
        let value = decode_template_value(self.template_raw(span, tail));
        if value.is_none() && !tagged {
            self.error(span, "无标签的模板字符串不能包含非法转义");
        }
        value
    }

    // ==================================================================
    // cover grammar / 箭头
    // ==================================================================

    /// 试探同步/异步 TypeScript 泛型箭头，并在失败时完整回滚。
    ///
    /// TSX 的单个无约束 `<T>` 按 TypeScript 规则继续归 JSX；逗号、约束或默认类型才允许
    /// 进入完整箭头试探。轻量前瞻先排除绝大多数普通 JSX，避免在热路径克隆 transform 状态。
    fn try_parse_ts_generic_arrow(&mut self, lo: u32, is_async: bool) -> Option<Expression<'a>> {
        debug_assert!(self.ts);
        debug_assert!(
            (!is_async && self.at(TokenKind::Lt)) || (is_async && self.at_keyword(Keyword::Async))
        );

        let ahead = self.checkpoint();
        if is_async {
            self.bump(); // async
        }
        let type_parameters = self.ts_type_parameters(TsTypeParameterContext::FunctionLike);
        let can_be_arrow = type_parameters.closed
            && (!self.jsx || type_parameters.jsx_unambiguous)
            && self.at(TokenKind::LParen);
        self.rewind(ahead);
        if !can_be_arrow {
            return None;
        }

        let checkpoint = self.generic_arrow_checkpoint();
        let type_scope = self.declaration_type_scope_mark();
        if is_async {
            self.bump(); // async
        }
        let type_parameters = self.ts_type_parameters(TsTypeParameterContext::FunctionLike);
        let mut cover = self.parse_cover_paren();
        cover.generic = true;
        let return_type = self.skip_arrow_return_type_if_arrow();
        if self.jsx && return_type.is_some() {
            self.arrow_colon = None;
        }
        if self.at(TokenKind::Arrow) && !self.newline_before() {
            let arrow = self.finish_arrow(lo, cover, is_async, return_type);
            if self.jsx && type_parameters.comma_disambiguates {
                self.source_list_require_comma(type_parameters.source_list);
            }
            self.declaration_restore_type_scope(type_scope);
            return Some(arrow);
        }

        self.rewind_generic_arrow(checkpoint);
        None
    }

    fn generic_arrow_checkpoint(&self) -> GenericArrowCheckpoint {
        GenericArrowCheckpoint {
            parser: self.checkpoint(),
            ctx: self.ctx,
            dependency_len: self.dependencies.len(),
            jsx_runtime_usage: self.jsx_runtime_usage,
            jsx_template_count: self.jsx_template_vars.len(),
            has_top_level_await: self.has_top_level_await,
            transform_temp: self.transform_temp,
            transform_temp_scopes: self.transform_temp_scopes.clone(),
            in_cover_paren: self.in_cover_paren,
            preserve_optional_chain_tail: self.preserve_optional_chain_tail,
            suppress_optional_chain_in_delete_cover: self.suppress_optional_chain_in_delete_cover,
            in_for_head_init: self.in_for_head_init,
            grouped_binding: self.grouped_binding,
            arrow_colon: self.arrow_colon,
            invalid_arrow_cover: self.invalid_arrow_cover,
        }
    }

    fn rewind_generic_arrow(&mut self, checkpoint: GenericArrowCheckpoint) {
        self.rewind(checkpoint.parser);
        self.ctx = checkpoint.ctx;
        self.dependencies.truncate(checkpoint.dependency_len);
        self.jsx_runtime_usage = checkpoint.jsx_runtime_usage;
        self.jsx_template_vars
            .truncate(checkpoint.jsx_template_count);
        self.has_top_level_await = checkpoint.has_top_level_await;
        self.transform_temp = checkpoint.transform_temp;
        self.transform_temp_scopes = checkpoint.transform_temp_scopes;
        self.in_cover_paren = checkpoint.in_cover_paren;
        self.preserve_optional_chain_tail = checkpoint.preserve_optional_chain_tail;
        self.suppress_optional_chain_in_delete_cover =
            checkpoint.suppress_optional_chain_in_delete_cover;
        self.in_for_head_init = checkpoint.in_for_head_init;
        self.grouped_binding = checkpoint.grouped_binding;
        self.arrow_colon = checkpoint.arrow_colon;
        self.invalid_arrow_cover = checkpoint.invalid_arrow_cover;
    }

    fn parse_cover_paren(&mut self) -> CoverParen<'a> {
        let mut typed = false;
        let mut parenthesized = false;
        let mut trailing_comma = false;
        let open = self.start();
        let value_reference_mark = self.declaration_value_reference_mark();
        let source_list = self.source_list_start(SourceListKind::Parenthesized);
        self.expect(TokenKind::LParen);
        let previous_cover = self.in_cover_paren;
        self.in_cover_paren = true;
        // Until `=>` is seen these expressions may become parameter initializers. Keep their
        // temporary registrations transactional by using a disabled child scope; a failed cover
        // remains conservatively unlowered instead of leaking a binding into the parent scope.
        self.push_transform_temp_scope(false);
        let mut items = self.new_vec::<Expression>();
        let mut rest: Option<&'a RestElement<'a>> = None;
        while !self.at(TokenKind::RParen) && !self.at(TokenKind::Eof) {
            if self.at(TokenKind::DotDotDot) {
                let rlo = self.start();
                self.bump();
                let argument = self.parse_binding_pattern();
                rest = Some(self.alloc(RestElement {
                    span: self.span_to(rlo),
                    argument,
                }));
                // TS：rest 参数类型注解 `...args: T[]` 擦除（若为箭头参数）。
                self.ts_type_annotation();
                break;
            }
            let item_lo = self.start();
            parenthesized |= self.at(TokenKind::LParen);
            // 可选标识符参数必须在条件表达式之前识别，否则 `x?: T` 会被当作 `x ? ... : ...`。
            let optional_identifier = self.ts_optional_arrow_parameter_ahead();
            let mut item = if optional_identifier {
                let ident = self.parse_binding_ident();
                Expression::Identifier(self.alloc(ident))
            } else {
                self.with_allow_in(true, |p| p.parse_assignment_expression())
            };
            if optional_identifier
                || (self.ts && self.at(TokenKind::Question) && self.peek().kind == TokenKind::Colon)
            {
                self.bump(); // ?
            }
            // TS：箭头参数类型注解 `(x: T)` 擦除。cover grammar 把参数当表达式解析，
            // 表达式在 `:` 处自然停下，此处消费 `: T`（非空断言 `x!` 已在 tail 处理）。
            let annotation = self.ts_type_annotation();
            typed |= optional_identifier || annotation.is_some();
            self.record_annotation(item.span(), annotation);
            // 类型注解位于绑定与默认值之间：`(x: T = initial) => ...`。表达式 parser
            // 无法跨过已擦除的类型来构造 Assignment，因此在 cover 中补建该节点。
            if self.ts && self.eat(TokenKind::Eq) {
                let previous_cover = self.in_cover_paren;
                self.in_cover_paren = false;
                let right = self.with_allow_in(true, |p| p.parse_assignment_expression());
                self.in_cover_paren = previous_cover;
                item = Expression::Assignment(self.alloc(AssignmentExpression {
                    span: self.span_to(item_lo),
                    operator: AssignmentOperator::Assign,
                    left: item,
                    right,
                }));
            }
            items.push(item);
            if !self.eat(TokenKind::Comma) {
                break;
            }
            trailing_comma = self.at(TokenKind::RParen);
        }
        let source_list = self.source_list_finish(source_list, rest.is_none());
        self.expect(TokenKind::RParen);
        let _ = self.pop_transform_temp_scope();
        self.in_cover_paren = previous_cover;
        CoverParen {
            generic: false,
            typed,
            trailing_comma,
            parenthesized: parenthesized || self.grouped_binding.is_some_and(|pos| pos > open),
            items,
            rest,
            value_reference_mark,
            source_list,
        }
    }

    fn ts_optional_arrow_parameter_ahead(&mut self) -> bool {
        if !self.ts || !self.at_ident_name() || self.peek().kind != TokenKind::Question {
            return false;
        }
        let checkpoint = self.checkpoint();
        self.bump(); // identifier
        self.bump(); // ?
        let is_optional_parameter = matches!(
            self.cur.kind,
            TokenKind::Colon | TokenKind::Comma | TokenKind::RParen | TokenKind::Eq
        );
        self.rewind(checkpoint);
        is_optional_parameter
    }

    /// TS：箭头返回类型注解 `(...): R =>` 擦除。仅当 `)` 后为 `: 类型`（或类型谓词）且紧跟 `=>`
    /// 时才消费；用 checkpoint 试探，避免误吃 `cond ? (x) : y` 里条件表达式的 `:`。
    fn skip_arrow_return_type_if_arrow(&mut self) -> Option<Span> {
        if !self.ts || !self.at(TokenKind::Colon) || self.conditional_colons.contains(&self.start())
        {
            return None;
        }
        let cp = self.checkpoint();
        let lo = self.start();
        self.source_begin(crate::SourceNodeKind::TsTypeAnnotation, lo);
        self.bump(); // :
        self.ts_type_or_predicate();
        self.source_end(self.prev_end);
        // 只有确实是箭头（`=>` 紧随）才提交；否则回退，`:` 交回给条件表达式等。
        if !self.at(TokenKind::Arrow) || self.newline_before() {
            self.rewind(cp);
            None
        } else {
            self.arrow_colon = Some(lo);
            Some(self.span_to(lo))
        }
    }

    fn cover_to_expression(&mut self, lo: u32, cover: CoverParen<'a>) -> Expression<'a> {
        if cover.trailing_comma {
            self.error(self.span_to(lo), "括号表达式末尾不能有逗号");
        }
        if cover.typed {
            self.error(self.span_to(lo), "带类型注解的参数需要箭头");
        }
        if cover.rest.is_some() {
            self.error(self.span_to(lo), "`...` 只能出现在箭头函数参数中");
        }
        let n = cover.items.len();
        if n == 0 {
            self.error(self.span_to(lo), "空的括号表达式");
            return Expression::NullLiteral(self.span_to(lo));
        }
        if n == 1 {
            let expression = cover.items[0];
            if matches!(expression, Expression::Object(_) | Expression::Array(_))
                && self.at(TokenKind::Eq)
            {
                self.error(expression.span(), "解构赋值目标不能带括号");
            }
            if self.in_cover_paren && matches!(expression, Expression::Identifier(_))
                || matches!(
                    expression,
                    Expression::Object(_) | Expression::Array(_) | Expression::Assignment(_)
                )
            {
                self.grouped_targets.push(expression.span());
            }
            if self.ts
                && self.in_cover_paren
                && matches!(
                    expression,
                    Expression::Identifier(_) | Expression::Array(_) | Expression::Object(_)
                )
            {
                self.grouped_binding = Some(lo);
            }
            // Grouping is now unambiguous. Capture member references in the enclosing
            // execution scope only after ruling out arrow parameter initializers.
            if LOWER
                && let Expression::Assignment(a) = expression
                && wake_transform_ecma_env::assignment_needs_temporaries(
                    self.options.transform_features,
                    a.operator,
                    a.left,
                )
                && self.has_scoped_transform_temp_scope()
            {
                return self.lower_assignment(a.span, a.operator, a.left, a.right);
            }
            if has_optional_chain(expression) {
                self.preserve_optional_chain_tail = true;
            }
            return expression;
        }
        let mut expressions = self.new_vec::<Expression>();
        expressions.extend(cover.items.iter().copied());
        Expression::Sequence(self.alloc(SequenceExpression {
            span: self.span_to(lo),
            expressions,
        }))
    }

    fn finish_arrow(
        &mut self,
        lo: u32,
        cover: CoverParen<'a>,
        is_async: bool,
        return_type: Option<Span>,
    ) -> Expression<'a> {
        let value_scope = self.declaration_value_scope_mark();
        let diag_len = self.diagnostics.len();
        if (!self.ts || return_type.is_some()) && cover.parenthesized {
            self.error(self.span_to(lo), "箭头参数不能包含额外的括号");
        }
        self.source_list_parameters(cover.source_list);
        let arrow_span = self.cur.span;
        self.expect(TokenKind::Arrow);
        let mut params = self.new_vec::<Pattern>();
        for e in cover.items.iter() {
            params.push(self.expr_to_pattern(*e));
        }
        if let Some(rest) = cover.rest {
            params.push(Pattern::Rest(rest));
        }
        self.declaration_activate_parameter_bindings(cover.value_reference_mark, params.as_slice());
        if return_type.is_some() {
            self.invalid_arrow_cover = self.diagnostics.len() != diag_len;
        }
        let unambiguous = (cover.rest.is_some()
            || (cover.typed && matches!(cover.items.first(), Some(Expression::Identifier(_)))))
            && !cover.generic;
        let before = self.arrow_colon;
        let expression = self.finish_arrow_body(lo, params, is_async);
        if unambiguous && self.arrow_colon != before && !self.invalid_arrow_cover {
            self.arrow_colon = before;
        }
        if return_type.is_some()
            && let Expression::Arrow(a) = expression
        {
            let mut names = Vec::new();
            for param in &a.params {
                super::stmt::collect_pattern_bindings(param, &mut names);
            }
            let count = names.len();
            let mut names: wake_common::FxHashSet<_> = names.into_iter().collect();
            if names.len() != count {
                self.error(a.span, "箭头函数不能有重复参数");
            }
            if let ArrowBody::Block(block) = &a.body {
                for statement in &block.statements {
                    if let Statement::VariableDeclaration(d) = statement
                        && d.kind != VarKind::Var
                    {
                        for decl in &d.declarations {
                            if let Pattern::Ident(id) = decl.id
                                && !names.insert(id.name)
                            {
                                self.error(id.span, "参数与块级声明重复");
                            }
                        }
                    }
                }
            }
        }
        self.record_annotation(
            expression.span(),
            return_type.map(|s| Span::new(s.lo + 1, s.hi)),
        );
        self.declaration_record_arrow(
            expression.span(),
            Span::new(lo, return_type.map_or(arrow_span.lo, |span| span.lo)),
            return_type.map(|span| Span::new(span.lo + 1, span.hi)),
            is_async,
        );
        self.declaration_restore_value_scope(value_scope);
        expression
    }

    fn finish_single_arrow(&mut self, lo: u32, id: Ident, is_async: bool) -> Expression<'a> {
        let value_scope = self.declaration_value_scope_mark();
        let value_reference_mark = self.declaration_value_reference_mark();
        let arrow_span = self.cur.span;
        self.expect(TokenKind::Arrow);
        let mut params = self.new_vec::<Pattern>();
        params.push(Pattern::Ident(self.alloc(id)));
        self.declaration_activate_parameter_bindings(value_reference_mark, params.as_slice());
        let expression = self.finish_arrow_body(lo, params, is_async);
        self.declaration_record_arrow(
            expression.span(),
            Span::new(lo, arrow_span.lo),
            None,
            is_async,
        );
        self.declaration_restore_value_scope(value_scope);
        expression
    }

    fn finish_arrow_body(
        &mut self,
        lo: u32,
        params: AVec<'a, Pattern<'a>>,
        is_async: bool,
    ) -> Expression<'a> {
        let body_lo = self.cur.span.lo;
        let var_mark = self.hoisted.len();
        let saved_jumps = self.enter_function_jumps();
        let saved_static = self.ctx.env.static_block;
        self.ctx.env.static_block = false;
        let saved_async = self.ctx.in_async;
        let saved_gen = self.ctx.in_generator;
        let saved_top = self.ctx.top_level;
        self.ctx.in_async = is_async;
        self.ctx.in_generator = false;
        self.ctx.top_level = false;

        let body = if self.at(TokenKind::LBrace) {
            ArrowBody::Block(self.parse_function_body_with_transform_temps(!is_async))
        } else {
            // A concise arrow is an independent execution scope even when it occurs while an
            // enclosing parenthesized cover is still being resolved. Clear only the inherited
            // cover flag while parsing its body; the arrow's own parameter cover has already
            // finished and remains conservative through its disabled transactional scope.
            let previous_cover = self.in_cover_paren;
            self.in_cover_paren = false;
            // Keep native async arrows isolated so a
            // temporary can neither be injected into nor leak out of the arrow.
            self.push_transform_temp_scope(!is_async);
            let expression = self.parse_assignment_expression();
            let transform_temps = self.pop_transform_temp_scope();
            self.in_cover_paren = previous_cover;
            if let Some(declaration) = self.transform_temp_declaration(&transform_temps) {
                let span = self.span_to(lo);
                let mut statements = self.new_vec::<Statement>();
                statements.push(declaration);
                statements.push(Statement::Return(self.alloc(ReturnStatement {
                    span,
                    argument: Some(expression),
                })));
                ArrowBody::Block(self.alloc(FunctionBody {
                    span,
                    statements,
                    strict: false,
                }))
            } else {
                ArrowBody::Expression(expression)
            }
        };

        self.check_params(
            self.span_to(lo),
            &params,
            match body {
                ArrowBody::Block(b) => Some(b),
                _ => None,
            },
            true,
            is_async,
            false,
        );
        self.hoisted.truncate(var_mark);
        self.ctx.jumps = saved_jumps;
        self.ctx.env.static_block = saved_static;
        self.ctx.in_async = saved_async;
        self.ctx.in_generator = saved_gen;
        self.ctx.top_level = saved_top;

        let arrow = self.alloc(ArrowFunction {
            span: self.span_to(lo),
            params,
            body,
            is_async,
        });
        self.source_function(
            arrow.span,
            lo,
            Some(Span::new(body_lo, self.prev_end)),
            true,
        );
        Expression::Arrow(arrow)
    }

    /// 把一个表达式重解释为绑定模式（cover grammar 转换）。
    fn expr_to_pattern(&mut self, expr: Expression<'a>) -> Pattern<'a> {
        if self.grouped_targets.contains(&expr.span()) {
            self.error(expr.span(), "绑定目标不能带括号");
        }
        if matches!(expr, Expression::Object(_)) {
            self.accept_object_pattern(expr.span());
        }
        match expr {
            Expression::Identifier(id) => Pattern::Ident(id),
            Expression::Assignment(a) if a.operator == AssignmentOperator::Assign => {
                let left = self.expr_to_pattern(a.left);
                Pattern::Assignment(self.alloc(AssignmentPattern {
                    span: a.span,
                    left,
                    right: a.right,
                }))
            }
            Expression::Array(arr) => {
                let mut elements = self.new_vec::<Option<Pattern>>();
                for (i, el) in arr.elements.iter().enumerate() {
                    if let Some(Expression::Spread(v)) = el
                        && (matches!(v.argument, Expression::Assignment(_))
                            || i + 1 != arr.elements.len()
                            || self
                                .slice(Span::new(v.span.hi, arr.span.hi))
                                .trim_start()
                                .starts_with(','))
                    {
                        self.error(v.span, "剩余元素必须在末尾");
                    }
                    match el {
                        None => elements.push(None),
                        Some(Expression::Spread(s)) => {
                            let argument = self.expr_to_pattern(s.argument);
                            elements.push(Some(Pattern::Rest(self.alloc(RestElement {
                                span: s.span,
                                argument,
                            }))));
                        }
                        Some(e) => elements.push(Some(self.expr_to_pattern(*e))),
                    }
                }
                Pattern::Array(self.alloc(ArrayPattern {
                    span: arr.span,
                    elements,
                }))
            }
            Expression::Object(obj) => {
                let mut properties = self.new_vec::<ObjectPatternProperty>();
                let mut rest = None;
                for m in obj.properties.iter() {
                    match m {
                        ObjectMember::Property(p) => {
                            properties.push(ObjectPatternProperty {
                                span: p.span,
                                key: p.key,
                                value: self.expr_to_pattern(p.value),
                                shorthand: p.shorthand,
                                computed: p.computed,
                            });
                        }
                        ObjectMember::Spread(s) => {
                            if !matches!(s.argument, Expression::Identifier(_))
                                || !self
                                    .slice(Span::new(s.span.hi, obj.span.hi))
                                    .trim_start()
                                    .starts_with('}')
                            {
                                self.error(s.span, "对象剩余绑定无效");
                            }
                            let argument = self.expr_to_pattern(s.argument);
                            rest = Some(self.alloc(RestElement {
                                span: s.span,
                                argument,
                            }));
                        }
                    }
                }
                Pattern::Object(self.alloc(ObjectPattern {
                    span: obj.span,
                    properties,
                    rest,
                }))
            }
            other => {
                // 简单目标（成员表达式等）无法直接作绑定模式；报错并退化为占位。
                self.error(other.span(), "非法的箭头参数 / 绑定目标");
                Pattern::Ident(
                    self.alloc(Ident::new(other.span(), self.interner.intern("__error__"))),
                )
            }
        }
    }

    // ==================================================================
    // 值解码辅助
    // ==================================================================

    fn lexer_number(&mut self, span: Span) -> f64 {
        self.check_number(span, false);
        self.lexer.number_value(span)
    }

    fn intern_string(&mut self, span: Span) -> wake_common::JsAtom {
        if self.ctx.strict && !self.ts && super::early::legacy_escape(self.slice(span)) {
            self.error(span, "严格模式不允许旧式数字转义");
        }
        self.interner.intern_js(self.lexer.string_value(span))
    }

    fn regex_expression(&mut self, span: Span) -> Expression<'a> {
        let s = self.slice(span);
        // s = /pattern/flags
        let last_slash = s.rfind('/').unwrap_or(0);
        if last_slash == 0 || s.contains(['\r', '\n', '\u{2028}', '\u{2029}']) {
            self.error(span, "正则表达式未闭合或包含换行符");
        }
        let pattern = &s[1..last_slash.max(1)];
        let flags = if last_slash < s.len() {
            &s[last_slash + 1..]
        } else {
            ""
        };
        if let Err(err) = oxc_regular_expression::LiteralParser::new(
            &oxc_allocator::Allocator::default(),
            pattern,
            Some(flags),
            Default::default(),
        )
        .parse()
        {
            self.diagnostics.push(
                wake_common::Diagnostic::error(err.to_string())
                    .with_code("WAKE0200")
                    .with_primary(span, "正则表达式错误"),
            );
        }
        wake_transform_ecma_env::regex_expression(
            self.arena,
            self.interner,
            self.options.transform_features,
            span,
            pattern,
            flags,
            || self.env_helper(wake_transform_ecma_env::RuntimeHelper::RegexGroups),
        )
    }

    /// 当前 token 是否是「表达式结束」标记（用于 yield/return 无参数判定）。
    fn at_expression_end(&self) -> bool {
        matches!(
            self.cur.kind,
            TokenKind::TemplateMiddle
                | TokenKind::TemplateTail
                | TokenKind::Semicolon
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::RBrace
                | TokenKind::Comma
                | TokenKind::Colon
                | TokenKind::Eof
        )
    }

    /// 前瞻：get/set/async 后是否直接跟键结束标记（即它们本身是键，而非修饰符）。
    fn peek_is_key_terminator(&mut self) -> bool {
        let kind = self.peek().kind;
        (self.ts && kind == TokenKind::Lt)
            || matches!(
                kind,
                TokenKind::Colon
                    | TokenKind::Comma
                    | TokenKind::RBrace
                    | TokenKind::LParen
                    | TokenKind::Eq
            )
    }
}

#[derive(Clone, Copy)]
enum BinOp {
    Binary(BinaryOperator),
    Logical(LogicalOperator),
}

fn unary_op(kind: TokenKind) -> Option<UnaryOperator> {
    Some(match kind {
        TokenKind::Plus => UnaryOperator::Plus,
        TokenKind::Minus => UnaryOperator::Minus,
        TokenKind::Bang => UnaryOperator::LogicalNot,
        TokenKind::Tilde => UnaryOperator::BitwiseNot,
        TokenKind::Keyword(Keyword::Typeof) => UnaryOperator::Typeof,
        TokenKind::Keyword(Keyword::Void) => UnaryOperator::Void,
        TokenKind::Keyword(Keyword::Delete) => UnaryOperator::Delete,
        _ => return None,
    })
}

fn assignment_op(kind: TokenKind) -> Option<AssignmentOperator> {
    use AssignmentOperator as A;
    Some(match kind {
        TokenKind::Eq => A::Assign,
        TokenKind::PlusEq => A::Add,
        TokenKind::MinusEq => A::Sub,
        TokenKind::StarEq => A::Mul,
        TokenKind::SlashEq => A::Div,
        TokenKind::PercentEq => A::Rem,
        TokenKind::StarStarEq => A::Exp,
        TokenKind::ShlEq => A::Shl,
        TokenKind::ShrEq => A::Shr,
        TokenKind::UshrEq => A::Ushr,
        TokenKind::AmpEq => A::BitAnd,
        TokenKind::PipeEq => A::BitOr,
        TokenKind::CaretEq => A::BitXor,
        TokenKind::AmpAmpEq => A::And,
        TokenKind::PipePipeEq => A::Or,
        TokenKind::QuestionQuestionEq => A::Coalesce,
        _ => return None,
    })
}

fn is_ident_name_kind(kind: TokenKind) -> bool {
    match kind {
        TokenKind::Ident => true,
        TokenKind::Keyword(kw) => !kw.is_reserved(),
        _ => false,
    }
}
