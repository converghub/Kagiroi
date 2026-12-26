// Capture all caller buffers and pin immutable bytes before acquiring mutation custody.
fn sys_exo_initial_image_file_range(
    root_ptr: u64,
    archive_member: u64,
    reserved: u64,
    input: u64,
) -> isize {
    use abi::errno::{EBUSY, EFAULT, EINVAL, EPERM, ESTALE};
    use abi::rootfs::InitialImageFileRangeV1 as Range;
    let Ok(member) = u32::try_from(archive_member) else {
        return -EINVAL;
    };
    if member == 0 || reserved != 0 {
        return -EINVAL;
    }
    let mut raw = [0; core::mem::size_of::<Range>()];
    if copy_unlocked_from_user(input, &mut raw).is_err() {
        return -EFAULT;
    }
    // SAFETY: `raw` covers the entire all-integer request and need not be aligned.
    let req = unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<Range>()) };
    if !req.canonical() {
        return -EINVAL;
    }
    let Some(caller) = crate::proc::current_pid() else {
        return -EPERM;
    };
    let root_req = match RootMutationRequestV1::read_with(root_ptr, read_user_cap) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let file = match crate::storage::boot_namespace::archive_member_bytes(member, &req.digest) {
        Ok(f) => f,
        Err(e) => return e,
    };
    if file.len() as u64 != req.file_len {
        return -ESTALE;
    }
    let address =
        match crate::memory::proc_mem::ExactPageTableMutationAuthorityV1::capture_quiescent(
            root_req.target_pid_hint(),
            &[(req.target, req.len)],
        ) {
            Ok(a) => a,
            Err(e) => return -e,
        };
    let caps = match RootMutationAuthorityV1::capture_with_additional(root_req, &[]) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if caps.target_pid() != address.pid() || !caps.revalidate(address.root()) {
        return -EPERM;
    }
    let image = match crate::proc::initial_image::InitialImageMutationCustodyV1::capture(
        address.pid(),
        address.root(),
        caller,
    ) {
        Ok(i) => i,
        Err(crate::proc::initial_image::InitialImageCaptureError::RegistryContended) => {
            return -abi::errno::EAGAIN;
        }
        Err(_) => return -EBUSY,
    };
    crate::memory::proc_mem::install_initial_image_file_range(&image, &address, &req, file)
        .map(|()| 0)
        .unwrap_or_else(|errno| -errno)
}
