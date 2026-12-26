use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// The checkout this process operates on, resolved at run time from where it
/// was started (see [`crate::env::workspace_context`]); never the checkout the
/// binary was built in.
pub fn try_workspace_root() -> anyhow::Result<PathBuf> {
    crate::env::workspace_context::current()
        .map(Path::to_path_buf)
        .map_err(|reason| anyhow::anyhow!("XTASK_WORKSPACE_ROOT_UNRESOLVED: {reason}"))
}

/// Recheck the directory identity captured at entry before a command selects
/// its repository or resolves a repository-relative output.
pub(crate) fn checked_workspace_root() -> anyhow::Result<PathBuf> {
    let declared = crate::env::workspace_context::context().map_err(anyhow::Error::msg)?;
    crate::env::workspace_context::checked_root_of(declared).map_err(anyhow::Error::msg)
}

/// A Git-dependent command needs a usable repository at the declared root.
/// Let Git handle both ordinary repositories and linked-worktree gitfiles.
/// An absent or invalid local .git must not select an enclosing repository.
pub(crate) fn declared_git_checkout() -> anyhow::Result<PathBuf> {
    let root = checked_workspace_root()?;
    require_local_git(&root)?;
    Ok(root)
}

fn require_local_git(root: &Path) -> anyhow::Result<()> {
    let output = std::process::Command::new("git")
        .args(["--git-dir=.git", "--work-tree=.", "rev-parse", "--git-dir"])
        .current_dir(root)
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "XTASK_DECLARED_GIT_CHECKOUT_UNAVAILABLE at {}: {}",
        root.display(),
        String::from_utf8_lossy(&output.stderr).trim_end()
    );
    Ok(())
}

/// [`try_workspace_root`] for commands that cannot run outside a checkout:
/// they stop here, before touching any path, when there is none.
pub fn workspace_root() -> PathBuf {
    match try_workspace_root() {
        Ok(root) => root,
        Err(error) => panic!("{error:#}"),
    }
}

pub fn ensure_local_cargo_home() {
    const ENV_KEY: &str = "CARGO_HOME";
    if env::var_os(ENV_KEY).is_some() {
        return;
    }
    // main resolves the checkout first; without one there is nothing to provide.
    let Ok(root) = try_workspace_root() else {
        return;
    };
    let cargo_home = root.join(".cargo-local");
    if let Err(err) = fs::create_dir_all(&cargo_home) {
        eprintln!(
            "⚠️  .cargo-local 作成に失敗しました ({}): {}",
            cargo_home.display(),
            err
        );
        return;
    }
    crate::env::mutation::set_var(ENV_KEY, &cargo_home);
    println!(
        "📦 CARGO_HOME を {} に設定しました（sandbox の書き込み制限を回避）",
        cargo_home.display()
    );
}

pub fn parse_res_string(s: &str) -> Option<(u32, u32)> {
    let parts: Vec<&str> = s.split('x').collect();
    if parts.len() != 2 {
        return None;
    }
    let w = parts[0].trim().parse::<u32>().ok()?;
    let h = parts[1].trim().parse::<u32>().ok()?;
    if w < 320 || h < 200 {
        return None;
    }
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::parse_res_string;

    #[test]
    fn git_checkout_must_exist_in_the_declared_directory() {
        use std::process::Command;
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path();
        let init = |root: &std::path::Path| {
            assert!(
                Command::new("git")
                    .args(["init", "--quiet"])
                    .current_dir(root)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        init(parent);
        super::require_local_git(parent).unwrap();
        let nested = parent.join("nested");
        std::fs::create_dir(&nested).unwrap();
        assert!(super::require_local_git(&nested).is_err());
        std::fs::create_dir(nested.join(".git")).unwrap();
        assert!(super::require_local_git(&nested).is_err());
        init(&nested);
        super::require_local_git(&nested).unwrap();
    }

    #[test]
    fn parse_res_string_accepts_valid_resolution() {
        assert_eq!(parse_res_string("1024x768"), Some((1024, 768)));
        assert_eq!(parse_res_string(" 1920x1080 "), Some((1920, 1080)));
    }

    #[test]
    fn parse_res_string_rejects_invalid_resolution() {
        assert_eq!(parse_res_string("bad"), None);
        assert_eq!(parse_res_string("1024"), None);
        assert_eq!(parse_res_string("x768"), None);
        assert_eq!(parse_res_string("100x50"), None); // too small
    }
}
