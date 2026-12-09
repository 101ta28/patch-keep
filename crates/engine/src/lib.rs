//! GUI-independent single-device orchestration for Windows and isolated simulations.
mod domain;
mod engine;
mod mock;
mod policy;
mod provider;
pub use policy::Policy;
mod store;
pub use store::History;

pub use domain::{Gate, Job, PlanRecord, Snapshot, State, Target};
pub use engine::Engine;
pub use mock::{MockChange, MockTarget};
pub use provider::Scan;

#[cfg(test)]
mod tests;

mod runner;
mod windows;
pub use runner::LocalRunner;
pub use windows::{Authentication, Endpoint};
