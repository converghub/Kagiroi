//! The Linux call conventions for a task's own irreversible sandbox.
use abi::linux_seccomp::{self as linux, FilterOriginV1, FilterUploadV2, Operation};
use abi::proc_self as wire;

const NR_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;

const PR_SET_CHILD_SUBREAPER: u64 = 36;
const PR_GET_CHILD_SUBREAPER: u64 = 37;

pub(super) fn call(nr: u64, args: [u64; 6], child: bool) -> i64 {
    let [a, b, c, _, _, _] = args;
    match linux::operation(nr, a, b) {
        Some(Operation::Install(origin)) => return install(origin, c, child),
        Some(Operation::ActionAvailable) => return available(c),
        None => {}
    }
    if nr == linux::NR_PRCTL {
        match u64::from(a as u32) {
            linux::PR_GET_SECCOMP => state(false, wire::FILTER_IN_FORCE_V1, 2),
            linux::PR_GET_NO_NEW_PRIVS if args[1..5] == [0, 0, 0, 0] => {
                state(false, wire::NO_NEW_AUTHORITY_V1, 1)
            }
            linux::PR_SET_NO_NEW_PRIVS if linux::locks_authority(nr, &args) => state(true, 0, 0),
            PR_SET_CHILD_SUBREAPER => adoption(if b != 0 {
                wire::ADOPTION_SET_V1
            } else {
                wire::ADOPTION_CLEAR_V1
            })
            .min(0),
            PR_GET_CHILD_SUBREAPER => match adoption(wire::ADOPTION_READ_V1) {
                on @ 0..=1 => super::procself::copy_out(b, &(on as i32).to_le_bytes()),
                errno => errno,
            },
            linux::PR_SET_SECCOMP if b == linux::MODE_STRICT => {
                prepare_install(child);
                -(abi::errno::EINVAL as i64)
            }
            _ => -(abi::errno::EINVAL as i64),
        }
    } else {
        if linux::may_install(nr, a, b, c) {
            prepare_install(child);
        }
        -(abi::errno::EINVAL as i64)
    }
}

fn state(lock: bool, mask: u64, on: i64) -> i64 {
    let flags = super::svc6(
        NR_SELF,
        wire::OP_CALL_FILTER_STATE_V1,
        u64::from(lock),
        0,
        0,
        0,
        0,
    );
    if flags < 0 {
        flags
    } else {
        i64::from(flags as u64 & mask != 0) * on
    }
}

/// The own group's mark for taking in orphans.
fn adoption(request: u64) -> i64 {
    super::svc6(NR_SELF, wire::OP_ADOPTION_V1, request, 0, 0, 0, 0)
}

fn available(input: u64) -> i64 {
    let mut bytes = [0; 4];
    let copied = super::procself::copy_in(input, &mut bytes);
    if copied != 0 {
        copied
    } else if linux::available(u32::from_le_bytes(bytes)) {
        0
    } else {
        -(abi::errno::EOPNOTSUPP as i64)
    }
}

fn prepare_install(child: bool) {
    if !child {
        super::bootfs::give_up();
        // Prepare the pool before the first filter only. Its Linux calls
        // could replace the original call's judgment on a later append.
        if state(false, wire::FILTER_IN_FORCE_V1, 1) == 0 {
            super::eventfd::before_filter();
        }
    }
    // A vfork child borrows the parent's tables but narrows its own scope.
    super::narrow_native_scope();
}

fn send(step: FilterUploadV2) -> i64 {
    let [op, phase, a, b, c, d] = step.registers();
    super::svc6(NR_SELF, op, phase, a, b, c, d)
}

fn install(origin: FilterOriginV1, descriptor: u64, child: bool) -> i64 {
    if descriptor != 0 {
        prepare_install(child);
    }
    let mut raw = [0; linux::DESCRIPTOR_BYTES];
    let copied = super::procself::copy_in(descriptor, &mut raw);
    if copied != 0 {
        return copied;
    }
    let Some((len, source)) = linux::filter_extent(&raw) else {
        return -(abi::errno::EINVAL as i64);
    };
    let token = send(FilterUploadV2::Begin {
        origin,
        descriptor,
        bytes: len,
    });
    if token <= 0 {
        return if token < 0 {
            token
        } else {
            -(abi::errno::EIO as i64)
        };
    }
    let token = token as u64;
    let ret = upload_program(token, source, len);
    if ret < 0 {
        send(FilterUploadV2::Abort(token));
    }
    if ret == 0 && !child {
        super::eventfd::filter_active();
    }
    ret
}

fn upload_program(token: u64, source: u64, len: usize) -> i64 {
    let mut buffer = [0; wire::FILTER_PROGRAM_CHUNK_V2];
    for offset in (0..len).step_by(buffer.len()) {
        let Some(address) = source.checked_add(offset as u64) else {
            return -(abi::errno::EFAULT as i64);
        };
        let count = (len - offset).min(buffer.len());
        let bytes = &mut buffer[..count];
        let copied = super::procself::copy_in(address, bytes);
        if copied != 0 {
            return copied;
        }
        if linux::normalize_chunk(bytes).is_none() {
            return -(abi::errno::EINVAL as i64);
        }
        let ret = send(FilterUploadV2::Write {
            token,
            offset,
            source: bytes.as_ptr() as u64,
            len: count,
        });
        if ret != 0 {
            return ret;
        }
    }
    send(FilterUploadV2::Commit(token))
}
