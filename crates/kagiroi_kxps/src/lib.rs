pub mod diff;
pub mod explain;
pub mod kirx;
pub mod obligations;
pub mod render;
pub mod solver;
pub mod spec;
pub mod validate;

pub use diff::{KxpsDiffSummary, diff_specs};
pub use explain::{ExplainSnapshot, build_explain};
pub use kirx::{KirxDocument, build_kirx};
pub use obligations::{ObligationCheck, ObligationReport, evaluate_obligations};
pub use render::render_solution;
pub use solver::{SolverResult, solve};
pub use spec::{
    KXPS_VERSION_V1, KxpsChannel, KxpsChannelFlowControl, KxpsDevice, KxpsInfluence,
    KxpsNamespaceAcl, KxpsPool, KxpsPrincipal, KxpsSpec, parse_spec, read_spec,
};
pub use validate::{parse_and_validate, read_and_validate, validate_spec};
