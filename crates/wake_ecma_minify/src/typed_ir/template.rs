//! Match validated input arenas and instantiate an independently owned result.
//! Only a stable node ID can carry a data value. Source anchors must match,
//! but are never used to locate or rewrite a node.

use super::*;

/// Stable arena IDs let us replay only replacements and appended records.
/// Keep the edits paired with both snapshots, including the one for rollback.
pub(crate) struct ProgramTemplate {
    input: TypedProgram,
    optimized: TypedProgram,
    nodes: Vec<usize>,
    lists: Vec<usize>,
    names: Vec<usize>,
    symbols: Vec<usize>,
}

fn same_node(a: &IrNode, b: &IrNode) -> bool {
    a == b
        && match (&a.data, &b.data) {
            // Ordinary equality treats the two signs of zero as equivalent.
            (IrNodeData::NumberLiteral { value: a }, IrNodeData::NumberLiteral { value: b }) => {
                a.to_bits() == b.to_bits()
            }
            _ => true,
        }
}

fn changed<T>(before: &[T], after: &[T], same: fn(&T, &T) -> bool) -> Option<Vec<usize>> {
    let prefix = after.get(..before.len())?;
    Some(
        before
            .iter()
            .zip(prefix)
            .enumerate()
            .filter_map(|(index, (a, b))| (!same(a, b)).then_some(index))
            .collect(),
    )
}

fn replay<T: Clone>(target: &mut Vec<T>, source: &[T], edits: &[usize]) {
    for &index in edits {
        target[index].clone_from(&source[index]);
    }
    target.truncate(source.len());
    target.extend_from_slice(&source[target.len()..]);
}

impl ProgramTemplate {
    pub(crate) fn new(input: TypedProgram, optimized: &TypedProgram) -> Option<Self> {
        Some(Self {
            nodes: changed(&input.nodes, &optimized.nodes, same_node)?,
            lists: changed(&input.lists, &optimized.lists, PartialEq::eq)?,
            names: changed(&input.names, &optimized.names, PartialEq::eq)?,
            symbols: changed(&input.symbols, &optimized.symbols, PartialEq::eq)?,
            optimized: optimized.clone(),
            input,
        })
    }

    fn apply(&self, target: &mut TypedProgram, source: &TypedProgram) {
        target.root = source.root;
        target.revision = source.revision;
        replay(&mut target.nodes, &source.nodes, &self.nodes);
        replay(&mut target.lists, &source.lists, &self.lists);
        replay(&mut target.names, &source.names, &self.names);
        replay(&mut target.symbols, &source.symbols, &self.symbols);
    }

    pub(crate) fn instantiate(&self, current: &mut TypedProgram) -> bool {
        if current
            .matches_template(&self.input, &self.optimized)
            .is_none()
        {
            return false;
        }
        self.apply_validated(current)
    }

    pub(crate) fn optimized(&self) -> &TypedProgram {
        &self.optimized
    }

    /// Match the complete arena with only the declared source operands
    /// normalized. Rebind both their original records and the plan's lowered
    /// arguments. A failed check never changes the caller's input.
    pub(crate) fn instantiate_imports(
        &self,
        current: &TypedProgram,
        names: &std::collections::HashMap<&str, &str>,
        mut sites: Vec<NodeId>,
    ) -> Option<TypedProgram> {
        let mut seen = HashSet::with_capacity(names.len());
        let mut candidate = current.clone();
        for node in &self.input.nodes {
            if let IrNodeData::ImportDeclaration {
                source,
                attributes: None,
                ..
            } = node.data
            {
                let IrNodeData::StringLiteral { value: old } = &self.input.node(source)?.data
                else {
                    return None;
                };
                let IrNodeData::StringLiteral { value } =
                    &mut candidate.nodes.get_mut(source.index())?.data
                else {
                    return None;
                };
                let old_text = old.as_str()?;
                if *names.get(old_text)? != value.as_str()? || !seen.insert(old_text) {
                    return None;
                }
                value.clone_from(old);
                sites.push(source);
            }
        }
        if seen.len() != names.len() {
            return None;
        }
        candidate.matches_template(&self.input, &self.optimized)?;
        self.apply(&mut candidate, &self.optimized);
        // Reject an extra copy or an unrelated synthetic string with the
        // same spelling. User literals in the original tree are untouched.
        let sites: HashSet<_> = sites.into_iter().collect();
        if sites.len() != 2 * names.len() {
            return None;
        }
        for node in candidate.nodes.get(self.input.nodes.len()..)? {
            if let IrNodeData::StringLiteral { value } = &node.data
                && value.as_str().is_some_and(|text| names.contains_key(text))
                && !sites.contains(&node.id)
            {
                return None;
            }
        }
        for site in sites {
            let IrNodeData::StringLiteral { value } =
                &mut candidate.nodes.get_mut(site.index())?.data
            else {
                return None;
            };
            *value = wake_common::JsString::from(*names.get(value.as_str()?)?);
        }
        candidate.validate().ok()?;
        Some(candidate)
    }

    fn apply_validated(&self, current: &mut TypedProgram) -> bool {
        // The comparison excludes every changed slot from parameterization.
        // Both replay and rollback therefore preserve this module's own literals.
        self.apply(current, &self.optimized);
        if current.validate().is_err() {
            self.apply(current, &self.input);
            return false;
        }
        true
    }
}

/// Only for immutable results of the *same* ProgramTemplate. Its successful match
/// already established equality of every field except source data operands.
/// Precompute which of those operands finalization can no longer parameterize.
pub(crate) struct SealedTemplate {
    edits: ProgramTemplate,
    fixed: Vec<NodeId>,
    pub(crate) parameters: Arc<[NodeId]>,
}

impl SealedTemplate {
    pub(crate) fn new(input: TypedProgram, output: &TypedProgram) -> Option<Self> {
        let extra = output.nodes.get(input.nodes.len()..)?;
        let mut fixed = Vec::new();
        let mut parameters = Vec::new();
        for node in &input.nodes {
            if node.tombstone
                || !matches!(node.origin, IrOrigin::Source(_))
                || !input.data_operand(node, node)
            {
                continue;
            }
            let result = output.node(node.id)?;
            if !same_node(result, node)
                || !output.data_operand(result, node)
                || extra.iter().any(|copy| copy.data == node.data)
            {
                fixed.push(node.id);
            } else {
                parameters.push(node.id);
            }
        }
        Some(Self {
            edits: ProgramTemplate::new(input, output)?,
            fixed,
            parameters: parameters.into(),
        })
    }

    pub(crate) fn accepts(&self, current: &TypedProgram) -> bool {
        let input = &self.edits.input;
        if self
            .fixed
            .iter()
            .any(|id| !same_node(&input.nodes[id.index()], &current.nodes[id.index()]))
        {
            return false;
        }
        debug_assert!(
            current
                .matches_template(input, &self.edits.optimized)
                .is_some()
        );
        true
    }

    pub(crate) fn instantiate(&self, current: &mut TypedProgram) -> bool {
        self.accepts(current) && self.edits.apply_validated(current)
    }
}

impl TypedProgram {
    fn matches_template(&self, input: &Self, optimized: &Self) -> Option<()> {
        let Self {
            root,
            nodes,
            lists,
            names,
            symbols,
            revision,
        } = self;
        if *root != input.root
            || *revision != input.revision
            || nodes.len() != input.nodes.len()
            || *lists != input.lists
            || *names != input.names
            || *symbols != input.symbols
        {
            return None;
        }
        let mut changes = Vec::new();
        for (node, original) in nodes.iter().zip(&input.nodes) {
            if same_node(node, original) {
                continue;
            }
            let id = node.id;
            let result = optimized.node(id)?;
            if id != original.id
                || node.origin != original.origin
                || node.parent != original.parent
                || node.tombstone
                || original.tombstone
                || !same_node(result, original)
                || !matches!(node.origin, IrOrigin::Source(_))
                || !input.data_operand(original, node)
                || !optimized.data_operand(result, node)
            {
                return None;
            }
            changes.push(id);
        }
        // A pass may clone an entire expression as part of a structural edit.
        // In that case a value could have more than one destination. Reject it.
        for extra in optimized.nodes.get(nodes.len()..)? {
            if matches!(
                extra.data,
                IrNodeData::NumberLiteral { .. } | IrNodeData::StringLiteral { .. }
            ) && changes
                .iter()
                .any(|id| input.nodes[id.index()].data == extra.data)
            {
                return None;
            }
        }
        Some(())
    }

    fn data_operand(&self, original: &IrNode, current: &IrNode) -> bool {
        let number = match (&original.data, &current.data) {
            (IrNodeData::StringLiteral { .. }, IrNodeData::StringLiteral { .. }) => false,
            (IrNodeData::NumberLiteral { value: a }, IrNodeData::NumberLiteral { value: b })
                if a.is_finite() && b.is_finite() && *a > 0.0 && *b > 0.0 =>
            {
                true
            }
            _ => return false,
        };
        let Some(parent) = original.parent else {
            return false;
        };
        match self.nodes[parent.parent.index()].data {
            // Only an ordinary value. Property names, computed keys, shorthand,
            // methods, prototype setters and directive strings remain exact.
            IrNodeData::ObjectProperty {
                kind: PropertyKind::Init,
                value,
                computed: false,
                method: false,
                shorthand: false,
                prototype_setter: false,
                ..
            } => value == original.id,
            // Primitive folding evaluates the left operand first. A parameter
            // or member read prevents folding this entire arithmetic chain.
            IrNodeData::BinaryExpression {
                operator,
                left,
                right,
            } => number && right == original.id && arithmetic(operator) && self.dynamic_left(left),
            _ => false,
        }
    }

    fn dynamic_left(&self, mut node: NodeId) -> bool {
        loop {
            match self.nodes[node.index()].data {
                IrNodeData::MemberExpression { .. } => return true,
                IrNodeData::Identifier { name } => {
                    let IrNodeData::Name { name } = self.nodes[name.index()].data else {
                        return false;
                    };
                    return self.names[name.index()]
                        .symbol()
                        .and_then(|symbol| self.symbol(symbol))
                        .is_some_and(|symbol| symbol.decl_kind() == DeclKind::Param);
                }
                IrNodeData::BinaryExpression { operator, left, .. } if arithmetic(operator) => {
                    node = left
                }
                _ => return false,
            }
        }
    }
}

fn arithmetic(operator: BinaryOperator) -> bool {
    matches!(
        operator,
        BinaryOperator::Add
            | BinaryOperator::Sub
            | BinaryOperator::Mul
            | BinaryOperator::Div
            | BinaryOperator::Rem
    )
}
