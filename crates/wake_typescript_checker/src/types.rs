use std::sync::Arc;
use wake_common::FxHashMap;

pub(crate) type Bindings = FxHashMap<String, Ty>;
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Field {
    pub name: String,
    pub ty: Ty,
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Ty {
    // Unmodelled syntax and any stay permissive. An explicit TypeScript
    // unknown requires narrowing before it can flow into a concrete type.
    Unknown,
    ExplicitUnknown,
    Recursive,
    Primitive(u8),
    Literal(Arc<str>),
    Union(Arc<[Ty]>),
    Param(Arc<str>),
    Object(Arc<[Field]>),
    Array(Arc<Ty>),
}

impl Ty {
    // A small local declaration can embed the previous component result
    // multiple times. Limit the *expanded* tree before comparing it or using
    // it as another iteration's input, even when children share storage.
    pub(super) fn bounded(&self, depth: usize, work: &mut usize) -> bool {
        if depth > 128 || *work == 0 {
            return false;
        }
        *work -= 1;
        match self {
            Self::Union(items) => items.iter().all(|t| t.bounded(depth + 1, work)),
            Self::Object(fields) => fields.iter().all(|f| f.ty.bounded(depth + 1, work)),
            Self::Array(t) => t.bounded(depth + 1, work),
            _ => true,
        }
    }

    pub const NUMBER: Self = Self::Primitive(1);
    pub const STRING: Self = Self::Primitive(2);
    pub const BOOLEAN: Self = Self::Primitive(4);
    pub const BIGINT: Self = Self::Primitive(8);
    pub const NULL: Self = Self::Primitive(16);
    pub const UNDEFINED: Self = Self::Primitive(32);
    const NAMES: [&'static str; 6] = ["number", "string", "boolean", "bigint", "null", "undefined"];
    pub fn primitive(s: &str) -> Option<Self> {
        let mut bits = 0;
        for name in s.split('|') {
            bits |= 1 << Self::NAMES.iter().position(|&n| n == name.trim())?;
        }
        Some(Self::Primitive(bits))
    }
    // Normalize after alias expansion and generic substitution too. Identical
    // unions should keep the same export signature regardless of source order.
    pub fn union(items: Vec<Self>) -> Self {
        let mut mask = 0;
        let mut alternatives = Vec::new();
        let mut add = |item: Self| match item {
            Self::Primitive(bits) => mask |= bits,
            other => alternatives.push(other),
        };
        for item in items {
            if let Self::Union(nested) = item {
                for member in nested.iter() {
                    add(member.clone());
                }
            } else {
                add(item)
            }
        }
        if mask != 0 {
            alternatives.push(Self::Primitive(mask));
        }
        if alternatives.contains(&Self::ExplicitUnknown) {
            return if alternatives.contains(&Self::Unknown) {
                Self::Unknown
            } else {
                Self::ExplicitUnknown
            };
        }
        alternatives.sort_unstable();
        alternatives.dedup();
        match alternatives.len() {
            0 => Self::Unknown,
            1 => alternatives.pop().unwrap(),
            _ => Self::Union(alternatives.into()),
        }
    }
    pub fn name(&self) -> String {
        match self {
            Self::Recursive => "recursive type".into(),
            Self::Unknown | Self::ExplicitUnknown => "unknown".into(),
            Self::Literal(s) => format!("'{s}'"),
            Self::Union(types) => types.iter().map(Self::name).collect::<Vec<_>>().join(" | "),
            Self::Primitive(bits) => Self::NAMES
                .iter()
                .enumerate()
                .filter_map(|(i, s)| (bits & (1 << i) != 0).then_some(*s))
                .collect::<Vec<_>>()
                .join(" | "),
            Self::Param(p) => p.to_string(),
            Self::Array(t) => format!("{}[]", t.name()),
            Self::Object(fields) => format!(
                "{{ {} }}",
                fields
                    .iter()
                    .map(|f| format!(
                        "{}{}: {};",
                        f.name,
                        if f.optional { "?" } else { "" },
                        f.ty.name()
                    ))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        }
    }
    pub fn field(&self, key: &str) -> Option<&Field> {
        let Self::Object(fields) = self else {
            return None;
        };
        fields.iter().find(|f| f.name == key)
    }
    pub fn accepts(&self, actual: &Self, strict: bool) -> bool {
        use Ty::*;
        if !strict && matches!(actual, &Self::NULL | &Self::UNDEFINED) {
            return true;
        }
        match (self, actual) {
            (Recursive, _) | (_, Recursive) => true,
            (Unknown, _) | (_, Unknown) | (Param(_), _) | (_, Param(_)) => true,
            (ExplicitUnknown, _) => true,
            (_, ExplicitUnknown) => false,
            (_, Union(types)) => types.iter().all(|a| self.accepts(a, strict)),
            (Union(types), _) => types.iter().any(|t| t.accepts(actual, strict)),
            (Literal(a), Literal(b)) => a == b,
            (Literal(_), Primitive(2)) => true,
            (Primitive(mask), Literal(_)) => mask & 2 != 0,
            (Primitive(e), Primitive(a)) => a & !(if strict { *e } else { *e | 48 }) == 0,
            (Array(e), Array(a)) => self.member_accepts(e, a, strict),
            (Object(fields), _) => fields.iter().all(|f| match actual.field(&f.name) {
                Some(a) => {
                    (f.optional || !a.optional)
                        && (self.member_accepts(&f.ty, &a.ty, strict)
                            || f.optional && a.ty == Ty::UNDEFINED)
                }
                None => f.optional,
            }),
            _ => false,
        }
    }
    // A guarded self reference unfolds only when the value actually has a
    // child to compare. Every recursive step consumes one actual field.
    fn member_accepts(&self, member: &Ty, actual: &Ty, strict: bool) -> bool {
        if matches!(member, Ty::Recursive) {
            self.accepts(actual, strict)
        } else {
            member.accepts(actual, strict)
        }
    }

    pub fn bind(&self, actual: &Ty, args: &mut Bindings) {
        match (self, actual) {
            (Self::Param(key), _) => {
                args.entry(key.to_string())
                    .or_insert_with(|| actual.clone());
            }
            (Self::Object(fields), _) => {
                for field in fields.iter() {
                    if let Some(a) = actual.field(&field.name) {
                        field.ty.bind(&a.ty, args)
                    }
                }
            }
            (Self::Array(element), Self::Array(a)) => element.bind(a, args),
            _ => {}
        }
    }
    pub fn substitute(&self, args: &Bindings) -> Self {
        if args.is_empty() {
            return self.clone();
        }
        match self {
            Self::Param(p) => args.get(p.as_ref()).cloned().unwrap_or(Self::Unknown),
            Self::Object(fields) => Self::Object(
                fields
                    .iter()
                    .map(|f| Field {
                        ty: f.ty.substitute(args),
                        ..f.clone()
                    })
                    .collect(),
            ),
            Self::Array(t) => Self::Array(Arc::new(t.substitute(args))),
            Self::Union(types) => Self::union(types.iter().map(|t| t.substitute(args)).collect()),
            _ => self.clone(),
        }
    }
}

// Split parser-delimited type spans only at top-level separators.
pub(crate) fn parts<'a>(s: &'a str, separators: &'static str) -> impl Iterator<Item = &'a str> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    s.split(move |c: char| {
        if let Some(q) = quote {
            if escaped {
                escaped = false
            } else if c == '\\' {
                escaped = true
            } else if c == q {
                quote = None
            }
        } else if "'\"`".contains(c) {
            quote = Some(c)
        } else if "<{[(".contains(c) {
            depth += 1
        } else if ">}])".contains(c) {
            depth = depth.saturating_sub(1)
        } else if depth == 0 && separators.contains(c) {
            return true;
        }
        false
    })
    .map(str::trim)
    .filter(|s| !s.is_empty())
}

#[derive(Debug, Clone)]
struct Origin {
    module: Arc<()>,
    binding: wake_common::Atom,
}
impl PartialEq for Origin {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.module, &other.module) && self.binding == other.binding
    }
}
impl Eq for Origin {}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Template {
    origin: Origin,
    // Guarded constructors reached through named imports. The same constructor
    // under itself is a finite back-reference, not another copy of its body.
    guards: Vec<Origin>,
    keys: Vec<String>,
    pub(super) body: Ty,
}

impl Template {
    pub fn same_origin(&self, other: &Self) -> bool {
        self.origin == other.origin
    }

    pub fn same_shape(&self, other: &Self) -> bool {
        self.keys == other.keys && self.body == other.body
    }
}

#[derive(Default)]
pub(crate) struct Definitions<'a> {
    pub aliases: FxHashMap<&'a str, (&'a str, &'a str)>,
    pub imported: FxHashMap<String, Arc<Template>>,
    bases: FxHashMap<&'a str, &'a str>,
    // One resolution environment per check. Never cache an open type parameter
    // by its spelling or share this table across import revisions.
    resolved: std::cell::RefCell<FxHashMap<Box<str>, Ty>>,
    active: std::cell::RefCell<Vec<&'a str>>,
    guards: std::cell::RefCell<Option<Vec<Origin>>>,
    guarded: std::cell::Cell<bool>,
    cyclic: bool,
    pub exhausted: std::cell::Cell<bool>,
}
impl<'a> Definitions<'a> {
    pub fn for_component(cyclic: bool) -> Self {
        Self {
            cyclic,
            ..Self::default()
        }
    }

    pub fn declare(&mut self, s: &'a str) -> Option<&'a str> {
        let (head, body) = if let Some(s) = s.strip_prefix("interface") {
            let pos = s.find('{')?;
            (s[..pos].trim(), &s[pos..])
        } else {
            s.strip_prefix("type")?
                .trim_end_matches(';')
                .split_once('=')?
        };
        let (head, bases) = head.split_once(" extends ").unwrap_or((head, ""));
        let (name, params) = head.trim().split_once('<').unwrap_or((head.trim(), ""));
        if !bases.is_empty() {
            self.bases.insert(name.trim(), bases);
        }
        self.aliases
            .insert(name.trim(), (params.trim_end_matches('>'), body.trim()));
        Some(name.trim())
    }
    pub fn template(
        &self,
        key: &str,
        module: &Arc<()>,
        interner: &wake_common::Interner,
    ) -> Option<Arc<Template>> {
        let (params, definition) = self.aliases.get(key)?;
        let origin = Origin {
            module: module.clone(),
            binding: interner.intern(key),
        };
        if self.cyclic {
            let mut guards = Vec::new();
            let guarded = parts(definition, "|").any(|part| {
                part.starts_with('{') || part.ends_with("[]") || part.starts_with("Array<")
            });
            if guarded {
                guards.push(origin.clone());
            }
            self.guarded.set(guarded);
            self.guards.replace(Some(guards));
        }
        let keys: Vec<String> = parts(params, ",").map(str::to_owned).collect();
        let body = if keys.is_empty() {
            self.parse(key, &Bindings::default())
        } else {
            let bindings = keys
                .iter()
                .map(|key| (key.clone(), Ty::Param(Arc::from(key.as_str()))))
                .collect();
            self.parse(&format!("{key}<{params}>"), &bindings)
        };
        Some(Arc::new(Template {
            origin,
            guards: self.guards.take().unwrap_or_default(),
            keys,
            body,
        }))
    }

    pub fn parse(&self, s: &str, params: &Bindings) -> Ty {
        let s = s.trim();
        if !params.is_empty() || self.guards.borrow().is_some() {
            return self.resolve(s, params, 0, &mut 512);
        }
        if let Some(primitive) = Ty::primitive(s) {
            return primitive;
        }
        if let Some(known) = self.resolved.borrow().get(s) {
            return known.clone();
        }
        let ty = self.resolve(s, params, 0, &mut 512);
        if matches!(
            ty,
            Ty::Array(_) | Ty::Object(_) | Ty::Union(_) | Ty::Literal(_)
        ) {
            self.resolved.borrow_mut().insert(s.into(), ty.clone());
        }
        ty
    }
    fn resolve(&self, s: &str, params: &Bindings, depth: usize, budget: &mut usize) -> Ty {
        if let Some(t) = Ty::primitive(s) {
            return t;
        }
        if s == "unknown" {
            return Ty::ExplicitUnknown;
        }
        if depth > 24 || *budget == 0 {
            self.exhausted.set(true);
            return Ty::Unknown;
        }
        *budget -= 1;
        if let Some(t) = params.get(s) {
            return t.clone();
        }
        if s.contains('|') {
            let mut items = parts(s, "|").peekable();
            if let Some(first) = items.next()
                && items.peek().is_some()
            {
                return Ty::union(
                    std::iter::once(first)
                        .chain(items)
                        .map(|item| self.resolve(item, params, depth + 1, budget))
                        .collect(),
                );
            }
        }
        if let Some(quote) = s.chars().next().filter(|q| matches!(q, '\'' | '"'))
            && let Some(value) = s[1..].strip_suffix(quote)
        {
            return Ty::Literal(Arc::from(value));
        }
        if let Some(inner) = s
            .strip_suffix("[]")
            .or_else(|| s.strip_prefix("Array<")?.strip_suffix('>'))
        {
            return Ty::Array(Arc::new(self.resolve(
                inner.trim(),
                params,
                depth + 1,
                budget,
            )));
        }
        if let Some(body) = s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let mut fields = Vec::new();
            for field in parts(body, ",;\n") {
                let Some((key, ty)) = field.split_once(':') else {
                    return Ty::Unknown;
                };
                let key = key.trim().trim_start_matches("readonly ");
                if key.contains(['[', '(']) {
                    return Ty::Unknown;
                }
                fields.push(Field {
                    name: key.trim_end_matches('?').trim_matches(['\'', '"']).into(),
                    optional: key.ends_with('?'),
                    ty: self.resolve(ty.trim(), params, depth + 1, budget),
                });
            }
            return Ty::Object(fields.into());
        }
        let (name, args) = s.split_once('<').unwrap_or((s, ""));
        if let Some(template) = self.imported.get(name.trim()) {
            if let Some(guards) = self.guards.borrow_mut().as_mut() {
                let cycle = self.guarded.get()
                    && guards
                        .first()
                        .is_some_and(|own| template.guards.contains(own));
                for guard in &template.guards {
                    if !guards.contains(guard) {
                        guards.push(guard.clone());
                    }
                }
                if cycle {
                    return Ty::Recursive;
                }
            }
            let mut bindings = Bindings::default();
            for (key, arg) in template
                .keys
                .iter()
                .zip(parts(args.strip_suffix('>').unwrap_or(args), ","))
            {
                bindings.insert(key.clone(), self.resolve(arg, params, depth + 1, budget));
            }
            return template.body.substitute(&bindings);
        }
        let Some((&local, &(keys, body))) = self.aliases.get_key_value(name.trim()) else {
            return Ty::Unknown;
        };
        if self.active.borrow().contains(&local) {
            return Ty::Recursive;
        }
        let mut bindings = Bindings::default();
        for (key, value) in parts(keys, ",").zip(parts(args.strip_suffix('>').unwrap_or(args), ","))
        {
            bindings.insert(key.into(), self.resolve(value, params, depth + 1, budget));
        }
        self.active.borrow_mut().push(local);
        let own = self.resolve(body, &bindings, depth + 1, budget);
        self.active.borrow_mut().pop();
        let Some(bases) = self.bases.get(name.trim()) else {
            return own;
        };
        let Ty::Object(fields) = own else {
            return Ty::Unknown;
        };
        let mut merged = fields.to_vec();
        for base in parts(bases, ",") {
            let Ty::Object(inherited) = self.resolve(base, &bindings, depth + 1, budget) else {
                return Ty::Unknown;
            };
            for field in inherited.iter() {
                if !merged.iter().any(|f| f.name == field.name) {
                    merged.push(field.clone());
                }
            }
        }
        Ty::Object(merged.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_unknown_requires_a_guard_and_survives_aliases() {
        let mut defs = Definitions::default();
        defs.declare("type Input = unknown | string");
        let input = defs.parse("Input", &Bindings::default());
        assert!(input.accepts(&Ty::STRING, true));
        assert!(!Ty::STRING.accepts(&input, true));
        assert!(Ty::STRING.accepts(&defs.parse("any", &Bindings::default()), true));
        assert!(
            !defs
                .parse("string[]", &Bindings::default())
                .accepts(&defs.parse("unknown[]", &Bindings::default()), true)
        );
    }

    #[test]
    fn nested_unions_are_canonical() {
        let mut defs = Definitions::default();
        defs.declare("type A = number | string");
        defs.declare("type B = A | number | boolean");
        let params = Bindings::default();
        assert_eq!(
            defs.parse("B", &params),
            defs.parse("boolean | number | string", &params)
        );
        assert_eq!(
            defs.parse("'x' | 'y' | 'x'", &params),
            defs.parse("'y' | 'x'", &params)
        );
    }
    #[test]
    fn repeated_instantiations_share_structure_without_leaking_parameters() {
        let mut defs = Definitions::default();
        defs.declare("interface Box<T> {value:T}");
        let params = Bindings::default();
        let Ty::Object(first) = defs.parse("Box<string>", &params) else {
            panic!()
        };
        let Ty::Object(second) = defs.parse("Box<string>", &params) else {
            panic!()
        };
        assert!(Arc::ptr_eq(&first, &second));
        let params = Bindings::from_iter([("T".to_owned(), Ty::NUMBER)]);
        assert_eq!(
            defs.parse("Box<T>", &params).field("value").unwrap().ty,
            Ty::NUMBER
        );
        assert_eq!(
            defs.parse("Box<T>", &Bindings::default())
                .field("value")
                .unwrap()
                .ty,
            Ty::Unknown
        );
    }
}
