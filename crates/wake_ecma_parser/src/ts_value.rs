//! Parse TypeScript value declarations, retaining source and declaration facts.
use wake_ecma_ast::*;
use wake_ecma_lexer::{Keyword, TokenKind};
use wake_transform::SyntaxTransform;
use wake_transform_typescript::TypeScript;

use crate::{DeclarationItemKind, Parser};

impl<'a, 'src, const LOWER: bool> Parser<'a, 'src, LOWER> {
    pub(crate) fn check_erasable(&mut self, span: wake_common::Span) {
        if self.ts_transform.erasable_only {
            self.diagnostics.push(
                wake_common::Diagnostic::error(
                    "This syntax is not allowed when 'erasableSyntaxOnly' is enabled.",
                )
                .with_code("TS1294")
                .with_primary(span, "non-erasable syntax"),
            );
        }
    }

    pub(crate) fn typescript(&self) -> TypeScript<'a, 'src> {
        TypeScript::new(self.arena, self.interner)
    }
    /// 解析 `enum E { .. }`（`const` 已由调用方消费；当前 token 为 `enum`）。
    pub(crate) fn parse_enum(&mut self, lo: u32) -> Statement<'a> {
        self.source_begin(SourceNodeKind::TsEnum, lo);
        let is_const = self.start() != lo;
        self.bump(); // enum
        let name = if self.at_ident_name() {
            self.parse_binding_ident()
        } else {
            self.error_expected("枚举名");
            Ident::new(self.cur.span, self.interner.intern("__enum__"))
        };
        self.ts_bindings
            .insert(lo, (name.name, super::early::TsBinding::Enum(is_const)));
        self.source_type_declaration_name(name.span, name.name, false);
        self.check_erasable(name.span);
        let source_list = self.source_list_start(SourceListKind::Enum);
        self.expect(TokenKind::LBrace);

        self.has_namespace = true;
        let mut value = self.typescript().enumeration(name);

        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            // 成员名：标识符名 或 字符串。
            let member_atom = if self.at(TokenKind::Str) {
                let a = self
                    .interner
                    .intern_js(self.lexer.string_value(self.cur.span));
                self.bump();
                a
            } else {
                let id = self.parse_ident_name();
                self.source_identifier(
                    id.span,
                    id.name,
                    wake_ecma_ast::SourceIdentifierRole::EnumMemberBinding,
                );
                self.interner.intern_js_from_atom(id.name)
            };

            let init = self
                .eat(TokenKind::Eq)
                .then(|| self.parse_assignment_expression());
            value.member(member_atom, init);
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.source_list_finish(source_list, true);
        self.expect(TokenKind::RBrace);

        let decl_span = self.span_to(lo);
        self.declaration_record_source_item(DeclarationItemKind::Enum, decl_span, Some(name.span));
        self.source_end(self.prev_end);
        value.lower(decl_span)
    }

    /// 解析 `namespace N { .. }` / `module N { .. }` → `var N = function (N) { ..; return N; }(N || (N = {}))`。
    ///
    /// `export` 成员改写为 `N.name = name`（同时保留局部声明，供内部引用）；非导出成员保持局部。
    /// 点分名 `A.B.C` 展开为嵌套 IIFE（成员挂最内层段）；`||` 初始化式支持跨声明合并。
    /// 字符串模块名（ambient `module "x" {}`）→ 擦除。
    pub(crate) fn parse_namespace(&mut self, lo: u32) -> Statement<'a> {
        let dependency_mark = self.dependencies.len();
        if self.strict_namespaces
            && self.at_contextual("module")
            && self.peek().kind != TokenKind::Str
        {
            self.error(
                self.cur.span,
                "module 声明需要字符串名称，标识符请使用 namespace",
            );
        }
        let kind = if self.peek().kind == TokenKind::Str {
            SourceNodeKind::TsAmbientModule
        } else {
            SourceNodeKind::TsNamespace
        };
        self.source_begin(kind, lo);
        let source_namespace = self.source_namespace_begin();
        let statement = self.parse_namespace_inner(lo, source_namespace);
        self.source_namespace_end(source_namespace);
        self.source_end(self.prev_end);
        if kind == SourceNodeKind::TsAmbientModule && !self.declaration_is_collecting() {
            self.dependencies.truncate(dependency_mark);
        }
        statement
    }

    pub(super) fn check_ambient_lexical(
        &mut self,
        statement: Statement,
        names: &mut wake_common::FxHashSet<wake_common::Atom>,
    ) {
        if let Statement::VariableDeclaration(declaration) = statement
            && declaration.kind != VarKind::Var
        {
            for d in &declaration.declarations {
                if let Pattern::Ident(id) = d.id
                    && !names.insert(id.name)
                {
                    self.error(id.span, "环境模块中的块级声明重复");
                }
            }
        }
    }

    fn parse_namespace_inner(&mut self, lo: u32, source_namespace: Option<usize>) -> Statement<'a> {
        self.bump();
        if self.newline_before() {
            self.error(self.cur.span, "命名空间名不能换行");
        } // namespace / module
        let declaration_item_mark = self.declaration_item_mark();

        // ambient 模块 `module "x" { .. }` → 擦除。
        if self.at(TokenKind::Str) {
            let module_span = self.cur.span;
            self.bump();
            self.source_namespace_header(source_namespace, &[], Some(module_span));
            if self.at(TokenKind::LBrace) {
                self.bump(); // {
                let mut lexical = Default::default();
                while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
                    let before = self.cur.span.lo;
                    let statement =
                        if self.at_contextual("global") && self.peek().kind == TokenKind::LBrace {
                            self.parse_ambient_item(before, &mut lexical)
                        } else {
                            self.parse_statement()
                        };
                    self.check_ambient_lexical(statement, &mut lexical);
                    self.declaration_record_declared_statement(statement);
                    if self.cur.span.lo == before && !self.at(TokenKind::RBrace) {
                        self.bump();
                    }
                }
                self.expect(TokenKind::RBrace);
            }
            let span = self.span_to(lo);
            self.declaration_discard_items_since(declaration_item_mark);
            self.declaration_record_source_item(DeclarationItemKind::Namespace, span, None);
            return Statement::Empty(span);
        }

        let name = if self.at_ident_name() {
            self.parse_binding_ident()
        } else {
            self.error_expected("命名空间名");
            Ident::new(self.cur.span, self.interner.intern("__ns__"))
        };
        // 点分名 `A.B.C` → 逐段收集，最终展开为嵌套 IIFE（对齐 tsc）。
        if self.interner.with_resolved(name.name, |s| {
            matches!(s, "public" | "private" | "protected")
        }) {
            self.error(name.span, "命名空间名不能是保留字");
        }
        let mut segments: Vec<Ident> = vec![name];
        while self.at(TokenKind::Dot) {
            self.bump();
            if self.at_ident_name() {
                segments.push(self.parse_binding_ident());
            } else {
                break;
            }
        }
        self.source_namespace_header(source_namespace, &segments, None);
        self.has_namespace = true;
        let mut namespace = self.typescript().namespace(segments);
        let mut members = vec![];
        self.expect(TokenKind::LBrace);
        while !self.at(TokenKind::RBrace) && !self.at(TokenKind::Eof) {
            let before = self.cur.span.lo;
            if self.strict_namespaces
                && !self.ctx.ambient
                && self.at_keyword(Keyword::Export)
                && self.peek().kind == TokenKind::LBrace
            {
                self.error(self.cur.span, "命名空间中请直接导出声明");
            }
            let invalid = self.at_keyword(Keyword::Export)
                && matches!(
                    self.peek().kind,
                    TokenKind::Eq | TokenKind::Keyword(Keyword::Default | Keyword::As)
                );
            let saved_async = self.ctx.in_async;
            self.ctx.in_async = false;
            let s = self.parse_statement();
            self.ctx.in_async = saved_async;
            if invalid
                || matches!(
                    s,
                    Statement::Import(_) | Statement::ExportAll(_) | Statement::ExportDefault(_)
                )
                || matches!(s,Statement::ExportNamed(e) if e.source.is_some())
            {
                self.error(s.span(), "命名空间不允许外部模块导入或导出");
            }
            self.declaration_record_declared_statement(s);
            members.push(s);
            if self.cur.span.lo == before && !self.at(TokenKind::RBrace) {
                self.bump();
            }
        }
        self.expect(TokenKind::RBrace);
        self.declaration_discard_items_since(declaration_item_mark);

        self.typescript().merge_namespaces(&mut members);
        namespace.avoid_shadowing(&members, || self.fresh_transform_atom());
        for member in members {
            namespace.member(member);
        }
        let span = self.span_to(lo);
        self.declaration_record_source_item(DeclarationItemKind::Namespace, span, Some(name.span));
        if !namespace.has_runtime_members() {
            self.empty_namespaces.push((lo, name.name));
        }
        if !namespace.has_runtime_members() && self.ts_transform.erasable_only {
            self.erased_names.push(name.name);
            return Statement::Empty(span);
        }
        if self.ts_transform.erasable_only {
            self.check_erasable(name.span);
        }
        namespace.lower(span)
    }
}

impl<'a, 'src, const LOWER: bool> Parser<'a, 'src, LOWER> {
    // TS can re-export types before their declaration. Resolve local names
    // only after parsing the module, retaining merged value declarations.
    pub(super) fn finish_type_exports(&mut self, stmts: &mut [Statement<'a>]) {
        let mut values = wake_common::FxHashSet::default();
        for &stmt in stmts.iter() {
            let decl = if let Statement::ExportNamed(e) = stmt {
                e.declaration.unwrap_or(stmt)
            } else {
                stmt
            };
            match decl {
                Statement::VariableDeclaration(d) => {
                    for v in &d.declarations {
                        if let Pattern::Ident(id) = v.id {
                            values.insert(id.name);
                        } else {
                            let mut names = vec![];
                            super::stmt::collect_pattern_bindings(&v.id, &mut names);
                            values.extend(names);
                        }
                    }
                }
                Statement::FunctionDeclaration(f) => values.extend(f.id.map(|id| id.name)),
                Statement::ClassDeclaration(c) => values.extend(c.id.map(|id| id.name)),
                _ => {}
            }
        }
        for stmt in stmts.iter_mut() {
            if let Statement::Import(d) = stmt {
                let binding = super::stmt::import_specifier_local_binding;
                if d.specifiers
                    .iter()
                    .any(|spec| values.contains(&binding(spec)))
                {
                    let mut specifiers = self.new_vec();
                    specifiers.extend(
                        d.specifiers
                            .iter()
                            .copied()
                            .filter(|spec| !values.contains(&binding(spec))),
                    );
                    *stmt = Statement::Import(self.alloc(ImportDeclaration {
                        span: d.span,
                        specifiers,
                        source: d.source,
                        attributes: d.attributes,
                    }));
                }
            }
        }
        let type_imports: wake_common::FxHashSet<_> = self.type_imports.iter().copied().collect();
        if self.erased_names.is_empty() && self.closed_imports.is_empty() {
            return;
        }
        for stmt in stmts.iter() {
            if let Statement::Import(d) = stmt {
                for spec in &d.specifiers {
                    let name = super::stmt::import_specifier_local_binding(spec);
                    if type_imports.contains(&name) {
                        self.error(d.span, "类型导入与值导入重名");
                    }
                    values.insert(name);
                }
            }
        }
        let erased: wake_common::FxHashSet<_> = self.erased_names.iter().copied().collect();
        for stmt in stmts {
            if let Statement::ExportNamed(d) = stmt
                && d.source.is_none()
                && !d.specifiers.is_empty()
            {
                for spec in &d.specifiers {
                    if let ModuleExportName::Ident(id) = spec.local
                        && !values.contains(&id.name)
                        && !erased.contains(&id.name)
                        && self.closed_imports.contains(&id.name)
                    {
                        self.error(id.span, "导出不能引用其他模块内的导入");
                    }
                }
                let keep = |spec: &ExportSpecifier| !matches!(spec.local,ModuleExportName::Ident(id) if erased.contains(&id.name)&&!values.contains(&id.name));
                if !d.specifiers.iter().all(keep) {
                    let mut specifiers = self.new_vec();
                    for &spec in &d.specifiers {
                        if keep(&spec) {
                            specifiers.push(spec);
                        } else if self.script.is_some_and(|s| !s.no_check)
                            && let ModuleExportName::Ident(local) = spec.local
                        {
                            self.annotations.push(TypeFact::TypeExport {
                                implicit: Some(spec.span),
                                request: None,
                                local: local.name,
                                exported: match spec.exported {
                                    ModuleExportName::Ident(id) => id.name,
                                    ModuleExportName::String(name) => name,
                                },
                            });
                        }
                    }
                    *stmt = Statement::ExportNamed(self.alloc(ExportNamedDeclaration {
                        span: d.span,
                        specifiers,
                        declaration: None,
                        source: None,
                        attributes: None,
                    }));
                }
            }
        }
    }
}
