use crate::{Error, Result};

pub fn dispatch_linux_syscall(nr: usize, args: [u64; 6]) -> Option<Result<usize>> {
    let socket_res = super::socket_accept::handle_socket_accept(nr, args);
    if !matches!(socket_res, Err(Error::NotFound)) {
        return Some(socket_res);
    }

    let net_res = super::net::handle_net(nr, args);
    if !matches!(net_res, Err(Error::NotFound)) {
        return Some(net_res);
    }

    let io_res = super::io_legacy::handle_io_legacy(nr, args);
    if !matches!(io_res, Err(Error::NotFound)) {
        return Some(io_res);
    }

    let sync_res = super::sync_wait::handle_sync_wait(nr, args);
    if !matches!(sync_res, Err(Error::NotFound)) {
        return Some(sync_res);
    }

    let proc_res = super::process_mem::handle_process_mem(nr, args);
    if !matches!(proc_res, Err(Error::NotFound)) {
        return Some(proc_res);
    }

    None
}
