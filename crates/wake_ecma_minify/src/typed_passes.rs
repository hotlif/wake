//! Closure-style structural optimization passes for [`TypedProgram`].
//!
//! Every accepted rewrite changes the owned node/list structure itself, reports through one
//! change-count path, and is visible to the next pass in the same fixed-point round.

#[cfg(test)]
use std::error::Error;
#[cfg(test)]
use std::fmt;

use wake_ecma_ast::{BinaryOperator, LogicalOperator, UnaryOperator, VarKind};

use crate::typed_analysis::TypedAnalysis;
use crate::typed_ir::{
    ChildRole, DerivedOriginKind, IrNodeData, IrOrigin, ListId, NodeId, PropertyKeyKind,
    SyntheticOriginKind, TypedIrError, TypedProgram,
};
use crate::{ConstVal, write_number_minified};

/// Hard convergence cap shared by every typed-IR optimization run.
#[cfg(test)]
pub const MAX_TYPED_FIXED_POINT_ITERATIONS: usize = 100;

/// Stable pass order. Reordering this array changes optimizer semantics and fingerprints.
#[cfg(test)]
pub const TYPED_PASS_ORDER: [TypedPassKind; 6] = [
    TypedPassKind::PrimitiveFolding,
    TypedPassKind::BranchSimplification,
    TypedPassKind::ConfiguredDrops,
    TypedPassKind::DeadStatementCleanup,
    TypedPassKind::StatementMerging,
    TypedPassKind::LatePeephole,
];

/// One named structural phase in the fixed-point loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypedPassKind {
    PrimitiveFolding,
    BranchSimplification,
    ConfiguredDrops,
    DeadStatementCleanup,
    StatementMerging,
    LatePeephole,
}

impl TypedPassKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::PrimitiveFolding => "primitive-folding",
            Self::BranchSimplification => "branch-simplification",
            Self::ConfiguredDrops => "configured-drops",
            Self::DeadStatementCleanup => "dead-statement-cleanup",
            Self::StatementMerging => "statement-merging",
            Self::LatePeephole => "late-peephole",
        }
    }
}

/// Flags whose semantics explicitly authorize removal of otherwise observable syntax.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TypedPassOptions {
    pub drop_debugger: bool,
    pub drop_console: bool,
}

/// Accumulated activity for one pass across all fixed-point rounds.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedPassStats {
    pub pass: TypedPassKind,
    pub runs: usize,
    pub changes: usize,
}

/// Successful fixed-point result.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedPassReport {
    /// Includes the final no-change round which proved convergence.
    pub iterations: usize,
    pub total_changes: usize,
    pub passes: Vec<TypedPassStats>,
}

/// A typed pass never silently falls back to unoptimized syntax.
#[cfg(test)]
#[derive(Debug)]
pub enum TypedPassError {
    InvalidInput(TypedIrError),
    PassFailed {
        pass: TypedPassKind,
        source: TypedIrError,
    },
    DidNotConverge {
        iterations: usize,
        last_round_changes: usize,
    },
}

#[cfg(test)]
impl fmt::Display for TypedPassError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(error) => {
                write!(formatter, "typed optimizer input is invalid: {error}")
            }
            Self::PassFailed { pass, source } => {
                write!(
                    formatter,
                    "typed optimizer pass {} failed: {source}",
                    pass.name()
                )
            }
            Self::DidNotConverge {
                iterations,
                last_round_changes,
            } => write!(
                formatter,
                "typed optimizer did not converge after {iterations} rounds ({last_round_changes} changes in the final round)"
            ),
        }
    }
}

#[cfg(test)]
impl Error for TypedPassError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidInput(error) | Self::PassFailed { source: error, .. } => Some(error),
            Self::DidNotConverge { .. } => None,
        }
    }
}

#[derive(Default)]
struct ChangeTracker {
    changes: usize,
}

impl ChangeTracker {
    fn changed(&mut self) {
        self.changes += 1;
    }

    fn record(&mut self, changes: usize) {
        self.changes += changes;
    }

    const fn count(&self) -> usize {
        self.changes
    }
}

/// Run the structural pipeline to a real fixed point.
#[cfg(test)]
pub fn optimize_typed_program(
    program: &mut TypedProgram,
    options: TypedPassOptions,
) -> Result<TypedPassReport, TypedPassError> {
    program.validate().map_err(TypedPassError::InvalidInput)?;
    let mut stats = TYPED_PASS_ORDER
        .iter()
        .copied()
        .map(|pass| TypedPassStats {
            pass,
            runs: 0,
            changes: 0,
        })
        .collect::<Vec<_>>();

    let iterations = run_to_fixed_point(MAX_TYPED_FIXED_POINT_ITERATIONS, || {
        let mut round_changes = 0usize;
        for (index, pass) in TYPED_PASS_ORDER.iter().copied().enumerate() {
            let changes = run_typed_pass(program, options, pass)
                .map_err(|source| TypedPassError::PassFailed { pass, source })?;
            program
                .validate()
                .map_err(|source| TypedPassError::PassFailed { pass, source })?;
            stats[index].runs += 1;
            stats[index].changes += changes;
            round_changes += changes;
        }
        Ok(round_changes)
    })?;

    let total_changes = stats.iter().map(|stat| stat.changes).sum();
    Ok(TypedPassReport {
        iterations,
        total_changes,
        passes: stats,
    })
}

#[cfg(test)]
fn run_to_fixed_point(
    max_iterations: usize,
    mut round: impl FnMut() -> Result<usize, TypedPassError>,
) -> Result<usize, TypedPassError> {
    let mut last_round_changes = 0;
    for iteration in 1..=max_iterations {
        last_round_changes = round()?;
        if last_round_changes == 0 {
            return Ok(iteration);
        }
    }
    Err(TypedPassError::DidNotConverge {
        iterations: max_iterations,
        last_round_changes,
    })
}

/// Run exactly one named structural pass.
pub fn run_typed_pass(
    program: &mut TypedProgram,
    options: TypedPassOptions,
    pass: TypedPassKind,
) -> Result<usize, TypedIrError> {
    StructuralPasses::new(program).run(options, pass)
}

/// Consecutive passes may share a walk only within one program and revision. In particular,
/// statement merging can replace entire subtrees, including lists in nested functions.
pub(crate) struct StructuralPasses<'a> {
    program: &'a mut TypedProgram,
    nodes: Option<Vec<NodeId>>,
    lists: Option<Vec<ListId>>,
    #[cfg(test)]
    walks: usize,
}

impl<'a> StructuralPasses<'a> {
    pub(crate) fn new(program: &'a mut TypedProgram) -> Self {
        Self {
            program,
            nodes: None,
            lists: None,
            #[cfg(test)]
            walks: 0,
        }
    }

    pub(crate) fn program(&self) -> &TypedProgram {
        self.program
    }

    // Keep the snapshot tied to this one exclusive owner. A rewrite in any
    // consumer invalidates both the order and the derived statement lists.
    pub(crate) fn with_preorder<T, E: From<TypedIrError>>(
        &mut self,
        run: impl FnOnce(&mut TypedProgram, &[NodeId]) -> Result<T, E>,
    ) -> Result<T, E> {
        self.ensure_order()?;
        let revision = self.program.revision();
        let result = run(self.program, self.nodes.as_deref().unwrap());
        self.invalidate_if_changed(revision);
        result
    }

    fn ensure_order(&mut self) -> Result<(), TypedIrError> {
        if self.nodes.is_none() {
            self.nodes = Some(self.program.preorder_validated()?);
            #[cfg(test)]
            {
                self.walks += 1;
            }
        }
        Ok(())
    }

    fn invalidate_if_changed(&mut self, revision: u64) {
        if self.program.revision() != revision {
            self.nodes = None;
            self.lists = None;
        }
    }

    pub(crate) fn simplify(&mut self, branches: BranchCandidates) -> Result<usize, TypedIrError> {
        let revision = self.program.revision();
        let result = branches.simplify(self.program);
        self.invalidate_if_changed(revision);
        result
    }

    pub(crate) fn run(
        &mut self,
        options: TypedPassOptions,
        pass: TypedPassKind,
    ) -> Result<usize, TypedIrError> {
        self.run_with_analysis(options, pass, None)
    }

    pub(crate) fn run_with_analysis(
        &mut self,
        options: TypedPassOptions,
        pass: TypedPassKind,
        analysis: Option<&mut TypedAnalysis>,
    ) -> Result<usize, TypedIrError> {
        if pass != TypedPassKind::ConfiguredDrops {
            self.ensure_order()?;
        }
        let program = &mut *self.program;
        let revision = program.revision();
        let mut changes = ChangeTracker::default();
        match pass {
            TypedPassKind::PrimitiveFolding => fold_primitive_constants(
                program,
                &mut changes,
                self.nodes.as_deref().unwrap(),
                |_| {},
            )?,
            TypedPassKind::BranchSimplification => {
                let nodes = self.nodes.as_deref().unwrap();
                simplify_known_branches(program, &mut changes, nodes.iter().rev().copied())?;
            }
            TypedPassKind::ConfiguredDrops => configured_drops(program, options, &mut changes)?,
            TypedPassKind::DeadStatementCleanup
            | TypedPassKind::StatementMerging
            | TypedPassKind::LatePeephole => {
                let nodes = self.nodes.as_deref().expect("walk just populated");
                if pass == TypedPassKind::LatePeephole {
                    late_peephole(program, &mut changes, nodes, analysis)?;
                } else {
                    let lists = self
                        .lists
                        .get_or_insert_with(|| statement_lists(program, nodes));
                    if pass == TypedPassKind::DeadStatementCleanup {
                        cleanup_dead_statements(program, &mut changes, lists)?;
                    } else {
                        merge_statements(program, &mut changes, lists, analysis)?;
                    }
                }
            }
        }
        self.invalidate_if_changed(revision);
        Ok(changes.count())
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Primitive {
    Bool(bool),
    Number(f64),
    String(wake_common::JsString),
    Null,
    Undefined,
}

impl Primitive {
    fn truthy(&self) -> bool {
        match self {
            Self::Bool(value) => *value,
            Self::Number(value) => *value != 0.0 && !value.is_nan(),
            Self::String(value) => !value.is_empty(),
            Self::Null | Self::Undefined => false,
        }
    }

    const fn nullish(&self) -> bool {
        matches!(self, Self::Null | Self::Undefined)
    }

    fn token_cost(&self) -> usize {
        match self {
            Self::Bool(_) => 2,
            Self::Number(value) => write_number_minified(*value).len(),
            Self::String(value) => ConstVal::Str(value.clone()).to_source().len(),
            Self::Null => 4,
            Self::Undefined => 6,
        }
    }
}

fn primitive(program: &TypedProgram, node: NodeId) -> Option<Primitive> {
    match program.node(node)?.data() {
        IrNodeData::NumberLiteral { value } => Some(Primitive::Number(*value)),
        IrNodeData::StringLiteral { value } => Some(Primitive::String(value.clone())),
        IrNodeData::BooleanLiteral { value } => Some(Primitive::Bool(*value)),
        IrNodeData::NullLiteral => Some(Primitive::Null),
        IrNodeData::UnaryExpression { operator, argument } => {
            let argument = primitive(program, *argument)?;
            match (operator, argument) {
                (UnaryOperator::LogicalNot, value) => Some(Primitive::Bool(!value.truthy())),
                (UnaryOperator::Void, _) => Some(Primitive::Undefined),
                (UnaryOperator::Plus, Primitive::Number(value)) => Some(Primitive::Number(value)),
                (UnaryOperator::Minus, Primitive::Number(value)) => Some(Primitive::Number(-value)),
                (UnaryOperator::BitwiseNot, Primitive::Number(value)) => {
                    let value = exact_i32(value)?;
                    Some(Primitive::Number(f64::from(!value)))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// A primitive rewrite can replace a branch's test, but cannot introduce new branches.
/// Retain the original bottom-up order only until the immediately following pass.
#[derive(Default)]
pub(crate) struct BranchCandidates(Vec<NodeId>);

impl BranchCandidates {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn fold(
        &mut self,
        program: &mut TypedProgram,
        nodes: &[NodeId],
    ) -> Result<usize, TypedIrError> {
        let mut changes = ChangeTracker::default();
        fold_primitive_constants(program, &mut changes, nodes, |node| self.0.push(node))?;
        Ok(changes.count())
    }

    pub(crate) fn simplify(self, program: &mut TypedProgram) -> Result<usize, TypedIrError> {
        let mut changes = ChangeTracker::default();
        simplify_known_branches(program, &mut changes, self.0)?;
        Ok(changes.count())
    }
}

fn fold_primitive_constants(
    program: &mut TypedProgram,
    changes: &mut ChangeTracker,
    nodes: &[NodeId],
    mut branch: impl FnMut(NodeId),
) -> Result<(), TypedIrError> {
    for &node in nodes.iter().rev() {
        let Some(record) = program.node(node) else {
            continue;
        };
        if record.is_tombstone() {
            continue;
        }
        let origin = record.origin();
        let folded = match *record.data() {
            IrNodeData::UnaryExpression { operator, argument } => {
                fold_unary(program, operator, argument)
            }
            IrNodeData::BinaryExpression {
                operator,
                left,
                right,
            } => fold_binary(program, operator, left, right),
            IrNodeData::IfStatement { .. }
            | IrNodeData::ConditionalExpression { .. }
            | IrNodeData::LogicalExpression { .. } => {
                branch(node);
                continue;
            }
            _ => None,
        };
        let Some((value, old_cost)) = folded else {
            continue;
        };
        if value.token_cost() > old_cost {
            continue;
        }
        let replacement = append_primitive(program, value, rewrite_origin(origin))?;
        program.replace_node(node, replacement)?;
        changes.changed();
    }
    Ok(())
}

fn fold_unary(
    program: &TypedProgram,
    operator: UnaryOperator,
    argument: NodeId,
) -> Option<(Primitive, usize)> {
    // `void 0` is already the canonical undefined spelling. Rebuilding an equal-cost identical
    // tree would report a false change forever and trip the fixed-point cap.
    if operator == UnaryOperator::Void
        && matches!(
            program.node(argument).map(|node| node.data()),
            Some(IrNodeData::NumberLiteral { value }) if *value == 0.0 && !value.is_sign_negative()
        )
    {
        return None;
    }
    let value = primitive(program, argument)?;
    let argument_cost = value.token_cost();
    let word_space = usize::from(matches!(
        operator,
        UnaryOperator::Typeof | UnaryOperator::Void | UnaryOperator::Delete
    ));
    let old_cost = operator.as_str().len() + word_space + argument_cost;
    let result = match (operator, value) {
        (UnaryOperator::LogicalNot, value) => Primitive::Bool(!value.truthy()),
        (UnaryOperator::Void, _) => Primitive::Undefined,
        (UnaryOperator::Typeof, Primitive::Bool(_)) => Primitive::String("boolean".into()),
        (UnaryOperator::Typeof, Primitive::Number(_)) => Primitive::String("number".into()),
        (UnaryOperator::Typeof, Primitive::String(_)) => Primitive::String("string".into()),
        (UnaryOperator::Typeof, Primitive::Null) => Primitive::String("object".into()),
        (UnaryOperator::Typeof, Primitive::Undefined) => Primitive::String("undefined".into()),
        (UnaryOperator::Plus, Primitive::Number(value)) if safe_number(value) => {
            Primitive::Number(value)
        }
        // Keep unary minus structural. A negative NumberLiteral is not a primary-expression token
        // and would require emitter-side precedence metadata which the literal node does not own.
        (UnaryOperator::BitwiseNot, Primitive::Number(value)) => {
            Primitive::Number(f64::from(!exact_i32(value)?))
        }
        _ => return None,
    };
    Some((result, old_cost))
}

fn fold_binary(
    program: &TypedProgram,
    operator: BinaryOperator,
    left: NodeId,
    right: NodeId,
) -> Option<(Primitive, usize)> {
    let left = primitive(program, left)?;
    let right = primitive(program, right)?;
    let word_spaces = usize::from(matches!(
        operator,
        BinaryOperator::In | BinaryOperator::Instanceof
    )) * 2;
    let old_cost = left.token_cost() + operator.as_str().len() + word_spaces + right.token_cost();

    let result = match (operator, &left, &right) {
        (BinaryOperator::Add, Primitive::String(left), Primitive::String(right)) => {
            Primitive::String(left.concat(right))
        }
        (
            BinaryOperator::Add
            | BinaryOperator::Sub
            | BinaryOperator::Mul
            | BinaryOperator::Div
            | BinaryOperator::Rem,
            Primitive::Number(left),
            Primitive::Number(right),
        ) => {
            if !safe_arithmetic_operands(*left, *right)
                || matches!(operator, BinaryOperator::Div | BinaryOperator::Rem) && *right == 0.0
            {
                return None;
            }
            let value = match operator {
                BinaryOperator::Add => left + right,
                BinaryOperator::Sub => left - right,
                BinaryOperator::Mul => left * right,
                BinaryOperator::Div => left / right,
                BinaryOperator::Rem => left % right,
                _ => unreachable!(),
            };
            if !safe_number(value) || is_negative_zero(value) {
                return None;
            }
            Primitive::Number(value)
        }
        (BinaryOperator::Exp, Primitive::Number(left), Primitive::Number(right)) => {
            if !safe_arithmetic_operands(*left, *right)
                || *left < 0.0
                || right.fract() != 0.0
                || !(0.0..=32.0).contains(right)
            {
                return None;
            }
            let value = left.powf(*right);
            if !safe_number(value) || is_negative_zero(value) {
                return None;
            }
            Primitive::Number(value)
        }
        (
            BinaryOperator::Lt | BinaryOperator::Gt | BinaryOperator::LtEq | BinaryOperator::GtEq,
            Primitive::Number(left),
            Primitive::Number(right),
        ) if left.is_finite() && right.is_finite() => Primitive::Bool(match operator {
            BinaryOperator::Lt => left < right,
            BinaryOperator::Gt => left > right,
            BinaryOperator::LtEq => left <= right,
            BinaryOperator::GtEq => left >= right,
            _ => unreachable!(),
        }),
        (
            BinaryOperator::StrictEq
            | BinaryOperator::StrictNotEq
            | BinaryOperator::Eq
            | BinaryOperator::NotEq,
            _,
            _,
        ) if same_primitive_kind(&left, &right) => {
            let equal = primitive_strict_equal(&left, &right);
            Primitive::Bool(
                matches!(operator, BinaryOperator::StrictEq | BinaryOperator::Eq) == equal,
            )
        }
        (
            BinaryOperator::BitAnd | BinaryOperator::BitOr | BinaryOperator::BitXor,
            Primitive::Number(left),
            Primitive::Number(right),
        ) => {
            let (left, right) = (exact_i32(*left)?, exact_i32(*right)?);
            let value = match operator {
                BinaryOperator::BitAnd => left & right,
                BinaryOperator::BitOr => left | right,
                BinaryOperator::BitXor => left ^ right,
                _ => unreachable!(),
            };
            Primitive::Number(f64::from(value))
        }
        (
            BinaryOperator::Shl | BinaryOperator::Shr | BinaryOperator::Ushr,
            Primitive::Number(left),
            Primitive::Number(right),
        ) => {
            let left = exact_i32(*left)?;
            let right = u32::try_from(exact_i32(*right)?).ok()?;
            if right > 31 {
                return None;
            }
            let value = match operator {
                BinaryOperator::Shl => f64::from(left.wrapping_shl(right)),
                BinaryOperator::Shr => f64::from(left.wrapping_shr(right)),
                BinaryOperator::Ushr => f64::from((left as u32).wrapping_shr(right)),
                _ => unreachable!(),
            };
            Primitive::Number(value)
        }
        // BigInt and cross-kind loose equality/coercion are intentionally outside this slice.
        _ => return None,
    };
    Some((result, old_cost))
}

fn same_primitive_kind(left: &Primitive, right: &Primitive) -> bool {
    matches!(
        (left, right),
        (Primitive::Bool(_), Primitive::Bool(_))
            | (Primitive::Number(_), Primitive::Number(_))
            | (Primitive::String(_), Primitive::String(_))
            | (Primitive::Null, Primitive::Null)
            | (Primitive::Undefined, Primitive::Undefined)
    )
}

fn primitive_strict_equal(left: &Primitive, right: &Primitive) -> bool {
    match (left, right) {
        (Primitive::Bool(left), Primitive::Bool(right)) => left == right,
        (Primitive::Number(left), Primitive::Number(right)) => left == right,
        (Primitive::String(left), Primitive::String(right)) => left == right,
        (Primitive::Null, Primitive::Null) | (Primitive::Undefined, Primitive::Undefined) => true,
        _ => false,
    }
}

fn safe_arithmetic_operands(left: f64, right: f64) -> bool {
    safe_number(left) && safe_number(right) && !is_negative_zero(left) && !is_negative_zero(right)
}

fn safe_number(value: f64) -> bool {
    value.is_finite() && !value.is_nan()
}

fn is_negative_zero(value: f64) -> bool {
    value == 0.0 && value.is_sign_negative()
}

fn exact_i32(value: f64) -> Option<i32> {
    if !value.is_finite()
        || value.fract() != 0.0
        || value < f64::from(i32::MIN)
        || value > f64::from(i32::MAX)
    {
        return None;
    }
    Some(value as i32)
}

fn append_primitive(
    program: &mut TypedProgram,
    value: Primitive,
    origin: IrOrigin,
) -> Result<NodeId, TypedIrError> {
    match value {
        Primitive::Bool(value) => {
            program.append_detached_leaf(IrNodeData::BooleanLiteral { value }, origin)
        }
        Primitive::Number(value) if value.is_sign_negative() && value != 0.0 => {
            let argument = program
                .append_detached_leaf(IrNodeData::NumberLiteral { value: -value }, origin)?;
            program.append_detached_node_with(origin, |_| {
                Ok(IrNodeData::UnaryExpression {
                    operator: UnaryOperator::Minus,
                    argument,
                })
            })
        }
        Primitive::Number(value) => {
            program.append_detached_leaf(IrNodeData::NumberLiteral { value }, origin)
        }
        Primitive::String(value) => {
            program.append_detached_leaf(IrNodeData::StringLiteral { value }, origin)
        }
        Primitive::Null => program.append_detached_leaf(IrNodeData::NullLiteral, origin),
        Primitive::Undefined => {
            let argument =
                program.append_detached_leaf(IrNodeData::NumberLiteral { value: 0.0 }, origin)?;
            program.append_detached_node_with(origin, |_| {
                Ok(IrNodeData::UnaryExpression {
                    operator: UnaryOperator::Void,
                    argument,
                })
            })
        }
    }
}

fn simplify_known_branches(
    program: &mut TypedProgram,
    changes: &mut ChangeTracker,
    nodes: impl IntoIterator<Item = NodeId>,
) -> Result<(), TypedIrError> {
    for node in nodes {
        let Some(record) = program.node(node) else {
            continue;
        };
        if record.is_tombstone() {
            continue;
        }
        let old_origin = record.origin();
        let selected = match *record.data() {
            IrNodeData::IfStatement {
                test,
                consequent,
                alternate,
            } => {
                let truthy = primitive(program, test).map(|value| value.truthy());
                match truthy {
                    Some(true) => Some(Some(consequent)),
                    Some(false) => Some(alternate),
                    None => None,
                }
            }
            IrNodeData::ConditionalExpression {
                test,
                consequent,
                alternate,
            } => primitive(program, test).map(|value| {
                Some(if value.truthy() {
                    consequent
                } else {
                    alternate
                })
            }),
            IrNodeData::LogicalExpression {
                operator,
                left,
                right,
            } => primitive(program, left).map(|value| {
                let use_right = match operator {
                    LogicalOperator::And => value.truthy(),
                    LogicalOperator::Or => !value.truthy(),
                    LogicalOperator::Coalesce => value.nullish(),
                };
                Some(if use_right { right } else { left })
            }),
            _ => None,
        };

        let Some(selected) = selected else {
            continue;
        };
        let replacement = match selected {
            Some(selected) => program.clone_detached_subtree(selected)?,
            None => program
                .append_detached_leaf(IrNodeData::EmptyStatement, rewrite_origin(old_origin))?,
        };
        program.replace_node(node, replacement)?;
        changes.changed();
    }
    Ok(())
}

fn configured_drops(
    program: &mut TypedProgram,
    options: TypedPassOptions,
    changes: &mut ChangeTracker,
) -> Result<(), TypedIrError> {
    if !options.drop_debugger && !options.drop_console {
        return Ok(());
    }

    let local_console_exists = program
        .symbols()
        .iter()
        .any(|symbol| symbol.original_name() == "console");
    let nodes = program.preorder_validated()?;
    for node in nodes.into_iter().rev() {
        let Some(record) = program.node(node) else {
            continue;
        };
        if record.is_tombstone() {
            continue;
        }
        match record.data() {
            IrNodeData::DebuggerStatement if options.drop_debugger => {
                remove_or_empty_statement(program, node)?;
                changes.changed();
            }
            IrNodeData::CallExpression { .. }
                if options.drop_console
                    && !local_console_exists
                    && is_direct_console_call(program, node) =>
            {
                let origin = rewrite_origin(record.origin());
                let replacement = append_primitive(program, Primitive::Undefined, origin)?;
                program.replace_node(node, replacement)?;
                changes.changed();
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_direct_console_call(program: &TypedProgram, call: NodeId) -> bool {
    let Some(IrNodeData::CallExpression {
        callee,
        optional: false,
        ..
    }) = program.node(call).map(|node| node.data())
    else {
        return false;
    };
    let Some(IrNodeData::MemberExpression {
        object,
        property,
        property_kind,
        optional: false,
    }) = program.node(*callee).map(|node| node.data())
    else {
        return false;
    };
    if !identifier_is_unresolved_name(program, *object, "console") {
        return false;
    }
    match property_kind {
        PropertyKeyKind::Identifier => name_text(program, *property).is_some(),
        PropertyKeyKind::Computed => matches!(
            program.node(*property).map(|node| node.data()),
            Some(IrNodeData::StringLiteral { .. })
        ),
        _ => false,
    }
}

fn identifier_is_unresolved_name(program: &TypedProgram, node: NodeId, expected: &str) -> bool {
    let Some(IrNodeData::Identifier { name }) = program.node(node).map(|node| node.data()) else {
        return false;
    };
    let Some(IrNodeData::Name { name }) = program.node(*name).map(|node| node.data()) else {
        return false;
    };
    program
        .name(*name)
        .is_some_and(|name| name.symbol().is_none() && name.original() == expected)
}

pub(crate) fn name_text(program: &TypedProgram, node: NodeId) -> Option<&str> {
    let IrNodeData::Name { name } = program.node(node)?.data() else {
        return None;
    };
    Some(program.name(*name)?.emitted())
}

fn cleanup_dead_statements(
    program: &mut TypedProgram,
    changes: &mut ChangeTracker,
    lists: &[ListId],
) -> Result<(), TypedIrError> {
    for &list in lists {
        let items = program
            .list(list)
            .map(|list| list.items())
            .unwrap_or_default();
        let mut abrupt = false;
        let mut removals = Vec::new();
        for (index, statement) in items.iter().copied().enumerate() {
            let Some(node) = program.node(statement) else {
                continue;
            };
            let removable = match node.data() {
                IrNodeData::EmptyStatement => true,
                IrNodeData::ExpressionStatement {
                    directive: false, ..
                } if abrupt => true,
                IrNodeData::DebuggerStatement if abrupt => true,
                IrNodeData::ReturnStatement { .. }
                | IrNodeData::ThrowStatement { .. }
                | IrNodeData::BreakStatement { .. }
                | IrNodeData::ContinueStatement { .. }
                    if abrupt =>
                {
                    true
                }
                IrNodeData::ExpressionStatement {
                    expression,
                    directive: false,
                } if expression_is_discardable(program, *expression) => true,
                _ => false,
            };
            if removable {
                removals.push(index);
            } else if matches!(
                node.data(),
                IrNodeData::ReturnStatement { .. }
                    | IrNodeData::ThrowStatement { .. }
                    | IrNodeData::BreakStatement { .. }
                    | IrNodeData::ContinueStatement { .. }
            ) {
                abrupt = true;
            }
        }
        for index in removals.into_iter().rev() {
            program.splice_list(list, index..index + 1, &[])?;
            changes.changed();
        }
    }
    Ok(())
}

fn expression_is_discardable(program: &TypedProgram, node: NodeId) -> bool {
    match program.node(node).map(|node| node.data()) {
        Some(
            IrNodeData::NumberLiteral { .. }
            | IrNodeData::BooleanLiteral { .. }
            | IrNodeData::NullLiteral
            | IrNodeData::Function { .. }
            | IrNodeData::ArrowFunction { .. },
        ) => true,
        Some(IrNodeData::UnaryExpression { operator, argument })
            if !matches!(operator, UnaryOperator::Delete) =>
        {
            primitive(program, *argument).is_some()
        }
        Some(IrNodeData::BinaryExpression {
            operator,
            left,
            right,
        }) => {
            !matches!(operator, BinaryOperator::In | BinaryOperator::Instanceof)
                && primitive(program, *left).is_some()
                && primitive(program, *right).is_some()
        }
        Some(IrNodeData::LogicalExpression { left, right, .. }) => {
            primitive(program, *left).is_some() && primitive(program, *right).is_some()
        }
        Some(IrNodeData::ConditionalExpression {
            test,
            consequent,
            alternate,
        }) => {
            primitive(program, *test).is_some()
                && expression_is_discardable(program, *consequent)
                && expression_is_discardable(program, *alternate)
        }
        Some(IrNodeData::SequenceExpression { expressions }) => {
            program.list(*expressions).is_some_and(|list| {
                list.items()
                    .iter()
                    .all(|item| expression_is_discardable(program, *item))
            })
        }
        _ => false,
    }
}

fn remove_or_empty_statement(
    program: &mut TypedProgram,
    statement: NodeId,
) -> Result<(), TypedIrError> {
    let record = program
        .node(statement)
        .ok_or_else(|| missing_node(statement))?;
    let origin = rewrite_origin(record.origin());
    let parent = record.parent();
    if let Some(parent) = parent
        && let Some(list) = parent.list()
    {
        let index = program
            .list(list)
            .and_then(|list| list.items().iter().position(|item| *item == statement))
            .ok_or_else(|| missing_node(statement))?;
        program.splice_list(list, index..index + 1, &[])?;
    } else {
        let empty = program.append_detached_leaf(IrNodeData::EmptyStatement, origin)?;
        program.replace_node(statement, empty)?;
    }
    Ok(())
}

fn merge_statements(
    program: &mut TypedProgram,
    changes: &mut ChangeTracker,
    lists: &[ListId],
    mut analysis: Option<&mut TypedAnalysis>,
) -> Result<(), TypedIrError> {
    for &list in lists {
        merge_declaration_runs(program, list, changes, analysis.as_deref_mut())?;
        merge_expression_runs(program, list, changes, analysis.as_deref_mut())?;
    }
    Ok(())
}

fn merge_declaration_runs(
    program: &mut TypedProgram,
    list: ListId,
    changes: &mut ChangeTracker,
    analysis: Option<&mut TypedAnalysis>,
) -> Result<(), TypedIrError> {
    let Some(statements) = program.list(list) else {
        return Ok(());
    };
    let runs = mergeable_runs(statements.items(), |statement| {
        variable_kind(program, statement).filter(|kind| !kind.is_using())
    });
    if !runs.is_empty() {
        let current = analysis.filter(|a| a.revision() == program.revision());
        let items = current.as_ref().map(|_| statements.items().to_vec());
        program.merge_declarations(list, &runs, rewrite_origin)?;
        if let (Some(a), Some(items)) = (current, items) {
            a.merged_statements(program, &items, &runs);
        }
        changes.record(runs.iter().map(|run| run.len() - 1).sum());
    }
    Ok(())
}

fn merge_expression_runs(
    program: &mut TypedProgram,
    list: ListId,
    changes: &mut ChangeTracker,
    analysis: Option<&mut TypedAnalysis>,
) -> Result<(), TypedIrError> {
    let Some(statements) = program.list(list) else {
        return Ok(());
    };
    let items = statements.items();
    let runs = mergeable_runs(items, |statement| {
        (expression_statement(program, statement).is_some()
            && !statement_is_directive(program, statement))
        .then_some(())
    });
    if runs.is_empty() {
        return Ok(());
    }
    // Existing comma expressions still need flattening, which changes subtree IDs.
    if !runs.iter().any(|run| {
        items[run.clone()].iter().any(|&id| {
            matches!(
                expression_statement(program, id)
                    .and_then(|e| program.node(e))
                    .map(|n| n.data()),
                Some(IrNodeData::SequenceExpression { .. })
            )
        })
    }) {
        let current = analysis.filter(|a| a.revision() == program.revision());
        let snapshot = current.as_ref().map(|_| items.to_vec());
        program.merge_expression_statements(list, &runs, rewrite_origin)?;
        if let (Some(a), Some(items)) = (current, snapshot) {
            a.merged_statements(program, &items, &runs);
        }
        changes.record(runs.iter().map(|run| run.len() - 1).sum());
        return Ok(());
    }
    let items = items.to_vec();
    let mut removed_before = 0;
    for run in runs {
        let index = run.start - removed_before;
        let end = run.end - removed_before;

        let origin = rewrite_origin(
            program
                .node(items[run.start])
                .ok_or_else(|| missing_node(items[run.start]))?
                .origin(),
        );
        let mut expressions = Vec::new();
        for statement in &items[run.clone()] {
            let expression = expression_statement(program, *statement)
                .expect("run was classified as expression statements");
            append_flat_sequence_clones(program, expression, &mut expressions)?;
        }
        let sequence = program.append_detached_node_with(origin, |builder| {
            let expressions = builder.list(ChildRole::SequenceItems, expressions)?;
            Ok(IrNodeData::SequenceExpression { expressions })
        })?;
        let merged = program.append_detached_node_with(origin, |_| {
            Ok(IrNodeData::ExpressionStatement {
                expression: sequence,
                directive: false,
            })
        })?;
        program.splice_list(list, index..end, &[merged])?;
        let removed = run.len() - 1;
        changes.record(removed);
        removed_before += removed;
    }
    Ok(())
}

fn mergeable_runs<T, K>(
    items: &[T],
    mut classify: impl FnMut(T) -> Option<K>,
) -> Vec<std::ops::Range<usize>>
where
    T: Copy,
    K: Copy + Eq,
{
    // Plan against one immutable snapshot. Applying the non-overlapping runs from left to right
    // preserves the old rewrite order while avoiding a full statement-list clone after every
    // successful splice.
    let mut runs = Vec::new();
    let mut index = 0;
    while index < items.len() {
        let Some(kind) = classify(items[index]) else {
            index += 1;
            continue;
        };
        let mut end = index + 1;
        while end < items.len() && classify(items[end]) == Some(kind) {
            end += 1;
        }
        if end - index >= 2 {
            runs.push(index..end);
        }
        index = end;
    }
    runs
}

fn append_flat_sequence_clones(
    program: &mut TypedProgram,
    expression: NodeId,
    output: &mut Vec<NodeId>,
) -> Result<(), TypedIrError> {
    let nested = match program.node(expression).map(|node| node.data()) {
        Some(IrNodeData::SequenceExpression { expressions }) => Some(
            program
                .list(*expressions)
                .ok_or_else(|| missing_node(expression))?
                .items()
                .to_vec(),
        ),
        _ => None,
    };
    if let Some(nested) = nested {
        for expression in nested {
            append_flat_sequence_clones(program, expression, output)?;
        }
    } else {
        output.push(program.clone_detached_subtree(expression)?);
    }
    Ok(())
}

fn variable_kind(program: &TypedProgram, statement: NodeId) -> Option<VarKind> {
    match program.node(statement)?.data() {
        IrNodeData::VariableDeclaration { kind, .. } => Some(*kind),
        _ => None,
    }
}

fn expression_statement(program: &TypedProgram, statement: NodeId) -> Option<NodeId> {
    match program.node(statement)?.data() {
        IrNodeData::ExpressionStatement { expression, .. } => Some(*expression),
        _ => None,
    }
}

fn statement_is_directive(program: &TypedProgram, statement: NodeId) -> bool {
    matches!(
        program.node(statement).map(|node| node.data()),
        Some(IrNodeData::ExpressionStatement {
            directive: true,
            ..
        })
    )
}

fn late_peephole(
    program: &mut TypedProgram,
    changes: &mut ChangeTracker,
    nodes: &[NodeId],
    mut analysis: Option<&mut TypedAnalysis>,
) -> Result<(), TypedIrError> {
    for &node in nodes.iter().rev() {
        let Some(record) = program.node(node) else {
            continue;
        };
        if record.is_tombstone() {
            continue;
        }
        match *record.data() {
            IrNodeData::ReturnStatement {
                argument: Some(result),
            } => {
                let Some(IrNodeData::UnaryExpression {
                    operator: UnaryOperator::Void,
                    argument,
                }) = program.node(result).map(|node| node.data())
                else {
                    continue;
                };
                if !expression_is_discardable(program, *argument) {
                    continue;
                }
                let origin = rewrite_origin(record.origin());
                let replacement = program
                    .append_detached_leaf(IrNodeData::ReturnStatement { argument: None }, origin)?;
                program.replace_node(node, replacement)?;
                changes.changed();
            }
            IrNodeData::MemberExpression {
                property,
                property_kind: PropertyKeyKind::Computed,
                ..
            } => {
                let Some(IrNodeData::StringLiteral { value }) =
                    program.node(property).map(|node| node.data())
                else {
                    continue;
                };
                if !value.as_str().is_some_and(is_ascii_identifier_name) {
                    continue;
                }
                let current = analysis
                    .as_deref_mut()
                    .filter(|a| a.revision() == program.revision());
                let (key, name) =
                    program.simplify_member_key(node, rewrite_origin(record.origin()))?;
                if let Some(a) = current {
                    a.simplified_key(program, key, name);
                }
                changes.changed();
            }
            IrNodeData::SequenceExpression { expressions } => {
                let items = program
                    .list(expressions)
                    .ok_or_else(|| missing_node(node))?
                    .items()
                    .to_vec();
                if !items.iter().any(|item| {
                    matches!(
                        program.node(*item).map(|node| node.data()),
                        Some(IrNodeData::SequenceExpression { .. })
                    )
                }) {
                    continue;
                }
                let origin = rewrite_origin(record.origin());
                let mut flattened = Vec::new();
                for item in items {
                    append_flat_sequence_clones(program, item, &mut flattened)?;
                }
                let replacement = program.append_detached_node_with(origin, |builder| {
                    let expressions = builder.list(ChildRole::SequenceItems, flattened)?;
                    Ok(IrNodeData::SequenceExpression { expressions })
                })?;
                program.replace_node(node, replacement)?;
                changes.changed();
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn is_ascii_identifier_name(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || matches!(first, b'_' | b'$'))
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$'))
}

fn statement_lists(program: &TypedProgram, nodes: &[NodeId]) -> Vec<ListId> {
    let mut lists = Vec::new();
    // Process descendants before their owning statements. Merging an outer expression
    // run deep-clones the accepted statements and tombstones the originals; a
    // root-first snapshot would therefore leave later entries pointing at lists owned by those
    // tombstoned subtrees. Postorder keeps every list live until its own rewrite is complete.
    for &node in nodes.iter().rev() {
        let Some(node) = program.node(node) else {
            continue;
        };
        let list = match node.data() {
            IrNodeData::Program { body, .. }
            | IrNodeData::Block { body }
            | IrNodeData::StaticBlock { body } => Some(*body),
            IrNodeData::FunctionBody { statements, .. } => Some(*statements),
            IrNodeData::SwitchCase { consequent, .. } => Some(*consequent),
            _ => None,
        };
        if let Some(list) = list {
            lists.push(list);
        }
    }
    lists
}

fn rewrite_origin(origin: IrOrigin) -> IrOrigin {
    match origin {
        IrOrigin::Source(span) => IrOrigin::Derived {
            anchor: Some(span),
            kind: DerivedOriginKind::Optimization,
        },
        IrOrigin::Derived { anchor, .. } => IrOrigin::Derived {
            anchor,
            kind: DerivedOriginKind::Optimization,
        },
        IrOrigin::Synthetic {
            anchor: Some(anchor),
            ..
        } => IrOrigin::Derived {
            anchor: Some(anchor),
            kind: DerivedOriginKind::Optimization,
        },
        IrOrigin::Synthetic { anchor: None, .. } => IrOrigin::Synthetic {
            anchor: None,
            kind: SyntheticOriginKind::Optimization,
        },
    }
}

fn missing_node(node: NodeId) -> TypedIrError {
    TypedIrError {
        node: Some(node),
        message: "typed pass referenced a missing node".into(),
    }
}

#[cfg(test)]
mod tests;
