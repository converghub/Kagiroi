// The scheduler applies a request mask once, to native facts of the
// descriptor actually held at the rescan. No Linux event layout enters here.
use super::{FdKind, Handle, linux_compat_ephemeral_private_file_open_v1, target_ended};
use abi::poll_arm::{
    ObjectV1, READY_CLOSED_V1, READY_ERR_V1, READY_HUP_V1, READY_READ_V1, READY_WRITE_V1,
    WANT_EDGE_V1, ready_for,
};

impl FdKind {
    fn poll_bits(&self, pid: u32, admit_device: impl FnOnce(u32, &Handle) -> bool) -> u16 {
        match self {
            Self::Bell { bell, end } => bell.lock().readiness(*end).poll_bits(),
            Self::Channel { channel, end } => channel.facts(*end).poll_bits(),
            Self::PidFd { target_pid } => {
                if target_ended(*target_pid) {
                    READY_READ_V1
                } else {
                    0
                }
            }
            Self::FidoRaw { handle } => {
                if !admit_device(pid, handle) {
                    return READY_ERR_V1 | READY_HUP_V1;
                }
                match handle.ready(pid) {
                    Ok(true) => READY_WRITE_V1 | READY_READ_V1,
                    Ok(false) => READY_WRITE_V1,
                    Err(_) => READY_ERR_V1 | READY_HUP_V1,
                }
            }
            Self::EphemeralPrivateFile {
                path,
                generation,
                consumer_tgid,
                len,
            } => {
                let held = (*generation, *consumer_tgid, *len);
                if linux_compat_ephemeral_private_file_open_v1(pid, path.as_str()).ok()
                    == Some(held)
                {
                    READY_READ_V1
                } else {
                    READY_ERR_V1 | READY_HUP_V1
                }
            }
            _ => READY_READ_V1 | READY_WRITE_V1,
        }
    }
}

pub(super) fn scan(
    objects: &mut [ObjectV1],
    pid: u32,
    object: impl Fn(u32, i32) -> Option<FdKind>,
    admit_device: impl Fn(u32, &Handle) -> bool,
) -> usize {
    let mut ready = 0;
    for entry in objects {
        entry.ready = if entry.fd < 0 || entry.want & WANT_EDGE_V1 != 0 {
            0
        } else {
            match object(pid, entry.fd) {
                Some(held) => ready_for(entry.want, held.poll_bits(pid, &admit_device)),
                None => READY_CLOSED_V1,
            }
        };
        ready += usize::from(entry.ready != 0);
    }
    ready
}
