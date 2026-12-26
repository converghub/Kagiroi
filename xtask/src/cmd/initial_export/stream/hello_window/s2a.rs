use super::{InitialExportHelloMode, trailing_rows};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SOURCE: &str = include_str!("../../../../../../apps/hello_world/src/main.rs");
const LOCK: &[u8] = include_bytes!("../../../../../support/self_host/s2a.Cargo.lock");
const BASE: &str = "Hello from Kagiroi User Space!";
const EDIT: &str = "Hello from the Kagiroi guest build!";

// A compiler capable of loading its own macro uses only a pinned expected
// digest. Check it here independently of the guest's build driver. No native
// code is imported into the host or the next boot by this diagnostic.
fn fresh_codegen_digest() -> Option<[u8; 32]> {
    let pin: Value = serde_json::from_str(include_str!(
        "../../../../../support/self_host/s3_codegen_macro.json"
    ))
    .ok()?;
    let mut profile = Sha256::new();
    profile.update(Sha256::digest(include_bytes!(
        "../../../../../support/self_host/s1b_guest.py"
    )));
    profile.update(Sha256::digest(include_bytes!(
        "../../../../../support/self_host/s3.Cargo.lock"
    )));
    if pin["profile_sha256"] != hex::encode(profile.finalize())
        || pin["package"] != "serde_derive@1.0.228"
        || !(64..=24 << 20).contains(&pin["bytes"].as_u64()?)
    {
        return None;
    }
    hex::decode(pin["sha256"].as_str()?).ok()?.try_into().ok()
}

pub(super) fn decode(
    bytes: &[u8],
    observed_pid: u32,
    mode: InitialExportHelloMode,
) -> Option<(bool, Value)> {
    let (outer, body) = bytes.strip_prefix(b"K237SUB2")?.split_at_checked(56)?;
    let (words, []) = outer.as_chunks::<4>() else {
        return None;
    };
    let [
        parent,
        pipe,
        driver,
        close_write,
        waited,
        status,
        len,
        close_read,
        subjects,
        orphan_parent,
        orphan,
        orphan_status,
        retained,
        remaining,
    ] = <[[u8; 4]; 14]>::try_from(words)
        .ok()?
        .map(u32::from_le_bytes);
    if len as usize != body.len() {
        return None;
    }
    let service = matches!(mode, InitialExportHelloMode::SelfHostS2bBuild(_));
    let error_magic = if matches!(
        mode,
        InitialExportHelloMode::SelfHostS3 | InitialExportHelloMode::CodegenDiagnostic
    ) {
        b"E237IMG1"
    } else if service {
        b"E237S2B\x01"
    } else {
        b"E237S2A\x01"
    };
    let service_progress = service.then(|| body.strip_prefix(b"E237S2B\x02")).flatten();
    if let Some(error) = service_progress.or_else(|| body.strip_prefix(error_magic)) {
        let (fields, message) = error.split_at_checked(24)?;
        let (base, message) = if service_progress.is_some() {
            let (pid, rest) = message.split_first_chunk::<4>()?;
            let (sha, detail) = rest.split_first_chunk::<32>()?;
            (Some((u32::from_le_bytes(*pid), hex::encode(sha))), detail)
        } else {
            (None, message)
        };
        // `libos-refusals.bin` holds the rows after it.
        let message = &message[..message.len() - trailing_rows(message).len()];
        let (fields, _) = fields.as_chunks::<4>();
        let values: Vec<_> = fields.iter().copied().map(i32::from_le_bytes).collect();
        let mut error = json!({"driver":driver, "driver_wait_status":status,
            "retained_scope_subjects":subjects,"failed_driver_pid":values[0],"stage":values[1],
            "child":values[2],"wait_status":values[3],"errno":values[4],"driver_line":values[5],
            "detail_hex":hex::encode(message)});
        if let Some((pid, digest)) = base
            && pid != 0
        {
            error["reported_baseline_cargo_pid"] = json!(pid);
            error["reported_baseline_elf_sha256"] = json!(digest);
        }
        return Some((false, error));
    }
    let custody_ok = parent == observed_pid
        && waited == driver
        && (pipe, close_write, status, close_read, subjects) == (0, 0, 0, 0, 1)
        && (orphan_status, retained, remaining) == (19 << 8, 2, 1);
    if mode == InitialExportHelloMode::CodegenDiagnostic {
        let (result, timing_artifact) = body.split_at_checked(168)?;
        let (artifact, jobs, closed_fds, macro_sha256) = match (&result[..8], timing_artifact) {
            (b"K237GEN1", []) => (None, 1, None, None),
            (b"K237GEN2", bytes) if bytes.len() == 32 => (Some(hex::encode(bytes)), 1, None, None),
            (b"K237GEN3" | b"K237GEN4", bytes) if bytes.len() == 72 => {
                let jobs = u32::from_le_bytes(bytes[32..36].try_into().ok()?);
                let descriptors = u32::from_le_bytes(bytes[36..40].try_into().ok()?);
                if !(1..=2).contains(&jobs)
                    || descriptors != 4
                    || bytes[40..].iter().all(|&n| n == 0)
                    || (&result[..8] == b"K237GEN4"
                        && (jobs != 1 || bytes[40..] != fresh_codegen_digest()?))
                {
                    return None;
                }
                (
                    Some(hex::encode(&bytes[..32])),
                    jobs,
                    Some(descriptors),
                    Some(hex::encode(&bytes[40..])),
                )
            }
            _ => return None,
        };
        let word = |i| u32::from_le_bytes(result[i..i + 4].try_into().unwrap());
        let duration = |i| u64::from_le_bytes(result[i..i + 8].try_into().unwrap());
        let (cargo, generator) = (word(12), word(16));
        let pass = custody_ok
            && word(8) == driver
            && word(20) == 7
            && [parent, driver, cargo, generator]
                .iter()
                .all(|pid| *pid != 0)
            && [parent, driver, cargo, generator]
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == 4
            && duration(24) > 0
            && result[40..72].iter().any(|&b| b != 0);
        return Some((
            pass,
            json!({"driver_pid":driver, "cargo_pid":cargo, "generator_pid":generator,
            "generated_files":word(20),"cargo_invoke_ms":duration(24),"generator_invoke_ms":duration(32),
            "generator_sha256":hex::encode(&result[40..72]),"outputs_sha256":hex::encode(&result[72..104]),
            "artifact_sha256":artifact,"jobs":jobs,"closed_invoke_fds":closed_fds,"macro_sha256":macro_sha256,
            "fresh_macro_pin":&result[..8]==b"K237GEN4",
            "parent_kernel_sha256":hex::encode(&result[104..136]),"build_name":std::str::from_utf8(&result[136..168]).ok()?,
            "acceptance_eligible":false,"release_proof":false}),
        ));
    }
    if mode == InitialExportHelloMode::SelfHostS3 {
        if let Some(record) = body.strip_prefix(b"K501SVC1") {
            let (numbers, rest) = record.split_at_checked(16)?;
            let ([pid, cargo, packer, count], []) = numbers.as_chunks::<4>() else {
                return None;
            };
            let [pid, cargo, packer, count] =
                [pid, cargo, packer, count].map(|n| u32::from_le_bytes(*n));
            let (size, rest) = rest.split_first_chunk::<8>()?;
            let size = u64::from_le_bytes(*size);
            let ([elf, kex, journal, bundle, kernel, name], []) = rest.as_chunks::<32>() else {
                return None;
            };
            let ids = [parent, driver, orphan_parent, orphan, cargo, packer];
            let pass = custody_ok
                && pid == driver
                && ids
                    .iter()
                    .enumerate()
                    .all(|(i, id)| *id > 0 && !ids[..i].contains(id))
                && count == 24
                && (149..=(5 << 20) + 20).contains(&size)
                && [elf, kex, journal, bundle, kernel]
                    .iter()
                    .all(|h| **h != [0; 32])
                && name
                    .iter()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b));
            return Some((
                pass,
                json!({
                    "service_only":pass, "image_built":false, "retained_scope_subjects":subjects,
                    "driver":driver, "cargo_pid":cargo, "packer_pid":packer, "build_steps":count,
                    "elf_sha256":hex::encode(elf), "kex_sha256":hex::encode(kex),
                    "journal_sha256":hex::encode(journal), "bundle_sha256":hex::encode(bundle),
                    "bundle_bytes":size, "parent_kernel_sha256":hex::encode(kernel),
                    "build_name":std::str::from_utf8(name).ok()?,
                    "acceptance_eligible":false, "release_proof":false
                }),
            ));
        }
        if let Some(record) = body.strip_prefix(b"K237PRB1") {
            let (numbers, rest) = record.split_at_checked(12)?;
            let ([pid, compiler, child], []) = numbers.as_chunks::<4>() else {
                return None;
            };
            let [pid, compiler, child] = [pid, compiler, child].map(|n| u32::from_le_bytes(*n));
            let (size, rest) = rest.split_first_chunk::<8>()?;
            let size = u64::from_le_bytes(*size);
            let (hashes, stdout) = rest.split_at_checked(128)?;
            let ([source, elf, kernel, name], []) = hashes.as_chunks::<32>() else {
                return None;
            };
            let name = std::str::from_utf8(name).ok()?;
            let stdout = std::str::from_utf8(stdout).ok()?;
            let ids = [parent, driver, orphan_parent, orphan, compiler, child];
            let pass = custody_ok
                && pid == driver
                && ids
                    .iter()
                    .enumerate()
                    .all(|(i, id)| *id > 0 && !ids[..i].contains(id))
                && (64..=24 << 20).contains(&size)
                && *elf != [0; 32]
                && *kernel != [0; 32]
                && source[..]
                    == Sha256::digest(include_bytes!(
                        "../../../../../support/self_host/s5_probe.rs"
                    ))[..]
                && name
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && stdout == format!("guest-build:{}\n", name.chars().rev().collect::<String>());
            return Some((
                pass,
                json!({"minimal_compile":pass,"image_built":false,"retained_scope_subjects":subjects,
                "driver":driver,"compiler_pid":compiler,"child_pid":child,"elf_bytes":size,"source_sha256":hex::encode(source),
                "elf_sha256":hex::encode(elf),"parent_kernel_sha256":hex::encode(kernel),"build_name":name,"stdout":stdout}),
            ));
        }
        if let Some((record, has_profile)) = body
            .strip_prefix(b"K237MAC2")
            .map(|r| (r, true))
            .or_else(|| body.strip_prefix(b"K237MAC1").map(|r| (r, false)))
        {
            let (ints, rest) = record.split_at_checked(12)?;
            let ([pid, cargo, stage], []) = ints.as_chunks::<4>() else {
                return None;
            };
            let [pid, cargo, stage] = [pid, cargo, stage].map(|n| u32::from_le_bytes(*n));
            let (size, rest) = rest.split_first_chunk::<8>()?;
            let (lock, rest) = rest.split_first_chunk::<32>()?;
            let (hash, rest) = rest.split_first_chunk::<32>()?;
            let (profile, name) = if has_profile {
                let (digest, name) = rest.split_first_chunk::<32>()?;
                if *digest == [0; 32] {
                    return None;
                }
                (Some(hex::encode(digest)), name)
            } else {
                (None, rest)
            };
            let size = u64::from_le_bytes(*size);
            let name = std::str::from_utf8(name).ok()?;
            let tag = name.strip_prefix("libserde_derive-")?.strip_suffix(".so")?;
            let expected = Sha256::digest(include_bytes!(
                "../../../../../support/self_host/s3.Cargo.lock"
            ));
            let ids = [parent, driver, orphan_parent, orphan, cargo];
            let pass = custody_ok
                && pid == driver
                && (1..=45).contains(&stage)
                && (64..=24 << 20).contains(&size)
                && lock[..] == expected[..]
                && *hash != [0; 32]
                && tag.len() == 16
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && ids
                    .iter()
                    .enumerate()
                    .all(|(i, id)| *id > 0 && !ids[..i].contains(id));
            return Some((
                pass,
                json!({"image_built":false,"needs_read_only_dependency":pass,"driver":driver,
                "retained_scope_subjects":subjects,"cargo_pid":cargo,"stage":stage,"cargo_exit_code":101,
                "package":"serde_derive@1.0.228","lock_sha256":hex::encode(lock),"filename":name,
                "dependency_bytes":size,"dependency_sha256":hex::encode(hash),"profile_sha256":profile}),
            ));
        }
        // Keep the old graphs exact. Revision B removed a base executable:
        // one fewer packer, plus its Cargo child outside the combined build.
        let graph = [
            (b"K237IMD9", 32),
            (b"K237IMC9", 33),
            (b"K237IMB9", 31),
            (b"K237IMB8", 36),
            (b"K237IMB6", 45),
            (b"K237IMB5", 36),
            (b"K237IMB4", 45),
            (b"K237IMG9", 32),
            (b"K237IMG8", 38),
            (b"K237IMG7", 38),
            (b"K237IMG6", 47),
            (b"K237IMG5", 38),
            (b"K237IMG4", 47),
            (b"K237IMG3", 45),
        ]
        .into_iter()
        .find_map(|(tag, count)| body.strip_prefix(tag).map(|data| (data, count)));
        let (record, proposal, expected_steps) = if let Some((record, count)) = graph {
            let split = record.len().checked_sub(72)?;
            let (record, request) = record.split_at(split);
            let (parent, name) = request.strip_prefix(b"K237UPD1")?.split_at_checked(32)?;
            if parent.iter().all(|b| *b == 0)
                || name.len() != 32
                || !name
                    .iter()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
            {
                return None;
            }
            (
                record,
                Some(
                    json!({"operation":"request_trial","profile":"aarch64-self-host-v1",
                "parent_kernel_sha256":hex::encode(parent),"build_name":core::str::from_utf8(name).ok()?}),
                ),
                count,
            )
        } else {
            (body.strip_prefix(b"K237IMG2")?, None, 45)
        };
        let (fields, rest) = record.split_at_checked(16)?;
        let ([pid, cargo, objcopy, steps], []) = fields.as_chunks::<4>() else {
            return None;
        };
        let [pid, cargo, objcopy, steps] =
            [pid, cargo, objcopy, steps].map(|word| u32::from_le_bytes(*word));
        let (size, hashes) = rest.split_first_chunk::<8>()?;
        let size = u64::from_le_bytes(*size);
        let ([lock, kernel, raw, boot_elf, journal, capsule], []) = hashes.as_chunks::<32>() else {
            return None;
        };
        let expected_lock = Sha256::digest(include_bytes!(
            "../../../../../support/self_host/s3.Cargo.lock"
        ));
        let ids = [parent, driver, orphan_parent, orphan, cargo, objcopy];
        let pass = custody_ok
            && pid == driver
            && steps == expected_steps
            && size > 0
            && size <= 1024 * 1024 * 1024
            && lock[..] == expected_lock[..]
            && ids
                .iter()
                .enumerate()
                .all(|(i, value)| *value > 0 && !ids[..i].contains(value))
            && [kernel, raw, boot_elf, journal, capsule]
                .iter()
                .all(|v| **v != [0; 32]);
        let mut observation = json!({"image_built":pass,"driver":driver,"retained_scope_subjects":subjects,
            "cargo_pid":cargo,"objcopy_pid":objcopy,"build_steps":steps,"image_bytes":size,
            "lock_sha256":hex::encode(lock),"kernel_elf_sha256":hex::encode(kernel),
            "image_sha256":hex::encode(raw),"boot_elf_sha256":hex::encode(boot_elf),"journal_sha256":hex::encode(journal),"capsule_sha256":hex::encode(capsule),"guest_update_proposal":proposal});
        let revision_b = body.starts_with(b"K237IMB");
        let edit = body.starts_with(b"K237IMC9");
        if edit {
            observation["service_edit"] = json!(true);
        }
        let delta = body.starts_with(b"K237IMD9");
        if delta {
            observation["native_updater"] = json!(true);
        }
        if revision_b || edit || delta {
            observation["base_program_count"] = json!(15);
        }
        // The exact eight-byte tag has already been matched above.
        let graph = body[7];
        if graph == b'9' {
            observation["base_programs_together"] = json!(true);
        }
        if matches!(graph, b'8' | b'9') || (revision_b && graph == b'5') {
            observation["standalone_kex_wire"] = json!(true);
        }
        if graph >= b'6' {
            observation["orchestrator_build_revision"] = json!(2);
        }
        return Some((pass, observation));
    }
    if let InitialExportHelloMode::SelfHostS2bBuild(candidate) = mode {
        let (fields, hashes) = body.strip_prefix(b"K237S2B\x02")?.split_at_checked(12)?;
        let ([pid, cargo, variant], []) = fields.as_chunks::<4>() else {
            return None;
        };
        let pid = u32::from_le_bytes(*pid);
        let cargo = u32::from_le_bytes(*cargo);
        let variant = u32::from_le_bytes(*variant);
        let ids = [parent, driver, orphan_parent, orphan, cargo];
        let ([original, compiled, lock, elf], []) = hashes.as_chunks::<32>() else {
            return None;
        };
        const SOURCE: &str =
            include_str!("../../../../../../libraryOS/diagnosticsos/src/telemetry.rs");
        const LOCK: &[u8] = include_bytes!("../../../../../support/self_host/s2b.Cargo.lock");
        const BASE: &str = "pub const TELEMETRY_PROC_ENTRIES: usize = 32;";
        const EDIT: &str = "pub const TELEMETRY_PROC_ENTRIES: usize = 1;";
        let sha = |input: &[u8]| -> [u8; 32] { Sha256::digest(input).into() };
        let expected = if candidate {
            sha(SOURCE.replace(BASE, EDIT).as_bytes())
        } else {
            sha(SOURCE.as_bytes())
        };
        let pass = custody_ok
            && pid == driver
            && variant == u32::from(candidate)
            && ids
                .iter()
                .enumerate()
                .all(|(i, p)| *p != 0 && !ids[..i].contains(p))
            && SOURCE.matches(BASE).count() == 1
            && *original == sha(SOURCE.as_bytes())
            && *compiled == expected
            && *lock == sha(LOCK)
            && *elf != [0; 32];
        return Some((
            pass,
            json!({"service_compiled":pass,"service_activation_observed":false,
            "variant":if candidate {"candidate"} else {"baseline"},"driver":driver,
            "retained_scope_subjects":subjects,"cargo_pid":cargo,"original_source_sha256":hex::encode(original),
            "compiled_source_sha256":hex::encode(compiled),"lock_sha256":hex::encode(lock),"elf_sha256":hex::encode(elf)}),
        ));
    }
    let (fields, hashes) = body.strip_prefix(b"K237S2A\x02")?.split_at_checked(40)?;
    let (fields, _) = fields.as_chunks::<4>();
    let [
        pid,
        base_build,
        base_run,
        edit_build,
        edit_run,
        restore_run,
        quota,
        base_exit,
        edit_exit,
        restore_exit,
    ] = <[[u8; 4]; 10]>::try_from(fields)
        .ok()?
        .map(u32::from_le_bytes);
    let (hashes, workers) = hashes.split_last_chunk::<4>()?;
    let joined_workers = u32::from_le_bytes(*workers);
    let (hashes, count) = hashes.split_last_chunk::<4>()?;
    let exit_checks = u32::from_le_bytes(*count);
    let (hashes, []) = hashes.as_chunks::<32>() else {
        return None;
    };
    let [
        base_src,
        edit_src,
        lock,
        base_elf,
        edit_elf,
        restored_elf,
        base_out,
        edit_out,
        restored_out,
    ] = hashes
    else {
        return None;
    };
    let identities = [
        parent,
        driver,
        orphan_parent,
        orphan,
        base_build,
        base_run,
        edit_build,
        edit_run,
        restore_run,
    ];
    let sha = |bytes: &[u8]| -> [u8; 32] { Sha256::digest(bytes).into() };
    let pass = joined_workers == 128
        && exit_checks == 64
        && custody_ok
        && pid == driver
        && identities
            .iter()
            .enumerate()
            .all(|(i, p)| *p != 0 && !identities[..i].contains(p))
        && (quota, base_exit, edit_exit, restore_exit) == (28, 0, 0, 0)
        && SOURCE.matches(BASE).count() == 1
        && *base_src == sha(SOURCE.as_bytes())
        && *edit_src == sha(SOURCE.replace(BASE, EDIT).as_bytes())
        && *lock == sha(LOCK)
        && base_elf != edit_elf
        && base_elf == restored_elf
        && [base_elf, edit_elf]
            .iter()
            .all(|h| h.iter().any(|&b| b != 0))
        && *base_out == sha(format!("{BASE}\n").as_bytes())
        && *edit_out == sha(format!("{EDIT}\n").as_bytes())
        && restored_out == base_out;
    Some((
        pass,
        json!({"driver":driver,"parent":parent,"retained_scope_subjects":subjects,
        "exit_syscall_checks":exit_checks,"joined_workers":joined_workers,"workspace_quota_errno":quota,"cargo_pids":[base_build,edit_build],
        "run_pids":[base_run,edit_run,restore_run], "exit_codes":[base_exit,edit_exit,restore_exit],
        "elf_exit_code":edit_exit,"elf_sha256":hex::encode(edit_elf),
        "source_sha256":[hex::encode(base_src),hex::encode(edit_src)],"lock_sha256":hex::encode(lock),
        "image_sha256":[hex::encode(base_elf),hex::encode(edit_elf),hex::encode(restored_elf)],
        "stdout_sha256":[hex::encode(base_out),hex::encode(edit_out),hex::encode(restored_out)]}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8], observed_pid: u32) -> Option<(bool, Value)> {
        super::decode(bytes, observed_pid, InitialExportHelloMode::SelfHostS2a)
    }

    fn frame() -> Vec<u8> {
        let mut body = Vec::from(*b"K237S2A\x02");
        for v in [52u32, 53, 54, 55, 56, 57, 28, 0, 0, 0] {
            body.extend(v.to_le_bytes());
        }
        let sha = |b: &[u8]| -> [u8; 32] { Sha256::digest(b).into() };
        for hash in [
            sha(SOURCE.as_bytes()),
            sha(SOURCE.replace(BASE, EDIT).as_bytes()),
            sha(LOCK),
            [3; 32],
            [4; 32],
            [3; 32],
            sha(format!("{BASE}\n").as_bytes()),
            sha(format!("{EDIT}\n").as_bytes()),
            sha(format!("{BASE}\n").as_bytes()),
        ] {
            body.extend(hash);
        }
        body.extend(64u32.to_le_bytes());
        body.extend(128u32.to_le_bytes());
        let mut bytes = Vec::from(*b"K237SUB2");
        for v in [
            51,
            0,
            52,
            0,
            52,
            0,
            body.len() as u32,
            0,
            1,
            77,
            79,
            19 << 8,
            2,
            1,
        ] {
            bytes.extend(v.to_le_bytes());
        }
        bytes.extend(body);
        bytes
    }

    #[test]
    fn macro_bootstrap_preserves_legacy_receipts_and_binds_new_profiles() {
        let module = b"libserde_derive-bbbbbbbbbbbbbbbb.so";
        let frame_for = |tag: &[u8; 8], profile: &[u8]| {
            let mut body = tag.to_vec();
            for value in [52u32, 53, 4] {
                body.extend(value.to_le_bytes());
            }
            body.extend(4096u64.to_le_bytes());
            body.extend(Sha256::digest(include_bytes!(
                "../../../../../support/self_host/s3.Cargo.lock"
            )));
            body.extend([0x45; 32]);
            body.extend(profile);
            body.extend(module);
            let mut request = frame();
            request.truncate(64);
            request[32..36].copy_from_slice(&(body.len() as u32).to_le_bytes());
            request.extend(body);
            super::decode(&request, 51, InitialExportHelloMode::SelfHostS3)
        };
        let (pass, old) = frame_for(b"K237MAC1", &[]).unwrap();
        assert!(pass && old["profile_sha256"].is_null());
        let (pass, current) = frame_for(b"K237MAC2", &[1; 32]).unwrap();
        assert!(pass);
        assert_eq!(current["profile_sha256"], hex::encode([1; 32]));
        assert_eq!(current["filename"], old["filename"]);
        assert!(frame_for(b"K237MAC2", &[0; 32]).is_none());
        assert!(frame_for(b"K237MAC2", &[]).is_none());
    }

    #[test]
    fn codegen_diagnostic_is_distinct_from_an_image_and_requires_two_new_children() {
        let mut bytes = frame();
        bytes.truncate(64);
        bytes[32..36].copy_from_slice(&200u32.to_le_bytes());
        let mut body = Vec::from(*b"K237GEN2");
        for value in [52u32, 53, 54, 7] {
            body.extend(value.to_le_bytes());
        }
        body.extend(500u64.to_le_bytes());
        body.extend(12u64.to_le_bytes());
        body.extend([1u8; 32]);
        body.extend([2u8; 32]);
        body.extend([3u8; 32]);
        body.extend([b'a'; 32]);
        body.extend([4u8; 32]);
        bytes.extend(body);
        let measured =
            |raw: &[u8]| super::decode(raw, 51, InitialExportHelloMode::CodegenDiagnostic);
        assert_eq!(measured(&bytes).unwrap().1["cargo_invoke_ms"], 500);
        assert!(measured(&bytes).unwrap().0);
        let mut parallel = bytes.clone();
        parallel[32..36].copy_from_slice(&240u32.to_le_bytes());
        parallel[64..72].copy_from_slice(b"K237GEN3");
        parallel.extend(2u32.to_le_bytes());
        parallel.extend(4u32.to_le_bytes());
        parallel.extend([5u8; 32]);
        assert_eq!(measured(&parallel).unwrap().1["jobs"], 2);
        assert!(measured(&parallel).unwrap().0);
        assert_eq!(measured(&parallel).unwrap().1["fresh_macro_pin"], false);
        let mut cold = parallel.clone();
        cold[64..72].copy_from_slice(b"K237GEN4");
        cold[272..].copy_from_slice(&super::fresh_codegen_digest().unwrap());
        assert!(
            measured(&cold).is_none(),
            "only the single-job bootstrap has no prebuilt macro"
        );
        cold[264..268].copy_from_slice(&1u32.to_le_bytes());
        assert!(measured(&cold).unwrap().0);
        assert_eq!(measured(&cold).unwrap().1["fresh_macro_pin"], true);
        assert!(super::decode(&cold, 51, InitialExportHelloMode::SelfHostS3).is_none());
        cold[303] ^= 1;
        assert!(measured(&cold).is_none(), "unrelated nonzero digest");
        parallel[264..268].copy_from_slice(&3u32.to_le_bytes());
        assert!(measured(&parallel).is_none());
        parallel[264..268].copy_from_slice(&2u32.to_le_bytes());
        parallel[268..272].copy_from_slice(&1u32.to_le_bytes());
        assert!(measured(&parallel).is_none());
        assert!(super::decode(&bytes, 51, InitialExportHelloMode::SelfHostS3).is_none());
        bytes[64 + 16..64 + 20].copy_from_slice(&53u32.to_le_bytes());
        assert!(!measured(&bytes).unwrap().0);
        assert!(measured(&bytes[..100]).is_none());
    }

    #[test]
    fn service_edit_requires_an_exact_non_boot_frame() {
        let mut bytes = frame()[..64].to_vec();
        bytes.extend(b"K501SVC1");
        for n in [52u32, 90, 91, 24] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend(1024u64.to_le_bytes());
        for n in [1, 2, 3, 4, 5, b'a'] {
            bytes.extend([n; 32]);
        }
        let parse = |b: &mut Vec<u8>| {
            let len = (b.len() - 64) as u32;
            b[32..36].copy_from_slice(&len.to_le_bytes());
            super::decode(b, 51, InitialExportHelloMode::SelfHostS3)
        };
        let (ok, observed) = parse(&mut bytes).unwrap();
        assert!(ok && observed["service_only"] == true && observed["image_built"] == false);
        assert!(observed.get("guest_update_proposal").is_none());
        assert_eq!(observed["kex_sha256"], "02".repeat(32));
        for (offset, bad) in [(72, 53), (76, 91), (84, 33), (287, b'z')] {
            let mut changed = bytes.clone();
            changed[offset] = bad;
            assert!(!parse(&mut changed).unwrap().0);
        }
        bytes.push(0);
        assert!(parse(&mut bytes).is_none());
    }

    #[test]
    fn minimal_generation_probe_binds_source_parent_and_child_output() {
        let mut body = b"K237PRB1".to_vec();
        for pid in [52u32, 90, 91] {
            body.extend(pid.to_le_bytes());
        }
        body.extend(512u64.to_le_bytes());
        body.extend(Sha256::digest(include_bytes!(
            "../../../../../support/self_host/s5_probe.rs"
        )));
        body.extend([3; 32]);
        body.extend([4; 32]);
        body.extend([b'a'; 32]);
        body.extend(b"guest-build:");
        body.extend([b'a'; 32]);
        body.push(b'\n');
        let mut bytes = frame()[..64].to_vec();
        bytes[32..36].copy_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend(body);
        let parse =
            |raw: &[u8]| super::decode(raw, 51, InitialExportHelloMode::SelfHostS3).unwrap();
        let (ok, probe) = parse(&bytes);
        assert!(ok && probe["minimal_compile"] == true && probe["image_built"] == false);
        let end = bytes.len() - 2;
        bytes[end] = b'b';
        assert!(!parse(&bytes).0);
        bytes[end] = b'a';
        bytes[64 + 8 + 12 + 8] ^= 1;
        assert!(!parse(&bytes).0);
    }

    #[test]
    fn image_protocol_counts_the_two_fresh_probe_processes() {
        for (version, steps, accepted) in [
            (b"K237IMG3", 45u32, true),
            (b"K237IMG3", 47, false),
            (b"K237IMG4", 45, false),
            (b"K237IMG4", 47, true),
            (b"K237IMG4", 38, false),
            (b"K237IMG5", 38, true),
            (b"K237IMG5", 47, false),
            (b"K237IMG6", 47, true),
            (b"K237IMG6", 38, false),
            (b"K237IMG7", 38, true),
            (b"K237IMG7", 47, false),
            (b"K237IMG8", 38, true),
            (b"K237IMG8", 47, false),
            (b"K237IMG9", 32, true),
            (b"K237IMG9", 38, false),
            (b"K237IMB4", 45, true),
            (b"K237IMB4", 47, false),
            (b"K237IMB5", 36, true),
            (b"K237IMB5", 38, false),
            (b"K237IMB6", 45, true),
            (b"K237IMB6", 47, false),
            (b"K237IMB8", 36, true),
            (b"K237IMB8", 38, false),
            (b"K237IMD9", 32, true),
            (b"K237IMD9", 31, false),
            (b"K237IMD9", 33, false),
            (b"K237IMC9", 33, true),
            (b"K237IMC9", 31, false),
            (b"K237IMB9", 33, false),
            (b"K237IMB9", 31, true),
            (b"K237IMB9", 32, false),
            (b"K237IMG9", 31, false),
            (b"K237IMG8", 36, false),
            (b"K237IMG6", 45, false),
        ] {
            let mut body = version.to_vec();
            for value in [52, 90, 91, steps] {
                body.extend(value.to_le_bytes());
            }
            body.extend(8192u64.to_le_bytes());
            body.extend(Sha256::digest(include_bytes!(
                "../../../../../support/self_host/s3.Cargo.lock"
            )));
            for tag in 1..=5 {
                body.extend([tag; 32]);
            }
            body.extend(b"K237UPD1");
            body.extend([3; 32]);
            body.extend([b'a'; 32]);
            let mut bytes = frame()[..64].to_vec();
            bytes[32..36].copy_from_slice(&(body.len() as u32).to_le_bytes());
            bytes.extend(body);
            let (valid, observation) =
                super::decode(&bytes, 51, InitialExportHelloMode::SelfHostS3).unwrap();
            assert_eq!(valid, accepted, "{version:?} {steps}");
            assert_eq!(
                observation["base_program_count"].as_u64(),
                (version.starts_with(b"K237IMB") || matches!(version, b"K237IMC9" | b"K237IMD9"))
                    .then_some(15)
            );
            assert_eq!(
                observation["native_updater"].as_bool(),
                (version == b"K237IMD9").then_some(true)
            );
            assert_eq!(
                observation["service_edit"].as_bool(),
                (version == b"K237IMC9").then_some(true)
            );
            assert_eq!(
                observation["base_programs_together"].as_bool(),
                (version[7] == b'9').then_some(true)
            );
            assert_eq!(
                observation["standalone_kex_wire"].as_bool(),
                matches!(
                    version,
                    b"K237IMG8"
                        | b"K237IMG9"
                        | b"K237IMB5"
                        | b"K237IMB8"
                        | b"K237IMB9"
                        | b"K237IMC9"
                        | b"K237IMD9"
                )
                .then_some(true)
            );
            assert_eq!(
                observation["orchestrator_build_revision"].as_u64(),
                (version[7] >= b'6').then_some(2)
            );
        }
    }

    #[test]
    fn service_build_binds_custody_and_inputs_without_claiming_activation() {
        let mode = InitialExportHelloMode::SelfHostS2bBuild(true);
        let mut envelope = frame();
        envelope.truncate(64);
        let mut body = Vec::from(*b"K237S2B\x02");
        for pid in [52u32, 53, 1] {
            body.extend(pid.to_le_bytes());
        }
        let source = include_str!("../../../../../../libraryOS/diagnosticsos/src/telemetry.rs");
        let changed = source.replace(
            "TELEMETRY_PROC_ENTRIES: usize = 32;",
            "TELEMETRY_PROC_ENTRIES: usize = 1;",
        );
        let lock = include_bytes!("../../../../../support/self_host/s2b.Cargo.lock");
        for input in [source.as_bytes(), changed.as_bytes(), lock, b"elf-b"] {
            body.extend(Sha256::digest(input));
        }
        envelope[32..36].copy_from_slice(&(body.len() as u32).to_le_bytes());
        envelope.extend(body);
        let (passed, report) = super::decode(&envelope, 51, mode).unwrap();
        assert!(passed);
        assert_eq!(report["service_activation_observed"], false);
        assert!(super::decode(&envelope, 51, InitialExportHelloMode::SelfHostS2a).is_none());
        assert!(super::decode(&frame(), 51, mode).is_none());
        for offset in [8, 16, 24, 28, 40, 56, 60, 72, 84, 116, 148] {
            let mut bad = envelope.clone();
            bad[offset] ^= 1;
            assert!(!super::decode(&bad, 51, mode).unwrap().0, "offset {offset}");
        }
        assert!(
            !super::decode(
                &envelope,
                51,
                InitialExportHelloMode::SelfHostS2bBuild(false)
            )
            .unwrap()
            .0
        );
        assert!(super::decode(&envelope[..envelope.len() - 1], 51, mode).is_none());
    }

    #[test]
    fn app_run_binds_source_lock_behavior_custody_and_restore() {
        let valid = frame();
        assert!(decode(&valid, 51).unwrap().0);
        assert!(!decode(&valid, 99).unwrap().0);
        assert!(decode(&valid[..valid.len() - 1], 51).is_none());
        for offset in [
            8, 24, 28, 40, 56, 60, 72, 96, 100, 104, 108, 112, 144, 176, 208, 272, 304, 336, 368,
        ] {
            let mut bad = valid.clone();
            bad[offset] ^= 1;
            assert!(!decode(&bad, 51).unwrap().0, "field at {offset}");
        }
        let mut missing_exit = valid.clone();
        let low = missing_exit.len() - 8;
        missing_exit[low] = 1;
        assert!(!decode(&missing_exit, 51).unwrap().0);
        let mut missing_join = valid.clone();
        *missing_join.last_mut().unwrap() = 1;
        assert!(!decode(&missing_join, 51).unwrap().0);
        let mut stale = valid.clone();
        stale.copy_within(208..240, 240);
        assert!(!decode(&stale, 51).unwrap().0);
    }
}
