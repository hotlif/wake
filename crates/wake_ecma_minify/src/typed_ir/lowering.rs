use super::{
    ArrowBodyKind, ChildRole, ClassContext, Edge, ExportDefaultValueKind, ForInitializerKind,
    ForLeftKind, FunctionContext, ImportSpecifierKind, IrList, IrModuleName, IrName, IrNode,
    IrNodeData, IrOrigin, IrPropertyKey, IrSymbol, ListId, ModuleNameKind, NameId, NameRole,
    NameSyntax, NodeId, ParentLink, PropertyKeyKind, TypedExpressionOwner, TypedIrError,
    TypedLoweringPlan, TypedProgram, error, is_presemantic_inert_export_const,
};
use std::sync::Arc;
use wake_common::{Atom, FxHashMap, Interner, JsAtom, Span};
use wake_ecma_ast::{
    ArrowBody, AssignmentOperator, Class, ClassMember, ExportDefaultKind, Expression, ForInit,
    ForLeft, Function, Ident, ImportAttributeKey, ImportAttributes, ImportSpecifier,
    MemberProperty, ModuleExportName, ObjectMember, Pattern, Program, PropertyKey, PropertyKind,
    Statement,
};
use wake_ecma_semantic::{SemanticModel, SymbolId};
use wake_transform::Transform;
use wake_transform_aot_dom::AotDom;

/// Lower one parser-validated expression into a lifetime-independent owner.
///
/// The caller retains responsibility for rejecting parser diagnostics before extracting the
/// expression. The returned owner contains no AST, arena or interner reference.
pub fn lower_expression_owner(
    expression: &Expression<'_>,
    interner: &Interner,
    semantic: Option<&SemanticModel>,
) -> Result<TypedExpressionOwner, TypedIrError> {
    let mut lowerer = Lowerer::new(interner, semantic, Default::default());
    let root = lowerer.expression(expression, NameRole::Reference);
    lowerer.ir.root = root;
    lowerer.ir.validate_root(false)?;
    Ok(TypedExpressionOwner {
        root,
        ir: Arc::new(lowerer.ir),
        fingerprint: Default::default(),
    })
}

impl TypedProgram {
    /// Analyze bindings and immediately lower one parser-owned program into the owned typed IR.
    ///
    /// This is the normal construction path for optimization. Neither the semantic model nor the
    /// parser AST is retained after lowering; callers also cannot accidentally request an
    /// optimizer input without stable [`SymbolId`] identities.
    pub fn lower_analyzed(
        program: &Program<'_>,
        interner: &Interner,
    ) -> Result<Self, TypedIrError> {
        let semantic = wake_ecma_semantic::analyze(program, interner);
        Self::lower(program, interner, Some(&semantic))
    }

    /// Exhaustively lower one parser/lowering AST. No reference to `program` survives this call.
    pub fn lower(
        program: &Program<'_>,
        interner: &Interner,
        semantic: Option<&SemanticModel>,
    ) -> Result<Self, TypedIrError> {
        Self::lower_with_plan(program, interner, semantic, &TypedLoweringPlan::default())
    }

    /// Reserve the import sentinels and their argument lists alongside the
    /// original syntax. Limit the hint, not the accepted program size.
    pub(crate) fn lower_effects(
        program: &Program<'_>,
        interner: &Interner,
        imports: usize,
        arguments: usize,
    ) -> Result<Self, TypedIrError> {
        let count = program.body.len().min(128);
        let imports = imports.min(count);
        // Include the original import and its synthetic request. Each
        // direct member call adds six nodes plus its literal arguments.
        // Cap the estimate at the old 128-statement arena budget.
        let calls = count - imports;
        let mut lowerer = Lowerer::new(interner, None, Default::default());
        let nodes = imports * 7 + calls * 6 + arguments.min(1024);
        lowerer.ir.nodes.reserve_exact(1 + nodes.min(128 * 8));
        lowerer.ir.lists.reserve_exact(1 + imports * 2 + calls);
        lowerer.ir.names.reserve_exact(imports + calls * 2);
        // The caller proved this body contains only bare imports and
        // simple calls. No export elision or AOT helper filtering is possible.
        let body = program
            .body
            .iter()
            .map(|stmt| lowerer.statement(stmt))
            .collect();
        lowerer.ir.root = lowerer.finish_program(program, body);
        lowerer.ir.validate()?;
        Ok(lowerer.ir)
    }

    /// Lower one program while honoring parser-semantic work-elision decisions owned by the
    /// optimizer adapter. This is crate-private because callers without the matching semantic
    /// proof must use [`Self::lower`].
    pub(crate) fn lower_with_plan(
        program: &Program<'_>,
        interner: &Interner,
        semantic: Option<&SemanticModel>,
        plan: &TypedLoweringPlan,
    ) -> Result<Self, TypedIrError> {
        let aot = semantic.map_or_else(Default::default, |semantic| {
            AotDom {
                semantic,
                linked: plan.aot_imports.bindings(),
                bundled_commonjs: plan.bundled_commonjs,
            }
            .transform(program, interner)
        });
        let mut lowerer = Lowerer::new(interner, semantic, aot);
        if let Some((span, message)) = lowerer.aot.diagnostic {
            return Err(error(
                None,
                format!("AOT DOM at {}..{}: {message}", span.lo, span.hi),
            ));
        }
        for (span, name, kind) in lowerer.aot.take_bindings() {
            let symbol = lowerer.ir.allocate_symbol(name.clone(), kind)?;
            lowerer.fields.insert(span, (name, symbol));
        }
        let root = lowerer.lower_program(program, plan);
        lowerer.ir.root = root;
        lowerer.ir.validate()?;
        Ok(lowerer.ir)
    }
}

fn owned_symbols(
    interner: &Interner,
    semantic: Option<&SemanticModel>,
    resolver: &mut NameResolver,
) -> Vec<IrSymbol> {
    semantic.map_or_else(Vec::new, |semantic| {
        semantic
            .symbols
            .iter()
            .map(|symbol| {
                let original_name = resolver.spelling(interner, symbol.name);
                IrSymbol {
                    emitted_name: original_name.clone(),
                    original_name,
                    decl_kind: symbol.decl_kind,
                }
            })
            .collect()
    })
}

#[derive(Default)]
struct NameResolver {
    // All semantic records and parser identifiers belong to this one interner.
    // Only the owned IR needs strings. These temporary keys never leave lowering.
    bindings: FxHashMap<(Span, Atom), Option<SymbolId>>,
    references: FxHashMap<(Span, Atom), Option<SymbolId>>,
    spellings: FxHashMap<Atom, Arc<str>>,
}

// Reuse only the backing storage. Atom IDs are interner-local, so no
// spelling may survive a lowering, even on a worker serving multiple builds.
thread_local! {
    static SPELLINGS: std::cell::Cell<Option<FxHashMap<Atom, Arc<str>>>> =
        const { std::cell::Cell::new(None) };
}

impl Drop for NameResolver {
    fn drop(&mut self) {
        if self.spellings.capacity() <= 256 {
            self.spellings.clear();
            SPELLINGS.set(Some(std::mem::take(&mut self.spellings)));
        }
    }
}

impl NameResolver {
    // Keep ownership local to this lowering. Occurrences and optimized copies
    // share only immutable text, never IDs, renames or a reference to the interner.
    fn spelling(&mut self, interner: &Interner, atom: Atom) -> Arc<str> {
        self.spellings
            .entry(atom)
            .or_insert_with(|| interner.with_resolved(atom, |text| Arc::from(text)))
            .clone()
    }

    fn new(semantic: Option<&SemanticModel>) -> Self {
        let mut resolver = Self::default();
        resolver.spellings = SPELLINGS.take().unwrap_or_default();
        let Some(semantic) = semantic else {
            return resolver;
        };
        resolver
            .bindings
            .reserve(semantic.binding_occurrences.len());
        resolver.references.reserve(semantic.references.len());
        resolver.spellings.reserve(semantic.symbols.len());
        for occurrence in &semantic.binding_occurrences {
            insert_symbol(
                &mut resolver.bindings,
                occurrence.span,
                occurrence.name,
                occurrence.symbol,
            );
        }
        for reference in &semantic.references {
            let Some(symbol) = reference.resolved else {
                continue;
            };
            insert_symbol(
                &mut resolver.references,
                reference.span,
                reference.name,
                symbol,
            );
        }
        resolver
    }

    fn resolve(&self, span: Span, atom: Atom, role: NameRole) -> Option<SymbolId> {
        if span.is_dummy() {
            return None;
        }
        let table = match role {
            NameRole::Binding
            | NameRole::FunctionName
            | NameRole::ClassName
            | NameRole::ImportBinding => &self.bindings,
            NameRole::Reference | NameRole::AssignmentTarget | NameRole::ExportLocal => {
                &self.references
            }
            NameRole::Property
            | NameRole::PrivateProperty
            | NameRole::LabelDeclaration
            | NameRole::LabelReference
            | NameRole::ImportName
            | NameRole::ModuleSpecifier
            | NameRole::ExportedName
            | NameRole::AttributeKey
            | NameRole::MetaKeyword
            | NameRole::MetaProperty => return None,
        };
        table.get(&(span, atom)).copied().flatten()
    }
}

fn insert_symbol(
    table: &mut FxHashMap<(Span, Atom), Option<SymbolId>>,
    span: Span,
    atom: Atom,
    symbol: SymbolId,
) {
    if span.is_dummy() {
        return;
    }
    table
        .entry((span, atom))
        .and_modify(|candidate| {
            if *candidate != Some(symbol) {
                *candidate = None;
            }
        })
        .or_insert(Some(symbol));
}

struct Lowerer<'i> {
    ir: TypedProgram,
    interner: &'i Interner,
    resolver: NameResolver,
    aot: wake_transform_aot_dom::Plan<'i>,
    fields: wake_common::FxHashMap<Span, (String, SymbolId)>,
    rest_declarations: Vec<NodeId>,
}

impl<'i> Lowerer<'i> {
    fn new(
        interner: &'i Interner,
        semantic: Option<&SemanticModel>,
        aot: wake_transform_aot_dom::Plan<'i>,
    ) -> Self {
        let mut resolver = NameResolver::new(semantic);
        // Use occurrence counts as a bounded initial size. A large program may
        // still lose almost all its statements to pre-lowering export elision.
        let occurrences = semantic.map_or(0, |model| {
            model
                .binding_occurrences
                .len()
                .saturating_add(model.references.len())
                .min(128)
        });
        Self {
            ir: TypedProgram {
                root: NodeId(0),
                nodes: Vec::with_capacity(occurrences * 4),
                lists: Vec::with_capacity(occurrences),
                names: Vec::with_capacity(occurrences),
                symbols: owned_symbols(interner, semantic, &mut resolver),
                revision: 0,
            },
            interner,
            resolver,
            aot,
            fields: Default::default(),
            rest_declarations: Vec::new(),
        }
    }

    fn next_node(&self) -> NodeId {
        NodeId(u32::try_from(self.ir.nodes.len()).expect("typed IR node arena exceeds u32::MAX"))
    }

    fn list_for(&mut self, parent: NodeId, role: ChildRole, items: Vec<NodeId>) -> ListId {
        let id = ListId(
            u32::try_from(self.ir.lists.len()).expect("typed IR list arena exceeds u32::MAX"),
        );
        self.ir.lists.push(IrList {
            id,
            parent,
            role,
            items,
        });
        id
    }

    fn finish(&mut self, span: Span, data: IrNodeData) -> NodeId {
        self.finish_with_origin(IrOrigin::from_parser_span(span), data)
    }

    fn finish_with_origin(&mut self, origin: IrOrigin, data: IrNodeData) -> NodeId {
        let id = self.next_node();
        // Children and lists already exist. Install the backlinks while the
        // payload can still be borrowed independently of the node arena.
        data.for_each_edge(|edge| match edge {
            Edge::Child(role, child) => {
                let record = &mut self.ir.nodes[child.index()];
                debug_assert!(record.parent.is_none());
                record.parent = Some(ParentLink {
                    parent: id,
                    role,
                    list: None,
                });
            }
            Edge::List(role, list) => {
                let list_record = &self.ir.lists[list.index()];
                debug_assert_eq!(list_record.parent, id);
                debug_assert_eq!(list_record.role, role);
                for &child in &list_record.items {
                    let record = &mut self.ir.nodes[child.index()];
                    debug_assert!(record.parent.is_none());
                    record.parent = Some(ParentLink {
                        parent: id,
                        role,
                        list: Some(list),
                    });
                }
            }
        });
        // Expression statements start unmarked and have a single owner.
        // Only these two kinds of statement lists can introduce directives.
        match data {
            IrNodeData::Program { body, .. } => self.ir.mark_directive_prefix(body),
            IrNodeData::FunctionBody { statements, .. } => {
                self.ir.mark_directive_prefix(statements)
            }
            _ => {}
        }
        self.ir.nodes.push(IrNode {
            id,
            parent: None,
            origin,
            data,
            tombstone: false,
        });
        id
    }

    fn name_text(
        &mut self,
        spelling: String,
        span: Span,
        role: NameRole,
        syntax: NameSyntax,
    ) -> NodeId {
        let symbol = self
            .interner
            .lookup(&spelling)
            .and_then(|atom| self.resolver.resolve(span, atom, role));
        self.push_name(
            spelling.into(),
            symbol,
            role,
            syntax,
            IrOrigin::from_parser_span(span),
        )
    }

    fn atom_name(
        &mut self,
        atom: Atom,
        span: Span,
        role: NameRole,
        syntax: NameSyntax,
        origin: IrOrigin,
    ) -> NodeId {
        let symbol = self.resolver.resolve(span, atom, role);
        let spelling = self.resolver.spelling(self.interner, atom);
        self.push_name(spelling, symbol, role, syntax, origin)
    }

    fn push_name(
        &mut self,
        spelling: Arc<str>,
        symbol: Option<SymbolId>,
        role: NameRole,
        syntax: NameSyntax,
        origin: IrOrigin,
    ) -> NodeId {
        let name = NameId(
            u32::try_from(self.ir.names.len()).expect("typed IR name arena exceeds u32::MAX"),
        );
        self.ir.names.push(IrName {
            original: spelling.clone(),
            emitted: spelling,
            role,
            syntax,
            symbol,
        });
        self.finish_with_origin(origin, IrNodeData::Name { name })
    }

    fn ident(&mut self, ident: Ident, role: NameRole) -> NodeId {
        let syntax = if role == NameRole::PrivateProperty {
            NameSyntax::PrivateIdentifier
        } else {
            NameSyntax::Identifier
        };
        self.atom_name(
            ident.name,
            ident.span,
            role,
            syntax,
            IrOrigin::from_parser_span(ident.span),
        )
    }

    fn module_source(&mut self, source: JsAtom, span: Span) -> NodeId {
        self.finish_with_origin(
            IrOrigin::parser_derived(span),
            IrNodeData::StringLiteral {
                value: self.interner.resolve_js(source),
            },
        )
    }

    fn lower_program(&mut self, program: &Program<'_>, plan: &TypedLoweringPlan) -> NodeId {
        let unused = self.aot.unused_helpers();
        let mut body: Vec<_> = program
            .body
            .iter()
            .enumerate()
            .filter(|(_, statement)| {
                // A hook-only module may end up needing no runtime helper.
                !matches!(statement, Statement::Import(import) if import.span.is_dummy() && import.specifiers.iter().all(|s|matches!(s,ImportSpecifier::Named{local,..} if unused.contains(&Some(local.name)))))
            })
            .map(|(ordinal, statement)| {
                let is_export_function = matches!(
                    statement,
                    Statement::ExportNamed(declaration)
                        if declaration.specifiers.is_empty()
                            && declaration.source.is_none()
                            && declaration.attributes.is_none()
                            && matches!(
                            declaration.declaration,
                            Some(Statement::FunctionDeclaration(_))
                        )
                ) || matches!(
                    statement,
                    Statement::ExportDefault(declaration)
                        if matches!(declaration.declaration, ExportDefaultKind::Function(_))
                );
                let is_inert_export_const = matches!(
                    statement,
                    Statement::ExportNamed(export)
                        if export.specifiers.is_empty()
                            && export.source.is_none()
                            && export.attributes.is_none()
                            && !export.span.is_dummy()
                            && matches!(
                                export.declaration,
                                Some(Statement::VariableDeclaration(declaration))
                                    if is_presemantic_inert_export_const(declaration)
                            )
                );
                if (plan.elides_top_level_export_function(ordinal) && is_export_function)
                    || (plan.elides_top_level_export_const(ordinal) && is_inert_export_const)
                {
                    self.empty_export(statement.span())
                } else {
                    self.statement(statement)
                }
            })
            .collect();
        // Only emit helpers reached by retained statements. Function declarations
        // are hoisted even when a component is invoked before its source definition.
        body.append(&mut self.rest_declarations);
        self.finish_program(program, body)
    }

    fn finish_program(&mut self, program: &Program<'_>, body: Vec<NodeId>) -> NodeId {
        let parent = self.next_node();
        let body = self.list_for(parent, ChildRole::ProgramBody, body);
        self.finish(
            program.span,
            IrNodeData::Program {
                source_type: program.source_type,
                strict: program.strict,
                spread_helper: program
                    .spread_helper
                    .map(|atom| self.interner.resolve(atom)),
                object_spread_helper: program
                    .object_spread_helper
                    .map(|atom| self.interner.resolve(atom)),
                for_of_helper: program
                    .for_of_helper
                    .map(|atom| self.interner.resolve(atom)),
                body,
            },
        )
    }

    /// Keep an ESM marker at the original source origin when a proven dead, pure export
    /// declaration does not need to enter the owned arena. Bundled CommonJS planning uses this
    /// marker to retain the module's ESM identity (`__esModule`) even though the declaration
    /// itself is absent.
    fn empty_export(&mut self, span: Span) -> NodeId {
        let parent = self.next_node();
        let specifiers = self.list_for(parent, ChildRole::ExportSpecifiers, Vec::new());
        self.finish(
            span,
            IrNodeData::ExportNamedDeclaration {
                declaration: None,
                specifiers,
                source: None,
                attributes: None,
            },
        )
    }

    fn statement(&mut self, statement: &Statement<'_>) -> NodeId {
        match statement {
            Statement::VariableDeclaration(d)
                if !self.aot.elided.is_empty()
                    && d.declarations
                        .iter()
                        .all(|v| self.aot.elided.contains(&v.span)) =>
            {
                self.finish(d.span, IrNodeData::EmptyStatement)
            }
            Statement::VariableDeclaration(declaration) => self.variable_declaration(declaration),
            Statement::FunctionDeclaration(function) => {
                self.function(function, FunctionContext::Declaration)
            }
            Statement::ClassDeclaration(class) => self.class(class, ClassContext::Declaration),
            Statement::Block(block) => {
                let body = block.body.iter().map(|item| self.statement(item)).collect();
                let parent = self.next_node();
                let body = self.list_for(parent, ChildRole::BlockBody, body);
                self.finish(block.span, IrNodeData::Block { body })
            }
            Statement::Empty(span) => self.finish(*span, IrNodeData::EmptyStatement),
            Statement::Debugger(span) => self.finish(*span, IrNodeData::DebuggerStatement),
            Statement::Expression(expression) => {
                let value = self.expression(&expression.expression, NameRole::Reference);
                self.finish(
                    expression.span,
                    IrNodeData::ExpressionStatement {
                        expression: value,
                        directive: false,
                    },
                )
            }
            Statement::If(statement) => {
                let test = self.expression(&statement.test, NameRole::Reference);
                let consequent = self.statement(&statement.consequent);
                let alternate = statement
                    .alternate
                    .as_ref()
                    .map(|alternate| self.statement(alternate));
                self.finish(
                    statement.span,
                    IrNodeData::IfStatement {
                        test,
                        consequent,
                        alternate,
                    },
                )
            }
            Statement::For(statement) => {
                let (initializer, initializer_kind) = match statement.init {
                    Some(ForInit::Variable(declaration)) => (
                        Some(self.variable_declaration(declaration)),
                        Some(ForInitializerKind::Variable),
                    ),
                    Some(ForInit::Expression(expression)) => (
                        Some(self.expression(&expression, NameRole::Reference)),
                        Some(ForInitializerKind::Expression),
                    ),
                    None => (None, None),
                };
                let test = statement
                    .test
                    .as_ref()
                    .map(|expression| self.expression(expression, NameRole::Reference));
                let update = statement
                    .update
                    .as_ref()
                    .map(|expression| self.expression(expression, NameRole::Reference));
                let body = self.statement(&statement.body);
                self.finish(
                    statement.span,
                    IrNodeData::ForStatement {
                        initializer,
                        initializer_kind,
                        test,
                        update,
                        body,
                    },
                )
            }
            Statement::ForIn(statement) => {
                let (left, left_kind) = self.for_left(statement.left);
                let right = self.expression(&statement.right, NameRole::Reference);
                let body = self.statement(&statement.body);
                self.finish(
                    statement.span,
                    IrNodeData::ForInStatement {
                        left,
                        left_kind,
                        right,
                        body,
                    },
                )
            }
            Statement::ForOf(statement) => {
                let (left, left_kind) = self.for_left(statement.left);
                let right = self.expression(&statement.right, NameRole::Reference);
                let body = self.statement(&statement.body);
                self.finish(
                    statement.span,
                    IrNodeData::ForOfStatement {
                        left,
                        left_kind,
                        right,
                        body,
                        is_await: statement.is_await,
                    },
                )
            }
            Statement::While(statement) => {
                let test = self.expression(&statement.test, NameRole::Reference);
                let body = self.statement(&statement.body);
                self.finish(statement.span, IrNodeData::WhileStatement { test, body })
            }
            Statement::DoWhile(statement) => {
                let body = self.statement(&statement.body);
                let test = self.expression(&statement.test, NameRole::Reference);
                self.finish(statement.span, IrNodeData::DoWhileStatement { body, test })
            }
            Statement::Switch(statement) => {
                let discriminant = self.expression(&statement.discriminant, NameRole::Reference);
                let cases = statement
                    .cases
                    .iter()
                    .map(|case| {
                        let test = case
                            .test
                            .as_ref()
                            .map(|test| self.expression(test, NameRole::Reference));
                        let consequent = case
                            .consequent
                            .iter()
                            .map(|item| self.statement(item))
                            .collect();
                        let parent = self.next_node();
                        let consequent =
                            self.list_for(parent, ChildRole::SwitchCaseBody, consequent);
                        self.finish(case.span, IrNodeData::SwitchCase { test, consequent })
                    })
                    .collect();
                let parent = self.next_node();
                let cases = self.list_for(parent, ChildRole::SwitchCases, cases);
                self.finish(
                    statement.span,
                    IrNodeData::SwitchStatement {
                        discriminant,
                        cases,
                    },
                )
            }
            Statement::Return(statement) => {
                let argument = statement
                    .argument
                    .as_ref()
                    .map(|expr| self.expression(expr, NameRole::Reference));
                self.finish(statement.span, IrNodeData::ReturnStatement { argument })
            }
            Statement::Break(statement) => {
                let label = statement
                    .label
                    .map(|label| self.ident(label, NameRole::LabelReference));
                self.finish(statement.span, IrNodeData::BreakStatement { label })
            }
            Statement::Continue(statement) => {
                let label = statement
                    .label
                    .map(|label| self.ident(label, NameRole::LabelReference));
                self.finish(statement.span, IrNodeData::ContinueStatement { label })
            }
            Statement::Throw(statement) => {
                let argument = self.expression(&statement.argument, NameRole::Reference);
                self.finish(statement.span, IrNodeData::ThrowStatement { argument })
            }
            Statement::Try(statement) => {
                let block = self.block_statement(statement.block);
                let handler = statement.handler.map(|handler| {
                    let parameter = handler.param.as_ref().map(|param| self.pattern(param));
                    let body = self.block_statement(handler.body);
                    self.finish(handler.span, IrNodeData::CatchClause { parameter, body })
                });
                let finalizer = statement
                    .finalizer
                    .map(|finalizer| self.block_statement(finalizer));
                self.finish(
                    statement.span,
                    IrNodeData::TryStatement {
                        block,
                        handler,
                        finalizer,
                    },
                )
            }
            Statement::Labeled(statement) => {
                let label = self.ident(statement.label, NameRole::LabelDeclaration);
                let body = self.statement(&statement.body);
                self.finish(statement.span, IrNodeData::LabeledStatement { label, body })
            }
            Statement::With(statement) => {
                let object = self.expression(&statement.object, NameRole::Reference);
                let body = self.statement(&statement.body);
                self.finish(statement.span, IrNodeData::WithStatement { object, body })
            }
            Statement::Import(declaration) => {
                let unused = self.aot.unused_helpers();
                let specifiers = declaration
                    .specifiers
                    .iter()
                    .filter(|specifier| {
                        !matches!(specifier, ImportSpecifier::Named { local, .. }
                        if declaration.span.is_dummy() && unused.contains(&Some(local.name)))
                    })
                    .map(|specifier| self.import_specifier(*specifier))
                    .collect();
                let attributes = declaration
                    .attributes
                    .map(|attributes| self.import_attributes(attributes));
                let source = self.module_source(declaration.source, declaration.span);
                let parent = self.next_node();
                let specifiers = self.list_for(parent, ChildRole::ImportSpecifiers, specifiers);
                self.finish(
                    declaration.span,
                    IrNodeData::ImportDeclaration {
                        specifiers,
                        source,
                        attributes,
                    },
                )
            }
            Statement::ExportNamed(declaration) => {
                let declaration_node = declaration
                    .declaration
                    .as_ref()
                    .map(|declaration| self.statement(declaration));
                let has_source = declaration.source.is_some();
                let specifiers = declaration
                    .specifiers
                    .iter()
                    .map(|specifier| {
                        let local_role = if has_source {
                            NameRole::ImportName
                        } else {
                            NameRole::ExportLocal
                        };
                        let local = self.module_name(specifier.local, specifier.span, local_role);
                        let exported = self.module_name(
                            specifier.exported,
                            specifier.span,
                            NameRole::ExportedName,
                        );
                        self.finish(
                            specifier.span,
                            IrNodeData::ExportSpecifier { local, exported },
                        )
                    })
                    .collect();
                let attributes = declaration
                    .attributes
                    .map(|attributes| self.import_attributes(attributes));
                let source = declaration
                    .source
                    .map(|source| self.module_source(source, declaration.span));
                let parent = self.next_node();
                let specifiers = self.list_for(parent, ChildRole::ExportSpecifiers, specifiers);
                self.finish(
                    declaration.span,
                    IrNodeData::ExportNamedDeclaration {
                        declaration: declaration_node,
                        specifiers,
                        source,
                        attributes,
                    },
                )
            }
            Statement::ExportDefault(declaration) => {
                let (value, kind) = match declaration.declaration {
                    ExportDefaultKind::Function(function) => (
                        self.function(function, FunctionContext::ExportDefault),
                        ExportDefaultValueKind::Function,
                    ),
                    ExportDefaultKind::Class(class) => (
                        self.class(class, ClassContext::ExportDefault),
                        ExportDefaultValueKind::Class,
                    ),
                    ExportDefaultKind::Expression(expression) => (
                        self.expression(&expression, NameRole::Reference),
                        ExportDefaultValueKind::Expression,
                    ),
                };
                self.finish(
                    declaration.span,
                    IrNodeData::ExportDefaultDeclaration { value, kind },
                )
            }
            Statement::ExportAll(declaration) => {
                let exported = declaration.exported.map(|exported| {
                    self.module_name(exported, declaration.span, NameRole::ExportedName)
                });
                let attributes = declaration
                    .attributes
                    .map(|attributes| self.import_attributes(attributes));
                let source = self.module_source(declaration.source, declaration.span);
                self.finish(
                    declaration.span,
                    IrNodeData::ExportAllDeclaration {
                        exported,
                        source,
                        attributes,
                    },
                )
            }
        }
    }

    fn block_statement(&mut self, block: &wake_ecma_ast::BlockStatement<'_>) -> NodeId {
        let body = block.body.iter().map(|item| self.statement(item)).collect();
        let parent = self.next_node();
        let body = self.list_for(parent, ChildRole::BlockBody, body);
        self.finish(block.span, IrNodeData::Block { body })
    }

    fn variable_declaration(
        &mut self,
        declaration: &wake_ecma_ast::VariableDeclaration<'_>,
    ) -> NodeId {
        let declarations = declaration
            .declarations
            .iter()
            .filter_map(|declarator| {
                if self.aot.elided.contains(&declarator.span) {
                    return None;
                }
                let binding = self.pattern(&declarator.id);
                let initializer = declarator
                    .init
                    .as_ref()
                    .map(|init| self.expression(init, NameRole::Reference));
                Some(self.finish(
                    declarator.span,
                    IrNodeData::VariableDeclarator {
                        binding,
                        initializer,
                    },
                ))
            })
            .collect();
        let parent = self.next_node();
        let declarations = self.list_for(parent, ChildRole::DeclarationItems, declarations);
        self.finish(
            declaration.span,
            IrNodeData::VariableDeclaration {
                kind: declaration.kind,
                declarations,
            },
        )
    }

    fn for_left(&mut self, left: ForLeft<'_>) -> (NodeId, ForLeftKind) {
        match left {
            ForLeft::Variable(declaration) => (
                self.variable_declaration(declaration),
                ForLeftKind::Variable,
            ),
            ForLeft::Target(target) => (
                self.expression(&target, NameRole::AssignmentTarget),
                ForLeftKind::Target,
            ),
        }
    }

    fn branch_declarations(&mut self, span: Span, holders: Vec<Span>, output: &mut Vec<NodeId>) {
        if !holders.is_empty() {
            let declarations = holders
                .into_iter()
                .map(|source| {
                    let binding = self.field_owner(source, source, NameRole::Binding);
                    self.finish(
                        source,
                        IrNodeData::VariableDeclarator {
                            binding,
                            initializer: None,
                        },
                    )
                })
                .collect();
            let declarations =
                self.list_for(self.next_node(), ChildRole::DeclarationItems, declarations);
            output.push(self.finish(
                span,
                IrNodeData::VariableDeclaration {
                    kind: wake_ecma_ast::VarKind::Let,
                    declarations,
                },
            ));
        }
    }

    fn function_statements(&mut self, function: Span, body: &[Statement<'_>]) -> Vec<NodeId> {
        let mut output = Vec::with_capacity(body.len());
        let directives = body.iter().take_while(|s| matches!(s,Statement::Expression(e) if matches!(e.expression,Expression::StringLiteral(_)))).count();
        for (i, statement) in body.iter().enumerate() {
            if i == directives && self.aot.captures.contains_key(&function) {
                output.push(self.hook_capture(function));
            }
            let span = statement.span();
            let Some(holders) = self.aot.branch_tails.get(&span).cloned() else {
                output.push(self.statement(statement));
                continue;
            };
            self.branch_declarations(span, holders, &mut output);
            let inner = body[i..].iter().map(|s| self.statement(s)).collect();
            let statements = self.list_for(self.next_node(), ChildRole::FunctionStatements, inner);
            let body = self.finish(
                span,
                IrNodeData::FunctionBody {
                    statements,
                    strict: false,
                },
            );
            let parameters = self.list_for(self.next_node(), ChildRole::FunctionParameters, vec![]);
            let read = self.finish(
                span,
                IrNodeData::ArrowFunction {
                    parameters,
                    body,
                    body_kind: ArrowBodyKind::Block,
                    is_async: false,
                },
            );
            output.push(self.finish(
                span,
                IrNodeData::ReturnStatement {
                    argument: Some(read),
                },
            ));
            break;
        }
        output
    }

    fn function(&mut self, function: &Function<'_>, context: FunctionContext) -> NodeId {
        let name = function
            .id
            .map(|name| self.ident(name, NameRole::FunctionName));
        let parameters = function
            .params
            .iter()
            .map(|param| self.pattern(param))
            .collect();
        let body = function.body.map(|body| {
            let statements = self.function_statements(function.span, &body.statements);
            let parent = self.next_node();
            let statements = self.list_for(parent, ChildRole::FunctionStatements, statements);
            self.finish(
                body.span,
                IrNodeData::FunctionBody {
                    statements,
                    strict: body.strict,
                },
            )
        });
        let parent = self.next_node();
        let parameters = self.list_for(parent, ChildRole::FunctionParameters, parameters);
        self.finish(
            function.span,
            IrNodeData::Function {
                context,
                name,
                parameters,
                body,
                is_async: function.is_async,
                is_generator: function.is_generator,
            },
        )
    }

    fn class(&mut self, class: &Class<'_>, context: ClassContext) -> NodeId {
        let name = class.id.map(|name| self.ident(name, NameRole::ClassName));
        let super_class = class
            .super_class
            .as_ref()
            .map(|super_class| self.expression(super_class, NameRole::Reference));
        let members = class
            .body
            .iter()
            .map(|member| self.class_member(member))
            .collect();
        let decorators = class
            .decorators
            .iter()
            .map(|decorator| self.expression(decorator, NameRole::Reference))
            .collect();
        let parent = self.next_node();
        let members = self.list_for(parent, ChildRole::ClassMembers, members);
        let decorators = self.list_for(parent, ChildRole::Decorators, decorators);
        self.finish(
            class.span,
            IrNodeData::Class {
                context,
                name,
                super_class,
                members,
                decorators,
            },
        )
    }

    fn class_member(&mut self, member: &ClassMember<'_>) -> NodeId {
        match member {
            ClassMember::Method(method) => {
                let key = self.property_key(method.key, NameRole::Property);
                let value = self.function(method.value, FunctionContext::Method);
                let decorators = method
                    .decorators
                    .iter()
                    .map(|decorator| self.expression(decorator, NameRole::Reference))
                    .collect();
                let parent = self.next_node();
                let decorators = self.list_for(parent, ChildRole::Decorators, decorators);
                self.finish(
                    method.span,
                    IrNodeData::MethodDefinition {
                        key,
                        value,
                        kind: method.kind,
                        is_static: method.is_static,
                        computed: method.computed,
                        decorators,
                    },
                )
            }
            ClassMember::Property(property) => {
                let key = self.property_key(property.key, NameRole::Property);
                let value = property
                    .value
                    .as_ref()
                    .map(|value| self.expression(value, NameRole::Reference));
                let decorators = property
                    .decorators
                    .iter()
                    .map(|decorator| self.expression(decorator, NameRole::Reference))
                    .collect();
                let parent = self.next_node();
                let decorators = self.list_for(parent, ChildRole::Decorators, decorators);
                self.finish(
                    property.span,
                    IrNodeData::PropertyDefinition {
                        key,
                        value,
                        is_static: property.is_static,
                        computed: property.computed,
                        decorators,
                        accessor: property.accessor,
                    },
                )
            }
            ClassMember::StaticBlock(block) => {
                let body = block.body.iter().map(|item| self.statement(item)).collect();
                let parent = self.next_node();
                let body = self.list_for(parent, ChildRole::StaticBlockBody, body);
                self.finish(block.span, IrNodeData::StaticBlock { body })
            }
        }
    }

    fn field_name(&mut self, span: Span, owner: Span, role: NameRole) -> NodeId {
        let (text, symbol) = self.fields[&owner].clone();
        let name = self.name_text(text, span, role, NameSyntax::Identifier);
        let IrNodeData::Name { name: id } = self.ir.nodes[name.index()].data else {
            unreachable!()
        };
        self.ir.names[id.index()].symbol = Some(symbol);
        name
    }

    fn field_owner(&mut self, span: Span, owner: Span, role: NameRole) -> NodeId {
        let name = self.field_name(span, owner, role);
        self.finish(span, IrNodeData::Identifier { name })
    }

    fn hook_operation(&mut self, span: Span, method: &str, args: Vec<NodeId>) -> NodeId {
        let name = self.ident(
            self.aot.hook_import.expect("reserved Hook helper"),
            NameRole::Reference,
        );
        let object = self.finish(span, IrNodeData::Identifier { name });
        let property = self.name_text(
            method.into(),
            span,
            NameRole::Property,
            NameSyntax::Identifier,
        );
        let callee = self.finish(
            span,
            IrNodeData::MemberExpression {
                object,
                property,
                property_kind: PropertyKeyKind::Identifier,
                optional: false,
            },
        );
        self.aot_call(span, callee, args)
    }

    fn hook_capture(&mut self, span: Span) -> NodeId {
        let hook = self.aot.captures[&span];
        let binding = self.field_owner(span, span, NameRole::Binding);
        // This synthetic reference resolves to the function's declaration, even
        // when a minifier changes its local spelling.
        let name = self.ident(hook, NameRole::Reference);
        let IrNodeData::Name { name: id } = self.ir.nodes[name.index()].data else {
            unreachable!()
        };
        let occurrence = &mut self.ir.names[id.index()];
        occurrence.symbol = self
            .resolver
            .resolve(hook.span, hook.name, NameRole::Binding);
        let function = self.finish(hook.span, IrNodeData::Identifier { name });
        let initializer = Some(self.hook_operation(span, "capture", vec![function]));
        let item = self.finish(
            span,
            IrNodeData::VariableDeclarator {
                binding,
                initializer,
            },
        );
        let declarations = self.list_for(self.next_node(), ChildRole::DeclarationItems, vec![item]);
        self.finish(
            span,
            IrNodeData::VariableDeclaration {
                kind: wake_ecma_ast::VarKind::Const,
                declarations,
            },
        )
    }

    fn input_value(&mut self, span: Span, key: Span, raw: NodeId) -> NodeId {
        let Some(&wake_transform_aot_dom::HookInput {
            frame,
            index,
            default,
            rest,
        }) = self.aot.inputs.get(&key)
        else {
            return raw;
        };
        let callee = self.field_owner(span, frame, NameRole::Reference);
        let position = self.finish(
            span,
            IrNodeData::NumberLiteral {
                value: index as f64,
            },
        );
        let mut args = vec![position, raw];
        if let Some(fallback) = default {
            args.push(self.expression(&fallback, NameRole::Reference));
        } else if rest {
            args.push(self.finish(span, IrNodeData::NullLiteral));
            args.push(self.finish(span, IrNodeData::BooleanLiteral { value: true }));
        }
        self.aot_call(span, callee, args)
    }

    fn projection_source(&mut self, span: Span, owner: Span) -> NodeId {
        let raw = self.field_owner(span, owner, NameRole::Reference);
        if self.aot.live_owners.contains(&owner) {
            self.aot_call(span, raw, vec![])
        } else {
            self.input_value(span, owner, raw)
        }
    }

    fn aot_arrow(&mut self, span: Span, params: Vec<NodeId>, body: NodeId) -> NodeId {
        let parameters = self.list_for(self.next_node(), ChildRole::FunctionParameters, params);
        self.finish(
            span,
            IrNodeData::ArrowFunction {
                parameters,
                body,
                body_kind: ArrowBodyKind::Expression,
                is_async: false,
            },
        )
    }

    fn aot_call(&mut self, span: Span, callee: NodeId, args: Vec<NodeId>) -> NodeId {
        let arguments = self.list_for(self.next_node(), ChildRole::Arguments, args);
        self.finish(
            span,
            IrNodeData::CallExpression {
                callee,
                arguments,
                optional: false,
            },
        )
    }

    fn aot_property(&mut self, span: Span, name: &str, value: NodeId) -> NodeId {
        let key = IrPropertyKey {
            kind: PropertyKeyKind::Identifier,
            value: self.name_text(
                name.to_owned(),
                span,
                NameRole::Property,
                NameSyntax::Identifier,
            ),
        };
        self.aot_entry(span, key, value)
    }

    fn aot_entry(&mut self, span: Span, key: IrPropertyKey, value: NodeId) -> NodeId {
        self.finish(
            span,
            IrNodeData::ObjectProperty {
                key,
                value,
                kind: PropertyKind::Init,
                method: false,
                shorthand: false,
                computed: false,
                prototype_setter: false,
            },
        )
    }

    fn aot_object(&mut self, span: Span, entries: Vec<NodeId>) -> NodeId {
        let members = self.list_for(self.next_node(), ChildRole::ObjectMembers, entries);
        self.finish(span, IrNodeData::ObjectExpression { members })
    }

    // Expose real, iterable arrays across modules. Only live slots get a
    // descriptor. Setters and ordinary expressions retain their original identity.
    fn aot_tuple(&mut self, array: &wake_ecma_ast::ArrayExpression<'_>, live: &[usize]) -> NodeId {
        let span = array.span;
        let name = self.name_text(
            "Object".into(),
            span,
            NameRole::Reference,
            NameSyntax::Identifier,
        );
        let object = self.finish(span, IrNodeData::Identifier { name });
        let property = self.name_text(
            "defineProperties".into(),
            span,
            NameRole::Property,
            NameSyntax::Identifier,
        );
        let callee = self.finish(
            span,
            IrNodeData::MemberExpression {
                object,
                property,
                property_kind: PropertyKeyKind::Identifier,
                optional: false,
            },
        );
        let mut values = Vec::with_capacity(array.elements.len());
        let mut descriptors = Vec::with_capacity(live.len());
        for (index, item) in array.elements.iter().enumerate() {
            if let Some(expr) = item {
                let value = self.expression(expr, NameRole::Reference);
                if live.binary_search(&index).is_ok() {
                    let getter = if self.aot.cached_fields.contains(&expr.span()) {
                        value
                    } else {
                        self.aot_arrow(expr.span(), vec![], value)
                    };
                    let get = self.aot_property(span, "get", getter);
                    let yes = self.finish(span, IrNodeData::BooleanLiteral { value: true });
                    let enumerable = self.aot_property(span, "enumerable", yes);
                    let yes = self.finish(span, IrNodeData::BooleanLiteral { value: true });
                    let configurable = self.aot_property(span, "configurable", yes);
                    let desc = self.aot_object(span, vec![get, enumerable, configurable]);
                    let key = IrPropertyKey {
                        kind: PropertyKeyKind::Number,
                        value: self.finish(
                            span,
                            IrNodeData::NumberLiteral {
                                value: index as f64,
                            },
                        ),
                    };
                    descriptors.push(self.aot_entry(span, key, desc));
                    values.push(self.finish(span, IrNodeData::NullLiteral));
                } else {
                    values.push(value);
                }
            } else {
                values.push(
                    self.finish_with_origin(IrOrigin::parser_derived(span), IrNodeData::Elision),
                );
            }
        }
        let elements = self.list_for(self.next_node(), ChildRole::ArrayElements, values);
        let target = self.finish(span, IrNodeData::ArrayExpression { elements });
        let entries = self.aot_object(span, descriptors);
        self.aot_call(span, callee, vec![target, entries])
    }

    fn aot_rest(&mut self, id: Ident, owner: Span) -> NodeId {
        let pattern = self.aot.rests[&owner];
        let span = id.span;
        let helper = pattern.rest.unwrap().span;
        let callee = if self.fields.contains_key(&helper) {
            if self.aot.rest_helpers.remove(&helper) {
                let name = self.field_name(helper, helper, NameRole::FunctionName);
                let (parameter, value) = self.rest_projection(id, owner);
                let result = self.finish(
                    helper,
                    IrNodeData::ReturnStatement {
                        argument: Some(value),
                    },
                );
                let statements = self.list_for(
                    self.next_node(),
                    ChildRole::FunctionStatements,
                    vec![result],
                );
                let body = self.finish(
                    helper,
                    IrNodeData::FunctionBody {
                        statements,
                        strict: false,
                    },
                );
                let parameters = self.list_for(
                    self.next_node(),
                    ChildRole::FunctionParameters,
                    vec![parameter],
                );
                let declaration = self.finish(
                    helper,
                    IrNodeData::Function {
                        context: FunctionContext::Declaration,
                        name: Some(name),
                        parameters,
                        body: Some(body),
                        is_async: false,
                        is_generator: false,
                    },
                );
                self.rest_declarations.push(declaration);
            }
            self.field_owner(span, helper, NameRole::Reference)
        } else {
            let (parameter, value) = self.rest_projection(id, owner);
            self.aot_arrow(span, vec![parameter], value)
        };
        let source = self.projection_source(span, owner);
        self.aot_call(span, callee, vec![source])
    }

    fn rest_projection(&mut self, id: Ident, owner: Span) -> (NodeId, NodeId) {
        let pattern = self.aot.rests[&owner];
        let span = id.span;
        let mut properties = Vec::new();
        for prop in &pattern.properties {
            let key = self.property_key(prop.key, NameRole::Property);
            let binding = match prop.value {
                Pattern::Assignment(a) => a.left,
                p => p,
            };
            let value = self.pattern(&binding);
            properties.push(self.finish(
                prop.span,
                IrNodeData::ObjectPatternProperty {
                    key,
                    value,
                    shorthand: prop.shorthand,
                    computed: false,
                },
            ));
        }
        let argument = self.pattern(&pattern.rest.unwrap().argument);
        let rest = Some(self.finish(span, IrNodeData::RestPattern { argument }));
        let properties = self.list_for(self.next_node(), ChildRole::PatternProperties, properties);
        let parameter = self.finish(span, IrNodeData::ObjectPattern { properties, rest });
        let name = self.ident(id, NameRole::Reference);
        let result = self.finish(span, IrNodeData::Identifier { name });
        (parameter, result)
    }

    fn aot_getter(&mut self, span: Span, value: NodeId) -> NodeId {
        let result = self.finish(
            span,
            IrNodeData::ReturnStatement {
                argument: Some(value),
            },
        );
        let statements = self.list_for(
            self.next_node(),
            ChildRole::FunctionStatements,
            vec![result],
        );
        let body = self.finish(
            span,
            IrNodeData::FunctionBody {
                statements,
                strict: false,
            },
        );
        let parameters = self.list_for(self.next_node(), ChildRole::FunctionParameters, vec![]);
        self.finish(
            span,
            IrNodeData::Function {
                context: FunctionContext::Expression,
                name: None,
                parameters,
                body: Some(body),
                is_async: false,
                is_generator: false,
            },
        )
    }

    // Match the runtime's Map semantics even for NaN and signed zero.
    // last && (key === key ? key === last.key : last.key !== last.key)
    fn same_branch_key(&mut self, span: Span, key: Span) -> NodeId {
        use wake_ecma_ast::{BinaryOperator, LogicalOperator};
        let current = |b: &mut Self| b.field_owner(key, key, NameRole::Reference);
        let previous = |b: &mut Self| {
            let object = b.field_owner(span, span, NameRole::Reference);
            let property = b.name_text(
                "key".into(),
                span,
                NameRole::Property,
                NameSyntax::Identifier,
            );
            b.finish(
                span,
                IrNodeData::MemberExpression {
                    object,
                    property,
                    property_kind: PropertyKeyKind::Identifier,
                    optional: false,
                },
            )
        };
        let compare = |b: &mut Self, left, right, operator| {
            b.finish(
                span,
                IrNodeData::BinaryExpression {
                    operator,
                    left,
                    right,
                },
            )
        };
        let left = current(self);
        let right = current(self);
        let test = compare(self, left, right, BinaryOperator::StrictEq);
        let left = current(self);
        let right = previous(self);
        let consequent = compare(self, left, right, BinaryOperator::StrictEq);
        let left = previous(self);
        let right = previous(self);
        let alternate = compare(self, left, right, BinaryOperator::StrictNotEq);
        let right = self.finish(
            span,
            IrNodeData::ConditionalExpression {
                test,
                consequent,
                alternate,
            },
        );
        let left = self.field_owner(span, span, NameRole::Reference);
        self.finish(
            span,
            IrNodeData::LogicalExpression {
                operator: LogicalOperator::And,
                left,
                right,
            },
        )
    }

    // Evaluate the key once and publish a replacement only after building
    // the entire descriptor. This also keeps event factories on the miss path.
    // (key => last && sameKey(last.key, key) ? last : last = jsx(..., key))(read())
    fn keyed_factory(&mut self, call: &wake_ecma_ast::CallExpression<'_>, key: Span) -> NodeId {
        let span = call.span;
        let test = self.same_branch_key(span, key);
        let consequent = self.field_owner(span, span, NameRole::Reference);
        let left = self.field_owner(span, span, NameRole::AssignmentTarget);
        let callee = self.expression(&call.callee, NameRole::Reference);
        let arguments = call
            .arguments
            .iter()
            .enumerate()
            .map(|(index, argument)| {
                if index == 2 {
                    self.field_owner(key, key, NameRole::Reference)
                } else {
                    self.expression(argument, NameRole::Reference)
                }
            })
            .collect();
        let right = self.aot_call(span, callee, arguments);
        let alternate = self.finish(
            span,
            IrNodeData::AssignmentExpression {
                operator: AssignmentOperator::Assign,
                left,
                right,
            },
        );
        let value = self.finish(
            span,
            IrNodeData::ConditionalExpression {
                test,
                consequent,
                alternate,
            },
        );
        let parameter = self.field_owner(key, key, NameRole::Binding);
        let select = self.aot_arrow(span, vec![parameter], value);
        let input = self.expression(&call.arguments[2], NameRole::Reference);
        self.aot_call(span, select, vec![input])
    }

    fn expression(&mut self, expression: &Expression<'_>, name_role: NameRole) -> NodeId {
        let span = expression.span();
        if name_role == NameRole::Reference
            && self.aot.thunks.contains(&span)
            && let Expression::Identifier(id) = expression
            && matches!(
                self.aot.reads.get(&span),
                Some(wake_transform_aot_dom::Read::Call)
            )
        {
            let name = self.ident(**id, name_role);
            return self.finish(span, IrNodeData::Identifier { name });
        }
        let mut child = matches!(
            expression,
            Expression::Conditional(_) | Expression::Logical(_)
        );
        let value = if let Expression::Call(call) = expression
            && let Expression::Identifier(id) = call.callee
            && id.span == span
            && let Some(&(helper, key)) = self.aot.keyed_factories.get(&span)
            && id.name == helper
        {
            child = true;
            self.keyed_factory(call, key)
        } else if name_role == NameRole::Reference
            && matches!(expression, Expression::Identifier(_))
            && let Some(replacement) = self.aot.inline.get(&span).copied()
        {
            self.raw_expression(&replacement, name_role)
        } else {
            self.raw_expression(expression, name_role)
        };
        if self.aot.branch_values.contains(&span) && matches!(expression, Expression::Call(_)) {
            let left = self.field_owner(span, span, NameRole::AssignmentTarget);
            return self.finish(
                span,
                IrNodeData::AssignmentExpression {
                    operator: AssignmentOperator::Coalesce,
                    left,
                    right: value,
                },
            );
        }
        if child && let Some(holders) = self.aot.keyed_children.get(&span).cloned() {
            // Each evaluation of this child creates an independent reader.
            // Capturing uninitialized parameters keeps caches local to it.
            let params = holders
                .into_iter()
                .map(|site| self.field_owner(site, site, NameRole::Binding))
                .collect();
            let read = self.aot_arrow(span, Vec::new(), value);
            let capture = self.aot_arrow(span, params, read);
            return self.aot_call(span, capture, Vec::new());
        }
        if name_role == NameRole::Reference
            && self.aot.thunks.contains(&span)
            && !matches!(expression,Expression::Call(c) if c.span==c.callee.span())
        {
            let read = self.aot_arrow(span, Vec::new(), value);
            if let Some(helper) = self.aot.derive_import
                && self.aot.computations.contains(&span)
            {
                let name = self.ident(helper, NameRole::Reference);
                let callee = self.finish(span, IrNodeData::Identifier { name });
                return self.aot_call(span, callee, vec![read]);
            }
            return read;
        }
        value
    }

    fn call_target(&mut self, source: &Expression<'_>) -> NodeId {
        let callee = self.expression(source, NameRole::Reference);
        // A live projection can turn a local binding into a member access.
        // Read its value exactly once without introducing a method receiver.
        if matches!(source, Expression::Identifier(_))
            && matches!(
                self.ir.nodes[callee.index()].data,
                IrNodeData::MemberExpression { .. }
            )
        {
            let span = source.span();
            let zero = self.finish(span, IrNodeData::NumberLiteral { value: 0.0 });
            let expressions = self.list_for(
                self.next_node(),
                ChildRole::SequenceItems,
                vec![zero, callee],
            );
            return self.finish(span, IrNodeData::SequenceExpression { expressions });
        }
        callee
    }

    fn raw_expression(&mut self, expression: &Expression<'_>, name_role: NameRole) -> NodeId {
        match expression {
            Expression::NumberLiteral(literal) => self.finish(
                literal.span,
                IrNodeData::NumberLiteral {
                    value: literal.value,
                },
            ),
            Expression::StringLiteral(literal) => self.finish(
                literal.span,
                IrNodeData::StringLiteral {
                    value: self.interner.resolve_js(literal.value),
                },
            ),
            Expression::BooleanLiteral(literal) => self.finish(
                literal.span,
                IrNodeData::BooleanLiteral {
                    value: literal.value,
                },
            ),
            Expression::NullLiteral(span) => self.finish(*span, IrNodeData::NullLiteral),
            Expression::BigIntLiteral(literal) => self.finish(
                literal.span,
                IrNodeData::BigIntLiteral {
                    raw: self.interner.resolve(literal.raw),
                },
            ),
            Expression::RegExpLiteral(literal) => self.finish(
                literal.span,
                IrNodeData::RegExpLiteral {
                    pattern: self.interner.resolve(literal.pattern),
                    flags: self.interner.resolve(literal.flags),
                },
            ),
            Expression::TemplateLiteral(template) => self.template_literal(template),
            Expression::Identifier(identifier) => {
                let span = identifier.span;
                let read = (name_role == NameRole::Reference)
                    .then(|| self.aot.reads.get(&span).copied())
                    .flatten();
                if let Some(wake_transform_aot_dom::Read::Input(key)) = read {
                    let name = self.ident(**identifier, name_role);
                    let raw = self.finish(span, IrNodeData::Identifier { name });
                    return self.input_value(span, key, raw);
                }
                if let Some(wake_transform_aot_dom::Read::Rest(owner)) = read {
                    return self.aot_rest(**identifier, owner);
                }
                if let Some(wake_transform_aot_dom::Read::Index(owner, index)) = read {
                    let object = self.projection_source(span, owner);
                    let property = self.finish(
                        span,
                        IrNodeData::NumberLiteral {
                            value: index as f64,
                        },
                    );
                    return self.finish(
                        span,
                        IrNodeData::MemberExpression {
                            object,
                            property,
                            property_kind: PropertyKeyKind::Computed,
                            optional: false,
                        },
                    );
                }
                if let Some(wake_transform_aot_dom::Read::Field(owner, key)) = read {
                    let object = self.projection_source(span, owner);
                    let (property, property_kind) =
                        if let Some(&atom) = self.aot.quoted.get(&(owner, key)) {
                            (
                                self.finish(
                                    span,
                                    IrNodeData::StringLiteral {
                                        value: self.interner.resolve_js(atom),
                                    },
                                ),
                                PropertyKeyKind::Computed,
                            )
                        } else {
                            (
                                self.ident(Ident::new(span, key), NameRole::Property),
                                PropertyKeyKind::Identifier,
                            )
                        };
                    let field = self.finish(
                        span,
                        IrNodeData::MemberExpression {
                            object,
                            property,
                            property_kind,
                            optional: false,
                        },
                    );
                    if let Some(fallback) = self.aot.defaults.get(&(owner, key)).copied() {
                        // A native default parameter tests undefined (not null) and reads the
                        // source getter exactly once, including for an explicit undefined.
                        let left = self.field_owner(span, fallback.span(), NameRole::Binding);
                        let right = self.expression(&fallback, NameRole::Reference);
                        let param =
                            self.finish(span, IrNodeData::AssignmentPattern { left, right });
                        let body = self.field_owner(span, fallback.span(), NameRole::Reference);
                        let callee = self.aot_arrow(span, vec![param], body);
                        return self.aot_call(span, callee, vec![field]);
                    }
                    return field;
                }
                let name = self.ident(**identifier, name_role);
                let callee = self.finish(span, IrNodeData::Identifier { name });
                if read.is_some() {
                    let arguments =
                        self.list_for(self.next_node(), ChildRole::Arguments, Vec::new());
                    self.finish(
                        span,
                        IrNodeData::CallExpression {
                            callee,
                            arguments,
                            optional: false,
                        },
                    )
                } else {
                    callee
                }
            }
            Expression::This(span) => self.finish(*span, IrNodeData::ThisExpression),
            Expression::Super(span) => self.finish(*span, IrNodeData::SuperExpression),
            Expression::MetaProperty(meta) => {
                let meta_name = self.atom_name(
                    meta.meta,
                    meta.span,
                    NameRole::MetaKeyword,
                    NameSyntax::Keyword,
                    IrOrigin::parser_derived(meta.span),
                );
                let property = self.atom_name(
                    meta.property,
                    meta.span,
                    NameRole::MetaProperty,
                    NameSyntax::Identifier,
                    IrOrigin::parser_derived(meta.span),
                );
                self.finish(
                    meta.span,
                    IrNodeData::MetaProperty {
                        meta: meta_name,
                        property,
                    },
                )
            }
            Expression::Array(array) => {
                if let Some(live) = self.aot.tuples.get(&array.span).cloned() {
                    return self.aot_tuple(array, &live);
                }
                let elements = array
                    .elements
                    .iter()
                    .map(|element| match element {
                        Some(element) => self.expression(element, name_role),
                        None => self.finish_with_origin(
                            IrOrigin::parser_derived(array.span),
                            IrNodeData::Elision,
                        ),
                    })
                    .collect();
                let parent = self.next_node();
                let elements = self.list_for(parent, ChildRole::ArrayElements, elements);
                self.finish(array.span, IrNodeData::ArrayExpression { elements })
            }
            Expression::Object(object) => {
                let mut parameters = Vec::new();
                let mut readers = Vec::new();
                let members = object
                    .properties
                    .iter()
                    .map(|member| match member {
                        ObjectMember::Property(property) => {
                            let initialized_shorthand = name_role == NameRole::AssignmentTarget
                                && property.kind == PropertyKind::Init
                                && !property.method
                                && !property.computed
                                && !property.prototype_setter
                                && match (property.key, &property.value) {
                                    (PropertyKey::Ident(key), Expression::Assignment(default))
                                        if default.operator == AssignmentOperator::Assign =>
                                    {
                                        matches!(
                                            default.left,
                                            Expression::Identifier(target) if target.name == key.name
                                        )
                                    }
                                    _ => false,
                                };
                            let span = property.value.span();
                            let key = match self.aot.dom_keys.get(&property.span) {
                                Some(&name) => PropertyKey::Ident(name),
                                None => property.key,
                            };
                            let key = self.property_key(key, NameRole::Property);
                            let value = self.expression(&property.value, name_role);
                            let getter = self.aot.getters.contains(&span);
                            let value = if getter {
                                let body = if self.aot.cached_fields.contains(&span) {
                                    parameters.push(self.field_owner(span, span, NameRole::Binding));
                                    readers.push(value);
                                    let reader = self.field_owner(span, span, NameRole::Reference);
                                    self.aot_call(span,reader,vec![])
                                } else {value};
                                self.aot_getter(span, body)
                            } else { value };
                            self.finish(
                                property.span,
                                IrNodeData::ObjectProperty {
                                    key,
                                    value,
                                    kind: if getter { PropertyKind::Get } else { property.kind },
                                    method: property.method,
                                    shorthand: property.shorthand && !initialized_shorthand && !getter
                                        && !self.aot.reads.contains_key(&span)
                                        && !self.aot.inline.contains_key(&span),
                                    computed: property.computed,
                                    prototype_setter: property.prototype_setter,
                                },
                            )
                        }
                        ObjectMember::Spread(spread) => {
                            let argument = self.expression(&spread.argument, name_role);
                            self.finish(spread.span, IrNodeData::SpreadElement { argument })
                        }
                    })
                    .collect();
                let result = self.aot_object(object.span, members);
                if readers.is_empty() {
                    result
                } else {
                    // Every construction owns its readers, even in nested or
                    // conditional returns. The lexical arrow preserves this.
                    let factory = self.aot_arrow(object.span, parameters, result);
                    self.aot_call(object.span, factory, readers)
                }
            }
            Expression::Function(function) => self.function(function, FunctionContext::Expression),
            Expression::Arrow(arrow) => {
                let parameters = arrow
                    .params
                    .iter()
                    .map(|param| self.pattern(param))
                    .collect();
                let (body, body_kind) = match arrow.body {
                    ArrowBody::Block(body) => {
                        let statements = self.function_statements(arrow.span, &body.statements);
                        let parent = self.next_node();
                        let statements =
                            self.list_for(parent, ChildRole::FunctionStatements, statements);
                        (
                            self.finish(
                                body.span,
                                IrNodeData::FunctionBody {
                                    statements,
                                    strict: body.strict,
                                },
                            ),
                            ArrowBodyKind::Block,
                        )
                    }
                    ArrowBody::Expression(body)
                        if self.aot.branch_tails.contains_key(&body.span()) =>
                    {
                        let span = body.span();
                        let holders = self.aot.branch_tails[&span].clone();
                        let mut output = Vec::new();
                        self.branch_declarations(span, holders, &mut output);
                        let value = self.expression(&body, NameRole::Reference);
                        let read = self.aot_arrow(span, Vec::new(), value);
                        output.push(self.finish(
                            span,
                            IrNodeData::ReturnStatement {
                                argument: Some(read),
                            },
                        ));
                        let statements =
                            self.list_for(self.next_node(), ChildRole::FunctionStatements, output);
                        (
                            self.finish(
                                span,
                                IrNodeData::FunctionBody {
                                    statements,
                                    strict: false,
                                },
                            ),
                            ArrowBodyKind::Block,
                        )
                    }
                    ArrowBody::Expression(body) if self.aot.captures.contains_key(&arrow.span) => {
                        let capture = self.hook_capture(arrow.span);
                        let argument = Some(self.expression(&body, NameRole::Reference));
                        let ret =
                            self.finish(body.span(), IrNodeData::ReturnStatement { argument });
                        let statements = self.list_for(
                            self.next_node(),
                            ChildRole::FunctionStatements,
                            vec![capture, ret],
                        );
                        (
                            self.finish(
                                body.span(),
                                IrNodeData::FunctionBody {
                                    statements,
                                    strict: false,
                                },
                            ),
                            ArrowBodyKind::Block,
                        )
                    }
                    ArrowBody::Expression(body) => (
                        self.expression(&body, NameRole::Reference),
                        ArrowBodyKind::Expression,
                    ),
                };
                let parent = self.next_node();
                let parameters = self.list_for(parent, ChildRole::FunctionParameters, parameters);
                self.finish(
                    arrow.span,
                    IrNodeData::ArrowFunction {
                        parameters,
                        body,
                        body_kind,
                        is_async: arrow.is_async,
                    },
                )
            }
            Expression::Class(class) => self.class(class, ClassContext::Expression),
            Expression::Unary(unary) => {
                let argument = self.expression(&unary.argument, NameRole::Reference);
                self.finish(
                    unary.span,
                    IrNodeData::UnaryExpression {
                        operator: unary.operator,
                        argument,
                    },
                )
            }
            Expression::Update(update) => {
                let argument = self.expression(&update.argument, NameRole::AssignmentTarget);
                self.finish(
                    update.span,
                    IrNodeData::UpdateExpression {
                        operator: update.operator,
                        prefix: update.prefix,
                        argument,
                    },
                )
            }
            Expression::Binary(binary) => {
                let left = self.expression(&binary.left, NameRole::Reference);
                let right = self.expression(&binary.right, NameRole::Reference);
                self.finish(
                    binary.span,
                    IrNodeData::BinaryExpression {
                        operator: binary.operator,
                        left,
                        right,
                    },
                )
            }
            Expression::PrivateIn(private) => {
                let name = self.ident(private.name, NameRole::PrivateProperty);
                let right = self.expression(&private.right, NameRole::Reference);
                self.finish(
                    private.span,
                    IrNodeData::PrivateInExpression { name, right },
                )
            }
            Expression::Logical(logical) => {
                let left = self.expression(&logical.left, NameRole::Reference);
                let right = self.expression(&logical.right, NameRole::Reference);
                self.finish(
                    logical.span,
                    IrNodeData::LogicalExpression {
                        operator: logical.operator,
                        left,
                        right,
                    },
                )
            }
            Expression::Assignment(assignment) => {
                let left = self.expression(&assignment.left, NameRole::AssignmentTarget);
                let right = self.expression(&assignment.right, NameRole::Reference);
                self.finish(
                    assignment.span,
                    IrNodeData::AssignmentExpression {
                        operator: assignment.operator,
                        left,
                        right,
                    },
                )
            }
            Expression::Conditional(conditional) => {
                let test = self.expression(&conditional.test, NameRole::Reference);
                let consequent = self.expression(&conditional.consequent, NameRole::Reference);
                let alternate = self.expression(&conditional.alternate, NameRole::Reference);
                self.finish(
                    conditional.span,
                    IrNodeData::ConditionalExpression {
                        test,
                        consequent,
                        alternate,
                    },
                )
            }
            Expression::Call(call) => {
                let callee = self.call_target(&call.callee);
                if self.aot.hook_calls.contains(&call.span) {
                    let receiver = match call.callee {
                        Expression::Member(m) => self.expression(&m.object, NameRole::Reference),
                        _ => self.finish(call.span, IrNodeData::NullLiteral),
                    };
                    let mut inputs = vec![callee, receiver];
                    for arg in &call.arguments {
                        let value = self.expression(arg, NameRole::Reference);
                        inputs.push(if self.aot.hook_arguments.contains(&arg.span()) {
                            self.hook_operation(arg.span(), "live", vec![value])
                        } else {
                            value
                        });
                    }
                    return self.hook_operation(call.span, "invoke", inputs);
                }
                let mut arguments: Vec<_> = call
                    .arguments
                    .iter()
                    .map(|argument| self.expression(argument, NameRole::Reference))
                    .collect();
                if self.aot.context_readers.contains(&call.span)
                    || self.aot.data_templates.contains(&call.span)
                {
                    arguments
                        .push(self.finish(call.span, IrNodeData::BooleanLiteral { value: true }));
                }
                let parent = self.next_node();
                let arguments = self.list_for(parent, ChildRole::Arguments, arguments);
                self.finish(
                    call.span,
                    IrNodeData::CallExpression {
                        callee,
                        arguments,
                        optional: call.optional,
                    },
                )
            }
            Expression::Jsx(e) => {
                let callee = self.expression(&e.tag, NameRole::Reference);
                let items = std::iter::once(&e.props)
                    .chain(e.children.iter())
                    .map(|value| self.expression(value, NameRole::Reference))
                    .collect();
                let parent = self.next_node();
                let arguments = self.list_for(parent, ChildRole::Arguments, items);
                self.finish(e.span, IrNodeData::JsxElement { callee, arguments })
            }
            Expression::New(new_expression) => {
                let callee = self.expression(&new_expression.callee, NameRole::Reference);
                let arguments = new_expression
                    .arguments
                    .iter()
                    .map(|argument| self.expression(argument, NameRole::Reference))
                    .collect();
                let parent = self.next_node();
                let arguments = self.list_for(parent, ChildRole::Arguments, arguments);
                self.finish(
                    new_expression.span,
                    IrNodeData::NewExpression { callee, arguments },
                )
            }
            Expression::Member(member) => {
                let object = self.expression(&member.object, NameRole::Reference);
                let (property, property_kind) = match member.property {
                    MemberProperty::Ident(identifier)
                        if self.aot.reader_exports.contains_key(&identifier.span) =>
                    {
                        (
                            self.name_text(
                                self.aot.reader_exports[&identifier.span].into(),
                                identifier.span,
                                NameRole::Property,
                                NameSyntax::Identifier,
                            ),
                            PropertyKeyKind::Identifier,
                        )
                    }
                    MemberProperty::Ident(identifier) => (
                        self.ident(identifier, NameRole::Property),
                        PropertyKeyKind::Identifier,
                    ),
                    MemberProperty::Computed(expression) => (
                        self.expression(&expression, NameRole::Reference),
                        PropertyKeyKind::Computed,
                    ),
                    MemberProperty::Private(identifier) => (
                        self.ident(identifier, NameRole::PrivateProperty),
                        PropertyKeyKind::Private,
                    ),
                };
                self.finish(
                    member.span,
                    IrNodeData::MemberExpression {
                        object,
                        property,
                        property_kind,
                        optional: member.optional,
                    },
                )
            }
            Expression::Sequence(sequence) => {
                let expressions = sequence
                    .expressions
                    .iter()
                    .map(|expression| self.expression(expression, NameRole::Reference))
                    .collect();
                let parent = self.next_node();
                let expressions = self.list_for(parent, ChildRole::SequenceItems, expressions);
                self.finish(
                    sequence.span,
                    IrNodeData::SequenceExpression { expressions },
                )
            }
            Expression::TaggedTemplate(tagged) => {
                let tag = self.call_target(&tagged.tag);
                let quasi = self.template_literal(tagged.quasi);
                self.finish(
                    tagged.span,
                    IrNodeData::TaggedTemplateExpression { tag, quasi },
                )
            }
            Expression::Spread(spread) => {
                let argument = self.expression(&spread.argument, NameRole::Reference);
                self.finish(spread.span, IrNodeData::SpreadElement { argument })
            }
            Expression::Await(await_expression) => {
                let argument = self.expression(&await_expression.argument, NameRole::Reference);
                self.finish(
                    await_expression.span,
                    IrNodeData::AwaitExpression { argument },
                )
            }
            Expression::Yield(yield_expression) => {
                let argument = yield_expression
                    .argument
                    .as_ref()
                    .map(|argument| self.expression(argument, NameRole::Reference));
                self.finish(
                    yield_expression.span,
                    IrNodeData::YieldExpression {
                        argument,
                        delegate: yield_expression.delegate,
                    },
                )
            }
            Expression::Import(import_expression) => {
                let source = self.expression(&import_expression.source, NameRole::Reference);
                let options = import_expression
                    .options
                    .as_ref()
                    .map(|options| self.expression(options, NameRole::Reference));
                self.finish(
                    import_expression.span,
                    IrNodeData::ImportExpression { source, options },
                )
            }
        }
    }

    fn template_literal(&mut self, template: &wake_ecma_ast::TemplateLiteral<'_>) -> NodeId {
        let quasis = template
            .quasis
            .iter()
            .map(|quasi| {
                self.finish(
                    quasi.span,
                    IrNodeData::TemplateElement {
                        cooked: quasi.cooked.map(|cooked| self.interner.resolve_js(cooked)),
                        raw: self.interner.resolve(quasi.raw),
                        tail: quasi.tail,
                    },
                )
            })
            .collect();
        let expressions = template
            .expressions
            .iter()
            .map(|expression| self.expression(expression, NameRole::Reference))
            .collect();
        let parent = self.next_node();
        let quasis = self.list_for(parent, ChildRole::TemplateQuasis, quasis);
        let expressions = self.list_for(parent, ChildRole::TemplateExpressions, expressions);
        self.finish(
            template.span,
            IrNodeData::TemplateLiteral {
                quasis,
                expressions,
            },
        )
    }

    fn pattern(&mut self, pattern: &Pattern<'_>) -> NodeId {
        if matches!(pattern, Pattern::Object(_) | Pattern::Array(_))
            && self.fields.contains_key(&pattern.span())
        {
            return self.field_owner(pattern.span(), pattern.span(), NameRole::Binding);
        }
        match pattern {
            Pattern::Ident(identifier) => {
                let name = self.ident(**identifier, NameRole::Binding);
                self.finish(identifier.span, IrNodeData::Identifier { name })
            }
            Pattern::Array(array) => {
                let elements = array
                    .elements
                    .iter()
                    .map(|element| match element {
                        Some(element) => self.pattern(element),
                        None => self.finish_with_origin(
                            IrOrigin::parser_derived(array.span),
                            IrNodeData::Elision,
                        ),
                    })
                    .collect();
                let parent = self.next_node();
                let elements = self.list_for(parent, ChildRole::PatternElements, elements);
                self.finish(array.span, IrNodeData::ArrayPattern { elements })
            }
            Pattern::Object(object) => {
                let properties = object
                    .properties
                    .iter()
                    .map(|property| {
                        let key = self.property_key(property.key, NameRole::Property);
                        let value = self.pattern(&property.value);
                        self.finish(
                            property.span,
                            IrNodeData::ObjectPatternProperty {
                                key,
                                value,
                                shorthand: property.shorthand,
                                computed: property.computed,
                            },
                        )
                    })
                    .collect();
                let rest = object.rest.map(|rest| {
                    let argument = self.pattern(&rest.argument);
                    self.finish(rest.span, IrNodeData::RestPattern { argument })
                });
                let parent = self.next_node();
                let properties = self.list_for(parent, ChildRole::PatternProperties, properties);
                self.finish(object.span, IrNodeData::ObjectPattern { properties, rest })
            }
            Pattern::Assignment(assignment) => {
                let left = self.pattern(&assignment.left);
                let right = self.expression(&assignment.right, NameRole::Reference);
                self.finish(
                    assignment.span,
                    IrNodeData::AssignmentPattern { left, right },
                )
            }
            Pattern::Rest(rest) => {
                let argument = self.pattern(&rest.argument);
                self.finish(rest.span, IrNodeData::RestPattern { argument })
            }
        }
    }

    fn property_key(&mut self, key: PropertyKey<'_>, role: NameRole) -> IrPropertyKey {
        match key {
            PropertyKey::Ident(identifier) => IrPropertyKey {
                kind: PropertyKeyKind::Identifier,
                value: self.ident(identifier, role),
            },
            PropertyKey::String(literal) => {
                let value = self.interner.resolve_js(literal.value);
                IrPropertyKey {
                    kind: PropertyKeyKind::String,
                    value: if let Some(text) = value.as_str() {
                        self.name_text(text.to_owned(), literal.span, role, NameSyntax::String)
                    } else {
                        self.finish(literal.span, IrNodeData::StringLiteral { value })
                    },
                }
            }
            PropertyKey::Number(literal) => IrPropertyKey {
                kind: PropertyKeyKind::Number,
                value: self.finish(
                    literal.span,
                    IrNodeData::NumberLiteral {
                        value: literal.value,
                    },
                ),
            },
            PropertyKey::Computed(expression) => IrPropertyKey {
                kind: PropertyKeyKind::Computed,
                value: self.expression(&expression, NameRole::Reference),
            },
            PropertyKey::Private(identifier) => IrPropertyKey {
                kind: PropertyKeyKind::Private,
                value: self.ident(identifier, NameRole::PrivateProperty),
            },
        }
    }

    fn module_name(
        &mut self,
        name: ModuleExportName,
        fallback_span: Span,
        role: NameRole,
    ) -> IrModuleName {
        match name {
            ModuleExportName::Ident(identifier) => IrModuleName {
                kind: ModuleNameKind::Identifier,
                value: self.ident(identifier, role),
            },
            ModuleExportName::String(name) => IrModuleName {
                kind: ModuleNameKind::String,
                value: self.atom_name(
                    name,
                    fallback_span,
                    role,
                    NameSyntax::String,
                    IrOrigin::parser_derived(fallback_span),
                ),
            },
        }
    }

    fn import_specifier(&mut self, specifier: ImportSpecifier) -> NodeId {
        match specifier {
            ImportSpecifier::Named {
                span,
                imported,
                local,
            } => {
                let imported = Some(
                    if let Some(&reader) = self.aot.reader_exports.get(&local.span) {
                        IrModuleName {
                            kind: ModuleNameKind::Identifier,
                            value: self.name_text(
                                reader.into(),
                                span,
                                NameRole::ImportName,
                                NameSyntax::Identifier,
                            ),
                        }
                    } else {
                        self.module_name(imported, span, NameRole::ImportName)
                    },
                );
                let local = self.ident(local, NameRole::ImportBinding);
                self.finish(
                    span,
                    IrNodeData::ImportSpecifier {
                        kind: ImportSpecifierKind::Named,
                        imported,
                        local,
                    },
                )
            }
            ImportSpecifier::Default { span, local } => {
                let local = self.ident(local, NameRole::ImportBinding);
                self.finish(
                    span,
                    IrNodeData::ImportSpecifier {
                        kind: ImportSpecifierKind::Default,
                        imported: None,
                        local,
                    },
                )
            }
            ImportSpecifier::Namespace { span, local } => {
                let local = self.ident(local, NameRole::ImportBinding);
                self.finish(
                    span,
                    IrNodeData::ImportSpecifier {
                        kind: ImportSpecifierKind::Namespace,
                        imported: None,
                        local,
                    },
                )
            }
        }
    }

    fn import_attributes(&mut self, attributes: &ImportAttributes<'_>) -> NodeId {
        let items = attributes
            .items
            .iter()
            .map(|attribute| {
                let key = match attribute.key {
                    ImportAttributeKey::Ident(id) => IrModuleName {
                        kind: ModuleNameKind::Identifier,
                        value: self.ident(id, NameRole::AttributeKey),
                    },
                    ImportAttributeKey::String(value) => IrModuleName {
                        kind: ModuleNameKind::String,
                        value: self.finish_with_origin(
                            IrOrigin::parser_derived(attribute.span),
                            IrNodeData::StringLiteral {
                                value: self.interner.resolve_js(value),
                            },
                        ),
                    },
                };
                let value = self.finish_with_origin(
                    IrOrigin::parser_derived(attribute.span),
                    IrNodeData::StringLiteral {
                        value: self.interner.resolve_js(attribute.value),
                    },
                );
                self.finish(attribute.span, IrNodeData::ImportAttribute { key, value })
            })
            .collect();
        let parent = self.next_node();
        let items = self.list_for(parent, ChildRole::AttributeItems, items);
        self.finish(
            attributes.span,
            IrNodeData::ImportAttributes {
                keyword: attributes.keyword,
                items,
            },
        )
    }
}
