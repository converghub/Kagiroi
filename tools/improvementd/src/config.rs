use std::path::PathBuf;

pub const DEFAULT_DB_PATH: &str = "out/improvementd/improvementd.sqlite3";
pub const DEFAULT_ARTIFACTS_DIR: &str = "out/improvementd/artifacts";

#[derive(Debug, Clone)]
pub struct ServeConfig {
    pub dry_run: bool,
    pub db: PathBuf,
    pub artifacts_dir: PathBuf,
}

impl ServeConfig {
    pub fn new(dry_run: bool, db: PathBuf, artifacts_dir: PathBuf) -> Self {
        Self {
            dry_run,
            db,
            artifacts_dir,
        }
    }
}
