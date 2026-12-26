use crate::Result;

pub fn sendmsg_with_rights(fd: i32, payload: &[u8], rights: &[i32]) -> Result<usize> {
    crate::unix_socket::sendmsg_with_fds(fd, payload, rights)
}

pub fn recvmsg_with_rights(
    fd: i32,
    payload_out: &mut [u8],
    rights_out: &mut [i32],
) -> Result<(usize, usize)> {
    let (payload_len, received_rights) =
        crate::unix_socket::recvmsg_with_fds(fd, payload_out, rights_out.len(), false)?;
    let copied = core::cmp::min(rights_out.len(), received_rights.len());
    rights_out[..copied].copy_from_slice(&received_rights[..copied]);
    Ok((payload_len, copied))
}
