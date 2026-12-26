//! Dev-loop hotload request handling.
//!
//! The hotload itself is the hello_world mailbox trip on the persistent target
//! (`dev_loop/live_paths.rs`): the guest's DiagnosticsOS receipt arrives as a
//! structured KLog2 record over XChan2. The former host-side validator for an
//! externally supplied `diagnosticsos.dev_hotload.apply` receipt was removed:
//! no guest ever produced that receipt.
use super::DevLoopArgs;

pub(super) fn dev_loop_hotload_enabled(args: &DevLoopArgs) -> bool {
    !args.hotload.trim().eq_ignore_ascii_case("off") || args.hotload_service.is_some()
}
