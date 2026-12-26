//! Text assets served by the workbench and checked in its deployment manifest.

pub(super) const WORKBENCH_HTML: &str = include_str!("../web/index.html");
pub(super) const WORKBENCH_CSS: &str = include_str!("../web/workbench.css");
pub(super) const WORKBENCH_JS: &str = include_str!("../web/workbench.js");
pub(super) const TASK_API_JS: &str = include_str!("../web/task_api.js");
pub(super) const TASK_VIEW_JS: &str = include_str!("../web/task_view.js");
