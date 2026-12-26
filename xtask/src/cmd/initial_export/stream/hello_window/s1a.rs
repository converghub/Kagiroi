use serde_json::{Value, json};

/// The guest writes a single bounded binary frame. Decode failures as evidence
/// of a failed stage, but never count partial stages as successful compiles.
pub(super) fn decode(bytes: &[u8], observed_pid: u32) -> Option<(bool, Value)> {
    let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    if bytes.len() >= 48
        && bytes.starts_with(b"E237S1A\x04")
        && word(44) as usize == bytes.len() - 48
    {
        return Some((
            false,
            json!({"pid":word(8),"stage":word(12),"child_pid":word(16) as i32,
            "child_wait_status":word(20) as i32,"errno":word(24) as i32,"seed_open_for_write_errno":word(28) as i32, "stale_output_errno":word(32) as i32,"driver_line":word(36),"stderr_offset":word(40),"child_stderr_hex":hex::encode(&bytes[48..])}),
        ));
    }
    if bytes.len() != 292 || !bytes.starts_with(b"K237S1A\x03") {
        return None;
    }
    let pids = [12, 16, 20, 24, 92, 96, 164, 172, 176, 280].map(word);
    let source = [28, 100, 180].map(|i| hex::encode(&bytes[i..i + 32]));
    let image = [60, 132, 212].map(|i| hex::encode(&bytes[i..i + 32]));
    let lock = hex::encode(&bytes[244..276]);
    let unique: std::collections::BTreeSet<_> = pids.iter().copied().collect();
    let ok = word(288) == 17
        && word(284) == 1
        && matches!(word(276), 1 | 13 | 30)
        && word(8) == observed_pid
        && observed_pid != 0
        && !unique.contains(&0)
        && !unique.contains(&observed_pid)
        && unique.len() == pids.len()
        && word(168) == 1
        && source == EXPECTED_SOURCES
        && lock == EXPECTED_LOCK
        && image[0] != image[1]
        && image[1] != image[2]
        && image[0] != image[2]
        && [60, 132, 212]
            .iter()
            .all(|&i| bytes[i..i + 32].iter().any(|&b| b != 0));
    Some((
        ok,
        json!({"pid":word(8),"version_pids":[pids[0],pids[1]],
        "rustc_pids":[pids[2],pids[4]],"elf_pids":[pids[3],pids[5],pids[8]],
        "rejected_source_pid":pids[6],"rejected_source_exit":word(168),"cargo_pid":pids[7],
        "stale_output_errno":word(288),"cargo_warm_pid":pids[9],"cargo_warm_fresh":word(284)==1,
        "seed_open_for_write_errno":word(276),"source_sha256":source,"elf_sha256":image,"lock_sha256":lock}),
    ))
}

// Digests of the fixed guest driver inputs, in execution order.
const EXPECTED_SOURCES: [&str; 3] = [
    "56dc7fb268a5772dbba2f0f45053f91b608fd700b64264c87827caa50b7cfb96",
    "1cbe83107598445b98addcdc01df4823573f2cdfbd63613bf341e31e3caa6f14",
    "d807a2cc3535d3d657c3489d1b4ce7552174be2d0f763dd1ef42d3ce5b1b6727",
];
const EXPECTED_LOCK: &str = "b716ca4f2e8f3fbbaf2fd236e005d82079747d78ffbc4c7839c1485f03230bdb";

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_stage_or_wrong_input_and_writable_seed_cannot_complete_s1a() {
        let mut fail = [0u8; 48];
        fail[..8].copy_from_slice(b"E237S1A\x04");
        assert!(!decode(&fail, 41).unwrap().0);
        assert!(decode(&fail[..30], 41).is_none());
        let mut frame = [0u8; 292];
        frame[..8].copy_from_slice(b"K237S1A\x03");
        for (n, at) in [8, 12, 16, 20, 24, 92, 96, 164, 172, 176, 280]
            .into_iter()
            .enumerate()
        {
            frame[at..at + 4].copy_from_slice(&(41 + n as u32).to_le_bytes());
        }
        for (at, digest) in [28, 100, 180, 244]
            .into_iter()
            .zip(EXPECTED_SOURCES.into_iter().chain([EXPECTED_LOCK]))
        {
            frame[at..at + 32].copy_from_slice(&hex::decode(digest).unwrap());
        }
        for (n, at) in [60, 132, 212].into_iter().enumerate() {
            frame[at] = 1 + n as u8;
        }
        frame[168] = 1;
        frame[276] = 30;
        frame[284] = 1;
        frame[288] = 17;
        assert!(decode(&frame, 41).unwrap().0);
        let mut stdout = Vec::new();
        for (stage, phase, pid) in [(0, 1, 41u32), (0, 2, 41u32)].into_iter().chain(
            [1u8, 3, 4, 5, 6, 7, 2, 8, 9, 10]
                .into_iter()
                .flat_map(|n| [(n, 1, u32::from(n) + 41), (n, 2, u32::from(n) + 41)]),
        ) {
            stdout.extend_from_slice(&[b'K', b'2', stage, phase]);
            stdout.extend_from_slice(&pid.to_le_bytes());
        }
        let start = stdout.len();
        stdout.extend_from_slice(b"K237SUB1");
        for word in [40i32, 0, 41, 0, 41, 0, 292, 0] {
            stdout.extend_from_slice(&word.to_le_bytes());
        }
        stdout.extend_from_slice(&frame);
        assert!(decode_child(&stdout, 40).unwrap().0);
        let mut reported_failure = stdout[..start].to_vec();
        reported_failure.extend_from_slice(b"K237ERR1");
        for n in [41i32, 2, 0, -1, 11, 76] {
            reported_failure.extend_from_slice(&n.to_le_bytes());
        }
        reported_failure.extend_from_slice(&stdout[start..]);
        let (passed, decoded) = decode_child(&reported_failure, 40).unwrap();
        assert!(!passed);
        assert_eq!(decoded["failed_before_wait"]["errno"], 11);

        assert!(!decode_child(&stdout[start..], 40).unwrap().0);
        stdout[12] ^= 1;
        assert!(!decode_child(&stdout, 40).unwrap().0);

        for (offset, val) in [
            (276, 0),
            (8, 0),
            (28, 0),
            (60, 2),
            (164, 0),
            (168, 0),
            (168, 101),
            (284, 0),
            (288, 0),
            (280, 41),
        ] {
            let mut bad = frame;
            bad[offset] = val;
            assert!(!decode(&bad, 41).unwrap().0);
        }
    }
}

pub(super) fn decode_child(bytes: &[u8], parent: u32) -> Option<(bool, Value)> {
    let mut stages = Vec::new();
    let mut bytes = bytes;
    while bytes.starts_with(b"K2")
        && !bytes.starts_with(b"K237SUB1")
        && !bytes.starts_with(b"K237ERR1")
    {
        if stages.len() == 22 || bytes.len() < 8 {
            return None;
        }
        stages.push((
            bytes[2],
            bytes[3],
            u32::from_le_bytes(bytes[4..8].try_into().ok()?),
        ));
        bytes = &bytes[8..];
    }
    let failed_before_wait = if bytes.starts_with(b"K237ERR1") {
        let raw = bytes.get(..32)?;
        let value = |at: usize| i32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        let err = json!({"pid":value(8), "stage":value(12), "child_pid":value(16),
                         "wait_status":value(20), "errno":value(24), "line":value(28)});
        bytes = &bytes[32..];
        Some(err)
    } else {
        None
    };
    if bytes.len() < 40 || !bytes.starts_with(b"K237SUB1") {
        return None;
    }
    let w = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let pid = w(16);
    let payload = &bytes[40..];
    let detail = decode(payload, pid as u32);
    let shape = w(8) as u32 == parent
        && parent != 0
        && w(12) == 0
        && pid > 0
        && pid as u32 != parent
        && w(20) == 0
        && w(24) == pid
        && w(28) == 0
        && w(32) == payload.len() as i32
        && w(36) == 0;
    let expected = if payload.len() == 292 && payload.starts_with(b"K237S1A\x03") {
        let mut ordered = vec![(0, 1, pid as u32), (0, 2, pid as u32)];
        // The wire stage IDs are stable even when independent guest trials are reordered.
        for (stage, at) in [
            (1, 12),
            (3, 20),
            (4, 24),
            (5, 92),
            (6, 96),
            (7, 164),
            (2, 16),
            (8, 172),
            (9, 176),
            (10, 280),
        ] {
            let child = u32::from_le_bytes(payload[at..at + 4].try_into().ok()?);
            ordered.extend([(stage, 1, child), (stage, 2, child)]);
        }
        Some(ordered)
    } else {
        None
    };
    let passed = shape
        && failed_before_wait.is_none()
        && expected.as_ref() == Some(&stages)
        && detail.as_ref().is_some_and(|(ok, _)| *ok);
    Some((
        passed,
        json!({"stages":stages,"failed_before_wait":failed_before_wait,"parent_pid":w(8),"pipe":w(12),"driver_pid":pid,"close_writer":w(20),
        "consumed_pid":w(24),"driver_wait_status":w(28),"output_count":w(32),"close_reader":w(36),
        "driver_result":detail.map(|(_,detail)|detail),"driver_output_hex":hex::encode(payload)}),
    ))
}
