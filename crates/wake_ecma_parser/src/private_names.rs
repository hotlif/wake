//! Private references are recorded during parsing. Closing a class resolves
//! forward references and propagates only unresolved names to the outer class.
//! Heritage expressions precede the mark and therefore see the outer scope.
use wake_ecma_ast::{ClassMember, Ident, PropertyKey};

pub(super) fn resolve(uses: &mut Vec<Ident>, start: usize, members: &[ClassMember]) {
    if uses.len() == start {
        return;
    }
    let mut names = super::early::Names::default();
    for member in members {
        let key = match member {
            ClassMember::Method(m) => &m.key,
            ClassMember::Property(p) => &p.key,
            _ => continue,
        };
        if let PropertyKey::Private(id) = key {
            names.insert(id.name);
        }
    }
    let mut out = start;
    for i in start..uses.len() {
        let id = uses[i];
        if !names.contains(&id.name) {
            uses[out] = id;
            out += 1;
        }
    }
    uses.truncate(out);
}

#[cfg(test)]
mod tests {
    use wake_common::Interner;

    use crate::{SourceType, parse, parse_declaration_facts};

    #[test]
    fn private_brand_checks_reject_names_outside_their_lexical_class_scope() {
        for source_type in [SourceType::Module, SourceType::TypeScript, SourceType::Tsx] {
            for source in [
                "#missing in value;",
                "class C { has(value) { return #missing in value; } }",
                "class C { #missing; } #missing in value;",
                "class First { #missing; } class Second { has(value) { return #missing in value; } }",
                "class C extends (#missing in value ? Object : Object) { #missing; }",
                "class Outer { #outer; make() { return class Inner extends (#missing in value ? Object : Object) { #missing; }; } }",
                "class Outer { make() { return class Inner { #missing; }; } has(value) { return #missing in value; } }",
                "class C { #present; static { #missing in value; } }",
            ] {
                let output = parse(source, &Interner::new(), source_type);
                assert!(
                    output.has_errors(),
                    "accepted private name outside its scope: {source}"
                );
                assert!(
                    output.diagnostics.iter().any(|diagnostic| {
                        diagnostic.code.as_deref() == Some("WAKE0200")
                            && diagnostic.message.contains("私有名")
                            && diagnostic.labels.iter().any(|label| {
                                &source[label.span.lo as usize..label.span.hi as usize]
                                    == "#missing"
                            })
                    }),
                    "missing precise private-name diagnostic: {source}: {:?}",
                    output.diagnostics
                );
                if source_type.is_typescript() {
                    assert!(
                        parse_declaration_facts(source, source_type).is_err(),
                        "{source}"
                    );
                }
            }
        }
    }

    #[test]
    fn private_brand_checks_accept_forward_nested_and_static_declarations() {
        for source_type in [SourceType::Module, SourceType::TypeScript, SourceType::Tsx] {
            for source in [
                "class C { has(value) { return #x in value; } #x; }",
                "class C { static has(value) { return #x in value; } static #x; }",
                "class C { static { #x in this; } static #x; }",
                "class C { has(value) { return #method in value; } #method() {} }",
                "class C { has(value) { return #accessor in value; } get #accessor() { return 1; } }",
                "class C { has(value) { return #accessor in value; } set #accessor(value) {} }",
                "class C { [#x in value]() {} #x; }",
                "class Outer { make() { return class Inner { has(value) { return #outer in value; } }; } #outer; }",
                "class Outer { #outer; make() { return class Inner extends (#outer in value ? Object : Object) { #inner; has(value) { return #outer in value && #inner in value; } }; } }",
                "class Outer { #x; make() { return class Inner { #x; has(value) { return #x in value; } }; } has(value) { return #x in value; } }",
                "const C = class { #x; callback() { return function(value) { return #x in value; }; } };",
            ] {
                let output = parse(source, &Interner::new(), source_type);
                assert!(!output.has_errors(), "{source}: {:?}", output.diagnostics);
            }
        }
    }
}
