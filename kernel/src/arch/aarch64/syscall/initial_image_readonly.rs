// Generic RAM read-only initial-image publication. libOS selects resources
// and peer roles; Kernel authenticates the real source, Root and seal only.
fn sys_exo_initial_image_readonly_cap_v1(input: u64, output: u64, reserved: u64) -> isize {
    use abi::{errno, initial_image_readonly as a};
    if input == 0 || output == 0 || reserved != 0 {
        return -errno::EINVAL;
    }
    let mut bytes = [0; core::mem::size_of::<a::Request>()];
    if copy_unlocked_from_user(input, &mut bytes).is_err() {
        return -errno::EFAULT;
    }
    let request = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<a::Request>()) };
    if !request.canonical() {
        return -errno::EINVAL;
    }
    let Some(creator) = crate::proc::current_pid() else {
        return -errno::EPERM;
    };
    // Prepared before any capability is taken, with no lock held (12-10).
    let prepared = match crate::arch::aarch64::usermode::copy::prepare_unlocked_user_write(output, 120)
    {
        Ok(v) => v,
        Err(_) => return -errno::EFAULT,
    };
    if prepared.copy_exact(&[0; 120]).is_err() {
        return -errno::EFAULT;
    }
    let source = crate::cap::table::ExactCapabilityMutationRequestV1::resident(
        creator,
        request.source,
        (crate::cap::Rights::R | crate::cap::Rights::D).bits(),
    );
    if request.operation == a::PREVIEW {
        let Some(caps) = crate::cap::table::ExactCapabilityMutationAuthorityV1::capture(&[source])
        else {
            return -errno::EPERM;
        };
        let result = (|| {
            let preview =
                crate::cap::initial_image_readonly::preview(creator, request.source, &caps)
                    .ok_or(-errno::EPERM)?;
            let reply = a::Reply {
                version: 1,
                size: 120,
                operation: a::PREVIEW,
                preview,
                ..a::Reply::default()
            };
            if !reply.canonical_for(&request) {
                return Err(-errno::EIO);
            }
            prepared
                .copy_exact(&reply.encode())
                .map_err(|_| -errno::EFAULT)
        })();
        drop(caps);
        return result.map(|_| 0).unwrap_or_else(|e| e);
    }
    // Both inputs are owned before acquiring any CAP/RES/address guard.
    let root = match RootMutationRequestV1::from_owned_capability(request.target_root) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let target = root.target_pid_hint();
    let frame_namespace = crate::namespace::binding_or_unbound(target).fs;
    let authority = match RootMutationAuthorityV1::capture_with_additional(root, &[source]) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if authority.target_pid() != target
        || !authority.revalidate(authority.expected_root())
        || crate::namespace::binding_or_unbound(target).fs != frame_namespace
    {
        return -errno::EPERM;
    }
    let RootMutationAuthorityV1 {
        binding,
        target_namespace: _,
        address_pin,
        mut capability_authority,
    } = authority;
    let mut image = match crate::proc::initial_image::InitialImageMutationCustodyV1::capture(
        target,
        binding.expected_root,
        creator,
    ) {
        Ok(v) => v,
        Err(error) => {
            drop(address_pin);
            drop(capability_authority);
            return match error {
                crate::proc::initial_image::InitialImageCaptureError::RegistryContended => {
                    -errno::EAGAIN
                }
                crate::proc::initial_image::InitialImageCaptureError::InvalidOwner => -errno::EBUSY,
            };
        }
    };
    let result = (|| {
        let actual = crate::cap::initial_image_readonly::preview(
            creator,
            request.source,
            &capability_authority,
        )
        .ok_or(-errno::EPERM)?;
        if actual != request.preview
            || !address_pin.revalidate()
            || !capability_authority.revalidate_all()
        {
            return Err(-errno::EPERM);
        }
        let (index, sealed_digest) = image
            .begin_readonly_capability_publication(request.input_bootinfo_digest, actual.capability)
            .map_err(|_| -errno::EPERM)?;
        // Pending is durable before the target-slot effect. A failure leaves
        // the tracked Creating owner unresolved; it cannot replay this grant.
        let epoch = capability_authority
            .publish_initial_image_readonly(
                creator,
                request.source,
                actual,
                request.target_root,
                frame_namespace,
            )
            .map_err(|_| -errno::EBUSY)?;
        image
            .finish_readonly_capability_publication(index, epoch)
            .map_err(|_| -errno::EIO)?;
        let reply = a::Reply {
            version: 1,
            size: 120,
            operation: a::PUBLISH,
            preview: actual,
            target_pid: target,
            target_namespace: frame_namespace.raw(),
            publication_epoch: epoch,
            input_bootinfo_digest: request.input_bootinfo_digest,
            sealed_bootinfo_digest: sealed_digest,
        };
        if !reply.canonical_for(&request) {
            return Err(-errno::EIO);
        }
        // Output failure retains the real target R slot and its Published
        // frontier. It is never converted into a known no-effect rejection.
        prepared
            .copy_exact(&reply.encode())
            .map_err(|_| -errno::EIO)
    })();
    // Match RootMutationAuthority custody: image -> target address -> CAP -> RES.
    drop(image);
    drop(address_pin);
    drop(capability_authority);
    result.map(|_| 0).unwrap_or_else(|e| e)
}
