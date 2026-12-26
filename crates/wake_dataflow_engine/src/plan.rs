// Plan-only builds construct instructions without a native interpreter.
#![cfg_attr(
    any(not(feature = "parallel"), target_arch = "wasm32"),
    allow(dead_code)
)]
use crate::{Budget, Resource, Task};
use std::{marker::PhantomData, sync::Arc};

mod value;
pub(crate) use value::Value;
#[derive(Clone)]
pub(crate) enum Compute {
    Sync(Arc<dyn Fn(Value) -> Result<Value, String> + Send + Sync>),
    Request(Arc<dyn Fn(Value, crate::Reply<Value>) + Send + Sync>),
}
#[derive(Clone)]
pub(crate) struct Operation {
    pub compute: Compute,
    pub pure: Option<crate::memo::Pure>,
}
type Signature<I, O> = PhantomData<fn(I) -> O>;

pub(crate) fn take<T: Send + 'static>(v: Value) -> T {
    v.into_inner()
}

// Reuse code independently of whether its results are memoizable.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FunctionKey {
    Pure(std::any::TypeId, usize),
    Stateless(std::any::TypeId),
    Captured(std::any::TypeId, u32),
}
fn stateless<I: 'static, O: 'static, F: 'static>(_: &F) -> Option<FunctionKey> {
    (size_of::<F>() == 0 && !std::mem::needs_drop::<F>())
        .then(|| FunctionKey::Stateless(std::any::TypeId::of::<(I, O, F)>()))
}

/// An owned input and a synchronous run-to-completion function.
pub struct Stage<I, O> {
    name: String,
    budget: Option<Budget>,
    resource: Resource,
    body: graph::Body,
    function: Option<FunctionKey>,
    signature: Signature<I, O>,
}
impl<I: Send + 'static, O: Send + 'static> Stage<I, O> {
    /// Declare a deterministic kernel. All external configuration belongs in the input.
    pub fn pure(name: impl Into<String>, f: fn(I) -> O) -> Self
    where
        I: crate::Frozen + Eq + std::hash::Hash + Clone,
        O: crate::Frozen + Clone,
    {
        Self {
            name: name.into(),
            budget: None,
            resource: Resource::Compute,
            function: Some(FunctionKey::Pure(
                std::any::TypeId::of::<fn(I) -> O>(),
                f as usize,
            )),
            body: graph::Body::Ready(Operation {
                compute: Compute::Sync(Arc::new(move |v| Ok(Value::new(f(take::<I>(v)))))),
                pure: Some(crate::memo::Pure::new::<I, O>()),
            }),
            signature: PhantomData,
        }
    }
    /// Start a nonblocking request and return immediately. Only the reply
    /// advances the next node. No worker is retained by the external operation.
    pub fn request(
        name: impl Into<String>,
        start: impl Fn(I, crate::Reply<O>) + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            resource: Resource::Compute,
            budget: None,
            signature: PhantomData,
            function: None,
            body: graph::Body::Ready(Operation {
                pure: None,
                compute: Compute::Request(Arc::new(move |input, reply| {
                    start(
                        take(input),
                        crate::Reply::new(move |r: Result<O, String>| {
                            reply.complete(r.map(Value::new))
                        }),
                    )
                })),
            }),
        }
    }
    pub fn from_task<T: Task<Input = I, Output = O>>(task: T) -> Self {
        let mut stage = Self::try_new(task.name(), move |input| {
            task.execute(input).map_err(|e| e.to_string())
        });
        stage.resource = T::RESOURCE;
        stage
    }
    pub fn new(name: impl Into<String>, f: impl Fn(I) -> O + Send + Sync + 'static) -> Self {
        Self::try_new(name, move |x| Ok(f(x)))
    }
    pub fn try_new(
        name: impl Into<String>,
        f: impl Fn(I) -> Result<O, String> + Send + Sync + 'static,
    ) -> Self {
        let function = stateless::<I, O, _>(&f);
        let invoke = move |x| Ok(Value::new(f(take(x))?));
        let body = if function.is_some() {
            graph::Body::Ready(Operation {
                compute: Compute::Sync(Arc::new(invoke)),
                pure: None,
            })
        } else {
            graph::Body::Captured(Arc::new(invoke))
        };
        Self {
            name: name.into(),
            budget: None,
            resource: Resource::Compute,
            function,
            body,
            signature: PhantomData,
        }
    }
    pub fn budget(mut self, budget: impl Into<Budget>) -> Self {
        self.budget = Some(budget.into());
        self
    }
}

type Split = fn(Value) -> (Value, Value);
type Merge = fn(Value, Value) -> Value;

enum Node {
    Step(String, Option<Budget>, Resource, Operation),
    Group(String, Option<Budget>, Vec<Node>),
    Fork(Split, Box<(Node, Node)>, Merge),
}

/// A sequential composition. Nested groups retain their own timing scope.
pub struct Workshop<I, O = I> {
    name: String,
    budget: Option<Budget>,
    nodes: Vec<Node>,
    signature: Signature<I, O>,
}
impl<I: Send + 'static> Workshop<I, I> {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            budget: None,
            nodes: Vec::new(),
            signature: PhantomData,
        }
    }
}
impl<I: Send + 'static, O: Send + 'static> Workshop<I, O> {
    pub fn budget(mut self, budget: impl Into<Budget>) -> Self {
        self.budget = Some(budget.into());
        self
    }
    fn append<T>(mut self, node: Node) -> Workshop<I, T> {
        self.nodes.push(node);
        Workshop {
            name: self.name,
            budget: self.budget,
            nodes: self.nodes,
            signature: PhantomData,
        }
    }
    fn group(self) -> Node {
        Node::Group(self.name, self.budget, self.nodes)
    }
    pub fn task<T: Task<Input = O>>(self, task: T) -> Workshop<I, T::Output> {
        self.stage(Stage::from_task(task))
    }
    pub fn stage<T: Send + 'static>(self, stage: Stage<O, T>) -> Workshop<I, T> {
        self.append(Node::Step(
            stage.name,
            stage.budget,
            stage.resource,
            stage.body.operation(),
        ))
    }
    pub fn workshop<T: Send + 'static>(self, child: Workshop<O, T>) -> Workshop<I, T> {
        self.append(child.group())
    }
    /// Flatten nesting once. Each submission owns only its live state.
    pub fn compile(self) -> Plan<I, O> {
        let mut code = Vec::new();
        flatten(self.group(), &mut code);
        Plan::from_code(code)
    }
}
mod graph;
pub(crate) use graph::Blocks;
mod placement;
pub use graph::{Graph, Port};
pub(crate) use placement::Placement;
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
pub(crate) use placement::block;
impl<I, O> Plan<I, O> {
    fn from_code(mut code: Vec<Op>) -> Self {
        let affinity = code.iter().find_map(|op| match op {
            Op::Execute(_, _, op) => op.pure.as_ref().map(|x| x.id),
            _ => None,
        });
        Plan {
            blocks: None,
            placement: Placement::compile(&mut code),
            affinity,
            code: Arc::new(code),
            bytes: 0,
            signature: PhantomData,
        }
    }
}
impl<I: Send + 'static, A: Send + 'static, B: Send + 'static> Workshop<I, (A, B)> {
    /// Move each half to one branch. Completion order never changes tuple order.
    pub fn parallel<L: Send + 'static, R: Send + 'static>(
        self,
        left: Workshop<A, L>,
        right: Workshop<B, R>,
    ) -> Workshop<I, (L, R)> {
        self.append(Node::Fork(
            |v| {
                let (a, b) = take::<(A, B)>(v);
                (Value::new(a), Value::new(b))
            },
            Box::new((left.group(), right.group())),
            |a, b| Value::new((take::<L>(a), take::<R>(b))),
        ))
    }
}

pub struct Plan<I, O> {
    pub(crate) blocks: Option<Arc<Blocks>>,
    pub(crate) placement: Placement,
    pub(crate) code: Arc<Vec<Op>>,
    pub(crate) bytes: usize,
    pub(crate) affinity: Option<usize>,
    signature: Signature<I, O>,
}

pub(crate) enum Op {
    Route(Vec<usize>, crate::memo::CopyValue),
    Enter(String, Budget, bool),
    Exit(usize),
    Execute(String, Resource, Operation),
    Fork(Split, usize),
    Left(usize),
    Right(Merge),
}

// Compile nested groups with an explicit stack. A branch has two exits:
// Left jumps over the right branch, Right knows how to assemble the pair.
fn flatten(root: Node, code: &mut Vec<Op>) {
    enum Action {
        Visit(Node),
        Leave(usize, Option<usize>),
        BeginRight(usize, Merge, Node),
        EndRight(usize, Merge),
    }
    use Action::*;
    let mut path = String::new();
    let mut actions = vec![Visit(root)];
    while let Some(action) = actions.pop() {
        match action {
            Visit(Node::Group(name, budget, nodes)) => {
                let root = actions.is_empty();
                let prefix = path.len();
                if !root {
                    path.push('/');
                }
                path.push_str(&name);
                let start = budget.map(|b| {
                    code.push(Op::Enter(path.clone(), b, root));
                    code.len() - 1
                });
                actions.push(Leave(prefix, start));
                actions.extend(nodes.into_iter().rev().map(Visit));
            }
            Leave(prefix, start) => {
                path.truncate(prefix);
                if let Some(pc) = start {
                    code.push(Op::Exit(pc));
                }
            }
            Visit(Node::Step(name, budget, resource, compute)) => {
                let full = format!("{path}/{name}");
                let start = code.len();
                if let Some(b) = budget {
                    code.push(Op::Enter(full.clone(), b, false));
                }
                code.push(Op::Execute(full, resource, compute));
                if budget.is_some() {
                    code.push(Op::Exit(start));
                }
            }
            Visit(Node::Fork(split, branches, merge)) => {
                let (left, right) = *branches;
                let fork = code.len();
                code.push(Op::Fork(split, 0));
                actions.push(BeginRight(fork, merge, right));
                actions.push(Visit(left));
            }
            BeginRight(fork, merge, right) => {
                let left = code.len();
                code.push(Op::Left(0));
                let Op::Fork(_, offset) = &mut code[fork] else {
                    unreachable!()
                };
                *offset = left + 1;
                actions.push(EndRight(left, merge));
                actions.push(Visit(right));
            }
            EndRight(left, merge) => {
                code[left] = Op::Left(code.len());
                code.push(Op::Right(merge));
            }
        }
    }
}
impl<I, O> Plan<I, O> {
    /// Declare the peak in-flight payload cost, including fan-out and join storage.
    pub fn reserve_bytes(mut self, bytes: usize) -> Self {
        self.bytes = bytes;
        self
    }
}
impl<I: Send + 'static, T: crate::Frozen + ?Sized> Workshop<I, Arc<T>> {
    pub fn broadcast<L: Send + 'static, R: Send + 'static>(
        self,
        left: Workshop<Arc<T>, L>,
        right: Workshop<Arc<T>, R>,
    ) -> Workshop<I, (L, R)> {
        self.append(Node::Fork(
            |v| {
                let value = take::<Arc<T>>(v);
                (Value::new(value.clone()), Value::new(value))
            },
            Box::new((left.group(), right.group())),
            |a, b| Value::new((take::<L>(a), take::<R>(b))),
        ))
    }
}

impl<I, O> Plan<I, O> {
    /// Reserve input and terminal messages plus two slots per instruction.
    /// No node can fire twice in the same acyclic submission.
    pub fn message_cost(&self) -> usize {
        self.blocks
            .as_ref()
            .map_or(self.code.len(), |b| b.instructions)
            .saturating_mul(2)
            .saturating_add(2)
    }
}
