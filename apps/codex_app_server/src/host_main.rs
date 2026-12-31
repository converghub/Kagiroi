use codex_app_server::host::{HostServerConfig, end_on_signals, report_failure, serve};
use kagiroi_task_runtime::storage::StorageBudget;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

/// Where the server was told to listen, once its arguments were read.
#[derive(Default)]
struct Addresses {
    listen: Option<SocketAddr>,
    resident: Option<SocketAddr>,
}

fn main() {
    let mut addresses = Addresses::default();
    if let Err(error) = run(&mut addresses) {
        report_failure(&error, addresses.listen, addresses.resident);
        std::process::exit(1);
    }
}

fn run(addresses: &mut Addresses) -> Result<(), String> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (values, require_presence) = server_arguments(arguments)?;
    let get = |key: &str| {
        values
            .get(key)
            .cloned()
            .ok_or_else(|| format!("missing_{key}"))
    };
    let config = HostServerConfig {
        state_dir: PathBuf::from(get("--state-dir")?),
        repository: PathBuf::from(get("--repository")?),
        listen: get("--listen")?
            .parse()
            .map_err(|_| "invalid_listen_address")?,
        max_requests: get("--max-requests")?
            .parse()
            .map_err(|_| "invalid_request_budget")?,
        max_wall_time_ms: get("--max-wall-time-ms")?
            .parse()
            .map_err(|_| "invalid_time_budget")?,
        task_lanes_root: values.get("--task-lanes-root").map(PathBuf::from),
        storage: storage_budget(&values)?,
        require_presence_for_all_approvals: require_presence,
        // The residents' own loopback listener (#448); without it there is none.
        resident_listen: values
            .get("--resident-listen")
            .map(|address| address.parse())
            .transpose()
            .map_err(|_| "invalid_resident_listen_address")?,
        // Where a relay or tunnel exposes it (#448 part 2); validated with
        // the rest of the configuration.
        resident_public_url: values.get("--resident-public-url").cloned(),
        // The relay's backend secret (#448 review): a relay's source header
        // counts only with the proof made with it.
        resident_relay_secret_file: values
            .get("--resident-relay-secret-file")
            .map(PathBuf::from),
        // The user's own Claude API key, as the path of its private file;
        // without it Claude stays off.
        claude_api_key_file: values.get("--claude-api-key-file").map(PathBuf::from),
        max_parallel_runs: parallel_runs(&values)?,
    };
    *addresses = Addresses {
        listen: Some(config.listen),
        resident: config.resident_listen,
    };
    end_on_signals();
    serve(config)
}

/// The options with a value, and whether every approval needs the owner's
/// passkey (#445). It does unless the start line gives that up by name: any
/// program of this Mac can reach the loopback port and send an approval.
fn server_arguments(arguments: Vec<String>) -> Result<(BTreeMap<String, String>, bool), String> {
    let mut arguments = arguments.into_iter();
    let mut values = BTreeMap::new();
    let mut presence = None;
    while let Some(key) = arguments.next() {
        let named = match key.as_str() {
            // The default, by name, as start lines written before it say it.
            "--require-presence-for-all-approvals" => Some(true),
            "--allow-approvals-without-presence" => Some(false),
            _ => None,
        };
        if named.is_some() {
            if presence.is_some_and(|earlier| Some(earlier) != named) {
                return Err("conflicting_presence_arguments".into());
            }
            if presence.is_some() {
                return Err("duplicate_server_argument".into());
            }
            presence = named;
            continue;
        }
        if !matches!(
            key.as_str(),
            "--state-dir"
                | "--repository"
                | "--listen"
                | "--max-requests"
                | "--max-wall-time-ms"
                | "--task-lanes-root"
                | "--min-free-bytes"
                | "--task-scratch-bytes"
                | "--resident-listen"
                | "--resident-public-url"
                | "--resident-relay-secret-file"
                | "--claude-api-key-file"
                | "--max-parallel-runs"
        ) {
            return Err("unknown_server_argument".into());
        }
        let value = arguments.next().ok_or("missing_server_argument_value")?;
        if values.insert(key, value).is_some() {
            return Err("duplicate_server_argument".into());
        }
    }
    Ok((values, presence.unwrap_or(true)))
}

#[cfg(test)]
mod cli_tests {
    use super::{parallel_runs, server_arguments};
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).into()).collect()
    }
    #[test]
    fn approvals_need_the_owner_unless_the_start_line_gives_that_up() {
        const REQUIRE: &str = "--require-presence-for-all-approvals";
        const ALLOW: &str = "--allow-approvals-without-presence";
        let presence = |values: &[&str]| server_arguments(args(values)).map(|read| read.1);
        assert_eq!(presence(&["--listen", "127.0.0.1:12081"]), Ok(true));
        assert_eq!(presence(&[REQUIRE, "--listen", "127.0.0.1:1"]), Ok(true));
        assert_eq!(presence(&["--listen", "127.0.0.1:1", ALLOW]), Ok(false));
        for both in [[REQUIRE, ALLOW], [ALLOW, REQUIRE]] {
            assert_eq!(
                presence(&both),
                Err("conflicting_presence_arguments".to_string())
            );
        }
        for twice in [[REQUIRE, REQUIRE], [ALLOW, ALLOW]] {
            assert_eq!(presence(&twice), Err("duplicate_server_argument".into()));
        }
    }
    #[test]
    fn the_parallel_runs_are_one_exact_positive_decimal() {
        const RUNS: &str = "--max-parallel-runs";
        let read = |values: &[&str]| {
            server_arguments(args(values)).and_then(|(values, _)| parallel_runs(&values))
        };
        assert_eq!(read(&[]), Ok(None));
        assert_eq!(read(&[RUNS, "3"]), Ok(Some(3)));
        for text in [
            "",
            "0",
            "03",
            "+3",
            "-1",
            "3 ",
            "2.5",
            "all",
            "99999999999999999999",
        ] {
            assert_eq!(
                read(&[RUNS, text]),
                Err("invalid_parallel_runs".into()),
                "{text:?}"
            );
        }
        assert_eq!(read(&[RUNS]), Err("missing_server_argument_value".into()));
        assert_eq!(
            read(&[RUNS, "2", RUNS, "2"]),
            Err("duplicate_server_argument".into())
        );
    }
}

/// An exact positive decimal: digits only, no sign and no leading zero.
fn decimal(text: &str) -> Option<u64> {
    let exact = !text.is_empty()
        && text.len() <= 19
        && text.bytes().all(|b| b.is_ascii_digit())
        && !text.starts_with('0');
    exact.then(|| text.parse().ok()).flatten()
}

/// How many heavy runs go side by side; unset, what this Mac admits. More
/// than that is refused with the rest of the configuration.
fn parallel_runs(values: &BTreeMap<String, String>) -> Result<Option<usize>, String> {
    values
        .get("--max-parallel-runs")
        .map(|text| {
            decimal(text)
                .and_then(|runs| usize::try_from(runs).ok())
                .ok_or_else(|| "invalid_parallel_runs".to_string())
        })
        .transpose()
}

/// The storage budget runs are admitted against: the finite defaults unless
/// given as exact decimal byte counts (#148).
fn storage_budget(values: &BTreeMap<String, String>) -> Result<StorageBudget, String> {
    let bytes = |key: &str, default: u64| -> Result<u64, String> {
        values.get(key).map_or(Ok(default), |text| {
            decimal(text).ok_or_else(|| "invalid_storage_budget".to_string())
        })
    };
    let defaults = StorageBudget::default();
    let budget = StorageBudget {
        min_free_bytes: bytes("--min-free-bytes", defaults.min_free_bytes)?,
        slot_scratch_bytes: bytes("--task-scratch-bytes", defaults.slot_scratch_bytes)?,
    };
    budget.validate()?;
    Ok(budget)
}
