//! The network Delegate's invocation (DESIGN-EXEC-1210 10 節): an exec
//! whose image LinuxCompat built is endorsed for the network role only when
//! it runs the browser's executable as Chromium's network service. The rule
//! is LinuxCompat's; the libOS that asks for the image never judges it, and
//! the Kernel gives the Delegate at the swap only to an endorsed image of a
//! candidate (the leader's direct child of a live browser grant, unchanged
//! credentials, the initial user namespace, no jail).
//!
//! It runs only after the exact public boot ELF and its interpreter were
//! resolved and loaded for a caller with restricted credentials.

pub fn network_service_invocation<'a>(
    path: &str,
    argv: impl Iterator<Item = &'a [u8]>,
    env: impl Iterator<Item = &'a [u8]>,
) -> bool {
    if path != libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH {
        return false;
    }
    let mut seen = [false; 3];
    let mut profile_dir_seen = false;
    for arg in argv {
        let Some(switch) = arg.strip_prefix(b"--") else {
            return false;
        };
        let split = switch.iter().position(|b| *b == b'=');
        let (key, val) = split.map_or((switch, None), |i| (&switch[..i], Some(&switch[i + 1..])));
        let role = match key {
            b"type" if val == Some(b"utility") => 0,
            b"utility-sub-type" if val == Some(b"network.mojom.NetworkService") => 1,
            b"service-sandbox-type" if matches!(val, Some(b"network" | b"none")) => 2,
            // The signed browser adds locale, shared FD handles and tracing IDs
            // when creating a normal Linux utility. Forward no code-loading or
            // sandbox-policy switches from a user-created invocation.
            b"user-data-dir" if !profile_dir_seen => {
                let Some(path) = val else { return false };
                if path != b"/tmp/dawn" && !path.strip_prefix(b"/tmp/dawn/").is_some_and(|suffix| {
                    suffix.split(|b| *b == b'/').all(|part| {
                        !matches!(part, b"" | b"." | b"..") && !part.contains(&0)
                    })
                }) {
                    return false;
                }
                profile_dir_seen = true;
                continue;
            }
            b"pseudonymization-salt-handle"
            | b"disable-mojo-broker"
            | b"metrics-client-id"
            | b"noerrdialogs"
            | b"disable-breakpad"
            | b"lang"
            | b"shared-files"
            | b"field-trial-handle"
            | b"variations-seed-version"
            | b"trace-process-track-uuid"
            | b"mojo-platform-channel-handle"
            | b"metrics-shmem-handle"
            | b"histogram-shared-memory-handle"
            | b"crashpad-handler-pid"
            | b"enable-crash-reporter"
            | b"change-stack-guard-on-fork"
            | b"log-level"
            | b"string-annotations"
            | b"disable-dev-shm-usage"
            | b"enable-logging"
            // The browser can forward its login transport choice to children.
            | b"disable-quic" => continue,
            // Chromium's in-process heap profiler (components/heap_profiling)
            // samples some child processes at random and marks each with this
            // value-less switch: the child samples its own allocations and
            // reports them to the browser. It loads no code and changes no
            // sandbox policy. A value or a longer name is not this switch.
            b"subproc-heap-profiling" if val.is_none() => continue,
            _ => return false,
        };
        if core::mem::replace(&mut seen[role], true) {
            return false;
        }
    }
    let mut env = env;
    seen == [true; 3]
        && env.all(|line| {
            ![b"LD_".as_slice(), b"GCONV_PATH=", b"GLIBC_TUNABLES="]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_network_service_role_requires_one_exact_utility_and_loader_safe_environment() {
        let exe = libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH;
        let args: [&[u8]; 4] = [
            b"--type=utility",
            b"--utility-sub-type=network.mojom.NetworkService",
            b"--service-sandbox-type=network",
            b"--lang=en-US",
        ];
        let matches = |path: &str, args: &[&[u8]], env: &[&[u8]]| {
            network_service_invocation(path, args.iter().copied(), env.iter().copied())
        };
        assert!(matches(exe, &args, &[b"HOME=/tmp/dawn"]));
        let mut profile_args = args.to_vec();
        profile_args.push(libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_PROFILE.as_bytes());
        assert!(matches(exe, &profile_args, &[]));
        profile_args.push(libos_common::spawn_policy::DAWN_CHROMIUM_LOGIN_PROFILE.as_bytes());
        assert!(!matches(exe, &profile_args, &[]));
        assert!(!matches("/tmp/chromium", &args, &[]));
        assert!(!matches(exe, &args, &[b"LD_PRELOAD=foreign"]));
        // Chromium's heap profiler marks a sampled child with a value-less switch
        // (seen on the network service in the guest, stage 4b-3 investigation).
        let mut sampled = args.to_vec();
        sampled.push(b"--subproc-heap-profiling");
        assert!(matches(exe, &sampled, &[]));
        for extra in [
            b"--subproc-heap-profiling=x".as_slice(),
            b"--subproc-heap-profiling=".as_slice(),
            b"--subproc-heap-profiling-foo".as_slice(),
            b"--subproc-heap-profilin".as_slice(),
        ] {
            let mut candidate = args.to_vec();
            candidate.push(extra);
            assert!(
                !matches(exe, &candidate, &[]),
                "{:?}",
                core::str::from_utf8(extra)
            );
        }
        for extra in [
            b"--type".as_slice(),
            b"--type=renderer",
            b"--utility-sub-type=other",
            b"--no-sandbox",
            b"--utility-cmd-prefix=x",
            b"--user-data-dir=/tmp/dawn/codex-login/../other",
            b"--user-data-dir=/tmp/dawn//codex-login",
            b"--user-data-dir=/tmp/dawn-other",
        ] {
            let mut candidate = args.to_vec();
            candidate.push(extra);
            assert!(!matches(exe, &candidate, &[]));
        }
        assert!(!matches(exe, &args[..2], &[]));
    }
}
