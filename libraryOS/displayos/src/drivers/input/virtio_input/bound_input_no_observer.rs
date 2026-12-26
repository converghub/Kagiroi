//! Builds without Mac graphics serve no observer session. Nothing publishes a
//! challenge to them, so the bound devices are ordinary input only: no
//! evidence page is mapped, no event is captured and no record is written.
//!
//! These are the observer calls the bound-input lifecycle makes. They hold
//! no state, issue no effect and never refuse; activation, delivery and
//! retirement do not depend on an observer. Delete them with those calls.
use super::*;
use libos_common::input_target_window as w;

pub(super) fn initialize(
    _boot: &BootInfo,
    _pid: u32,
    _lifecycle: abi::input_lifecycle::InputLifecycleGrantV1,
) -> Result<(), &'static str> {
    Ok(())
}
pub(super) fn preparation_failed(_failure: w::PreparationFailureV1) {}
pub(super) fn canonical_ready(_devices: [w::Device; 2]) -> Result<(), &'static str> {
    Ok(())
}
pub(super) fn close_unobserved() {}
pub(super) fn capture(
    _slot: usize,
    _descriptor: u16,
    _used_index: u16,
    _irq_delivery: u64,
    _kind: u16,
    _code: u16,
    _value: i32,
) {
}
pub(super) fn service() {}
pub(super) fn exit_permitted() -> bool {
    true
}
