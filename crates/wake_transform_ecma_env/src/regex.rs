//! Literal-only rewrites. Unsupported constructs leave the entire literal intact.
use crate::{EcmaFeature as F, FeatureSet};
use wake_common::{Atom, Interner};

use bumpalo::Bump;
use wake_common::Span;
use wake_ecma_ast::{
    AVec, ArrayExpression, CallExpression, Expression, Ident, RegExpLiteral, StringLiteral,
};

use crate::{es2024::ascii_set, groups::capture_slots};

fn lower_regex(
    interner: &Interner,
    features: FeatureSet,
    pattern: &str,
    flags: &str,
) -> (Atom, Atom) {
    let sets = features.contains(F::UnicodeSetsRegex) && flags.contains('v');
    let modifiers = features.contains(F::RegexpModifiers) && pattern.contains("(?");
    let original = || (interner.intern(pattern), interner.intern(flags));
    if !(sets || modifiers) || (!sets && flags.contains('v')) {
        return original();
    }
    let Some(rewritten) = rewrite(pattern, flags, sets, modifiers) else {
        return original();
    };
    let mut output_flags = String::new();
    for c in flags.chars() {
        match c {
            'v' if sets => output_flags.push('u'),
            _ => output_flags.push(c),
        }
    }
    (interner.intern(&rewritten), interner.intern(&output_flags))
}

fn rewrite(pattern: &str, flags: &str, sets: bool, modifiers: bool) -> Option<String> {
    let mut out = String::with_capacity(pattern.len());
    let mut input = pattern.chars();
    let mut groups = Vec::new();
    let mut all = flags.contains('s');
    let mut fold = false;
    let mut class = false;
    while let Some(ch) = input.next() {
        match ch {
            '\\' => {
                let escaped = input.next()?;
                if fold || (class && sets) {
                    return None;
                }
                out.push('\\');
                out.push(escaped);
            }
            '[' if !class => {
                if fold {
                    return None;
                }
                if sets && !flags.contains('i') {
                    let bits = ascii_set(&mut input, 0)?;
                    out.push('[');
                    for n in 0..128u8 {
                        if bits & (1u128 << n) != 0 {
                            use std::fmt::Write;
                            write!(&mut out, "\\x{n:02x}").ok()?;
                        }
                    }
                    out.push(']');
                } else {
                    class = true;
                    out.push(ch)
                }
            }
            ']' if class => {
                class = false;
                out.push(ch)
            }
            _ if class => {
                if sets {
                    return None;
                }
                out.push(ch)
            }
            '(' if modifiers => {
                groups.push((all, fold));
                out.push(ch);
                if let Some(rest) = input.as_str().strip_prefix('?')
                    && rest.starts_with(['i', 's', 'm', '-'])
                {
                    let (mode, body) = rest.split_once(':')?;
                    (all, fold) = crate::es2025::local_flags(mode, flags, all, fold)?;
                    input = body.chars();
                    out.push_str("?:");
                } else if fold && input.as_str().starts_with("?<") {
                    return None;
                }
            }
            ')' if modifiers => {
                (all, fold) = groups.pop()?;
                out.push(ch)
            }
            '.' if all && !flags.contains('s') => out.push_str(r"[\s\S]"),
            _ if fold && ch.is_ascii_alphabetic() => {
                out.push('[');
                out.push(ch.to_ascii_lowercase());
                out.push(ch.to_ascii_uppercase());
                out.push(']');
            }
            _ if fold && !ch.is_ascii() => return None,
            _ => out.push(ch),
        }
    }
    Some(out)
}
pub fn regex_expression<'a>(
    arena: &'a Bump,
    interner: &Interner,
    features: FeatureSet,
    span: Span,
    pattern: &str,
    flags: &str,
    mut helper: impl FnMut() -> Atom,
) -> Expression<'a> {
    let groups = if features.contains(F::DuplicateNamedGroupsRegex)
        && pattern.contains("(?<")
        && !flags.contains('v')
    {
        capture_slots(pattern)
    } else {
        None
    };
    let pattern = groups.as_ref().map_or(pattern, |(p, _)| p.as_str());
    let (pattern, flags) = lower_regex(interner, features, pattern, flags);
    let string = |value| Expression::StringLiteral(arena.alloc(StringLiteral { span, value }));
    let expr = {
        Expression::RegExpLiteral(arena.alloc(RegExpLiteral {
            span,
            pattern,
            flags,
        }))
    };
    let Some((_, names)) = groups else {
        return expr;
    };
    let mut elements = AVec::new_in(arena);
    for name in names {
        elements.push(Some(name.map_or(Expression::NullLiteral(span), |n| {
            string(interner.intern_js(n))
        })));
    }
    let mut arguments = AVec::new_in(arena);
    arguments.push(expr);
    arguments.push(Expression::Array(
        arena.alloc(ArrayExpression { span, elements }),
    ));
    let callee = Expression::Identifier(arena.alloc(Ident::new(span, helper())));
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee,
        arguments,
        optional: false,
    }))
}
