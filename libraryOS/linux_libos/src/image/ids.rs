//! The reads of the caller's credentials (stage M, small items): getuid,
//! geteuid, getgid, getegid, getresuid and getresgid, answered from the
//! Kernel's own-process facts (674 `OP_CREDENTIALS_V1`, the ids as the
//! caller's user namespace shows them) in their Linux layouts. The Kernel
//! holds the credentials and enforces their transitions. Nothing
//! is cached: credentials are each thread's, and any thread may change its
//! own. The same facts say whether the Kernel's permission table decides the
//! thread's calls (`restricted`, used by `fdvalues.rs`).
use abi::proc_self::{CREDENTIALS_RECORD_BYTES_V1, CredentialsRecordV1, OP_CREDENTIALS_V1};

use super::svc6;

pub(super) const NR_GETRESUID: u64 = 148;
pub(super) const NR_GETRESGID: u64 = 150;
pub(super) const NR_GETUID: u64 = 174;
pub(super) const NR_GETEUID: u64 = 175;
pub(super) const NR_GETGID: u64 = 176;
pub(super) const NR_GETEGID: u64 = 177;
const NR_PROC_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
const EFAULT: i64 = 14;
/// The lowest address an output may start at; below it is EFAULT.
const FIRST_PAGE: u64 = 0x1000;

pub(super) fn owns(nr: u64) -> bool {
    matches!(
        nr,
        NR_GETRESUID | NR_GETRESGID | NR_GETUID | NR_GETEUID | NR_GETGID | NR_GETEGID
    )
}

/// The calling thread's credentials.
pub(super) fn credentials() -> Result<CredentialsRecordV1, i64> {
    let mut raw = [0u8; CREDENTIALS_RECORD_BYTES_V1];
    let ret = svc6(
        NR_PROC_SELF,
        OP_CREDENTIALS_V1,
        (&raw mut raw) as u64,
        raw.len() as u64,
        0,
        0,
        0,
    );
    if ret < 0 {
        return Err(ret);
    }
    if ret as usize != raw.len() {
        return Err(-(abi::errno::EIO as i64));
    }
    Ok(CredentialsRecordV1::from_bytes(&raw))
}

/// Whether the Kernel's permission table decides this thread's calls (its
/// credentials were changed). A refused query answers yes: the Kernel then
/// decides.
pub(super) fn restricted() -> bool {
    match credentials() {
        Ok(ids) => ids.restricted(),
        Err(_) => true,
    }
}

pub(super) fn call(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    let ids = match credentials() {
        Ok(ids) => ids,
        Err(errno) => return errno,
    };
    match nr {
        NR_GETUID => i64::from(ids.uid[0]),
        NR_GETEUID => i64::from(ids.uid[1]),
        NR_GETGID => i64::from(ids.gid[0]),
        NR_GETEGID => i64::from(ids.gid[1]),
        NR_GETRESUID => write_three(ids.uid, [a, b, c]),
        _ => write_three(ids.gid, [a, b, c]),
    }
}

/// Linux unshare accepts exactly CLONE_NEWUSER for a restricted subject.
pub(super) fn unshare(flags: u64) -> i64 {
    if flags != abi::linux_credentials::CLONE_NEWUSER {
        return -(abi::errno::EINVAL as i64);
    }
    svc6(
        NR_PROC_SELF,
        abi::proc_self::OP_CREATE_USER_DOMAIN_V1,
        0,
        0,
        0,
        0,
        0,
    )
}

/// setresuid and setresgid: normalize the slots before asking the kernel
/// to commit an authorized transition of this thread.
pub(super) fn update(nr: u64, ids: [u32; 3]) -> i64 {
    use abi::linux_credentials::{NR_SETRESGID, decode_setres, encode_id_update};

    super::before_credentials_change();
    let (mask, [real, effective, saved]) = encode_id_update(decode_setres(ids));
    let result = svc6(
        NR_PROC_SELF,
        abi::proc_self::OP_UPDATE_IDS_V1,
        u64::from(nr == NR_SETRESGID),
        mask,
        real,
        effective,
        saved,
    );
    if result == 0 {
        super::bootfs::after_credentials();
        super::files::after_credentials();
    }
    result
}

/// getresuid and getresgid: each non-null output, its tag dropped, is checked
/// by the Kernel and written in turn (EFAULT stops at the first that fails).
fn write_three(values: [u32; 3], outputs: [u64; 3]) -> i64 {
    for (value, output) in values.into_iter().zip(outputs) {
        let output = output & 0x00FF_FFFF_FFFF_FFFF;
        if output == 0 {
            continue;
        }
        if output < FIRST_PAGE {
            return -EFAULT;
        }
        let ret = super::values::write_checked(output, &value.to_le_bytes());
        if ret != 0 {
            return ret;
        }
    }
    0
}

/// Linux capget/capset format conversion. The kernel authenticates the local
/// target, the two original registers under a filter, and any attenuation.
pub(super) fn capability_call(nr: u64, header: u64, data: u64) -> i64 {
    use abi::linux_credentials::{
        CAPABILITY_VERSION, NR_CAPGET, decode_capability_words, encode_capability_words,
    };
    use abi::proc_self::{
        CAPABILITIES_ATTENUATE_V1, CAPABILITIES_CHECK_V1, CAPABILITIES_READ_V1,
        CAPABILITIES_RECORD_BYTES_V1, OP_CAPABILITIES_V1, capability_masks_from_v1,
        capability_masks_to_v1,
    };

    if !restricted() {
        return -(abi::errno::ENOSYS as i64);
    }
    let mut h = [0; 8];
    let copied = super::procself::copy_in(header, &mut h);
    if copied != 0 {
        return copied;
    }
    if u32::from_le_bytes(h[..4].try_into().unwrap()) != CAPABILITY_VERSION {
        let output = super::procself::copy_out(header, &CAPABILITY_VERSION.to_le_bytes());
        return if output == 0 {
            -(abi::errno::EINVAL as i64)
        } else {
            output
        };
    }
    let target = u64::from(u32::from_le_bytes(h[4..].try_into().unwrap()));
    let call = |op, record| {
        svc6(
            NR_PROC_SELF,
            OP_CAPABILITIES_V1,
            op,
            header,
            data,
            target,
            record,
        )
    };
    let mut raw = [0; CAPABILITIES_RECORD_BYTES_V1];
    if nr == NR_CAPGET {
        let ret = call(CAPABILITIES_READ_V1, raw.as_mut_ptr() as u64);
        if ret != 0 {
            return ret;
        }
        let caps = encode_capability_words(capability_masks_from_v1(&raw));
        return super::procself::copy_out(data, &caps);
    }
    // Authenticate the local target before reading its proposed new masks.
    let permitted = call(CAPABILITIES_CHECK_V1, 0);
    if permitted != 0 {
        return permitted;
    }
    let copied = super::procself::copy_in(data, &mut raw);
    if copied != 0 {
        return copied;
    }
    let prepared = capability_masks_to_v1(decode_capability_words(&raw));
    call(CAPABILITIES_ATTENUATE_V1, prepared.as_ptr() as u64)
}
