//! Deep cloning from a borrowed arena AST into a new owning [`ModuleAst`].
//!
//! The clone is intentionally implemented in the AST crate.  Every recursive
//! match is exhaustive, so adding an AST variant makes this module fail to
//! compile until the ownership transfer is defined for that variant.

use crate::schema::Shape;
use std::sync::Arc;
use wake_common::Interner;

use crate::*;

/// Copy `program` and every arena-backed child into a fresh owning [`ModuleAst`].
///
/// Spans, interned atoms, flags, ordering, elisions, import attributes and
/// per-program helper metadata are preserved exactly.  The returned holder has
/// no lifetime relationship with `program`; the source holder may be dropped
/// immediately after this function returns.
pub fn clone_program_owned(program: &Program<'_>) -> ModuleAst {
    let structure_hash = crate::structure_hash(program);
    ModuleAst::from_builder_prehashed(structure_hash, |arena| program.copy_to(arena))
}

/// Copy a borrowed program while attaching the exact source bytes backing its spans.
///
/// This is primarily useful for tests and adapters that only received a borrowed `Program`; the
/// normal parser path already creates a source-owning `ModuleAst` without cloning the tree.
pub fn clone_program_owned_with_source(
    program: &Program<'_>,
    source: Arc<str>,
    interner: &Interner,
) -> ModuleAst {
    let structure_hash = crate::structure_hash(program);
    ModuleAst::from_source_builder_prehashed(source, interner.identity(), structure_hash, |arena| {
        program.copy_to(arena)
    })
}

#[cfg(test)]
mod tests {
    use wake_common::{Interner, Span};

    use super::*;

    #[test]
    fn cloned_program_outlives_its_source_arena() {
        let interner = Interner::new();
        let source = ModuleAst::build_sample(&interner, 32);
        let expected_hash = source.structure_hash();

        let cloned = source.with_ast(clone_program_owned);
        assert_eq!(cloned.structure_hash(), expected_hash);
        cloned.with_ast(|program| {
            assert_eq!(crate::structure_hash(program), expected_hash);
        });

        drop(source);

        cloned.with_ast(|program| {
            assert_eq!(program.body.len(), 1);
            let Statement::VariableDeclaration(declaration) = program.body[0] else {
                panic!("sample clone lost its variable declaration");
            };
            assert_eq!(declaration.declarations.len(), 1);
            assert!(matches!(declaration.declarations[0].id, Pattern::Ident(_)));
            assert!(matches!(
                declaration.declarations[0].init,
                Some(Expression::Binary(_))
            ));
        });
    }

    #[test]
    fn cloned_program_owns_import_attribute_slices_and_preserves_metadata() {
        let interner = Interner::new();
        let type_name = interner.intern("type");
        let json = interner.intern_js("json");
        let source_name = interner.intern_js("./data.json");
        let local_name = interner.intern("data");
        let spread_helper = interner.intern("__spread");
        let object_spread_helper = interner.intern("__object_spread");
        let for_of_helper = interner.intern("__for_of");
        let program_span = Span::new(3, 97);
        let attribute_span = Span::new(35, 55);

        let source = ModuleAst::from_builder(move |arena| {
            let items = arena.alloc_slice_copy(&[ImportAttribute {
                span: attribute_span,
                key: ImportAttributeKey::Ident(Ident::new(attribute_span, type_name)),
                value: json,
            }]);
            let attributes = arena.alloc(ImportAttributes {
                span: attribute_span,
                keyword: AttributesKeyword::With,
                items,
            });
            let mut specifiers = AVec::new_in(arena);
            specifiers.push(ImportSpecifier::Default {
                span: Span::new(10, 14),
                local: Ident::new(Span::new(10, 14), local_name),
            });
            let import = arena.alloc(ImportDeclaration {
                span: program_span,
                specifiers,
                source: source_name,
                attributes: Some(attributes),
            });
            let mut program = Program::new_in(arena, SourceType::TypeScript);
            program.span = program_span;
            program.strict = false;
            program.spread_helper = Some(spread_helper);
            program.object_spread_helper = Some(object_spread_helper);
            program.for_of_helper = Some(for_of_helper);
            program.body.push(Statement::Import(import));
            program
        });

        let source_items_address = source.with_ast(|program| {
            let Statement::Import(declaration) = program.body[0] else {
                unreachable!();
            };
            declaration.attributes.unwrap().items.as_ptr() as usize
        });
        let cloned = source.with_ast(clone_program_owned);
        let cloned_items_address = cloned.with_ast(|program| {
            let Statement::Import(declaration) = program.body[0] else {
                unreachable!();
            };
            declaration.attributes.unwrap().items.as_ptr() as usize
        });
        assert_ne!(source_items_address, cloned_items_address);
        assert_eq!(source.structure_hash(), cloned.structure_hash());

        drop(source);

        cloned.with_ast(|program| {
            assert_eq!(program.span, program_span);
            assert_eq!(program.source_type, SourceType::TypeScript);
            assert!(!program.strict);
            assert_eq!(program.spread_helper, Some(spread_helper));
            assert_eq!(program.object_spread_helper, Some(object_spread_helper));
            assert_eq!(program.for_of_helper, Some(for_of_helper));
            assert_eq!(crate::structure_hash(program), cloned.structure_hash());

            let Statement::Import(declaration) = program.body[0] else {
                panic!("clone lost its import declaration");
            };
            assert_eq!(declaration.span, program_span);
            assert_eq!(declaration.source, source_name);
            let attributes = declaration
                .attributes
                .expect("attributes must survive clone");
            assert_eq!(attributes.span, attribute_span);
            assert_eq!(attributes.keyword, AttributesKeyword::With);
            assert_eq!(attributes.items.len(), 1);
            assert_eq!(attributes.items[0].span, attribute_span);
            assert_eq!(attributes.items[0].value, json);
            let ImportAttributeKey::Ident(key) = attributes.items[0].key else {
                panic!("attribute key kind changed during clone");
            };
            assert_eq!(key.name, type_name);
        });
    }
}
