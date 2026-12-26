//! The one command that runs in a VM: the boundary policy check.
//!
//! `boundary_request` turns the logical `cargo run ... check boundary-policy`
//! into the launcher command, `command` parses that command, `inputs` holds the
//! files it names, and `session` also authenticates the producers of the runner
//! and the workload. Only the session is bound into an action identity.
pub(crate) mod boundary_request;
mod command;
mod inputs;
pub mod session;

pub use command::CONTAINMENT_SCOPE;
pub use command::{CLASS, Command, Domain, MODE};
pub use inputs::ObservedInputs;
pub use session::{Rejection, Session};

#[cfg(test)]
mod tests;
