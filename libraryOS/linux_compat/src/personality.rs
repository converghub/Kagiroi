//! ECK-S3 migration targets. Dawn on AArch64 also executes these semantics
//! inside the kernel. Its Linux dispatch handles futex (98) in `io_legacy`,
//! eventfd2 (19), epoll (20–22) and ppoll (73) in `net_ipc`, and mmap (222)
//! in `process_mem`. A forward handler or a successful host test cannot
//! establish which path a guest took. Migration requires a same-run witness.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinuxSemanticV1 {
    Futex,
    Epoll,
    Eventfd,
    Ppoll,
    Mmap,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinuxSemanticOwnerV1 {
    UserSpacePersonality,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KernelPrimitiveV1 {
    Wait,
    Event,
    Page,
    Cap,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinuxPersonalityBurnDownError {
    MissingKernelPrimitive,
    KernelPolicyOwner,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinuxPersonalitySemanticRecordV1 {
    pub semantic: LinuxSemanticV1,
    /// Policy owner after migration. Guest dispatch is observed independently.
    pub owner: LinuxSemanticOwnerV1,
    pub kernel_primitives: &'static [KernelPrimitiveV1],
    pub forward_surface: &'static str,
}

const WAIT_EVENT_CAP: [KernelPrimitiveV1; 3] = [
    KernelPrimitiveV1::Wait,
    KernelPrimitiveV1::Event,
    KernelPrimitiveV1::Cap,
];
const WAIT_CAP: [KernelPrimitiveV1; 2] = [KernelPrimitiveV1::Wait, KernelPrimitiveV1::Cap];
const PAGE_CAP: [KernelPrimitiveV1; 2] = [KernelPrimitiveV1::Page, KernelPrimitiveV1::Cap];

pub const LINUX_PERSONALITY_BURNDOWN_V1: [LinuxPersonalitySemanticRecordV1; 5] = [
    LinuxPersonalitySemanticRecordV1 {
        semantic: LinuxSemanticV1::Futex,
        owner: LinuxSemanticOwnerV1::UserSpacePersonality,
        kernel_primitives: &WAIT_EVENT_CAP,
        forward_surface: "linux_compat::server::syscalls::sync_wait",
    },
    LinuxPersonalitySemanticRecordV1 {
        semantic: LinuxSemanticV1::Epoll,
        owner: LinuxSemanticOwnerV1::UserSpacePersonality,
        kernel_primitives: &WAIT_EVENT_CAP,
        forward_surface: "linux_compat::server::ipc::epoll",
    },
    LinuxPersonalitySemanticRecordV1 {
        semantic: LinuxSemanticV1::Eventfd,
        owner: LinuxSemanticOwnerV1::UserSpacePersonality,
        kernel_primitives: &WAIT_EVENT_CAP,
        forward_surface: "linux_compat::server::syscalls::sync_wait",
    },
    LinuxPersonalitySemanticRecordV1 {
        semantic: LinuxSemanticV1::Ppoll,
        owner: LinuxSemanticOwnerV1::UserSpacePersonality,
        kernel_primitives: &WAIT_CAP,
        forward_surface: "linux_compat::server::syscalls::sync_wait",
    },
    LinuxPersonalitySemanticRecordV1 {
        semantic: LinuxSemanticV1::Mmap,
        owner: LinuxSemanticOwnerV1::UserSpacePersonality,
        kernel_primitives: &PAGE_CAP,
        forward_surface: "linux_compat::server::syscalls::process_mem",
    },
];

pub const fn semantic_record(
    semantic: LinuxSemanticV1,
) -> &'static LinuxPersonalitySemanticRecordV1 {
    match semantic {
        LinuxSemanticV1::Futex => &LINUX_PERSONALITY_BURNDOWN_V1[0],
        LinuxSemanticV1::Epoll => &LINUX_PERSONALITY_BURNDOWN_V1[1],
        LinuxSemanticV1::Eventfd => &LINUX_PERSONALITY_BURNDOWN_V1[2],
        LinuxSemanticV1::Ppoll => &LINUX_PERSONALITY_BURNDOWN_V1[3],
        LinuxSemanticV1::Mmap => &LINUX_PERSONALITY_BURNDOWN_V1[4],
    }
}

pub const fn kernel_primitives_for(semantic: LinuxSemanticV1) -> &'static [KernelPrimitiveV1] {
    semantic_record(semantic).kernel_primitives
}

pub fn validate_semantic_record(
    record: &LinuxPersonalitySemanticRecordV1,
) -> Result<(), LinuxPersonalityBurnDownError> {
    if record.owner != LinuxSemanticOwnerV1::UserSpacePersonality {
        return Err(LinuxPersonalityBurnDownError::KernelPolicyOwner);
    }
    if record.kernel_primitives.is_empty() {
        return Err(LinuxPersonalityBurnDownError::MissingKernelPrimitive);
    }
    Ok(())
}

pub fn validate_personality_burndown() -> Result<(), LinuxPersonalityBurnDownError> {
    for record in LINUX_PERSONALITY_BURNDOWN_V1.iter() {
        validate_semantic_record(record)?;
    }
    Ok(())
}
