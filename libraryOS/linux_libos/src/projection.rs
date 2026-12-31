//! Narrow interpreter for learned file requests. The generator sees two
//! unsigned numbers, never pointers, descriptor numbers, names or authority.
//! A missing rule leaves the existing call path in charge.

use abi::proc_self as wire;

mod generated;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Bytes(u32),
    Mark(bool),
}

const FIONREAD: u64 = 0x541b;
const FIONCLEX: u64 = 0x5450;
const FIOCLEX: u64 = 0x5451;
const O_PATH: u32 = 0o10000000;

fn authorize(record: &wire::FdRecordV1, code: u64, effect: Effect) -> Option<Effect> {
    if record.number < 0
        || record.state != 0
        || record.flags & O_PATH != 0
        || !matches!(record.class, wire::CLASS_FILE | wire::CLASS_MEMFD)
    {
        return None;
    }
    typed(code, effect)
}

fn typed(code: u64, effect: Effect) -> Option<Effect> {
    match (code, effect) {
        (FIONREAD, Effect::Bytes(_)) | (FIONCLEX | FIOCLEX, Effect::Mark(_)) => Some(effect),
        _ => None,
    }
}

pub fn decide(record: &wire::FdRecordV1, request: u64) -> Option<Effect> {
    let code = u64::from(request as u32);
    authorize(
        record,
        code,
        generated::query(code, record.size, record.position)?,
    )
}

/// A workspace record has no authoritative extent or cursor. In particular,
/// STALE on this class rules out the old kernel route. Require a fresh stat
/// on an existing service binding, then use that same binding for SEEK_CUR.
/// Neither the descriptor number nor the service reference enters the model.
pub fn bound_file<T>(
    record: &wire::FdRecordV1,
    request: u64,
    stat: impl FnOnce() -> Option<([u8; abi::compat_connection::STAT_BYTES_V1], T)>,
    position: impl FnOnce(T) -> Option<u64>,
) -> Option<Effect> {
    let code = u64::from(request as u32);
    if record.class != wire::CLASS_WORKSPACE
        || record.number < 0
        || record.state & !wire::FD_STATE_STALE_V1 != 0
        || record.flags & (O_PATH | wire::O_DIRECTORY) != 0
        || !matches!(code, FIONREAD | FIONCLEX | FIOCLEX)
    {
        return None;
    }
    // No service call for a missing rule. A flag change needs no cursor.
    let effect = typed(code, generated::query(code, 0, 0)?)?;
    let (raw, binding) = stat()?;
    let mode = u32::from_le_bytes(raw[16..20].try_into().ok()?);
    if mode & 0o170000 != 0o100000 {
        return None;
    }
    match effect {
        Effect::Mark(_) => Some(effect),
        Effect::Bytes(_) => {
            let size = i64::from_le_bytes(raw[48..56].try_into().ok()?);
            typed(
                code,
                generated::query(code, size.try_into().ok()?, position(binding)?)?,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_are_typed_and_only_for_live_regular_files() {
        let mut r = wire::FdRecordV1 {
            number: 7,
            class: wire::CLASS_FILE,
            ..Default::default()
        };
        let word = Effect::Bytes(0xffff_fffd);
        for class in [wire::CLASS_FILE, wire::CLASS_MEMFD] {
            r.class = class;
            assert_eq!(authorize(&r, FIONREAD, word), Some(word));
            for flag in [Effect::Mark(true), Effect::Mark(false)] {
                assert_eq!(authorize(&r, FIONCLEX, flag), Some(flag));
                assert_eq!(authorize(&r, FIOCLEX, flag), Some(flag));
                assert_eq!(authorize(&r, FIONREAD, flag), None);
                assert_eq!(authorize(&r, 0x5421, flag), None);
            }
            assert_eq!(authorize(&r, FIOCLEX, word), None);
            assert_eq!(authorize(&r, FIONCLEX, word), None);
            assert_eq!(authorize(&r, 0x541c, word), None);
            r.flags = O_PATH;
            assert_eq!(authorize(&r, FIONREAD, word), None);
            r.flags = 0;
            r.state = wire::FD_STATE_STALE_V1;
            assert_eq!(authorize(&r, FIOCLEX, Effect::Mark(true)), None);
            r.state = 0;
        }
        for class in [
            wire::CLASS_DIR,
            wire::CLASS_CHANNEL,
            wire::CLASS_WORKSPACE,
            wire::CLASS_OTHER,
            wire::CLASS_INOTIFY,
            wire::CLASS_PIDFD,
            wire::CLASS_BELL,
            wire::CLASS_PIPE,
            wire::CLASS_SOCKET,
            wire::CLASS_EPOLL,
            wire::CLASS_CHAR,
            wire::CLASS_CONTENT_FILE,
            wire::CLASS_CONTENT_DIR,
            u16::MAX,
        ] {
            r.class = class;
            assert_eq!(authorize(&r, FIONREAD, word), None);
            assert_eq!(authorize(&r, FIOCLEX, Effect::Mark(false)), None);
        }
        r.class = wire::CLASS_FILE;
        r.number = -1;
        assert_eq!(authorize(&r, FIONREAD, word), None);
    }

    #[test]
    fn workspace_needs_a_live_regular_file_and_uses_only_its_server_facts() {
        let mut record = wire::FdRecordV1 {
            number: 5000,
            class: wire::CLASS_WORKSPACE,
            state: wire::FD_STATE_STALE_V1,
            // These are not the service's facts.
            size: 987,
            position: 456,
            ..Default::default()
        };
        let mut raw = [0u8; abi::compat_connection::STAT_BYTES_V1];
        raw[16..20].copy_from_slice(&0o100600u32.to_le_bytes());
        raw[48..56].copy_from_slice(&3i64.to_le_bytes());
        let inspect = || Some((raw, 91));
        let cursor = |binding| {
            assert_eq!(binding, 91);
            Some(0x1_0000_0005)
        };
        let expected = generated::query(FIONREAD, 3, 0x1_0000_0005);
        assert_eq!(decide(&record, FIONREAD), None);
        assert_eq!(
            bound_file(&record, FIONREAD | (1 << 32), inspect, cursor),
            expected
        );
        assert_eq!(bound_file(&record, FIONREAD, inspect, |_| None), None);
        for cmd in [FIONREAD, FIONCLEX, FIOCLEX] {
            assert_eq!(bound_file(&record, cmd, || None, cursor), None);
            for mode in [0o040755u32, 0o010600, 0o020600, 0o140777, 0] {
                let mut special = raw;
                special[16..20].copy_from_slice(&mode.to_le_bytes());
                assert_eq!(
                    bound_file(&record, cmd, || Some((special, 91)), |_| panic!()),
                    None
                );
            }
        }
        for cmd in [FIONCLEX, FIOCLEX] {
            assert_eq!(
                bound_file(&record, cmd, inspect, |_| panic!()),
                generated::query(cmd, 0, 0)
            );
        }
        let no_stat = || -> Option<([u8; abi::compat_connection::STAT_BYTES_V1], i32)> { panic!() };
        assert_eq!(bound_file(&record, 0x54fe, no_stat, cursor), None);
        for flags in [O_PATH, wire::O_DIRECTORY] {
            record.flags = flags;
            assert_eq!(bound_file(&record, FIONREAD, no_stat, cursor), None);
        }
        record.flags = 0;
        record.state = 2;
        assert_eq!(bound_file(&record, FIONREAD, no_stat, cursor), None);
        record.state = 0;
        record.number = -1;
        assert_eq!(bound_file(&record, FIONREAD, no_stat, cursor), None);
        record.number = 3;
        record.class = wire::CLASS_FILE;
        assert_eq!(bound_file(&record, FIONREAD, no_stat, cursor), None);
    }

    #[test]
    fn compiled_projection_matches_the_current_source_after_rollback() {
        // A stale test binary could otherwise validate its own stale header.
        let current = std::fs::read_to_string("src/projection/generated.rs").unwrap();
        assert_eq!(include_str!("projection/generated.rs"), current);
    }

    #[test]
    fn every_installed_expression_preserves_the_descriptor_invariants() {
        let mut r = wire::FdRecordV1 {
            number: 8,
            class: wire::CLASS_FILE,
            ..Default::default()
        };
        // A broken dispatcher returning None for every input must fail
        // as soon as a rule has been installed.
        let header = include_str!("projection/generated.rs")
            .lines()
            .next()
            .unwrap();
        let reads = header.contains("\"bytes\":[");
        let marks = header.contains("\"mark\":[");
        assert!(reads || !marks);
        let words = [
            0,
            1,
            u32::MAX as u64,
            1 << 32,
            (1 << 32) + 1,
            i64::MAX as u64,
            u64::MAX,
        ];
        for class in [wire::CLASS_FILE, wire::CLASS_MEMFD] {
            r.class = class;
            for size in words {
                for position in words {
                    r.size = size;
                    r.position = position;
                    let read = reads.then_some(Effect::Bytes(size.wrapping_sub(position) as u32));
                    assert_eq!(decide(&r, FIONREAD), read);
                    assert_eq!(decide(&r, FIONREAD | (1 << 32)), read);
                    for (code, bit) in [(FIONCLEX, false), (FIOCLEX, true)] {
                        assert_eq!(decide(&r, code), marks.then_some(Effect::Mark(bit)));
                    }
                    assert_eq!(decide(&r, u64::MAX), None);
                }
            }
        }
    }
}
