//! Drain a bounded amount per service call. Only EOF publishes the selection.
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use libos_common::{Error, Result};

pub(super) fn read(
    text: &mut Vec<u8>,
    mut recv: impl FnMut(&mut [u8]) -> Result<usize>,
) -> Result<bool> {
    const MAX: usize = 64 * 1024;
    let mut piece = [0; 4096];
    for _ in 0..4 {
        match recv(&mut piece) {
            Ok(0) => return Ok(true),
            Ok(n) => text.extend_from_slice(&piece[..n.min(MAX - text.len())]),
            Err(Error::WouldBlock) => break,
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// One pending wl_data_offer.receive and its destination pipe.
#[derive(Clone)]
pub(super) struct Paste {
    pub(super) fd: i32,
    pub(super) text: Arc<[u8]>,
    pub(super) at: usize,
}

/// At most four clipboard snapshots and four descriptors per client.
/// Closing a refused writer delivers EOF to its reader.
pub(super) fn queue_paste(
    queue: &mut VecDeque<Paste>,
    fd: i32,
    snapshot: impl FnOnce() -> Arc<[u8]>,
    close: impl FnOnce(i32),
) {
    if queue.len() >= 4 {
        close(fd);
    } else {
        queue.push_back(Paste {
            fd,
            text: snapshot(),
            at: 0,
        });
    }
}
