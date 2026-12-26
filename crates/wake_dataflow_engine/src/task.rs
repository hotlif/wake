//! Business tasks see only their typed input. Placement is part of the plan.
use std::fmt::Display;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Compute,
    #[cfg(feature = "io")]
    Read,
    #[cfg(feature = "io")]
    Write,
}

pub trait Task: Send + Sync + 'static {
    type Input: Send + 'static;
    type Output: Send + 'static;
    type Error: Display;

    const RESOURCE: Resource = Resource::Compute;
    fn name(&self) -> &'static str {
        std::any::type_name::<Self>()
    }
    fn execute(&self, input: Self::Input) -> Result<Self::Output, Self::Error>;
}

/// A caller-supplied correlation key travels outside the task payload.
/// This key is not a cache key and need not be globally unique.
#[derive(Debug)]
pub struct Message<T> {
    correlation: u64,
    payload: T,
}

impl<T> Message<T> {
    pub fn new(correlation: u64, payload: T) -> Self {
        Self {
            correlation,
            payload,
        }
    }
    pub fn correlation(&self) -> u64 {
        self.correlation
    }
    pub fn payload(&self) -> &T {
        &self.payload
    }
    pub fn into_payload(self) -> T {
        self.payload
    }
}

/// Closed set of immutable payloads for shared edges. Owned edges also
/// support application types via ownership transfer.
pub trait Frozen: private::Sealed + Send + Sync + 'static {}
pub(crate) mod private {
    pub trait Sealed {}
}
macro_rules! frozen {
 ($($ty:ty),*) => {$(impl private::Sealed for $ty {} impl Frozen for $ty {})*};
}
frozen!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    f32,
    f64,
    str,
    String,
    std::path::PathBuf
);
impl<T: Frozen> private::Sealed for [T] {}
impl<T: Frozen> Frozen for [T] {}
impl<T: Frozen> private::Sealed for Vec<T> {}
impl<T: Frozen> Frozen for Vec<T> {}
impl<T: Frozen + ?Sized> private::Sealed for std::sync::Arc<T> {}
impl<T: Frozen + ?Sized> Frozen for std::sync::Arc<T> {}
impl<A: Frozen, B: Frozen> private::Sealed for (A, B) {}
impl<A: Frozen, B: Frozen> Frozen for (A, B) {}

/// One-shot completion port. Dropping the last (unique) sender is a failure,
/// so a lost backend cannot silently strand a submission.
pub struct Reply<T>(Option<Completion<T>>);
type Completion<T> = Box<dyn FnOnce(Result<T, String>) + Send>;
impl<T> Reply<T> {
    pub(crate) fn new(f: impl FnOnce(Result<T, String>) + Send + 'static) -> Self {
        Self(Some(Box::new(f)))
    }
    pub fn complete(mut self, result: Result<T, String>) {
        (self.0.take().unwrap())(result)
    }
}
impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        if let Some(send) = self.0.take() {
            send(Err("request dropped without reply".into()));
        }
    }
}
