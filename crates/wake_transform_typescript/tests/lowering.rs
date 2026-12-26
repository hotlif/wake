use bumpalo::Bump;
use wake_common::{Interner, Span};
use wake_ecma_ast::{Expression, Ident, Pattern, Statement};
use wake_transform::SyntaxTransform;
use wake_transform_typescript::{TransformOptions, TypeScript};

#[test]
fn erasable_syntax_diagnostics_follow_check_mode() {
    let mut script = wake_common::ScriptOptions {
        erasable_syntax_only: true,
        ..Default::default()
    };
    assert!(TransformOptions::resolve(&script).erasable_only);
    script.no_check = true;
    assert!(!TransformOptions::resolve(&script).erasable_only);
}

#[test]
fn enum_keeps_the_declaration_origin_and_distinguishes_the_generated_parameter() {
    let arena = Bump::new();
    let names = Interner::new();
    let ts = TypeScript::new(&arena, &names);
    let id = Ident::new(Span::new(5, 6), names.intern("E"));
    let mut builder = ts.enumeration(id);
    builder.member(names.intern_js_from_atom(names.intern("A")), None);
    let span = Span::new(0, 12);
    let Statement::VariableDeclaration(decl) = builder.lower(span) else {
        panic!("expected enum declaration");
    };
    assert_eq!(decl.span, span);
    let var = &decl.declarations[0];
    let Pattern::Ident(binding) = var.id else {
        panic!("expected enum name")
    };
    assert_eq!(binding.span, id.span);
    let Some(Expression::Call(call)) = var.init else {
        panic!("expected IIFE")
    };
    let Expression::Function(function) = call.callee else {
        panic!("expected function")
    };
    let Pattern::Ident(parameter) = function.params[0] else {
        panic!("expected enum parameter")
    };
    assert_eq!(parameter.name, id.name);
    assert_eq!(parameter.span, Span::at(id.span.hi));
}
