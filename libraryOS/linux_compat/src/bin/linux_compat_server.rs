use linux_compat::server::{LinuxCompatServer, LinuxCompatServerConfig};
use std::env;
use std::process;

#[derive(Default)]
struct CliOptions {
    pid: Option<u32>,
    serve: Option<bool>,
    wait_timeout_ns: Option<u64>,
    waitset_retry_limit: Option<u32>,
}

fn parse_bool(raw: &str) -> Option<bool> {
    let value = raw.trim();
    if value.eq_ignore_ascii_case("1")
        || value.eq_ignore_ascii_case("true")
        || value.eq_ignore_ascii_case("on")
        || value.eq_ignore_ascii_case("yes")
    {
        return Some(true);
    }
    if value.eq_ignore_ascii_case("0")
        || value.eq_ignore_ascii_case("false")
        || value.eq_ignore_ascii_case("off")
        || value.eq_ignore_ascii_case("no")
    {
        return Some(false);
    }
    None
}

fn parse_u64(raw: &str) -> Option<u64> {
    let value = raw.trim();
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        return u64::from_str_radix(hex, 16).ok();
    }
    value.parse::<u64>().ok()
}

fn parse_pid(raw: &str) -> Option<u32> {
    raw.trim().parse::<u32>().ok().filter(|pid| *pid != 0)
}

fn parse_nonzero_u32(raw: &str) -> Option<u32> {
    parse_u64(raw)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value != 0)
}

fn print_usage(program: &str) {
    eprintln!(
        "Usage: {program} [--serve|--no-serve] [--pid <u32>] [--wait-timeout-ns <u64>] [--waitset-retry-limit <u32>]"
    );
    eprintln!("  env fallback:");
    eprintln!("    KAGIROI_LINUX_COMPAT_SERVER_SERVE=1");
    eprintln!("    KAGIROI_LINUX_COMPAT_SERVER_PID=<pid>");
    eprintln!("    KAGIROI_LINUX_COMPAT_SERVER_WAIT_TIMEOUT_NS=<u64>");
    eprintln!("    KAGIROI_LINUX_COMPAT_SERVER_WAITSET_RETRY_LIMIT=<u32>");
}

fn parse_cli() -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut args = env::args();
    let program = args
        .next()
        .unwrap_or_else(|| "linux_compat_server".to_string());
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print_usage(&program);
                process::exit(0);
            }
            "--serve" => opts.serve = Some(true),
            "--no-serve" => opts.serve = Some(false),
            "--pid" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--pid requires a value".to_string())?;
                opts.pid = parse_pid(&value);
                if opts.pid.is_none() {
                    return Err(format!("invalid --pid value: {value}"));
                }
            }
            "--wait-timeout-ns" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--wait-timeout-ns requires a value".to_string())?;
                opts.wait_timeout_ns = parse_u64(&value);
                if opts.wait_timeout_ns.is_none() {
                    return Err(format!("invalid --wait-timeout-ns value: {value}"));
                }
            }
            "--waitset-retry-limit" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--waitset-retry-limit requires a value".to_string())?;
                opts.waitset_retry_limit = parse_nonzero_u32(&value);
                if opts.waitset_retry_limit.is_none() {
                    return Err(format!("invalid --waitset-retry-limit value: {value}"));
                }
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    Ok(opts)
}

fn env_bool(name: &str) -> Option<bool> {
    env::var(name).ok().and_then(|raw| parse_bool(&raw))
}

fn env_pid(name: &str) -> Option<u32> {
    env::var(name).ok().and_then(|raw| parse_pid(&raw))
}

fn env_u64(name: &str) -> Option<u64> {
    env::var(name).ok().and_then(|raw| parse_u64(&raw))
}

fn env_u32_nonzero(name: &str) -> Option<u32> {
    env::var(name).ok().and_then(|raw| parse_nonzero_u32(&raw))
}

fn main() {
    let opts = match parse_cli() {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("{err}");
            print_usage("linux_compat_server");
            process::exit(2);
        }
    };

    let serve_enabled = opts
        .serve
        .or_else(|| env_bool("KAGIROI_LINUX_COMPAT_SERVER_SERVE"))
        .unwrap_or(false);
    let pid = opts
        .pid
        .or_else(|| env_pid("KAGIROI_LINUX_COMPAT_SERVER_PID"))
        .unwrap_or_else(process::id);
    let default_cfg = LinuxCompatServerConfig::default();
    let wait_timeout_ns = opts
        .wait_timeout_ns
        .or_else(|| env_u64("KAGIROI_LINUX_COMPAT_SERVER_WAIT_TIMEOUT_NS"))
        .unwrap_or(default_cfg.wait_timeout_ns);
    let waitset_retry_limit = opts
        .waitset_retry_limit
        .or_else(|| env_u32_nonzero("KAGIROI_LINUX_COMPAT_SERVER_WAITSET_RETRY_LIMIT"))
        .unwrap_or(default_cfg.waitset_error_retry_limit);
    println!(
        "[linux_compat_server] pid={pid} serve={serve_enabled} wait_timeout_ns={wait_timeout_ns} waitset_retry_limit={waitset_retry_limit}"
    );

    if !serve_enabled {
        println!(
            "[linux_compat_server] serving is disabled; use --serve to activate the owner-admitted service"
        );
        return;
    }

    let server = match LinuxCompatServer::new_with_execution_lifecycle(
        pid,
        LinuxCompatServerConfig {
            wait_timeout_ns,
            waitset_error_retry_limit: waitset_retry_limit,
        },
    ) {
        Ok(server) => server,
        Err(err) => {
            eprintln!(
                "[linux_compat_server] verified execution-lifecycle activation failed err={err:?}"
            );
            process::exit(1);
        }
    };
    println!("[linux_compat_server] awaiting protected descriptor admission before serving");
    if let Err(err) = server.serve_loop() {
        eprintln!("[linux_compat_server] serve loop failed err={err:?}");
        process::exit(4);
    }
}
