const EXO_ROOTFS_READ_PATH_MAX: u64 = 4096;

/// Copy the caller's path before consulting the archive or holding its locks.
fn copy_rootfs_path(path_ptr: u64, path_len: u64) -> Result<Vec<u8>, isize> {
    use abi::errno::{EFAULT, EINVAL, ENOMEM};
    if path_ptr == 0 || path_len == 0 || path_len > EXO_ROOTFS_READ_PATH_MAX {
        return Err(-EINVAL);
    }
    let len = path_len as usize;
    let mut path = Vec::new();
    path.try_reserve_exact(len).map_err(|_| -ENOMEM)?;
    path.resize(len, 0);
    copy_unlocked_from_user(path_ptr, &mut path).map_err(|_| -EFAULT)?;
    Ok(path)
}

fn decode_rootfs_path(bytes: &[u8]) -> Result<&str, isize> {
    match core::str::from_utf8(bytes) {
        Ok(path) if !bytes.contains(&0) => Ok(path),
        _ => Err(-abi::errno::EINVAL),
    }
}

/// Native boot read: the digest arrives at the head of the caller's
/// buffer and is replaced by bytes only from that observed content.
#[cfg(any(test, kagiroi_linux_personality_active))]
fn sys_exo_rootfs_read_bound(
    path_ptr: u64,
    path_len: u64,
    offset: u64,
    out_ptr: u64,
    out_len: u64,
    mode: u64,
) -> isize {
    use abi::errno::{EFAULT, EINVAL};
    use abi::rootfs::{
        READ_ARCHIVE_MEMBER_MODE_V2, READ_BOUND_DIGEST_BYTES_V1, READ_GLOBAL_BOUND_MODE_V1,
        clocked_read_window,
    };

    let wide = match mode {
        READ_ARCHIVE_MEMBER_MODE_V2 => true,
        READ_GLOBAL_BOUND_MODE_V1 => false,
        _ => return -EINVAL,
    };

    let (Ok(offset), Ok(out_len)) = (usize::try_from(offset), usize::try_from(out_len)) else {
        return -EINVAL;
    };
    if out_ptr == 0 || out_len < READ_BOUND_DIGEST_BYTES_V1 {
        return -EINVAL;
    }
    let mut digest = [0u8; READ_BOUND_DIGEST_BYTES_V1];
    if copy_unlocked_from_user(out_ptr, &mut digest).is_err() {
        return -EFAULT;
    }
    let copy = |bytes: &[u8]| {
        let window = &bytes[clocked_read_window(bytes.len(), offset, out_len, wide)];
        if !window.is_empty() {
            copy_unlocked_to_user(out_ptr, window).map_err(|_| -EFAULT)?;
        }
        Ok(window.len() as isize)
    };
    let result = if wide {
        let member = match u32::try_from(path_ptr) {
            Ok(member) if member != 0 && path_len == 0 => member,
            _ => return -EINVAL,
        };
        crate::storage::boot_namespace::archive_member_bytes(member, &digest).and_then(copy)
    } else {
        copy_rootfs_path(path_ptr, path_len).and_then(|owned| {
            crate::storage::boot_namespace::with_global_rootfs_digest(
                decode_rootfs_path(&owned)?,
                &digest,
                copy,
            )
        })
    };
    result.unwrap_or_else(|errno| errno)
}
