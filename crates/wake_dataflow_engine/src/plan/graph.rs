//! A port can only refer to an already defined node in the same DAG.
use super::*;
use crate::Frozen;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{any::TypeId, collections::HashMap};

mod captures;
pub(super) use captures::Body;

pub struct Port<T> {
    owner: usize,
    index: usize,
    marker: PhantomData<fn() -> T>,
}
impl<T> Copy for Port<T> {}
impl<T> Clone for Port<T> {
    fn clone(&self) -> Self {
        *self
    }
}

const NONE: u32 = u32::MAX;
fn id(i: usize) -> u32 {
    assert!(i < NONE as usize, "graph index overflow");
    i as u32
}
// Four u32 words. The kernel determines whether label holds a diagnostic
// string index, a capture row, or a binary join slot.
struct Vertex {
    inputs: [u32; 2],
    kernel: u32,
    label: u32,
}
const _: () = assert!(size_of::<Vertex>() == 16);
struct Entry {
    kernel: Kernel,
    copy: crate::memo::CopyValue,
}
enum Kernel {
    Input,
    Stage(Compute),
    Captured(Arc<dyn captures::Column>),
    Join(Merge),
}
struct Extra {
    budget: Option<Budget>,
    resource: Resource,
    pure: Option<crate::memo::Pure>,
}
#[derive(Default)]
struct Program {
    nodes: Vec<Vertex>,
    table: Vec<Entry>,
    extra: HashMap<u32, Extra>,
    joins: usize,
}
impl Program {
    fn finish_columns(&mut self, labels: Option<&[u32]>) {
        for entry in &mut self.table {
            if let Kernel::Captured(column) = &mut entry.kernel {
                Arc::get_mut(column)
                    .expect("unpublished graph")
                    .finish(labels);
            }
        }
    }
    fn kernel(&self, i: usize) -> &Kernel {
        &self.table[self.nodes[i].kernel as usize].kernel
    }
    fn insert<T: Frozen + Clone>(&mut self, kernel: Kernel) -> u32 {
        let k = id(self.table.len());
        self.table.push(Entry {
            kernel,
            copy: |v| Value::new(v.downcast_ref::<T>().unwrap().clone()),
        });
        k
    }
}
/// Build an acyclic dataflow from immutable typed ports, selecting one output.
pub struct Graph<I> {
    owner: usize,
    name: String,
    budget: Option<Budget>,
    labels: Vec<String>,
    program: Program,
    merges: HashMap<TypeId, u32>,
    functions: HashMap<FunctionKey, u32>,
    input: PhantomData<fn(I)>,
}
impl<I: Frozen + Clone> Graph<I> {
    pub fn new(name: impl Into<String>) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let mut graph = Self {
            owner: NEXT.fetch_add(1, Ordering::Relaxed),
            name: name.into(),
            budget: None,
            labels: Vec::new(),
            program: Program::default(),
            merges: HashMap::new(),
            functions: HashMap::new(),
            input: PhantomData,
        };
        let input = graph.program.insert::<I>(Kernel::Input);
        graph.add::<I>([NONE; 2], input, 0);
        graph
    }
    pub fn budget(mut self, budget: impl Into<Budget>) -> Self {
        self.budget = Some(budget.into());
        self
    }
    pub fn input(&self) -> Port<I> {
        Port {
            owner: self.owner,
            index: 0,
            marker: PhantomData,
        }
    }
    fn index<T>(&self, port: Port<T>) -> usize {
        assert_eq!(self.owner, port.owner, "port belongs to another graph");
        port.index
    }
    fn add<T>(&mut self, inputs: [u32; 2], kernel: u32, label: u32) -> Port<T> {
        let index = self.program.nodes.len();
        id(index);
        self.program.nodes.push(Vertex {
            inputs,
            kernel,
            label,
        });
        Port {
            owner: self.owner,
            index,
            marker: PhantomData,
        }
    }
    pub fn stage<A: Frozen, B: Frozen + Clone>(
        &mut self,
        input: Port<A>,
        stage: Stage<A, B>,
    ) -> Port<B> {
        let parent = self.index(input);
        // Bounded search covers repeating stage names without retaining a
        // second copy of every unique diagnostic string in a hash table.
        let start = self.labels.len().saturating_sub(8);
        let previous_labels = self.labels.len();
        let label = match self.labels[start..]
            .iter()
            .rposition(|name| *name == stage.name)
        {
            Some(pos) => id(start + pos),
            None => {
                let index = id(self.labels.len());
                self.labels.push(stage.name);
                index
            }
        };
        // Unique names, timed work and I/O retain independent operations.
        // A column key includes the diagnostic label and concrete closure type.
        let body = match stage.body {
            Body::Captured(f)
                if stage.budget.is_none()
                    && stage.resource == Resource::Compute
                    && (label as usize) < previous_labels =>
            {
                return self.capture(parent, label, f);
            }
            other => other.operation(),
        };
        let key = stage
            .function
            .filter(|_| stage.budget.is_none() && stage.resource == Resource::Compute);
        let k = if let Some(existing) = key.and_then(|key| self.functions.get(&key)) {
            *existing
        } else {
            let k = self.program.insert::<B>(Kernel::Stage(body.compute));
            if body.pure.is_some() || stage.budget.is_some() || stage.resource != Resource::Compute
            {
                self.program.extra.insert(
                    k,
                    Extra {
                        pure: body.pure,
                        budget: stage.budget,
                        resource: stage.resource,
                    },
                );
            }
            if let Some(key) = key {
                self.functions.insert(key, k);
            }
            k
        };
        self.add([id(parent), NONE], k, label)
    }
    pub fn task<T: Task>(&mut self, input: Port<T::Input>, task: T) -> Port<T::Output>
    where
        T::Input: Frozen,
        T::Output: Frozen + Clone,
    {
        self.stage(input, Stage::from_task(task))
    }
    pub fn join<A: Frozen + Clone, B: Frozen + Clone>(
        &mut self,
        a: Port<A>,
        b: Port<B>,
    ) -> Port<(A, B)> {
        let inputs = [id(self.index(a)), id(self.index(b))];
        let k = *self
            .merges
            .entry(TypeId::of::<(A, B)>())
            .or_insert_with(|| {
                self.program.insert::<(A, B)>(Kernel::Join(|a, b| {
                    Value::new((take::<A>(a), take::<B>(b)))
                }))
            });
        let slot = id(self.program.joins);
        self.program.joins += 1;
        self.add(inputs, k, slot)
    }
    /// Move one immutable payload into shared ownership before broadcasting.
    pub fn share<T: Frozen + Clone>(&mut self, input: Port<T>) -> Port<Arc<T>> {
        self.stage(input, Stage::new("share", Arc::new))
    }

    /// Balanced fan-in. Input order, including repeated ports, is preserved.
    /// An empty list has no trigger, so no output is created.
    pub fn join_all<T: Frozen + Clone>(&mut self, inputs: &[Port<T>]) -> Option<Port<Vec<T>>> {
        let mut level = inputs
            .iter()
            .map(|&p| self.stage(p, Stage::new("collect", |v| vec![v])))
            .collect::<Vec<_>>();
        while level.len() > 1 {
            level = level
                .chunks(2)
                .map(|pair| {
                    if pair.len() == 1 {
                        return pair[0];
                    }
                    let both = self.join(pair[0], pair[1]);
                    self.stage(
                        both,
                        Stage::new("append", |(mut a, b): (Vec<T>, Vec<T>)| {
                            a.extend(b);
                            a
                        }),
                    )
                })
                .collect();
        }
        level.first().copied()
    }

    // Compact in place, releasing captured environments on unreachable edges.
    fn prune(&mut self, live: &[bool]) {
        let program = &mut self.program;
        let mut ids = vec![NONE; live.len()];
        let mut kernels = vec![NONE; program.table.len()];
        let mut labels = vec![NONE; self.labels.len()];
        let mut next = 0;
        program.joins = 0;
        for (i, v) in program.nodes.iter_mut().enumerate() {
            if !live[i] {
                continue;
            }
            ids[i] = id(next);
            next += 1;
            for p in &mut v.inputs {
                if *p != NONE {
                    *p = ids[*p as usize];
                }
            }
            kernels[v.kernel as usize] = 0;
            match &mut program.table[v.kernel as usize].kernel {
                Kernel::Join(_) => {
                    v.label = id(program.joins);
                    program.joins += 1;
                }
                Kernel::Stage(_) => labels[v.label as usize] = 0,
                Kernel::Captured(column) => {
                    labels[column.label() as usize] = 0;
                    v.label = Arc::get_mut(column)
                        .expect("unpublished graph")
                        .keep(v.label);
                }
                Kernel::Input => {}
            }
        }
        fn compact<T>(items: &mut Vec<T>, mapping: &mut [u32]) {
            let mut n = 0;
            let mut it = mapping.iter_mut();
            items.retain(|_| {
                let pos = it.next().unwrap();
                if *pos == NONE {
                    return false;
                }
                *pos = id(n);
                n += 1;
                true
            });
            items.shrink_to_fit();
        }
        compact(&mut program.nodes, &mut ids);
        compact(&mut program.table, &mut kernels);
        compact(&mut self.labels, &mut labels);
        program.finish_columns(Some(&labels));
        for v in &mut program.nodes {
            v.kernel = kernels[v.kernel as usize];
            if matches!(program.table[v.kernel as usize].kernel, Kernel::Stage(_)) {
                v.label = labels[v.label as usize];
            }
        }
        program.extra = std::mem::take(&mut program.extra)
            .into_iter()
            .filter_map(|(k, v)| {
                let key = kernels[k as usize];
                (key != NONE).then_some((key, v))
            })
            .collect();
    }

    /// Reverse reachability excludes unused effects. Every remaining edge is
    /// compiled once, including repeated uses of the same port in a join.
    pub fn compile<O: Frozen>(mut self, output: Port<O>) -> Plan<I, O> {
        let output = self.index(output);
        drop(std::mem::take(&mut self.merges));
        drop(std::mem::take(&mut self.functions));
        let nodes = &self.program.nodes;
        let mut live = vec![false; nodes.len()];
        let mut shared = false;
        live[output] = true;
        for i in (0..=output).rev() {
            if live[i] {
                for &parent in nodes[i].inputs.iter().take_while(|&&v| v != NONE) {
                    let seen = &mut live[parent as usize];
                    shared |= parent != 0 && *seen;
                    *seen = true;
                }
            }
        }
        if !live.iter().all(|&v| v) {
            self.prune(&live);
        } else {
            self.program.finish_columns(None);
            self.program.nodes.shrink_to_fit();
            self.program.table.shrink_to_fit();
            self.labels.shrink_to_fit();
        }
        drop(live);
        if self.budget.is_none()
            && self.program.nodes.len() >= 1024
            && let Some(layout) = Layout::compile(&self.program, shared)
        {
            let mut plan = Plan::from_code(Vec::new());
            plan.blocks = Some(Arc::new(Blocks {
                name: self.name,
                labels: self.labels,
                program: self.program,
                instructions: layout.instructions,
                layout,
            }));
            return plan;
        }
        lower(&self.name, self.budget, &self.labels, &self.program)
    }
}

fn lower<I, O>(
    name: &str,
    budget: Option<Budget>,
    labels: &[String],
    program: &Program,
) -> Plan<I, O> {
    let mut code = vec![];
    if let Some(b) = budget {
        code.push(Op::Enter(name.to_owned(), b, true));
    }
    let mut routes = vec![0; program.nodes.len()];
    for (index, node) in program.nodes.iter().enumerate() {
        let entry = code.len();
        for (offset, parent) in node
            .inputs
            .into_iter()
            .take_while(|&p| p != NONE)
            .enumerate()
        {
            let Op::Route(targets, _) = &mut code[routes[parent as usize]] else {
                unreachable!()
            };
            targets.push(entry + offset);
        }
        let entry_data = &program.table[node.kernel as usize];
        match &entry_data.kernel {
            Kernel::Input => {}
            Kernel::Join(merge) => {
                code.push(Op::Left(entry + 1));
                code.push(Op::Right(*merge));
            }
            Kernel::Captured(column) => {
                let path = format!("{name}/{}", labels[column.label() as usize]);
                let column = column.clone();
                let row = node.label;
                code.push(Op::Execute(
                    path,
                    Resource::Compute,
                    Operation {
                        compute: Compute::Sync(Arc::new(move |input| column.run(row, input))),
                        pure: None,
                    },
                ));
            }
            Kernel::Stage(f) => {
                let extra = program.extra.get(&node.kernel);
                let budget = extra.and_then(|e| e.budget);
                let resource = extra.map_or(Resource::Compute, |e| e.resource);
                let compute = Operation {
                    compute: f.clone(),
                    pure: extra.and_then(|e| e.pure.as_ref().map(crate::memo::Pure::distinct)),
                };
                let label = node.label as usize;
                let path = format!("{name}/{}", labels[label]);
                if let Some(b) = &budget {
                    code.push(Op::Enter(path.clone(), *b, false));
                }
                code.push(Op::Execute(path, resource, compute));
                if budget.is_some() {
                    code.push(Op::Exit(entry));
                }
            }
        }
        if index + 1 != program.nodes.len() {
            routes[index] = code.len();
            code.push(Op::Route(Vec::new(), entry_data.copy));
        }
    }
    if budget.is_some() {
        code.push(Op::Exit(0));
    }
    Plan::from_code(code)
}

mod blocks;
pub(crate) use blocks::Blocks;
use blocks::Layout;

#[cfg(test)]
mod storage_tests {
    use super::*;

    #[test]
    fn repeated_labels_and_stateless_code_share_storage_only() {
        let mut g = Graph::<u64>::new("reuse");
        let mut port = g.input();
        // Keep the graph above the 1024-node block compilation threshold.
        let pairs = if cfg!(miri) { 512 } else { 2048 };
        for _ in 0..pairs {
            port = g.stage(port, Stage::new("inc", |v| v + 1));
            port = g.stage(port, Stage::new("double", |v| v * 2));
        }
        assert_eq!(g.program.nodes.len(), pairs * 2 + 1);
        assert_eq!(g.program.table.len(), 3);
        assert_eq!(g.labels.len(), 2);
        assert!(g.program.extra.is_empty());
        let plan = g.compile(port);
        assert!(plan.blocks.as_ref().unwrap().edges().is_none());
    }

    #[test]
    fn zero_sized_drop_guards_live_until_their_own_node_is_discarded() {
        static DROPS: AtomicUsize = AtomicUsize::new(0);
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                DROPS.fetch_add(1, Ordering::Relaxed);
            }
        }
        let mut graph = Graph::<u64>::new("guards");
        let mut output = graph.input();
        for _ in 0..8 {
            let guard = Guard;
            output = graph.stage(
                graph.input(),
                Stage::new("guard", move |v| {
                    std::hint::black_box(&guard);
                    v
                }),
            );
        }
        assert_eq!(DROPS.load(Ordering::Relaxed), 0);
        let plan = graph.compile(output);
        assert_eq!(DROPS.load(Ordering::Relaxed), 7);
        drop(plan);
        assert_eq!(DROPS.load(Ordering::Relaxed), 8);
    }

    #[test]
    fn same_code_with_distinct_captures_shares_only_the_kernel() {
        let mut g = Graph::<u64>::new("captures");
        let mut port = g.input();
        for n in 0..32 {
            port = g.stage(port, Stage::new("inc", move |v| v + n));
        }
        assert!(g.program.table.len() <= 3);
    }
}
