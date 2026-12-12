use super::{
    EcmaFeature, FeatureSet, default_parameter_statement, member, require_object_coercible_check,
    rest_parameter_statement, rest_parameter_value, to_array, to_property_key, to_string_key,
};
use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::{
    AVec, ArrayExpression, BinaryExpression, BinaryOperator, CallExpression, ConditionalExpression,
    Expression, Function, FunctionBody, Ident, MemberExpression, MemberProperty, ObjectPattern,
    Pattern, PropertyKey, RestElement, Statement, StringLiteral, UnaryExpression, UnaryOperator,
    VarKind, VariableDeclaration, VariableDeclarator, Visit,
};

/// Number of collision-free temporary names needed to lower one variable declarator.
pub fn destructuring_temporary_count(pattern: Pattern<'_>) -> usize {
    match pattern {
        Pattern::Ident(_) => 0,
        Pattern::Rest(rest) => destructuring_temporary_count(rest.argument),
        Pattern::Assignment(assignment) => 1 + destructuring_temporary_count(assignment.left),
        Pattern::Array(array) => {
            1 + array
                .elements
                .iter()
                .flatten()
                .map(|pattern| destructuring_temporary_count(*pattern))
                .sum::<usize>()
        }
        Pattern::Object(object) => {
            2 + object
                .properties
                .iter()
                .map(|property| destructuring_temporary_count(property.value))
                .sum::<usize>()
                + if object.rest.is_some() {
                    2 * object
                        .properties
                        .iter()
                        .filter(|property| matches!(property.key, PropertyKey::Computed(_)))
                        .count()
                } else {
                    0
                }
        }
    }
}

pub fn pattern_has_object_rest(pattern: Pattern<'_>) -> bool {
    match pattern {
        Pattern::Ident(_) => false,
        Pattern::Rest(rest) => pattern_has_object_rest(rest.argument),
        Pattern::Assignment(assignment) => pattern_has_object_rest(assignment.left),
        Pattern::Array(array) => array
            .elements
            .iter()
            .flatten()
            .any(|pattern| pattern_has_object_rest(*pattern)),
        Pattern::Object(object) => {
            object.rest.is_some()
                || object
                    .properties
                    .iter()
                    .any(|property| pattern_has_object_rest(property.value))
        }
    }
}

/// Whether a binding pattern must be lowered for the selected feature set.
///
/// `ObjectRestSpread` is intentionally considered independently from `Destructuring`: targets
/// such as Chrome 55 support ordinary destructuring while still requiring object-rest lowering.
pub fn binding_pattern_needs_lowering(features: FeatureSet, pattern: Pattern<'_>) -> bool {
    if !features.contains(EcmaFeature::Destructuring)
        && !features.contains(EcmaFeature::ObjectRestSpread)
    {
        return false;
    }

    match pattern {
        Pattern::Ident(_) => false,
        Pattern::Rest(rest) => binding_pattern_needs_lowering(features, rest.argument),
        Pattern::Assignment(assignment) => {
            binding_pattern_needs_lowering(features, assignment.left)
        }
        Pattern::Array(_) | Pattern::Object(_) => {
            features.contains(EcmaFeature::Destructuring)
                || (features.contains(EcmaFeature::ObjectRestSpread)
                    && pattern_has_object_rest(pattern))
        }
    }
}

pub fn complex_parameter_temporary_count(params: &[Pattern<'_>]) -> usize {
    params
        .iter()
        .copied()
        .map(|param| match param {
            Pattern::Array(_) | Pattern::Object(_) => 1 + destructuring_temporary_count(param),
            Pattern::Assignment(assignment)
                if matches!(assignment.left, Pattern::Array(_) | Pattern::Object(_)) =>
            {
                1 + destructuring_temporary_count(assignment.left)
            }
            Pattern::Rest(rest) if !matches!(rest.argument, Pattern::Ident(_)) => {
                1 + destructuring_temporary_count(rest.argument)
            }
            _ => 0,
        })
        .sum()
}

/// Exact number of collision-free names consumed when lowering parameters for `features`.
pub fn complex_parameter_temporary_count_for_features(
    features: FeatureSet,
    params: &[Pattern<'_>],
) -> usize {
    if !features.contains(EcmaFeature::FunctionParameters)
        && !features.contains(EcmaFeature::Destructuring)
        && !features.contains(EcmaFeature::ObjectRestSpread)
    {
        return 0;
    }

    params
        .iter()
        .copied()
        .map(|param| match param {
            Pattern::Array(_) | Pattern::Object(_)
                if binding_pattern_needs_lowering(features, param) =>
            {
                1 + destructuring_temporary_count(param)
            }
            Pattern::Assignment(assignment)
                if matches!(assignment.left, Pattern::Array(_) | Pattern::Object(_))
                    && (features.contains(EcmaFeature::FunctionParameters)
                        || binding_pattern_needs_lowering(features, assignment.left)) =>
            {
                1 + destructuring_temporary_count(assignment.left)
            }
            Pattern::Rest(rest)
                if !matches!(rest.argument, Pattern::Ident(_))
                    && features.contains(EcmaFeature::FunctionParameters) =>
            {
                destructuring_temporary_count(rest.argument)
            }
            Pattern::Rest(rest)
                if !matches!(rest.argument, Pattern::Ident(_))
                    && binding_pattern_needs_lowering(features, rest.argument) =>
            {
                1 + destructuring_temporary_count(rest.argument)
            }
            _ => 0,
        })
        .sum()
}

fn pattern_contains_array(pattern: Pattern<'_>) -> bool {
    match pattern {
        Pattern::Ident(_) => false,
        Pattern::Rest(rest) => pattern_contains_array(rest.argument),
        Pattern::Assignment(assignment) => pattern_contains_array(assignment.left),
        Pattern::Array(_) => true,
        Pattern::Object(object) => {
            object
                .properties
                .iter()
                .any(|property| pattern_contains_array(property.value))
                || object
                    .rest
                    .is_some_and(|rest| pattern_contains_array(rest.argument))
        }
    }
}

/// Whether parameter lowering will materialize an array binding through the iterator helper.
pub fn complex_parameters_need_iterator_helper(
    features: FeatureSet,
    params: &[Pattern<'_>],
) -> bool {
    params.iter().copied().any(|param| match param {
        Pattern::Array(_) | Pattern::Object(_)
            if binding_pattern_needs_lowering(features, param) =>
        {
            pattern_contains_array(param)
        }
        Pattern::Assignment(assignment)
            if matches!(assignment.left, Pattern::Array(_) | Pattern::Object(_))
                && (features.contains(EcmaFeature::FunctionParameters)
                    || binding_pattern_needs_lowering(features, assignment.left)) =>
        {
            pattern_contains_array(assignment.left)
        }
        Pattern::Rest(rest)
            if !matches!(rest.argument, Pattern::Ident(_))
                && (features.contains(EcmaFeature::FunctionParameters)
                    || binding_pattern_needs_lowering(features, rest.argument)) =>
        {
            pattern_contains_array(rest.argument)
        }
        _ => false,
    })
}

/// Whether moving unsupported parameter syntax into `body` would change identifier resolution.
///
/// A function with a non-simple parameter list evaluates defaults and computed binding keys in a
/// ParameterEnvironment outside the function body's lexical/variable environments. Injecting the
/// lowered expressions at the start of the body can therefore make a body-local `let`, `const`,
/// `class`, `var` or function declaration shadow the name that the source parameter expression
/// resolved to. Keep the source parameter list in that case until parameter environments can be
/// represented explicitly by the lowering pipeline.
///
/// Only expressions belonging to parameters that this feature set would actually move are
/// inspected. This keeps an unrelated native default from blocking object-rest-only lowering.
pub fn parameter_lowering_has_body_binding_conflict(
    features: FeatureSet,
    params: &[Pattern<'_>],
    body: &FunctionBody<'_>,
) -> bool {
    let mut body_bindings = Vec::new();

    // These declarations are scoped to the function body block and are visible (or in TDZ) at
    // every injected initializer position. Nested lexical declarations do not shadow a body-top
    // initializer, so collect only direct body statements here.
    for statement in body.statements.iter() {
        match statement {
            Statement::VariableDeclaration(declaration)
                if !matches!(declaration.kind, VarKind::Var) =>
            {
                for declarator in declaration.declarations.iter() {
                    collect_binding_atoms(declarator.id, &mut body_bindings);
                }
            }
            Statement::ClassDeclaration(class) => {
                if let Some(id) = class.id {
                    body_bindings.push(id.name);
                }
            }
            _ => {}
        }
    }

    // `var` and function declarations are function-scoped even when nested in a statement. They
    // are not visible while source parameters run, but become visible to body-injected code.
    let mut collector = BodyVarBindingCollector {
        bindings: &mut body_bindings,
    };
    for statement in body.statements.iter() {
        collector.visit_statement(statement);
    }

    if body_bindings.is_empty() {
        return false;
    }

    let mut references = LoweredParameterReferenceVisitor {
        body_bindings: &body_bindings,
        conflict: false,
    };
    for parameter in params.iter().copied() {
        visit_moved_parameter_expressions(&mut references, features, parameter);
        if references.conflict {
            return true;
        }
    }
    false
}

fn collect_binding_atoms(pattern: Pattern<'_>, output: &mut Vec<Atom>) {
    match pattern {
        Pattern::Ident(ident) => output.push(ident.name),
        Pattern::Rest(rest) => collect_binding_atoms(rest.argument, output),
        Pattern::Assignment(assignment) => collect_binding_atoms(assignment.left, output),
        Pattern::Array(array) => {
            for element in array.elements.iter().flatten().copied() {
                collect_binding_atoms(element, output);
            }
        }
        Pattern::Object(object) => {
            for property in object.properties.iter() {
                collect_binding_atoms(property.value, output);
            }
            if let Some(rest) = object.rest {
                collect_binding_atoms(rest.argument, output);
            }
        }
    }
}

struct BodyVarBindingCollector<'b> {
    bindings: &'b mut Vec<Atom>,
}

impl<'a> Visit<'a> for BodyVarBindingCollector<'_> {
    fn visit_statement(&mut self, node: &Statement<'a>) {
        match node {
            Statement::VariableDeclaration(declaration) => {
                if declaration.kind == VarKind::Var {
                    for declarator in declaration.declarations.iter() {
                        collect_binding_atoms(declarator.id, self.bindings);
                    }
                }
            }
            Statement::FunctionDeclaration(function) => {
                if let Some(id) = function.id {
                    self.bindings.push(id.name);
                }
            }
            Statement::ClassDeclaration(_) => {}
            _ => wake_ecma_ast::walk_statement(self, node),
        }
    }

    // Do not attribute declarations owned by nested execution scopes to the outer body.
    fn visit_expression(&mut self, node: &Expression<'a>) {
        if !matches!(node, Expression::Arrow(_)) {
            wake_ecma_ast::walk_expression(self, node);
        }
    }

    fn visit_function(&mut self, _node: &Function<'a>) {}

    fn visit_class(&mut self, _node: &wake_ecma_ast::Class<'a>) {}
}

struct LoweredParameterReferenceVisitor<'b> {
    body_bindings: &'b [Atom],
    conflict: bool,
}

impl<'a> Visit<'a> for LoweredParameterReferenceVisitor<'_> {
    fn visit_ident(&mut self, node: &Ident) {
        if self.body_bindings.contains(&node.name) {
            self.conflict = true;
        }
    }

    /// Binding identifiers declare names; only defaults and computed keys are reads performed
    /// while materializing a pattern.
    fn visit_pattern(&mut self, node: &Pattern<'a>) {
        if self.conflict {
            return;
        }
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
}

fn visit_moved_parameter_expressions<'a>(
    visitor: &mut LoweredParameterReferenceVisitor<'_>,
    features: FeatureSet,
    parameter: Pattern<'a>,
) {
    if features.contains(EcmaFeature::FunctionParameters) {
        match parameter {
            Pattern::Assignment(assignment) if matches!(assignment.left, Pattern::Ident(_)) => {
                visitor.visit_expression(&assignment.right);
                return;
            }
            Pattern::Rest(rest) if matches!(rest.argument, Pattern::Ident(_)) => return,
            _ => {}
        }
    }

    if let Pattern::Rest(rest) = parameter
        && !matches!(rest.argument, Pattern::Ident(_))
        && (features.contains(EcmaFeature::FunctionParameters)
            || binding_pattern_needs_lowering(features, rest.argument))
    {
        visitor.visit_pattern(&rest.argument);
        return;
    }

    match parameter {
        Pattern::Array(_) | Pattern::Object(_)
            if binding_pattern_needs_lowering(features, parameter) =>
        {
            visitor.visit_pattern(&parameter);
        }
        Pattern::Assignment(assignment)
            if matches!(assignment.left, Pattern::Array(_) | Pattern::Object(_))
                && (features.contains(EcmaFeature::FunctionParameters)
                    || binding_pattern_needs_lowering(features, assignment.left)) =>
        {
            visitor.visit_pattern(&assignment.left);
            visitor.visit_expression(&assignment.right);
        }
        _ => {}
    }
}

/// Lower structured function parameters to temporary identifiers plus body-local `var`
/// destructuring declarations.
pub fn lower_complex_parameters<'a>(
    arena: &'a Bump,
    interner: &Interner,
    iterator_helper: Atom,
    object_helper: Atom,
    features: FeatureSet,
    function: &'a Function<'a>,
    temporaries: &[Atom],
) -> &'a Function<'a> {
    let has_binding_parameter_to_lower = function
        .params
        .iter()
        .copied()
        .any(|param| binding_pattern_needs_lowering(features, param));
    if function.body.is_none()
        || (!features.contains(EcmaFeature::Destructuring)
            && !features.contains(EcmaFeature::FunctionParameters)
            && !has_binding_parameter_to_lower)
    {
        return function;
    }
    let mut temps = temporaries.iter().copied();
    let mut params = AVec::with_capacity_in(function.params.len(), arena);
    let mut initializers = AVec::new_in(arena);
    for (index, param) in function.params.iter().copied().enumerate() {
        if features.contains(EcmaFeature::FunctionParameters) {
            match param {
                Pattern::Assignment(assignment) if matches!(assignment.left, Pattern::Ident(_)) => {
                    let Pattern::Ident(ident) = assignment.left else {
                        unreachable!()
                    };
                    params.push(Pattern::Ident(ident));
                    initializers.push(default_parameter_statement(
                        arena,
                        assignment.span,
                        ident,
                        assignment.right,
                    ));
                    continue;
                }
                Pattern::Rest(rest) if matches!(rest.argument, Pattern::Ident(_)) => {
                    let Pattern::Ident(ident) = rest.argument else {
                        unreachable!()
                    };
                    initializers.push(rest_parameter_statement(
                        arena, interner, rest.span, ident, index,
                    ));
                    continue;
                }
                _ => {}
            }
        }
        if let Pattern::Rest(rest) = param
            && !matches!(rest.argument, Pattern::Ident(_))
            && (features.contains(EcmaFeature::FunctionParameters)
                || binding_pattern_needs_lowering(features, rest.argument))
        {
            let value = if features.contains(EcmaFeature::FunctionParameters) {
                rest_parameter_value(arena, interner, rest.span, index)
            } else {
                // The target supports rest parameters, but not some syntax within the binding
                // pattern. Keep native argument collection and move only the destructuring into
                // the body so arrow `this`/ordinary-function `arguments` semantics stay intact.
                let argument_atom = temps.next().expect("temporary count matches parameters");
                let argument_ident = arena.alloc(Ident::new(rest.span, argument_atom));
                params.push(Pattern::Rest(arena.alloc(RestElement {
                    span: rest.span,
                    argument: Pattern::Ident(argument_ident),
                })));
                Expression::Identifier(argument_ident)
            };
            let mut declarations = AVec::new_in(arena);
            lower_pattern_binding(
                arena,
                interner,
                iterator_helper,
                object_helper,
                VarKind::Var,
                rest.argument,
                value,
                &mut temps,
                &mut declarations,
            );
            initializers.push(Statement::VariableDeclaration(arena.alloc(
                VariableDeclaration {
                    span: rest.span,
                    kind: VarKind::Var,
                    declarations,
                },
            )));
            continue;
        }
        let (pattern, default) = match param {
            Pattern::Array(_) | Pattern::Object(_)
                if binding_pattern_needs_lowering(features, param) =>
            {
                (param, None)
            }
            Pattern::Assignment(assignment)
                if matches!(assignment.left, Pattern::Array(_) | Pattern::Object(_))
                    && (features.contains(EcmaFeature::FunctionParameters)
                        || binding_pattern_needs_lowering(features, assignment.left)) =>
            {
                (assignment.left, Some(assignment.right))
            }
            _ => {
                params.push(param);
                continue;
            }
        };
        let argument_atom = temps.next().expect("temporary count matches parameters");
        let argument_ident = arena.alloc(Ident::new(param.span(), argument_atom));
        params.push(Pattern::Ident(argument_ident));
        let argument = Expression::Identifier(argument_ident);
        let value = default.map_or(argument, |fallback| {
            undefined_fallback(arena, param.span(), argument, fallback)
        });
        let mut declarations = AVec::new_in(arena);
        lower_pattern_binding(
            arena,
            interner,
            iterator_helper,
            object_helper,
            VarKind::Var,
            pattern,
            value,
            &mut temps,
            &mut declarations,
        );
        initializers.push(Statement::VariableDeclaration(arena.alloc(
            VariableDeclaration {
                span: param.span(),
                kind: VarKind::Var,
                declarations,
            },
        )));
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

/// Lower a variable declarator destructuring pattern into flat declarators. Structured values and
/// defaults are captured before reuse, preserving getter calls and RHS single-evaluation.
pub fn lower_variable_destructuring<'a>(
    arena: &'a Bump,
    interner: &Interner,
    iterator_helper: Atom,
    object_helper: Atom,
    features: FeatureSet,
    kind: VarKind,
    declarator: VariableDeclarator<'a>,
    temporaries: &[Atom],
) -> AVec<'a, VariableDeclarator<'a>> {
    let mut output = AVec::new_in(arena);
    if !binding_pattern_needs_lowering(features, declarator.id) || declarator.init.is_none() {
        output.push(declarator);
        return output;
    }
    let mut temps = temporaries.iter().copied();
    lower_pattern_binding(
        arena,
        interner,
        iterator_helper,
        object_helper,
        kind,
        declarator.id,
        declarator.init.expect("checked above"),
        &mut temps,
        &mut output,
    );
    output
}

fn lower_pattern_binding<'a>(
    arena: &'a Bump,
    interner: &Interner,
    iterator_helper: Atom,
    object_helper: Atom,
    kind: VarKind,
    pattern: Pattern<'a>,
    value: Expression<'a>,
    temps: &mut impl Iterator<Item = Atom>,
    output: &mut AVec<'a, VariableDeclarator<'a>>,
) {
    match pattern {
        Pattern::Ident(ident) => output.push(VariableDeclarator {
            span: ident.span,
            id: pattern,
            init: Some(value),
        }),
        Pattern::Rest(rest) => {
            lower_pattern_binding(
                arena,
                interner,
                iterator_helper,
                object_helper,
                kind,
                rest.argument,
                value,
                temps,
                output,
            );
        }
        Pattern::Assignment(assignment) => {
            let captured = capture_value(arena, assignment.span, kind, value, temps, output);
            let fallback = undefined_fallback(arena, assignment.span, captured, assignment.right);
            lower_pattern_binding(
                arena,
                interner,
                iterator_helper,
                object_helper,
                kind,
                assignment.left,
                fallback,
                temps,
                output,
            );
        }
        Pattern::Array(array) => {
            let limit = if array
                .elements
                .iter()
                .flatten()
                .any(|element| matches!(element, Pattern::Rest(_)))
            {
                None
            } else {
                Some(array.elements.len())
            };
            let captured = capture_value(
                arena,
                array.span,
                kind,
                to_array(arena, iterator_helper, array.span, value, limit),
                temps,
                output,
            );
            for (index, element) in array.elements.iter().copied().enumerate() {
                let Some(element) = element else { continue };
                let extracted = match element {
                    Pattern::Rest(rest) => {
                        let slice = member(arena, interner, rest.span, captured, "slice");
                        let mut arguments = AVec::with_capacity_in(1, arena);
                        arguments.push(Expression::NumberLiteral(arena.alloc(
                            wake_ecma_ast::NumberLiteral {
                                span: rest.span,
                                value: index as f64,
                            },
                        )));
                        let value = Expression::Call(arena.alloc(CallExpression {
                            span: rest.span,
                            callee: slice,
                            arguments,
                            optional: false,
                        }));
                        lower_pattern_binding(
                            arena,
                            interner,
                            iterator_helper,
                            object_helper,
                            kind,
                            rest.argument,
                            value,
                            temps,
                            output,
                        );
                        continue;
                    }
                    _ => Expression::Member(arena.alloc(MemberExpression {
                        span: element.span(),
                        object: captured,
                        property: MemberProperty::Computed(Expression::NumberLiteral(arena.alloc(
                            wake_ecma_ast::NumberLiteral {
                                span: element.span(),
                                value: index as f64,
                            },
                        ))),
                        optional: false,
                    })),
                };
                lower_pattern_binding(
                    arena,
                    interner,
                    iterator_helper,
                    object_helper,
                    kind,
                    element,
                    extracted,
                    temps,
                    output,
                );
            }
        }
        Pattern::Object(object) => {
            lower_object_pattern(
                arena,
                interner,
                iterator_helper,
                object_helper,
                kind,
                object,
                value,
                temps,
                output,
            );
        }
    }
}

fn lower_object_pattern<'a>(
    arena: &'a Bump,
    interner: &Interner,
    iterator_helper: Atom,
    object_helper: Atom,
    kind: VarKind,
    object: &'a ObjectPattern<'a>,
    value: Expression<'a>,
    temps: &mut impl Iterator<Item = Atom>,
    output: &mut AVec<'a, VariableDeclarator<'a>>,
) {
    let captured = capture_value(arena, object.span, kind, value, temps, output);
    // Object binding patterns perform RequireObjectCoercible before evaluating any computed
    // property keys. Keep this explicit even for `{}`: unlike a member read, an empty pattern has
    // no later operation that would otherwise throw for null/undefined.
    capture_value(
        arena,
        object.span,
        kind,
        require_object_coercible_check(arena, object.span, captured),
        temps,
        output,
    );
    let mut excluded = AVec::with_capacity_in(object.properties.len(), arena);
    for property in object.properties.iter() {
        let (member_property, excluded_key) = match property.key {
            PropertyKey::Ident(ident) => (
                MemberProperty::Ident(ident),
                Expression::StringLiteral(arena.alloc(StringLiteral {
                    span: ident.span,
                    value: interner.intern_js_from_atom(ident.name),
                })),
            ),
            PropertyKey::Computed(expression) => {
                let key = if object.rest.is_some() {
                    let raw = capture_value(arena, property.span, kind, expression, temps, output);
                    capture_value(
                        arena,
                        property.span,
                        kind,
                        to_property_key(arena, interner, property.span, raw),
                        temps,
                        output,
                    )
                } else {
                    expression
                };
                (MemberProperty::Computed(key), key)
            }
            PropertyKey::String(string) => {
                let key = Expression::StringLiteral(string);
                (MemberProperty::Computed(key), key)
            }
            PropertyKey::Number(number) => {
                let property = Expression::NumberLiteral(number);
                let excluded = to_string_key(arena, interner, number.span, property);
                (MemberProperty::Computed(property), excluded)
            }
            PropertyKey::Private(ident) => (
                MemberProperty::Private(ident),
                Expression::StringLiteral(arena.alloc(StringLiteral {
                    span: ident.span,
                    value: interner.intern_js_from_atom(ident.name),
                })),
            ),
        };
        excluded.push(Some(excluded_key));
        let extracted = Expression::Member(arena.alloc(MemberExpression {
            span: property.span,
            object: captured,
            property: member_property,
            optional: false,
        }));
        lower_pattern_binding(
            arena,
            interner,
            iterator_helper,
            object_helper,
            kind,
            property.value,
            extracted,
            temps,
            output,
        );
    }
    if let Some(rest) = object.rest {
        let helper = Expression::Identifier(arena.alloc(Ident::new(rest.span, object_helper)));
        let callee = member(arena, interner, rest.span, helper, "rest");
        let excluded = Expression::Array(arena.alloc(ArrayExpression {
            span: rest.span,
            elements: excluded,
        }));
        let mut arguments = AVec::with_capacity_in(2, arena);
        arguments.push(captured);
        arguments.push(excluded);
        let rest_value = Expression::Call(arena.alloc(CallExpression {
            span: rest.span,
            callee,
            arguments,
            optional: false,
        }));
        lower_pattern_binding(
            arena,
            interner,
            iterator_helper,
            object_helper,
            kind,
            rest.argument,
            rest_value,
            temps,
            output,
        );
    }
}

fn capture_value<'a>(
    arena: &'a Bump,
    span: Span,
    kind: VarKind,
    value: Expression<'a>,
    temps: &mut impl Iterator<Item = Atom>,
    output: &mut AVec<'a, VariableDeclarator<'a>>,
) -> Expression<'a> {
    let atom = temps.next().expect("temporary count matches pattern");
    let ident = arena.alloc(Ident::new(span, atom));
    output.push(VariableDeclarator {
        span,
        id: Pattern::Ident(ident),
        init: Some(value),
    });
    let _ = kind;
    Expression::Identifier(ident)
}

pub(super) fn undefined_fallback<'a>(
    arena: &'a Bump,
    span: Span,
    value: Expression<'a>,
    fallback: Expression<'a>,
) -> Expression<'a> {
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
    Expression::Conditional(arena.alloc(ConditionalExpression {
        span,
        test,
        consequent: fallback,
        alternate: value,
    }))
}
