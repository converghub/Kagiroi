//! The scrubbed OS git of the bash broker (`broker_git`): `env -i` with the
//! policy helper environment and `-c core.fsmonitor=false -c
//! core.hooksPath=/dev/null` before every subcommand.

use crate::policy::Policy;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
    environment: Vec<(String, String)>,
    config: Vec<String>,
}

impl Git {
    pub fn new(policy: &Policy, program: &Path) -> Self {
        Self::from_settings(
            program,
            &policy.environment.helper_git_environment,
            &policy.environment.helper_git_config_overrides,
        )
    }

    pub(crate) fn from_settings(
        program: &Path,
        environment: &std::collections::BTreeMap<String, String>,
        config: &[String],
    ) -> Self {
        Git {
            program: program.to_path_buf(),
            environment: environment
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            config: config.to_vec(),
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    /// A git command in `cwd` with the scrubbed environment and overrides.
    pub fn command(&self, cwd: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command
            .current_dir(cwd)
            .env_clear()
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null());
        for item in &self.config {
            command.arg("-c").arg(item);
        }
        command
    }

    /// Runs `git <args>` and returns the whole output (stderr discarded).
    pub fn output(&self, cwd: &Path, args: &[&str]) -> Option<Output> {
        self.command(cwd)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()
    }

    /// stdout of a successful `git <args>`.
    pub fn stdout(&self, cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
        let output = self.output(cwd, args)?;
        output.status.success().then_some(output.stdout)
    }

    /// stdout of a successful `git <args>` without trailing newlines.
    pub fn line(&self, cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
        let mut stdout = self.stdout(cwd, args)?;
        while stdout.last() == Some(&b'\n') {
            stdout.pop();
        }
        Some(stdout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::testing::checkout_policy;
    use std::ffi::OsStr;

    #[test]
    fn commands_carry_only_the_policy_environment_and_overrides() {
        let loaded = checkout_policy();
        let git = Git::new(&loaded.policy, Path::new("/usr/bin/git"));
        let command = git.command(Path::new("/"));
        let args: Vec<&OsStr> = command.get_args().collect();
        assert_eq!(
            args,
            [
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null"
            ]
        );
        let names: Vec<&OsStr> = command.get_envs().map(|(name, _)| name).collect();
        for name in [
            "PATH",
            "HOME",
            "LC_ALL",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_CONFIG_GLOBAL",
        ] {
            assert!(names.contains(&OsStr::new(name)), "{name}");
        }
        assert_eq!(names.len(), 5, "env_clear plus the policy names only");
    }

    #[test]
    fn line_trims_trailing_newlines_of_a_successful_command() {
        let loaded = checkout_policy();
        let git = Git::new(&loaded.policy, Path::new("/usr/bin/git"));
        let version = git
            .line(Path::new("/"), &["--version"])
            .expect("git --version");
        assert!(version.starts_with(b"git version "));
        assert!(!version.ends_with(b"\n"));
        assert_eq!(git.stdout(Path::new("/"), &["no-such-subcommand"]), None);
    }
}
