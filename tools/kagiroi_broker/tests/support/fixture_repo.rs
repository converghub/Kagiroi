//! Common inputs for disposable broker test repositories.
use std::path::Path;
use std::process::{Command, Stdio};

pub const INPUTS: [&str; 4] = [
    kagiroi_broker::instruction_check::SCANNER,
    "xtask/support/execution-input-contract-v1.json",
    "xtask/support/broker-policy.v1.json",
    "xtask/support/broker-policy.v1.schema.json",
];

pub fn git_command(root: &Path, name: &str, email: &str) -> Command {
    let mut command = Command::new("/usr/bin/git");
    // Prevent background repacks from racing snapshot, history changes or teardown.
    command
        .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .stdout(Stdio::null());
    command
}
