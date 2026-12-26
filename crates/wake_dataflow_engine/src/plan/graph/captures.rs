//! Keep repeated closure environments in typed, contiguous storage.
//! The builder exclusively owns the columns until reachability is final.
use super::*;
use std::any::Any;

pub(in crate::plan) enum Body {
    Ready(Operation),
    Captured(Arc<dyn Capture>),
}

impl Body {
    pub(in crate::plan) fn operation(self) -> Operation {
        match self {
            Self::Ready(operation) => operation,
            Self::Captured(f) => Operation {
                compute: Compute::Sync(f),
                pure: None,
            },
        }
    }
}

pub(in crate::plan) trait Capture:
    Any + Fn(Value) -> Result<Value, String> + Send + Sync
{
    fn column(self: Arc<Self>, label: u32) -> Arc<dyn Column>;
    fn append(self: Arc<Self>, column: &mut dyn Column) -> u32;
}

pub(in crate::plan) trait Column: Any + Send + Sync {
    fn label(&self) -> u32;
    fn run(&self, row: u32, input: Value) -> Result<Value, String>;
    fn run_seed(
        &self,
        row: u32,
        seed: &Value,
        copy: crate::memo::CopyValue,
    ) -> Result<Value, String>;
    fn keep(&mut self, row: u32) -> u32;
    fn finish(&mut self, labels: Option<&[u32]>);
}

struct Rows<F> {
    label: u32,
    values: Vec<F>,
    kept: usize,
}

impl<F: Fn(Value) -> Result<Value, String> + Send + Sync + 'static> Capture for F {
    fn column(self: Arc<Self>, label: u32) -> Arc<dyn Column> {
        Arc::new(Rows {
            label,
            values: vec![Arc::into_inner(self).expect("unpublished stage")],
            kept: 0,
        })
    }
    fn append(self: Arc<Self>, column: &mut dyn Column) -> u32 {
        let rows = (column as &mut dyn Any)
            .downcast_mut::<Rows<F>>()
            .expect("typed closure column");
        let row = id(rows.values.len());
        rows.values
            .push(Arc::into_inner(self).expect("unpublished stage"));
        row
    }
}

impl<F: Fn(Value) -> Result<Value, String> + Send + Sync + 'static> Column for Rows<F> {
    fn label(&self) -> u32 {
        self.label
    }
    fn run(&self, row: u32, input: Value) -> Result<Value, String> {
        (self.values[row as usize])(input)
    }
    fn run_seed(
        &self,
        row: u32,
        seed: &Value,
        copy: crate::memo::CopyValue,
    ) -> Result<Value, String> {
        (self.values[row as usize])(copy(seed))
    }
    fn keep(&mut self, row: u32) -> u32 {
        // Nodes are visited in insertion order, so moving a live row into
        // the compact prefix cannot displace an unvisited environment.
        let index = self.kept;
        self.values.swap(index, row as usize);
        self.kept += 1;
        id(index)
    }
    fn finish(&mut self, labels: Option<&[u32]>) {
        if let Some(labels) = labels {
            self.label = labels[self.label as usize];
            self.values.truncate(self.kept);
        }
        self.values.shrink_to_fit();
    }
}

impl<I: Frozen + Clone> Graph<I> {
    pub(super) fn capture<B: Frozen + Clone>(
        &mut self,
        parent: usize,
        label: u32,
        f: Arc<dyn Capture>,
    ) -> Port<B> {
        let key = FunctionKey::Captured(f.as_ref().type_id(), label);
        let (kernel, row) = if let Some(&kernel) = self.functions.get(&key) {
            let Kernel::Captured(column) = &mut self.program.table[kernel as usize].kernel else {
                unreachable!()
            };
            let row = f.append(Arc::get_mut(column).expect("unpublished graph"));
            (kernel, row)
        } else {
            let kernel = self.program.insert::<B>(Kernel::Captured(f.column(label)));
            self.functions.insert(key, kernel);
            (kernel, 0)
        };
        self.add([id(parent), NONE], kernel, row)
    }
}
