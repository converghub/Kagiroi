//! Exact one SCM_RIGHTS descriptor. Even rejected/truncated messages retain
//! every identifiable delivered descriptor for one-shot cleanup.
pub(crate) const MAX_RECEIVED_FDS: usize = 12;
pub(crate) struct ReceivedFdsV1 {
    fds: [i32; MAX_RECEIVED_FDS],
    count: usize,
    exact: bool,
}
impl ReceivedFdsV1 {
    pub(crate) fn sole(&self) -> Option<i32> {
        (self.exact && self.count == 1).then_some(self.fds[0])
    }
    pub(crate) fn known(&self) -> &[i32] {
        &self.fds[..self.count]
    }
}
pub(crate) fn parse_rights(flags: u32, control: &[u8]) -> ReceivedFdsV1 {
    let mut out = ReceivedFdsV1 {
        fds: [-1; MAX_RECEIVED_FDS],
        count: 0,
        exact: flags == 0,
    };
    let mut offset = 0;
    let mut messages = 0;
    while offset < control.len() {
        if control.len() - offset < 16 {
            out.exact = false;
            break;
        }
        let length = u64::from_le_bytes(control[offset..offset + 8].try_into().unwrap());
        let Ok(length) = usize::try_from(length) else {
            out.exact = false;
            break;
        };
        let Some(end) = offset.checked_add(length) else {
            out.exact = false;
            break;
        };
        if length < 16 || end > control.len() {
            out.exact = false;
            break;
        }
        let level = i32::from_le_bytes(control[offset + 8..offset + 12].try_into().unwrap());
        let kind = i32::from_le_bytes(control[offset + 12..offset + 16].try_into().unwrap());
        if level != 1 || kind != 1 {
            out.exact = false;
            break;
        }
        let payload = &control[offset + 16..end];
        if payload.len() % 4 != 0 {
            out.exact = false;
        }
        for part in payload.chunks_exact(4) {
            let fd = i32::from_le_bytes(part.try_into().unwrap());
            if fd < 0 || out.known().contains(&fd) {
                out.exact = false;
                continue;
            }
            if out.count == MAX_RECEIVED_FDS {
                out.exact = false;
                break;
            }
            out.fds[out.count] = fd;
            out.count += 1;
        }
        let Some(padded) = length.checked_add(7).map(|n| n & !7) else {
            out.exact = false;
            break;
        };
        let Some(next) = offset.checked_add(padded) else {
            out.exact = false;
            break;
        };
        if next > control.len() || control[end..next].iter().any(|b| *b != 0) {
            out.exact = false;
            break;
        }
        messages += 1;
        offset = next;
        if length != 20 {
            out.exact = false;
        }
    }
    out.exact &= messages == 1 && offset == control.len() && out.count == 1;
    out
}
