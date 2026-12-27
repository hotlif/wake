use super::*;

pub(super) fn snippet(name: &str) -> String {
    if let Some(s) = css_facts().color_functions.get(&format!("{name}()")) {
        return s.clone();
    }
    let args = match name {
        "var" => "${1:--name}",
        "calc" => "${1:100% - 1rem}",
        "clamp" => "${1:1rem}, ${2:2vw}, ${3:2rem}",
        "min" | "max" => "${1:100%}, ${2:40rem}",
        "linear-gradient" => "${1:to right}, ${2:red}, ${3:blue}",
        "radial-gradient" => "${1:circle}, ${2:red}, ${3:blue}",
        "cubic-bezier" => "${1:0.4}, ${2:0}, ${3:0.2}, ${4:1}",
        "repeat" => "${1:2}, ${2:1fr}",
        "minmax" => "${1:0}, ${2:1fr}",
        _ => "$1",
    };
    format!("{name}({args})$0")
}

impl Candidates<'_> {
    pub(super) fn values(&mut self, name: &str, function: Option<&str>, argument: usize) {
        let facts = css_facts();
        let name = name.to_ascii_lowercase();
        let mut restrictions = facts
            .restrictions
            .get(&name)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>();
        if matches!(
            name.as_str(),
            "gap" | "row-gap" | "column-gap" | "inset" | "translate" | "flex-basis"
        ) {
            restrictions.extend(["length", "percentage"]);
        }
        if name.ends_with("-color") || name.starts_with("--") {
            restrictions.push("color")
        }
        let grid = matches!(
            name.as_str(),
            "grid-template-columns" | "grid-template-rows" | "grid-auto-columns" | "grid-auto-rows"
        );
        if grid {
            restrictions.extend(["length", "percentage", "flex"])
        }
        match function {
            Some("rotate" | "rotateX" | "rotateY" | "rotateZ" | "skew" | "skewX" | "skewY") => {
                restrictions = vec!["angle"]
            }
            Some("translate" | "translateX" | "translateY" | "translateZ" | "translate3d") => {
                restrictions = vec!["length", "percentage"]
            }
            Some("linear-gradient" | "radial-gradient" | "conic-gradient") => {
                restrictions = vec!["color", "percentage", "length"];
                if argument == 0 {
                    restrictions.push("angle");
                    self.words(
                        &["to right", "to bottom"],
                        "Gradient direction",
                        CompletionKind::Value,
                    );
                }
            }
            Some("repeat") if argument == 0 => {
                self.words(
                    &["auto-fill", "auto-fit"],
                    "Repetition count",
                    CompletionKind::Value,
                );
                return;
            }
            Some("rgb" | "rgba" | "hsl" | "hsla" | "cubic-bezier") => {
                self.words(
                    &["var()", "calc()"],
                    "Numeric expression",
                    CompletionKind::Value,
                );
                return;
            }
            _ => {}
        }
        let detail = format!("Value for {name}");
        let numeric = self
            .prefix
            .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
        let number = if !numeric.is_empty() && numeric.parse::<f64>().is_ok() {
            numeric.to_owned()
        } else {
            String::new()
        };
        let mut units = Vec::new();
        for r in &restrictions {
            if let Some(known) = facts.units.get(*r) {
                units.extend(known.iter().map(String::as_str));
            }
        }
        if grid {
            units.push("fr")
        }
        if !number.is_empty() {
            for unit in units {
                self.add(&format!("{number}{unit}"), &detail, CompletionKind::Value);
            }
            return;
        }
        if (function.is_none() || function == Some("var"))
            && let Some(property) = facts::property(&name)
        {
            for value in &property.values {
                if let Some(item) = self.add(value, &detail, CompletionKind::Value) {
                    item.documentation = property.description.clone();
                }
            }
        }
        if !units.is_empty()
            || restrictions
                .iter()
                .any(|x| matches!(*x, "number" | "integer" | "number(0-1)"))
        {
            self.words(
                &["0", "calc()", "min()", "max()", "clamp()"],
                &detail,
                CompletionKind::Value,
            );
        }
        for r in &restrictions {
            if let Some(values) = facts.keywords.get(*r) {
                self.words(values, &detail, CompletionKind::Value)
            }
        }
        if restrictions.contains(&"color") {
            self.words(&facts.colors, &detail, CompletionKind::Value)
        }
        if grid {
            self.words(
                &["repeat()", "minmax()", "fit-content()"],
                &detail,
                CompletionKind::Value,
            );
        }
        if name == "transform" && function.is_none() {
            self.words(
                &[
                    "translate()",
                    "translateX()",
                    "translateY()",
                    "rotate()",
                    "scale()",
                    "skew()",
                ],
                &detail,
                CompletionKind::Value,
            );
        }
        if function.is_none() {
            self.words(
                &["inherit", "initial", "unset", "revert", "revert-layer"],
                "CSS-wide keyword",
                CompletionKind::Value,
            );
        }
        self.words(&["var()", "env()"], "CSS variable", CompletionKind::Value);
        for unit in units {
            if unit == "%" {
                continue;
            }
            if let Some(i) = self.add(unit, "CSS unit", CompletionKind::Value) {
                i.insert_text = format!("0{unit}");
                i.snippet = Some(format!("${{1:0}}{unit}$0"));
            }
        }
    }

    pub(super) fn symbols(&mut self, property: &str, scope: &Scope) {
        let mut names = scope.keys().collect::<Vec<_>>();
        names.sort_unstable();
        for name in names {
            self.symbol(name, &scope[name], property, 0);
        }
    }

    fn symbol(&mut self, path: &str, value: &StaticValue, property: &str, depth: usize) {
        if depth > 8 || path == "default" {
            return;
        }
        let (detail, arity) = match value {
            StaticValue::Frozen(inner) | StaticValue::Checked(inner) => {
                return self.symbol(path, inner, property, depth + 1);
            }
            StaticValue::Obj(entries) => {
                for (key, v) in entries {
                    if key.chars().next().is_some_and(|c| !c.is_ascii_digit())
                        && key
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))
                    {
                        self.symbol(&format!("{path}.{key}"), v, property, depth + 1);
                    }
                }
                return;
            }
            StaticValue::Keyframes(_) if matches!(property, "animation" | "animation-name") => {
                ("Crab CSS keyframes", None)
            }
            StaticValue::Variable { css, .. } => {
                if let Some((_, fallback)) = css.split_once(", ")
                    && !compatible(property, fallback.strip_suffix(')').unwrap_or(fallback))
                {
                    return;
                }
                ("Crab CSS variable", None)
            }
            StaticValue::Helper(f) => ("Static helper", Some(f.arity())),
            StaticValue::Str(value) if depth > 0 && compatible(property, value) => {
                ("Theme value", None)
            }
            StaticValue::Num(_) if depth > 0 => ("Theme value", None),
            _ => return,
        };
        if !self.prefix.is_empty()
            && !path
                .get(..self.prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(&self.prefix))
        {
            return;
        }
        let call = if arity.is_some() { "()" } else { "" };
        let label = format!("${{{path}{call}}}");
        if let Some(item) = self.add(&label, detail, CompletionKind::Value)
            && let Some(count) = arity.filter(|n| *n > 0 && *n <= 16)
            && !path.contains('$')
        {
            let args = (1..=count)
                .map(|i| format!("${i}"))
                .collect::<Vec<_>>()
                .join(", ");
            item.snippet = Some(format!(r"\${{{path}({args})}}$0"));
        }
    }
}

// Only filter values with an unambiguous literal type. A variable without
// a fallback can be assigned any value at runtime.
fn compatible(property: &str, literal: &str) -> bool {
    if property.starts_with("--") {
        return true;
    }
    let facts = css_facts();
    let color = literal.starts_with('#')
        || literal.starts_with("rgb(")
        || literal.starts_with("hsl(")
        || facts
            .colors
            .iter()
            .any(|name| name.eq_ignore_ascii_case(literal));
    !color
        || property.ends_with("color")
        || facts
            .restrictions
            .get(property)
            .is_some_and(|r| r.iter().any(|k| k == "color"))
}
