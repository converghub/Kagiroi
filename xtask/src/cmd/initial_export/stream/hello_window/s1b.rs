use serde_json::{Value, json};

const INPUTS: [&str; 6] = [
    "904e452532fd9cd9a68e6027eb9c14e48a5c401150141d67c166a4314444ebac", // hello_world/build.rs
    "32b8dd03d142482b99ba4e2bdcba5dc3c4c9077e73579868cc244a325c8295eb", // hello_world/linker.ld
    "97ee3f5280797ece0bff13be4bc46181e5369d86f9b74ea467af44c6a9d3aa96", // fixture manifest
    "c2ccb1a2be21023ff7623dd1a39a98f0bd700cb4eb04da3cfce0d1f52668da51", // fixture lock
    "c5b45423a19b2f137d533e910c85f44ffee96b10aceaad5fe77ceb56cca00ef1", // fixture source
    "02be3d6b0c1f25473b43243445a8b0fa1c50034cf9a8dc0eed2ba56cd8c5c4f2", // Cargo config
];

pub(super) fn decode(bytes: &[u8], observed_pid: u32) -> Option<(bool, Value)> {
    if let Some(failure) = bytes.strip_prefix(b"E237CST1") {
        let ([step, value], []) = failure.as_chunks::<4>() else {
            return None;
        };
        return Some((
            false,
            json!({"custody_step_failed": i32::from_le_bytes(*step),
                                  "custody_result": i32::from_le_bytes(*value)}),
        ));
    }
    let (launcher, body) = bytes.split_at_checked(64)?;
    if &launcher[..8] != b"K237SUB2" {
        return None;
    }
    let word = |slice: &[u8], at: usize| u32::from_le_bytes(slice[at..at + 4].try_into().unwrap());
    let [
        parent,
        pipe,
        driver,
        close_writer,
        waited,
        status,
        len,
        close_reader,
        subjects,
    ] = core::array::from_fn(|i| word(launcher, 8 + 4 * i));
    let [
        orphan_parent,
        orphan,
        orphan_wait,
        retained_while_orphaned,
        retained_after_orphan,
    ] = core::array::from_fn(|i| word(launcher, 44 + 4 * i));
    if len as usize != body.len() {
        return None;
    }
    let orphan_probe = json!({"parent_pid": orphan_parent, "child_pid": orphan,
        "parent_wait_status": orphan_wait, "subjects_before_release": retained_while_orphaned,
        "subjects_after_release": retained_after_orphan});
    if let Some(error) = body.strip_prefix(b"E237S1B\x01") {
        let (error, detail) = error.split_at_checked(24)?;
        return Some((
            false,
            json!({
                "parent": parent, "driver": driver, "driver_wait_status": status,
                "retained_scope_subjects": subjects as i32,
                "orphan_probe": orphan_probe,
                "failure": {
                    "pid": word(error, 0), "stage": word(error, 4), "child": word(error, 8),
                    "wait_status": word(error, 12) as i32, "errno": word(error, 16),
                    "driver_line": word(error, 20), "stderr_hex": hex::encode(detail),
                },
            }),
        ));
    }
    let header_bytes = 8 + 11 * 4;
    if body.len() != header_bytes + 9 * 32 || &body[..8] != b"K237S1B\x02" {
        return None;
    }
    let [
        pid,
        rejected_exec,
        cargo,
        output,
        exec_errno,
        read_only,
        closed_fd,
        quota,
        exit,
        trapped,
        breakpoint_exit,
    ] = core::array::from_fn(|i| word(body, 8 + 4 * i));
    let input_digests: [String; 6] = core::array::from_fn(|i| {
        hex::encode(&body[header_bytes + i * 32..header_bytes + (i + 1) * 32])
    });
    let (libc, rest) = body[header_bytes + 6 * 32..].split_at(32);
    let (unwind, image) = rest.split_at(32);
    let identities = [
        parent,
        driver,
        rejected_exec,
        cargo,
        output,
        trapped,
        orphan_parent,
        orphan,
    ];
    let distinct = identities
        .iter()
        .enumerate()
        .all(|(i, pid)| *pid != 0 && !identities[..i].contains(pid));
    let passes = parent == observed_pid
        && driver == pid
        && waited == driver
        && (pipe, close_writer, status, close_reader, subjects) == (0, 0, 0, 0, 1)
        && distinct
        && (orphan_wait, retained_while_orphaned, retained_after_orphan) == (19 << 8, 2, 1)
        && (exec_errno, closed_fd, quota, exit) == (2, 9, 28, 23)
        && breakpoint_exit == 133
        && matches!(read_only, 1 | 13 | 30)
        && input_digests == INPUTS
        && [libc, unwind, image]
            .into_iter()
            .all(|digest| digest.iter().any(|byte| *byte != 0));
    Some((
        passes,
        json!({
            "parent": parent, "driver": driver, "cargo_pid": cargo, "built_elf_pid": output,
            "driver_wait_pid": waited, "driver_wait_status": status, "elf_exit_code": exit,
            "retained_scope_subjects": subjects as i32, "readonly_input_errno": read_only,
            "orphan_probe": orphan_probe,
            "failed_exec": {"pid": rejected_exec, "errno": exec_errno},
            "closed_fd_errno": closed_fd, "workspace_quota_errno": quota,
            "breakpoint": {"pid": trapped, "exit_code": breakpoint_exit},
            "input_sha256": input_digests,
            "mapped_input_sha256": {"libc.so.6": hex::encode(libc), "libgcc_s.so.1": hex::encode(unwind)},
            "elf_sha256": hex::encode(image),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_helper_result_requires_exact_input_and_closed_subjects() {
        let mut bytes = Vec::from(*b"K237SUB2");
        for value in [51u32, 0, 52, 0, 52, 0, 340, 0, 1, 72, 73, 19 << 8, 2, 1] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(b"K237S1B\x02");
        for value in [52u32, 53, 58, 63, 2, 30, 9, 28, 23, 71, 133] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in INPUTS {
            bytes.extend(hex::decode(value).unwrap());
        }
        bytes.extend([19; 3 * 32]);
        assert!(decode(&bytes, 51).unwrap().0);
        assert!(!decode(&bytes, 52).unwrap().0);
        assert!(decode(&bytes[..bytes.len() - 1], 51).is_none());
        for offset in [24, 28, 40, 52, 56, 60, 76, 88, 92, 100, 112, 116] {
            let mut corrupted = bytes.clone();
            corrupted[offset] ^= 1;
            assert!(!decode(&corrupted, 51).unwrap().0, "{offset}");
        }
        bytes[40..44].copy_from_slice(&2u32.to_le_bytes());
        assert!(!decode(&bytes, 51).unwrap().0);
    }
}
