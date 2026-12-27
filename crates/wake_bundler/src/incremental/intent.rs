//! Record literal click imports before JSX lowering, without rewriting source.
use std::cell::RefCell;
use wake_common::{FxHashSet, Interner};
use wake_ecma_ast::{ArrowBody, Expression, ObjectMember, PropertyKey};

pub(super) const VERSION: u64 = u64::from_le_bytes(*b"intent01");
pub(super) fn token(spec: &str) -> String {
    format!("{:016x}", super::stable_text_hash(spec))
}

#[derive(Default)]
pub(super) struct Buttons(RefCell<Option<Box<FxHashSet<String>>>>);
impl Buttons {
    pub(super) fn finish(self) -> Option<Box<FxHashSet<String>>> {
        self.0.into_inner()
    }
}
impl wake_ecma_parser::JsxAttributes for Buttons {
    fn cache_key(&self) -> u64 {
        VERSION
    }
    fn attribute(
        &self,
        interner: &Interner,
        tag: &Expression<'_>,
        props: &[ObjectMember<'_>],
    ) -> Option<(usize, &'static str, String)> {
        let Expression::StringLiteral(tag) = tag else {
            return None;
        };
        if !matches!(
            interner.resolve_js(tag.value).as_str(),
            Some("button" | "a")
        ) {
            return None;
        }
        let mut click = None;
        for (index, member) in props.iter().enumerate() {
            let ObjectMember::Property(prop) = member else {
                return None;
            };
            if let PropertyKey::Ident(id) = prop.key
                && interner.resolve(id.name) == "onClick"
            {
                if click.is_some() {
                    return None;
                }
                click = Some((index, &prop.value));
            }
        }
        let (index, Expression::Arrow(arrow)) = click? else {
            return None;
        };
        let ArrowBody::Expression(Expression::Import(import)) = arrow.body else {
            return None;
        };
        let Expression::StringLiteral(value) = import.source else {
            return None;
        };
        let text = interner.resolve_js(value.value);
        let spec = text.as_str()?;
        if import.options.is_some() || !spec.starts_with('.') {
            return None;
        }
        self.0
            .borrow_mut()
            .get_or_insert_with(Default::default)
            .insert(spec.to_owned());
        Some((index, "data-wake-intent", token(spec)))
    }
}
