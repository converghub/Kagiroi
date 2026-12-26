//! Owner fields of a workspace stat reply. Every file of a workspace belongs
//! to the credentials bound when its grant was installed. The Kernel writes
//! them over the reply of its projected stat (kernel/src/compat/linux/
//! workspace_io.rs, the Stat/Statx completion); this is the server-side form
//! of the same stamp. Stage 5b-1: a compatibility connection's fstat is
//! stamped here with the effective ids the connection was stamped with
//! (`ConnectInfoV1::owner_uid`, `owner_gid`; the Kernel admits a ring only
//! while the caller's credentials equal them).

use abi::linux_workspace::WorkspaceOperation as Op;

/// The effective uid and gid bound to one workspace generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceOwner {
    pub uid: u32,
    pub gid: u32,
}

/// struct stat (arm64): st_uid at 24, st_gid at 28.
const STAT_UID: usize = 24;
/// struct statx: stx_uid at 20, stx_gid at 24.
const STATX_UID: usize = 20;

/// Stamp the owner over a successful stat-family reply of `value` bytes.
/// Other operations, failed replies and malformed lengths are left alone.
pub(crate) fn stamp(op: Op, value: i64, output: &mut [u8], owner: WorkspaceOwner) {
    let at = match (op, value) {
        (Op::Stat | Op::StatAt, 128) if output.len() == 128 => STAT_UID,
        (Op::Statx | Op::StatxAt, v)
            if v == abi::linux_statx::BYTES as i64 && output.len() == abi::linux_statx::BYTES =>
        {
            STATX_UID
        }
        _ => return,
    };
    output[at..at + 4].copy_from_slice(&owner.uid.to_le_bytes());
    output[at + 4..at + 8].copy_from_slice(&owner.gid.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::private_workspace::mount::WorkspaceMount;
    use abi::linux_workspace::{VERSION, WorkspaceIdentity, WorkspaceRequestHeader};

    const SCOPE: WorkspaceIdentity = WorkspaceIdentity {
        root_pid: 4103,
        fs_namespace: 7,
        generation: 9,
    };
    const OWNER: WorkspaceOwner = WorkspaceOwner {
        uid: 1000,
        gid: 1001,
    };

    /// The Kernel's completion as of this stage (workspace_io.rs, the
    /// Stat/Statx arm of complete_workspace_call): write the bound effective
    /// ids over the basic reply, then convert to statx for a statx caller.
    fn kernel_completion(mut stat: [u8; 128], statx: bool) -> alloc::vec::Vec<u8> {
        stat[24..28].copy_from_slice(&OWNER.uid.to_le_bytes());
        stat[28..32].copy_from_slice(&OWNER.gid.to_le_bytes());
        if statx {
            abi::linux_statx::from_stat(&stat).to_vec()
        } else {
            stat.to_vec()
        }
    }

    fn header(
        op: Op,
        handle: u64,
        name: &[u8],
        out: usize,
        flags: u32,
        offset: u64,
    ) -> WorkspaceRequestHeader {
        WorkspaceRequestHeader {
            version: VERSION,
            operation: op as u16,
            subject_pid: 4103,
            workspace: SCOPE,
            request_id: 1,
            handle,
            offset,
            flags,
            first_len: name.len() as u16,
            second_len: 0,
            input_len: 0,
            output_limit: out as u32,
            directory: 0,
            other_directory: 0,
        }
    }

    fn call(
        mount: &mut WorkspaceMount,
        op: Op,
        handle: u64,
        name: &[u8],
        out: &mut [u8],
        flags: u32,
        offset: u64,
    ) -> i64 {
        let h = header(op, handle, name, out.len(), flags, offset);
        mount.dispatch(h.parse(name).unwrap(), out).unwrap()
    }

    #[test]
    fn server_stamp_equals_the_kernel_override_for_every_stat_form() {
        let mut mount = WorkspaceMount::new(SCOPE, 64, 1 << 20, 16).unwrap();
        let file = call(&mut mount, Op::Open, 0, b"f", &mut [0; 8], 0o102, 0o640) as u64;
        call(&mut mount, Op::Mkdir, 0, b"d", &mut [], 0, 0o755);
        for name in [&b"f"[..], b"d"] {
            let mut basic = [0u8; 128];
            assert_eq!(call(&mut mount, Op::StatAt, 0, name, &mut basic, 0, 0), 128);
            let mut stamped = basic;
            stamp(Op::StatAt, 128, &mut stamped, OWNER);
            assert_eq!(stamped.to_vec(), kernel_completion(basic, false));

            // The Kernel asks a statx caller's question as a basic stat; a
            // stage 5a connection may ask statx directly. Both answers agree.
            let mut extended = [0u8; abi::linux_statx::BYTES];
            let value = call(&mut mount, Op::StatxAt, 0, name, &mut extended, 0, 0x7ff);
            stamp(Op::StatxAt, value, &mut extended, OWNER);
            assert_eq!(extended.to_vec(), kernel_completion(basic, true));
        }
        let mut basic = [0u8; 128];
        assert_eq!(call(&mut mount, Op::Stat, file, b"", &mut basic, 0, 0), 128);
        let mut stamped = basic;
        stamp(Op::Stat, 128, &mut stamped, OWNER);
        assert_eq!(stamped.to_vec(), kernel_completion(basic, false));
    }

    #[test]
    fn failures_and_other_operations_are_never_stamped() {
        let mut out = [7u8; 128];
        stamp(Op::Stat, -2, &mut out, OWNER);
        stamp(Op::Read, 128, &mut out, OWNER);
        stamp(Op::StatAt, 64, &mut out, OWNER);
        assert_eq!(out, [7u8; 128]);
        let mut short = [7u8; 8];
        stamp(
            Op::StatxAt,
            abi::linux_statx::BYTES as i64,
            &mut short,
            OWNER,
        );
        assert_eq!(short, [7u8; 8]);
    }
}
