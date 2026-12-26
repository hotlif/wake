#![cfg_attr(all(feature = "parallel",not(target_arch = "wasm32")), doc = include_str!("../README.md"))]

//! Typed dataflow. A workshop is a reusable description, not a thread pool.
//! The native runtime transfers inputs by ownership and delivers events per submission.
//!
//! ```
//! use wake_dataflow_engine::{Pipeline, Stage};
//! let plan = Pipeline::new("build")
//!     .stage(Stage::new("length", |s: String| s.len()))
//!     .compile();
//! ```
//! Incompatible stages fail at the composition site.
//! ```compile_fail
//! use wake_dataflow_engine::{Pipeline, Stage};
//! Pipeline::new("bad").stage(Stage::new("length", |s: String| s.len()))
//!     .stage(Stage::new("upper", |s: String| s.to_uppercase()));
//! ```
use std::time::Duration;
mod plan;
pub use plan::{Graph, Plan, Port, Stage, Workshop};
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
mod runtime;
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
pub use runtime::Runtime;

/// The outer workshop defines the pipeline boundary.
pub type Pipeline<I, O = I> = Workshop<I, O>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Emit a measurement and continue.
    Report,
    /// Emit a warning event and continue. The host chooses the logging sink.
    Warn,
    /// Reject this submission and discard any late replies.
    Fail,
}

#[derive(Debug, Clone, Copy)]
pub struct Budget {
    pub limit: Duration,
    pub policy: Policy,
}
impl Budget {
    pub fn new(limit: Duration, policy: Policy) -> Self {
        Self { limit, policy }
    }
}
impl From<Duration> for Budget {
    fn from(limit: Duration) -> Self {
        Self::new(limit, Policy::Fail)
    }
}

/// Elapsed time at detection, including scheduling and event delivery.
#[derive(Debug, Clone)]
pub struct Measurement {
    pub path: String,
    pub budget: Budget,
    pub elapsed: Duration,
}
#[derive(Clone, Debug)]
// Failure events may be broadcast to subscribers of the same computation.
pub enum Failure {
    Overloaded,
    Timeout(Measurement),
    Stage { path: String, message: String },
    Panic { path: String },
}
#[derive(Debug)]
pub enum Event<O> {
    /// Once per breached scope. Warn and Report are distinguished by policy.
    BudgetExceeded(Measurement),
    /// Final duration of a budgeted scope that reached its normal exit.
    Measured(Measurement),
    /// Exactly one terminal event per submission.
    Finished(Result<O, Failure>),
}

#[cfg(feature = "parallel")]
pub mod worker;
#[cfg(feature = "parallel")]
pub use worker::{Actor, Executor, Signal, executor, global_executor, mailbox};
#[cfg(feature = "incremental")]
pub mod incremental;

mod task;
pub use task::{Frozen, Message, Reply, Resource, Task};
pub type Dataflow<I, O = I> = Workshop<I, O>;
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
pub use runtime::{EngineBuilder, Runtime as Engine};
#[cfg(all(feature = "io", not(target_arch = "wasm32")))]
pub mod io;

#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
mod admission;
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
pub use admission::{Metrics, Rejected, Rejection, Trace};
mod memo;
