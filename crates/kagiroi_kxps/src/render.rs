use crate::kirx::KirxDocument;
use crate::solver::SolverResult;
use anyhow::Result;

pub fn render_solution(_kirx: &KirxDocument, _solution: &SolverResult) -> Result<String> {
    Ok("// kagiroi_kxps render stub\n".to_string())
}
