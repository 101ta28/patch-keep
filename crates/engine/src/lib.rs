//! GUI-independent single-device orchestration for the Phase 0 lab.
mod domain;
mod engine;
mod mock;
mod provider;
mod store;

pub use domain::{Gate, Job, PlanRecord, Snapshot, State, Target};
pub use engine::Engine;
pub use mock::{MockChange, MockTarget};
pub use provider::Scan;

#[cfg(test)]
mod tests;
