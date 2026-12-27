//! Partition single-consumer expression trees at joins. Interior values never
//! enter a scheduler queue. Each cut has exactly two senders and one continuation.
use super::*;
use std::ops::Range;

const MAX_OPS: usize = 127;
pub(crate) struct Blocks {
    pub(super) name: String,
    pub(super) labels: Vec<String>,
    pub(super) program: Program,
    pub(super) layout: Layout,
    pub(crate) instructions: usize,
}
pub(crate) struct Segment {
    range: Range<usize>,
    pub next: Option<(usize, bool)>,
}
#[derive(Default)]
pub(super) struct Layout {
    roots: Vec<Segment>,
    joins: Vec<Segment>,
    order: Vec<u32>,
    edges: Option<Edges>,
    pub(super) instructions: usize,
    pure: bool,
    #[cfg(feature = "parallel")]
    expanded: once_cell::race::OnceBox<Plan<(), ()>>,
}
impl Layout {
    pub(super) fn compile(program: &Program, shared: bool) -> Option<Self> {
        if program
            .extra
            .values()
            .any(|x| x.budget.is_some() || x.resource != Resource::Compute)
        {
            return None;
        }
        let nodes = &program.nodes;
        let mut layout = Self {
            pure: true,
            ..Default::default()
        };
        let tree_candidate = !shared && program.joins != 0;
        let mut sizes = if tree_candidate {
            vec![0u8; nodes.len()]
        } else {
            Vec::new()
        };
        for (i, node) in nodes.iter().enumerate().skip(1) {
            match program.kernel(i) {
                Kernel::Stage(Compute::Sync(_)) | Kernel::Captured(_) => {
                    layout.pure &= program
                        .extra
                        .get(&node.kernel)
                        .is_some_and(|x| x.pure.is_some());
                    layout.instructions += 2;
                }
                Kernel::Join(_) => layout.instructions += 3,
                _ => return None,
            }
            if !tree_candidate {
                continue;
            }
            let mut size = 1u8;
            for &p in &node.inputs {
                if p != NONE && p != 0 {
                    let p = p as usize;
                    size = size.saturating_add(sizes[p]);
                }
            }
            sizes[i] = size;
        }
        // After pruning, a single output with only unary predecessors
        // is exactly the dense vertex sequence. No edge index is needed.
        if program.joins == 0 {
            return Some(layout);
        }
        if !tree_candidate {
            layout.edges = Some(Edges::compile(nodes)?);
            return Some(layout);
        }
        let mut tree = Self {
            order: Vec::with_capacity(nodes.len()),
            ..Self::default()
        };
        if tree.partition(program, &sizes).is_some() && tree.roots.len() >= 4 {
            tree.instructions = layout.instructions;
            tree.pure = layout.pure;
            Some(tree)
        } else {
            layout.edges = Some(Edges::compile(nodes)?);
            Some(layout)
        }
    }
    fn partition(&mut self, program: &Program, sizes: &[u8]) -> Option<()> {
        let nodes = &program.nodes;
        let layout = self;
        let mut todo = vec![(nodes.len() - 1, None)];
        while let Some((root, next)) = todo.pop() {
            let mut cut = root;
            while sizes[cut] as usize > MAX_OPS
                && matches!(program.kernel(cut), Kernel::Stage(..) | Kernel::Captured(_))
            {
                cut = nodes[cut].inputs[0] as usize;
            }
            let start = layout.order.len();
            if sizes[cut] as usize <= MAX_OPS {
                // Avoid turning a long chain into a single monopolizing kernel.
                if sizes[root] as usize > MAX_OPS {
                    return None;
                }
                layout.emit(nodes, root);
                layout.roots.push(Segment {
                    range: start..layout.order.len(),
                    next,
                });
            } else {
                let slot = layout.joins.len();
                let [left, right] = nodes[cut].inputs;
                todo.push((right as usize, Some((slot, true))));
                todo.push((left as usize, Some((slot, false))));
                let mut i = root;
                while i != cut {
                    if layout.order.len() - start >= MAX_OPS {
                        return None;
                    }
                    layout.order.push(id(i));
                    i = nodes[i].inputs[0] as usize;
                }
                layout.order.push(id(cut));
                layout.order[start..].reverse();
                layout.joins.push(Segment {
                    range: start..layout.order.len(),
                    next,
                });
            }
        }
        Some(())
    }
    // Bounded by MAX_OPS. Only the shared input may occur more than once.
    fn emit(&mut self, nodes: &[Vertex], i: usize) {
        for &p in &nodes[i].inputs {
            if p != NONE && !(p == 0 && nodes[i].inputs[1] == NONE) {
                self.emit(nodes, p as usize);
            }
        }
        self.order.push(id(i));
    }
}
impl Blocks {
    // Tracing and memoization require per-node ownership. Concurrent first
    // users may lower independently, but publish only one immutable program.
    #[cfg(feature = "parallel")]
    pub(crate) fn expand<I, O>(&self) -> Plan<I, O> {
        let program = self
            .layout
            .expanded
            .get_or_init(|| Box::new(lower(&self.name, None, &self.labels, &self.program)));
        Plan {
            code: program.code.clone(),
            placement: program.placement.clone(),
            affinity: program.affinity,
            blocks: None,
            bytes: 0,
            signature: PhantomData,
        }
    }
    pub(crate) fn pure(&self) -> bool {
        self.layout.pure
    }
    pub(crate) fn chain(&self) -> Option<Range<u32>> {
        (self.program.joins == 0).then(|| 1..id(self.program.nodes.len()))
    }
    pub(crate) fn roots(&self) -> &[Segment] {
        &self.layout.roots
    }
    pub(crate) fn joins(&self) -> &[Segment] {
        &self.layout.joins
    }
    pub(crate) fn duplicate(&self, v: &Value) -> Value {
        self.copy(0, v)
    }
    pub(crate) fn execute(
        &self,
        segment: &Segment,
        seed: &Value,
        stack: &mut Vec<Value>,
        count: &mut u64,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<Value>, crate::Failure> {
        // The next unary stage or join consumes the most recent value.
        // Spill only when a sibling starts its own expression.
        let mut top = stack.pop();
        for &i in &self.layout.order[segment.range.clone()] {
            let i = i as usize;
            let kernel = self.program.kernel(i);
            match kernel {
                Kernel::Input => {
                    if let Some(previous) = top.replace(self.duplicate(seed)) {
                        stack.push(previous);
                    }
                }
                Kernel::Join(merge) => {
                    let b = top.take().unwrap();
                    let a = stack.pop().unwrap();
                    top = Some(merge(a, b));
                }
                Kernel::Stage(_) | Kernel::Captured(_) => {
                    if cancelled.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    *count += 1;
                    let input = if self.program.nodes[i].inputs[0] == 0 {
                        if let Some(previous) = top.take() {
                            stack.push(previous);
                        }
                        if let Kernel::Captured(column) = kernel {
                            let row = self.program.nodes[i].label;
                            top = Some(self.checked(kernel, row, || {
                                column.run_seed(row, seed, self.program.table[0].copy)
                            })?);
                            continue;
                        }
                        self.duplicate(seed)
                    } else {
                        top.take().unwrap()
                    };
                    top = Some(self.run_stage(kernel, self.program.nodes[i].label, input)?);
                }
            }
        }
        debug_assert!(stack.is_empty() && top.is_some());
        Ok(top)
    }

    #[inline]
    pub(crate) fn stage(&self, i: usize, input: Value) -> Result<Value, crate::Failure> {
        self.run_stage(self.program.kernel(i), self.program.nodes[i].label, input)
    }

    #[inline(always)]
    fn run_stage(&self, kernel: &Kernel, row: u32, input: Value) -> Result<Value, crate::Failure> {
        let call = || match kernel {
            Kernel::Stage(Compute::Sync(f)) => f(input),
            Kernel::Captured(column) => column.run(row, input),
            _ => unreachable!(),
        };
        self.checked(kernel, row, call)
    }

    #[inline(always)]
    fn checked(
        &self,
        kernel: &Kernel,
        row: u32,
        call: impl FnOnce() -> Result<Value, String>,
    ) -> Result<Value, crate::Failure> {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)) {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(message)) => Err(crate::Failure::Stage {
                path: self.path(kernel, row),
                message,
            }),
            Err(_) => Err(crate::Failure::Panic {
                path: self.path(kernel, row),
            }),
        }
    }

    #[cold]
    fn path(&self, kernel: &Kernel, row: u32) -> String {
        let label = match kernel {
            Kernel::Captured(column) => column.label(),
            _ => row,
        };
        format!("{}/{}", self.name, self.labels[label as usize])
    }
    pub(crate) fn copy(&self, i: usize, v: &Value) -> Value {
        (self.program.table[self.program.nodes[i].kernel as usize].copy)(v)
    }
    #[inline]
    pub(crate) fn is_join(&self, i: usize) -> bool {
        self.program.nodes[i].inputs[1] != NONE
    }
    pub(crate) fn join(&self, i: usize) -> Option<(usize, Merge)> {
        match self.program.kernel(i) {
            Kernel::Join(f) => Some((self.program.nodes[i].label as usize, *f)),
            _ => None,
        }
    }
    pub(crate) fn edges(&self) -> Option<&Edges> {
        self.layout.edges.as_ref()
    }
    pub(crate) fn slots(&self) -> usize {
        if self.edges().is_some() {
            self.program.joins
        } else {
            self.joins().len()
        }
    }
}

// Compressed adjacency. Low bit identifies the input port, so a repeated
// parent still supplies two distinct values to a binary join.
const DIRECT: u32 = 1 << 31;
pub(crate) struct Edges {
    packed: bool,
    pub(crate) group_joins: bool,
    offsets: Vec<u32>,
    targets: Vec<u32>,
}
impl Edges {
    fn compile(nodes: &[Vertex]) -> Option<Self> {
        if nodes.len() > u32::MAX as usize / 2 {
            return None;
        }
        // If a range contains two joins, the later join necessarily
        // sees an earlier consumer. Mixed ranges can conservatively opt in.
        let mut group_joins = false;
        let mut offsets = vec![0u32; nodes.len() + 1];
        for node in nodes {
            for p in node.inputs {
                if p != NONE {
                    let degree = &mut offsets[p as usize];
                    group_joins |= node.inputs[1] != NONE && *degree != 0;
                    *degree += 1;
                }
            }
        }
        // A singleton needs only the tagged destination in the directory.
        // A fan-out needs one length word followed by its ordered targets.
        // Keep the original CSR layout when tags cannot fit or cost more.
        let mut total = 0u32;
        let mut packed_len = 0u64;
        for &degree in &offsets {
            total += degree;
            if degree > 1 {
                packed_len += u64::from(degree) + 1;
            }
        }
        let packed = nodes.len() < (DIRECT / 2) as usize && packed_len < u64::from(total);
        let mut targets = vec![
            0;
            if packed {
                packed_len as usize
            } else {
                total as usize
            }
        ];
        let mut end = 0;
        for degree in &mut offsets {
            if !packed {
                end += *degree;
                *degree = end;
            } else if *degree == 1 {
                *degree = DIRECT;
            } else if *degree > 1 {
                targets[end as usize] = *degree;
                end += *degree + 1;
                *degree = end;
            }
        }
        for (i, node) in nodes.iter().enumerate().rev() {
            for (port, p) in node.inputs.into_iter().enumerate().rev() {
                if p == NONE {
                    continue;
                }
                let cursor = &mut offsets[p as usize];
                let target = id(i) * 2 + port as u32;
                if packed && *cursor == DIRECT {
                    *cursor = DIRECT | target;
                } else {
                    *cursor -= 1;
                    targets[*cursor as usize] = target;
                }
            }
        }
        Some(Self {
            packed,
            group_joins,
            offsets,
            targets,
        })
    }
    pub(crate) fn range(&self, source: usize) -> Range<u32> {
        let start = self.offsets[source];
        if !self.packed {
            start..self.offsets[source + 1]
        } else if start & DIRECT != 0 {
            // A synthetic one-edge range still supports splitting and moving
            // the last input just like an ordinary slice of the target array.
            start..start + 1
        } else if start == 0 {
            0..0
        } else {
            start..start + self.targets[start as usize - 1]
        }
    }
    pub(crate) fn target(&self, edge: u32) -> (usize, bool) {
        let encoded = if self.packed && edge & DIRECT != 0 {
            edge & !DIRECT
        } else {
            self.targets[edge as usize]
        };
        ((encoded >> 1) as usize, encoded & 1 != 0)
    }
}

#[cfg(test)]
mod adjacency_tests {
    use super::*;

    #[test]
    fn inline_edges_keep_their_port_and_fanout_order() {
        // Two consumers of the input, repeated input on the final join.
        let nodes = [
            [NONE, NONE],
            [0, NONE],
            [0, NONE],
            [2, 1],
            [3, NONE],
            [4, 4],
        ]
        .map(|inputs| Vertex {
            inputs,
            kernel: 0,
            label: 0,
        });
        let edges = Edges::compile(&nodes).unwrap();
        assert!(edges.targets.len() < 7);
        for (source, expected) in [
            vec![(1, false), (2, false)],
            vec![(3, true)],
            vec![(3, false)],
            vec![(4, false)],
            vec![(5, false), (5, true)],
            vec![],
        ]
        .into_iter()
        .enumerate()
        {
            let actual: Vec<_> = edges.range(source).map(|i| edges.target(i)).collect();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn dense_fanout_keeps_csr_when_lengths_would_cost_more() {
        let nodes = [[NONE, NONE], [0, 0], [1, 1], [2, 2]].map(|inputs| Vertex {
            inputs,
            kernel: 0,
            label: 0,
        });
        let edges = Edges::compile(&nodes).unwrap();
        assert!(!edges.packed);
        for source in 0..3 {
            assert_eq!(
                edges
                    .range(source)
                    .map(|i| edges.target(i))
                    .collect::<Vec<_>>(),
                [(source + 1, false), (source + 1, true)]
            );
        }
        assert!(edges.range(3).is_empty());
    }

    #[test]
    fn chain_needs_no_target_array() {
        let len = if cfg!(miri) { 32 } else { 4096u32 };
        let nodes = (0..len)
            .map(|i| Vertex {
                inputs: [i.wrapping_sub(1), NONE],
                kernel: 0,
                label: 0,
            })
            .collect::<Vec<_>>();
        let edges = Edges::compile(&nodes).unwrap();
        assert!(edges.targets.is_empty());
        assert!(edges.range(nodes.len() - 1).is_empty());
    }
}
