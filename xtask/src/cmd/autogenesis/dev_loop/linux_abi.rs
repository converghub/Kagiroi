//! Linux ARM64 conditions measured on the desktop image of this source.
//!
//! The witness is collected before the live target starts
//! (`scripts/kagiroi_dev_cycle.py`, `apps/abi_resolver/live_witness.py`): the
//! ordinary desktop image is rebuilt, and the same static and dynamic probe
//! programs run on Linux and, from a mounted package, on that image. Every
//! condition has to give Linux's answer. Here the broker records of all the
//! boots are read again from the broker's own directory, and the witness
//! program re-reads the guest journals and the Linux log without a boot.
use super::desktop_witness::{self, Capture, broker_record, desktop_command};
use super::fixed_hello_capture::hash;
use super::*;
use anyhow::{Context, Result, ensure};

const AREA: &str = "out/review/linux-abi";
const WITNESS: &str = "apps/abi_resolver/live_witness.py";
const SCHEMA: &str = "kagiroi.linux_abi_live_witness.v1";
/// Each profile, its number of conditions and the modes it runs them in.
const PROFILES: [(&str, u64, &[&str]); 2] = [
    ("standard", 95, &["empty", "every-rule", "unmodified"]),
    ("high", 49, &["empty", "unmodified"]),
];
/// Refused without a rule program, by design: three conditions of POSIX
/// timers, one of semaphore totals and two of a pipe opened by its name.
const REFUSED_WITHOUT_RULES: u64 = 14;
/// The one standard condition that Linux itself may fail by timing. The
/// witness then holds the guest to a fixed answer and counts it apart.
const ORDERED: u64 = 1;

pub(super) const NOT_GUARANTEED: &[&str] = &[
    "Linux behavior outside the measured conditions, including any particular application",
    "POSIX timers without a rule program: they are refused with ENOSYS",
    "semaphore totals and a pipe opened by its number's name without a rule program",
    "network traffic: the guest has no network device",
];

/// The guest package that carries a changed libOS source. The probes run in
/// the linux_libos image, and are opened, read and executed from a package
/// served by ioos through the vfs backend interface.
pub(super) fn consumer(item: &LiveItem) -> Option<&'static str> {
    if item.rule != "libraryos-broad" {
        return None;
    }
    match item.path.as_str() {
        "libraryOS/ioos/src/pkg_mount.rs"
        | "libraryOS/ioos/src/pkg_mount/tests.rs"
        | "libraryOS/ioos/src/pkg_store.rs"
        | "libraryOS/ioos/src/pkg_store/tests.rs" => Some("ioos"),
        "libraryOS/vfs/src/backend.rs" => Some("kagiroi_vfs"),
        path if path.starts_with("libraryOS/linux_libos/")
            && !path.contains("x86_64")
            && !path.contains("wasm32") =>
        {
            Some("linux_libos")
        }
        _ => None,
    }
}

/// The archive/exec probe alone keeps covering the sources it names.
pub(super) fn requested(items: &[LiveItem]) -> bool {
    items
        .iter()
        .any(|item| consumer(item).is_some() && archive_exec::consumer(item).is_none())
}

/// What the witness has to say, whoever wrote it.
fn complete(value: &Value, generation: &str) -> Result<()> {
    ensure!(
        value["schema"] == SCHEMA
            && value["role"] == "diagnostic_fallback"
            && value["acceptance_eligible"] == false
            && value["release_proof"] == false
            && value["generation"] == format!("sha256:{generation}"),
        "different witness source or schema"
    );
    hash(&value["build"]["image"])?;
    let profiles = value["profiles"].as_object().context("missing profiles")?;
    ensure!(profiles.len() == PROFILES.len(), "different profile set");
    for (name, conditions, modes) in PROFILES {
        let row = profiles.get(name).context("missing profile")?;
        let measured = row["modes"].as_object().context("missing modes")?;
        ensure!(
            row["conditions"] == conditions
                && row["machine"] == value["build"]["machine"]
                && measured
                    .keys()
                    .map(String::as_str)
                    .eq(modes.iter().copied()),
            "incomplete {name} conditions"
        );
        // One Linux run is the reference of every mode.
        let ordered = row["modes"]["unmodified"]["ordered"]
            .as_u64()
            .filter(|count| *count == 0 || name == "standard" && *count == ORDERED)
            .with_context(|| format!("Linux itself failed a {name} condition"))?;
        for (mode, score) in measured {
            let refused = if name == "standard" && mode != "every-rule" {
                REFUSED_WITHOUT_RULES
            } else {
                0
            };
            ensure!(
                score.as_object().is_some_and(|score| score.len() == 3)
                    && score["refused"] == refused
                    && score["ordered"] == ordered
                    && score["linux"] == conditions - refused - ordered,
                "{name} {mode} differs from Linux"
            );
        }
    }
    Ok(())
}

pub(super) fn verify(source: &str, base: &Value) -> Result<Value> {
    let generation = source.strip_prefix("sha256:").unwrap_or(source);
    let Capture {
        checkout,
        root,
        attempt,
        locator,
        raw,
        value,
    } = desktop_witness::load(source, base, AREA)?;
    complete(&value, generation)?;

    let mut boots = serde_json::Map::new();
    for (stage, receipts) in [("build", &value["build"]["receipts"])].into_iter().chain(
        PROFILES
            .iter()
            .map(|(name, ..)| (*name, &value["profiles"][*name]["receipts"])),
    ) {
        let work = attempt.join(stage);
        let (terminal, result) = broker_record(&root, &checkout, &work, receipts, generation)?;
        ensure!(
            desktop_command(&result["command"], &work.join("disk.img"), stage == "build"),
            "different {stage} invocation"
        );
        boots.insert(
            stage.to_string(),
            json!({"action_id": terminal["action_id"], "terminal_sha256": receipts["terminal.json"]}),
        );
    }

    // The journals, the Linux log, both disks and the archived image are read
    // again by the program that knows their formats. It boots nothing.
    desktop_witness::replay(WITNESS, &attempt, generation, &raw)?;
    Ok(json!({
        "source_generation": format!("sha256:{generation}"),
        "attempt": attempt,
        "witness_sha256": locator["witness_sha256"],
        "desktop_image_sha256": value["build"]["image"],
        "profiles": value["profiles"],
        "boots": boots,
        "not_guaranteed": NOT_GUARANTEED,
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

#[cfg(test)]
mod tests {
    use super::desktop_witness::claim;
    use super::*;

    const GENERATION: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    fn item(rule: &str, path: &str) -> LiveItem {
        LiveItem {
            rule: rule.into(),
            class: String::new(),
            path: path.into(),
        }
    }

    fn witness() -> Value {
        let score =
            |linux: u64, refused: u64| json!({"linux": linux, "ordered": 0, "refused": refused});
        json!({
            "schema": SCHEMA, "role": "diagnostic_fallback",
            "acceptance_eligible": false, "release_proof": false,
            "generation": format!("sha256:{GENERATION}"),
            "build": {"image": "2".repeat(64), "machine": "3".repeat(64)},
            "profiles": {
                "standard": {"conditions": 95, "machine": "3".repeat(64),
                    "modes": {"unmodified": score(81, 14), "empty": score(81, 14),
                              "every-rule": score(95, 0)}},
                "high": {"conditions": 49, "machine": "3".repeat(64),
                    "modes": {"unmodified": score(49, 0), "empty": score(49, 0)}},
            },
        })
    }

    #[test]
    fn only_the_sources_the_probe_boot_runs_select_it() {
        for (path, package) in [
            ("libraryOS/linux_libos/src/image/epoll.rs", "linux_libos"),
            ("libraryOS/linux_libos/build.rs", "linux_libos"),
            ("libraryOS/ioos/src/pkg_mount.rs", "ioos"),
            ("libraryOS/ioos/src/pkg_store/tests.rs", "ioos"),
            ("libraryOS/vfs/src/backend.rs", "kagiroi_vfs"),
        ] {
            let changed = item("libraryos-broad", path);
            assert_eq!(consumer(&changed), Some(package), "{path}");
            assert!(requested(&[changed]), "{path}");
        }
        for (rule, path) in [
            (
                "libraryos-broad",
                "libraryOS/linux_libos/src/arch/x86_64.rs",
            ),
            ("libraryos-broad", "libraryOS/linux_libos_other/src/lib.rs"),
            ("libraryos-broad", "libraryOS/ioos/src/lib.rs"),
            ("libraryos-broad", "libraryOS/vfs/src/lib.rs"),
            ("orchestratoros", "libraryOS/linux_libos/src/lib.rs"),
        ] {
            assert_eq!(consumer(&item(rule, path)), None, "{path}");
        }
        // The fixed archive/exec probe still covers its own sources alone.
        assert!(!requested(&[item(
            "libraryos-broad",
            "libraryOS/linux_libos/src/image/exec.rs"
        )]));
    }

    #[test]
    fn the_capture_is_prepared_only_when_the_route_can_use_it() {
        let plan = |items: &[(&str, &str)]| {
            guest_preparations(&json!({"base": "base", "classifications": items
                .iter()
                .map(|(rule, path)| json!({"path": path, "manifest_rule_id": rule,
                    "scenario": SHARED_LIBOS_RUNTIME_SCENARIO, "requires_live": true}))
                .collect::<Vec<_>>()}))
        };
        let kernel = ("kernel-source", "kernel/src/memory/arch/aarch64.rs");
        let library = (
            "libraryos-broad",
            "libraryOS/linux_libos/src/image/epoll.rs",
        );
        let exec = ("libraryos-broad", "libraryOS/linux_libos/src/image/exec.rs");
        assert_eq!(plan(&[kernel, library]), json!(["linux-abi"]));
        assert_eq!(plan(&[kernel, exec]), json!(["archive-exec"]));
        assert_eq!(
            plan(&[kernel, exec, library]),
            json!(["archive-exec", "linux-abi"])
        );
        // Without a Kernel or ABI change, or beside an uncovered source, no
        // boot could close the requirement.
        assert_eq!(plan(&[library]), json!([]));
        let other = ("libraryos-broad", "libraryOS/browseros/src/lib.rs");
        assert_eq!(plan(&[kernel, library, other]), json!([]));
    }

    #[test]
    fn a_missing_mode_condition_or_match_is_not_a_witness() {
        complete(&witness(), GENERATION).unwrap();
        assert!(complete(&witness(), &"4".repeat(64)).is_err());
        for (pointer, value) in [
            ("/schema", json!("other")),
            ("/role", json!("acceptance")),
            ("/acceptance_eligible", json!(true)),
            ("/generation", json!(GENERATION)),
            ("/build/image", json!("short")),
            ("/profiles/standard/conditions", json!(49)),
            ("/profiles/standard/machine", json!("5".repeat(64))),
            ("/profiles/standard/modes/unmodified/linux", json!(80)),
            ("/profiles/standard/modes/unmodified/refused", json!(0)),
            ("/profiles/standard/modes/unmodified/ordered", json!(1)),
            ("/profiles/standard/modes/every-rule/linux", json!(94)),
            ("/profiles/standard/modes/every-rule/refused", json!(6)),
            ("/profiles/high/modes/empty/linux", json!(48)),
            ("/profiles/high/modes/unmodified/ordered", json!(1)),
            ("/profiles/high/modes/empty", Value::Null),
            ("/profiles/high", Value::Null),
        ] {
            let mut changed = witness();
            *changed.pointer_mut(pointer).unwrap() = value;
            assert!(complete(&changed, GENERATION).is_err(), "{pointer}");
        }
        for (parent, key) in [
            ("/profiles", "high"),
            ("/profiles/standard/modes", "every-rule"),
            ("/profiles/standard/modes/empty", "ordered"),
        ] {
            let mut changed = witness();
            changed
                .pointer_mut(parent)
                .and_then(Value::as_object_mut)
                .unwrap()
                .remove(key);
            assert!(complete(&changed, GENERATION).is_err(), "{key}");
        }
    }

    #[test]
    fn a_condition_linux_failed_by_timing_counts_apart_in_every_mode() {
        let mut value = witness();
        for (mode, linux) in [("unmodified", 80), ("empty", 80), ("every-rule", 94)] {
            assert!(complete(&value, GENERATION).is_ok() == (mode == "unmodified"));
            let score = &mut value["profiles"]["standard"]["modes"][mode];
            score["linux"] = json!(linux);
            score["ordered"] = json!(1);
        }
        complete(&value, GENERATION).unwrap();
        value["profiles"]["standard"]["modes"]["empty"]["linux"] = json!(81);
        assert!(complete(&value, GENERATION).is_err());
        let mut high = witness();
        for mode in ["unmodified", "empty"] {
            high["profiles"]["high"]["modes"][mode] =
                json!({"linux": 48, "ordered": 1, "refused": 0});
        }
        assert!(complete(&high, GENERATION).is_err());
    }

    #[test]
    fn a_boot_uses_its_own_disk_and_only_the_build_compiles() {
        let disk = Path::new("/checkout/out/review/linux-abi/attempt-a/high/disk.img");
        let command = |build: bool, disk: &str| {
            let mut args = vec![
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "--arch",
                "aarch64",
                "run",
                "--desktop",
                "--desktop-renderer",
                "cpu",
                "--res",
                "1280x720",
            ];
            if !build {
                args.push("--no-build");
            }
            args.extend(["--headless", "--desktop-disk", disk]);
            json!(args)
        };
        let own = disk.to_str().unwrap();
        for build in [true, false] {
            assert!(desktop_command(&command(build, own), disk, build));
            assert!(!desktop_command(&command(!build, own), disk, build));
            assert!(!desktop_command(
                &command(build, "/other/disk.img"),
                disk,
                build
            ));
        }
        assert!(!desktop_command(&json!(["cargo", 1]), disk, true));
        assert!(!desktop_command(&Value::Null, disk, true));
    }

    #[test]
    fn a_witness_closes_one_requirement_once() {
        let temp = tempfile::tempdir().unwrap();
        assert!(claim(temp.path(), "").is_err());
        claim(temp.path(), "cycle-a").unwrap();
        assert!(claim(temp.path(), "cycle-a").is_err());
        assert!(claim(temp.path(), "cycle-b").is_err());
    }
}
