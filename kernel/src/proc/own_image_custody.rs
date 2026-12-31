//! Hold and populate a private stage, admitting only its exact builder.
use super::arch::AarchPreparedImageReplacementV1 as OwnStageV1;
use super::compat_service_binding as endpoint;
use super::filter_program_install::Restriction;
use super::image_mutation_batch::{
    OwnFileSpanV1, UnpublishedImageMutationTargetV1, apply_unpublished_image_batch_v1,
};
use super::image_staging::{
    BuilderV1, FinishedV1, OwnImageErrorV1, OwnImageTableV1, OwnOperationV1, OwnReturnV1,
    PinnedBootBytesV1, SwappedRecordsV1,
};
use super::resident_connections as connections;
use super::resident_task::{
    Grants, NetworkAuthority, ResidentTask, TASKS, linux_proc_image_enrolled,
};
use super::task_resources::ImageExchange;
use crate::arch::aarch64::TrapFrame;
use crate::cap::image_grant::ImagePrepareError;
use crate::memory::io_copy;
use crate::sched::execution_retirement::ProductionLinuxTerminalCompletionLifecycleGuardV1 as Binding;
use crate::sync::Mutex;
use abi::errno::{EBUSY, EINVAL, ENOENT, ENOMEM, EPERM};
use abi::image_replacement::{
    BEGIN_SERVER_BUILT_V1, CLAIM_RECORD_BYTES_V5, ClaimRecordV5, IMAGE_ENDORSEMENT_DIGEST_BYTES_V3,
    IMAGE_SWAPPED_RECORD_BYTES_V2, ImageBatchViewV1, ImageMutationV1, ImageSwappedRecordV2,
    MAX_IMAGE_BATCH_BYTES_V1, MAX_OWN_MAP_FD_COPY_BYTES_V1, OP_ABORT_V1, OP_APPLY_IMAGE_BATCH_V1,
    OP_BEGIN_V1, OP_CLAIM_SERVER_BUILD_V5, OP_ENDORSE_IMAGE_V3, OP_TAKE_SWAPPED_V2,
    ROLE_NETWORK_SERVICE_V1, SWAP_RETRY_V1, SWAPPED_SHARED_V1, own_arguments_v1, own_operation_v1,
    server_target_v1,
};
use abi::proof::Digest256;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BootBuildSourceV1 {
    pub(crate) main_bytes: PinnedBootBytesV1,
    pub(crate) boot_entry: u32,
    pub(crate) boot_member: u32,
}

pub(crate) type ServerBuildOriginV1 =
    crate::proc::image_staging::ServerBuildOriginV1<BootBuildSourceV1>;

pub(crate) type BuildGrant = (
    abi::linux_forward::LinuxAuxIdsV1,
    Digest256,
    BootBuildSourceV1,
);

type Images = OwnImageTableV1<OwnStageV1, BootBuildSourceV1>;
static OWN_IMAGES: Mutex<Images> = Mutex::new(Images::new());

/// Completed swaps the bound server has not taken yet (a leaf lock).
const SWAPPED_RECORDS_V1: usize = abi::image_replacement::SWAPPED_CAPACITY_V2;
static OWN_SWAPPED: Mutex<SwappedRecordsV1<ImageSwappedRecordV2, SWAPPED_RECORDS_V1>> =
    Mutex::new(SwappedRecordsV1::new());

fn table_errno(error: OwnImageErrorV1) -> isize {
    match error {
        OwnImageErrorV1::NoImage => -ENOENT,
        OwnImageErrorV1::Busy => -EBUSY,
        OwnImageErrorV1::State => -EINVAL,
        OwnImageErrorV1::Denied => -EPERM,
        OwnImageErrorV1::NoMemory => -abi::errno::ENOMEM,
    }
}

/// Only the image family selects the operation. Its owner is always the
/// current full PID, or the ABI-validated target of an admitted server call.
pub(crate) fn handles(op: u64, x1: u64) -> bool {
    own_operation_v1(op, x1)
        || matches!(
            op,
            OP_CLAIM_SERVER_BUILD_V5 | OP_ENDORSE_IMAGE_V3 | OP_TAKE_SWAPPED_V2
        )
}

pub(crate) fn syscall(args: [u64; 6]) -> isize {
    if !handles(args[0], args[1]) {
        return -abi::errno::ENOSYS;
    }
    let Some(caller) = super::current_pid() else {
        return -EPERM;
    };
    let result = match args[0] {
        OP_CLAIM_SERVER_BUILD_V5 => claim_server_build(caller, args),
        OP_ENDORSE_IMAGE_V3 => endorse(caller, args),
        OP_TAKE_SWAPPED_V2 => take_swapped(caller, args),
        _ if own_arguments_v1(&args) => match args[0] {
            OP_BEGIN_V1 => begin(caller, args[2] == BEGIN_SERVER_BUILT_V1),
            OP_ABORT_V1 => discard(caller).map(|()| {
                connections::abort_image_build(caller, || connections::maps(caller));
                0
            }),
            _ => build_call(caller, None, 0, args),
        },
        _ => match server_target_v1(&args) {
            Some((owner, ticket)) => build_call(owner, Some(caller), ticket, args),
            None => Err(-EINVAL),
        },
    };
    result.unwrap_or_else(|error| error)
}

fn require_server(caller: u32) -> Result<(), isize> {
    if caller == 0 || endpoint::server() != caller {
        return Err(-EPERM);
    }
    Ok(())
}

/// Recheck after staging any user input. Keep the endpoint generation
/// pinned through the image table operation or the irreversible swap.
fn pin_server(origin: ServerBuildOriginV1) -> Result<Binding, isize> {
    let (binding, server, generation) = endpoint::lock()?;
    if !origin.bound_to(server, generation) {
        return Err(-abi::errno::ESTALE);
    }
    Ok(binding)
}

fn build_origin(caller: u32) -> Result<ServerBuildOriginV1, isize> {
    connections::image_build_stamp(caller).map(|(_, _, _, origin)| origin)
}

fn begin(caller: u32, server_built: bool) -> Result<isize, isize> {
    if !linux_proc_image_enrolled(caller) {
        return Err(-EPERM);
    }
    check_exec_context(caller)?;
    let (builder, server_origin) = if server_built {
        (BuilderV1::Server, Some(build_origin(caller)?))
    } else {
        (BuilderV1::Owner, None)
    };
    let group = super::thread_membership::leader(caller);
    let ticket = OWN_IMAGES
        .lock()
        .reserve(group, caller, builder, server_origin)
        .map_err(table_errno)?;
    let stage = match OwnStageV1::prepare_own(super::succession::subject(caller)) {
        Ok(stage) => stage,
        Err(_) => {
            OWN_IMAGES.lock().unreserve(caller);
            return Err(-abi::errno::ENOMEM);
        }
    };
    let installed = OWN_IMAGES.lock().install(caller, stage);
    // The owner exited meanwhile: its stage is dropped here, unlocked.
    installed.map(|()| ticket as isize).map_err(|stage| {
        drop(stage);
        -ENOENT
    })
}

/// An exiting owner may have no stage. In-flight operations dispose of it
/// on return. Only an explicit ABORT also withdraws the build window.
pub(crate) fn discard_owner(pid: u32) {
    let _ = discard(pid);
}

fn discard(owner: u32) -> Result<(), isize> {
    let stage = OWN_IMAGES.lock().remove_owner(owner).map_err(table_errno)?;
    drop(stage);
    Ok(())
}

/// Whether `leader` could swap to the finished image `heir` built.
pub(crate) fn inheritable(heir: u32, leader: u32) -> Result<(), isize> {
    check_exec_context(heir)?;
    OWN_IMAGES
        .lock()
        .inheritable(heir, |stage| stage.subject() == leader)
        .map_err(table_errno)
}

/// The leader owns the finished image `heir` built for it.
pub(crate) fn succeed(heir: u32, leader: u32) -> bool {
    OWN_IMAGES
        .lock()
        .succeed(heir, leader, |stage| stage.subject() == leader)
        .is_ok()
}

fn take_swapped(caller: u32, args: [u64; 6]) -> Result<isize, isize> {
    require_server(caller)?;
    let [_, 0, destination, length, 0, 0] = args else {
        return Err(-EINVAL);
    };
    if destination == 0 || length != IMAGE_SWAPPED_RECORD_BYTES_V2 as u64 {
        return Err(-EINVAL);
    }
    let Some((sequence, record)) = OWN_SWAPPED.lock().claim_oldest() else {
        return Ok(0);
    };
    let (result, delivered) = match record.encode() {
        Ok(bytes) => {
            let result = io_copy::write_current(
                abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1,
                destination,
                &bytes,
            );
            let delivered = result.is_ok();
            (result.map(|()| 1), delivered)
        }
        // An invalid record is not publishable and cannot block all future reads.
        Err(_) => (Err(-EINVAL), true),
    };
    assert!(OWN_SWAPPED.lock().finish_delivery(sequence, delivered));
    result
}

/// Preserve the trap subject across admission, before any scope pins the root.
pub(crate) fn swap_own_image(caller: u32, tf: &mut TrapFrame) {
    if let Err(errno) = check_exec_context(caller).and_then(|()| swap(caller, tf)) {
        tf.set_x(0, errno as u64);
    }
}

fn swap(caller: u32, tf: &mut TrapFrame) -> Result<(), isize> {
    let OwnOperationV1 {
        owner,
        mut stage,
        server_origin,
        finished,
        endorsed_image,
    } = OWN_IMAGES.lock().take_swap(caller).map_err(|_| -EINVAL)?;
    let FinishedV1 { entry, stack } = finished.ok_or(-EINVAL)?;
    let held = |stage| OwnOperationV1 {
        owner,
        stage,
        server_origin,
        finished,
        endorsed_image,
    };
    // Every refusal below returns the finished image unchanged.
    let put_back = |stage: OwnStageV1| {
        let returned = OWN_IMAGES.lock().put_back(held(stage), None);
        if let OwnReturnV1::Discarded(stage) = returned {
            drop(stage);
        }
    };
    // The leader's image: the caller goes on as the leader first
    // (`succession`).
    if stage.subject() != caller {
        put_back(stage);
        return Err(-EBUSY);
    }
    if let Some(expected) = server_origin {
        match build_origin(caller) {
            Ok(actual) if actual == expected => {}
            result => {
                put_back(stage);
                return Err(if result == Err(-abi::errno::EAGAIN) {
                    SWAP_RETRY_V1 as isize
                } else {
                    -abi::errno::ESTALE
                });
            }
        }
    }
    let source = match stage.reserve_own_swap() {
        Ok(source) => source,
        Err(refusal) => {
            put_back(stage);
            return Err(match refusal {
                crate::proc::OwnSwapRefusalV1::Retry => SWAP_RETRY_V1 as isize,
                crate::proc::OwnSwapRefusalV1::Shared => -EBUSY,
                crate::proc::OwnSwapRefusalV1::State => -EINVAL,
            });
        }
    };
    let refuse = |mut stage: OwnStageV1, errno: isize| {
        stage.release_own_swap();
        put_back(stage);
        Err(errno)
    };
    match stage.poll_commit_quiescence() {
        Ok(true) => {}
        Ok(false) => return refuse(stage, SWAP_RETRY_V1 as isize),
        Err(_) => return refuse(stage, -EBUSY),
    }
    if !crate::arch::aarch64::usermode::context::save_own_swap_context(caller, tf) {
        return refuse(stage, SWAP_RETRY_V1 as isize);
    }
    let binding = match server_origin.map(pin_server).transpose() {
        Ok(binding) => binding,
        Err(errno) if errno == -abi::errno::EAGAIN => return refuse(stage, SWAP_RETRY_V1 as isize),
        Err(errno) => return refuse(stage, errno),
    };
    let mut payload = match prepare_own_exchange(caller, source, endorsed_image) {
        Ok(payload) => payload,
        Err(ImagePrepareError::LockContended) => return refuse(stage, SWAP_RETRY_V1 as isize),
        Err(ImagePrepareError::Rejected(errno)) => return refuse(stage, errno),
    };
    // The record's place is taken before the selector: a committed swap is
    // always recorded for the bound server.
    let server = endpoint::server();
    let recorded = server != 0;
    if recorded && !OWN_SWAPPED.lock().reserve() {
        payload.rollback_before_selector();
        return refuse(stage, SWAP_RETRY_V1 as isize);
    }
    let unreserve = || {
        if recorded {
            OWN_SWAPPED.lock().unreserve();
        }
    };
    // The commit retires the running root: this core leaves it first.
    let Some(parked) = crate::arch::aarch64::paging::OwnSwapParkedTtbr0V1::park(source.old_root)
    else {
        unreserve();
        payload.rollback_before_selector();
        return refuse(stage, SWAP_RETRY_V1 as isize);
    };
    let site = core::cell::Cell::new(abi::image_replacement_observer::PreparationSiteV2::Operation);
    let committed = match stage.commit_own_image(entry, stack, &mut payload, &site) {
        Ok(crate::proc::AarchImageCommitOutcomeV1::Committed(committed)) => committed,
        Ok(crate::proc::AarchImageCommitOutcomeV1::Deferred(stage)) => {
            parked.restore();
            unreserve();
            payload.rollback_before_selector();
            return refuse(stage, SWAP_RETRY_V1 as isize);
        }
        Err(_) => {
            // Before the selector: the running image is whole, the new one
            // is gone (the libOS's ABORT finds nothing).
            parked.restore();
            unreserve();
            payload.rollback_before_selector();
            OWN_IMAGES.lock().finish_swap(owner);
            return Err(-EBUSY);
        }
    };
    // Publish the prepared personality state before releasing the target.
    let (retired, network_delegate) = payload.commit_after_selector(apply_attachments);
    let values = committed.receipt_values();
    drop(binding);
    committed.release_target_infallible();
    retired.finish();
    OWN_IMAGES.lock().finish_swap(owner);
    if recorded {
        OWN_SWAPPED.lock().fill(|sequence| ImageSwappedRecordV2 {
            pid: caller,
            flags: if source.vfork_parent.is_some() {
                SWAPPED_SHARED_V1
            } else {
                0
            },
            old_root: values.old_root,
            old_incarnation: values.old_incarnation,
            new_root: values.new_root,
            new_incarnation: values.new_incarnation,
            sequence,
            network_delegate,
        });
        crate::sched::waitset::signal(server, abi::waitset::WAITSET_EXECUTION_LIFECYCLE);
        crate::sched::wake_pid(server);
    }
    // fill assigns the sequence number. A resumed parent can replace
    // itself on another CPU immediately, so publish the child's record
    // before either form of release. No queue guard crosses the wake.
    if let Some(parent) = source.vfork_parent {
        crate::sched::execution_clone_origin::release_image_parent_exact(parent, caller);
    } else {
        let _ = crate::sched::execution_clone_origin::release_vfork_parent_for_child_v1(caller);
    }
    parked.enter(values.new_root);
    if !crate::arch::aarch64::usermode::context::load_own_swapped_context(caller, tf) {
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    Ok(())
}

fn claim_server_build(caller: u32, args: [u64; 6]) -> Result<isize, isize> {
    require_server(caller)?;
    let [_, id, slot, ticket, output, length] = args;
    if ticket == 0 || output == 0 || length != CLAIM_RECORD_BYTES_V5 as u64 {
        return Err(-EINVAL);
    }
    let (waiter, origin) = connections::image_build_waiter(caller, id, slot, ticket)?;
    let (ids, main_digest, source) = image_build_grant(waiter).ok_or(-EPERM)?;
    if main_digest != origin.main_digest || source != origin.source {
        return Err(-abi::errno::ESTALE);
    }
    copy_claim(output, ids, origin)?;
    let _binding = pin_server(origin)?;
    let mut images = OWN_IMAGES.lock();
    connections::with_image_build_waiter(caller, id, ticket, waiter, || {
        images
            .claim_server(waiter, ticket, origin)
            .map_err(table_errno)
    })?;
    Ok(waiter as isize)
}

fn copy_claim(
    output: u64,
    ids: abi::linux_forward::LinuxAuxIdsV1,
    origin: ServerBuildOriginV1,
) -> Result<(), isize> {
    let claim = ClaimRecordV5 {
        ids,
        boot_len: origin.source.main_bytes.0.len() as u64,
        boot_digest: origin.main_digest,
        boot_entry: origin.source.boot_entry,
        boot_member: origin.source.boot_member,
    };
    io_copy::write_current(
        abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1,
        output,
        &claim.to_bytes(),
    )
}

/// An initial endpoint check protects the user copy. Check the exact ticket
/// and generation again under both locks before changing the staged image.
fn with_server_image<T>(
    caller: u32,
    owner: u32,
    ticket: u64,
    apply: impl FnOnce(&mut Images) -> Result<T, OwnImageErrorV1>,
) -> Result<T, isize> {
    let (_binding, server, generation) = endpoint::lock()?;
    let mut images = OWN_IMAGES.lock();
    if server != caller || !images.is_image_server(owner, ticket, caller, generation) {
        return Err(-EPERM);
    }
    apply(&mut images).map_err(table_errno)
}

fn endorse(caller: u32, args: [u64; 6]) -> Result<isize, isize> {
    require_server(caller)?;
    let [_, owner, input, length, ticket, role] = args;
    let owner = u32::try_from(owner).map_err(|_| -EINVAL)?;
    if input == 0
        || length != IMAGE_ENDORSEMENT_DIGEST_BYTES_V3 as u64
        || ticket == 0
        || role != ROLE_NETWORK_SERVICE_V1
    {
        return Err(-EINVAL);
    }
    let mut bytes = [0; IMAGE_ENDORSEMENT_DIGEST_BYTES_V3];
    io_copy::read_current(
        abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1,
        input,
        &mut bytes,
    )?;
    let digest = Digest256::from_bytes(bytes);
    if digest.is_zero() {
        return Err(-EINVAL);
    }
    with_server_image(caller, owner, ticket, |images| {
        images.endorse(owner, ticket, digest)
    })?;
    Ok(0)
}

fn build_call(
    owner: u32,
    caller_server: Option<u32>,
    ticket: u64,
    args: [u64; 6],
) -> Result<isize, isize> {
    let [op, _, buffer, length, _, _] = args;
    let by = if let Some(caller) = caller_server {
        require_server(caller)?;
        BuilderV1::Server
    } else {
        BuilderV1::Owner
    };
    // Finish staging all input before taking the stage or the live binding.
    let batch;
    let request = if op == OP_APPLY_IMAGE_BATCH_V1 {
        batch = copy_batch(buffer, length)?;
        Build::Apply(decode_batch(&batch, by)?)
    } else {
        Build::Finish(FinishedV1 {
            entry: buffer,
            stack: length,
        })
    };
    let operation = if let Some(caller) = caller_server {
        with_server_image(caller, owner, ticket, |images| {
            images.take_build(owner, by, ticket)
        })?
    } else {
        OWN_IMAGES
            .lock()
            .take_build(owner, by, ticket)
            .map_err(table_errno)?
    };
    build(operation, request, |fd| {
        crate::storage::boot_open::own_image_file_source(owner, fd)
    })
}

enum Build<'a> {
    Apply(ImageBatchViewV1<'a>),
    Finish(FinishedV1),
}

fn copy_batch(address: u64, length: u64) -> Result<Vec<u8>, isize> {
    let length = usize::try_from(length)
        .ok()
        .filter(|length| (1..=MAX_IMAGE_BATCH_BYTES_V1).contains(length))
        .ok_or(-EINVAL)?;
    let mut batch = Vec::new();
    batch.try_reserve_exact(length).map_err(|_| -ENOMEM)?;
    batch.resize(length, 0);
    io_copy::read_current(
        abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1,
        address,
        &mut batch,
    )?;
    Ok(batch)
}

fn decode_batch(batch: &[u8], builder: BuilderV1) -> Result<ImageBatchViewV1<'_>, isize> {
    let view = ImageBatchViewV1::decode(batch).map_err(|_| -EINVAL)?;
    let in_form = |mutation: ImageMutationV1<'_>| match builder {
        BuilderV1::Owner => mutation.in_own_form_v1(),
        BuilderV1::Server => mutation.in_server_form_v1(),
    };
    if !view.mutations().all(in_form) {
        return Err(-EINVAL);
    }
    Ok(view)
}

fn build(
    mut operation: OwnOperationV1<OwnStageV1, BootBuildSourceV1>,
    request: Build<'_>,
    file_source: impl Fn(i32) -> Result<&'static [u8], isize>,
) -> Result<isize, isize> {
    let (result, finished) = match request {
        Build::Apply(view) => {
            let server_origin = operation.server_origin;
            let result = operation.stage.with_staging_batch(|image| {
                let mut target = OwnTargetV1 {
                    image,
                    file_source,
                    server_origin,
                };
                apply_unpublished_image_batch_v1(&mut target, view)
            });
            (result, None)
        }
        Build::Finish(finished) => {
            let site = core::cell::Cell::new(
                abi::image_replacement_observer::PreparationSiteV2::Operation,
            );
            let result = operation
                .stage
                .prepare_leaf_mappings(finished.entry, finished.stack, &site)
                .map_err(|errno| -errno);
            let published = result.is_ok().then_some(finished);
            (result, published)
        }
    };
    let returned = OWN_IMAGES.lock().put_back(operation, finished);
    if let OwnReturnV1::Discarded(stage) = returned {
        drop(stage);
        return Err(-ENOENT);
    }
    result.map(|()| 0)
}

struct OwnTargetV1<'a, F> {
    image: crate::proc::arch::AarchImageStagingBatchV1<'a>,
    file_source: F,
    server_origin: Option<ServerBuildOriginV1>,
}

impl<F> UnpublishedImageMutationTargetV1 for OwnTargetV1<'_, F>
where
    F: Fn(i32) -> Result<&'static [u8], isize>,
{
    type Error = isize;
    fn validate_range(&self, address: u64, byte_len: usize) -> Result<(), isize> {
        use crate::arch::aarch64::paging;
        let end = address.checked_add(byte_len as u64).ok_or(-EINVAL)?;
        if byte_len == 0
            || !paging::is_user_leaf_uva(address & !4095)
            || !paging::is_user_leaf_uva((end - 1) & !4095)
            || (address < paging::BOOTINFO_UVA + 0x20_0000 && paging::BOOTINFO_UVA < end)
        {
            return Err(-EINVAL);
        }
        Ok(())
    }
    fn map_page(&mut self, address: u64, permissions: u32) -> Result<(), isize> {
        self.image
            .stage_page_with_prefix(address, permissions, &[])
            .map_err(|e| -e)
    }
    fn map_prefix(&mut self, address: u64, permissions: u32, bytes: &[u8]) -> Result<(), isize> {
        self.image
            .stage_page_with_prefix(address, permissions, bytes)
            .map_err(|e| -e)
    }
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), isize> {
        self.image.fill(address, bytes).map_err(|e| -e)
    }
    fn map_zero(&mut self, address: u64, len: u64) -> Result<(), isize> {
        if self.server_origin.is_some() {
            return Err(-EINVAL);
        }
        self.image.stage_zero_range(address, len).map_err(|e| -e)
    }
    /// The server selects a range of the executable pinned by its grant.
    fn map_boot(
        &mut self,
        address: u64,
        permissions: u32,
        file_offset: u64,
        len: u64,
    ) -> Result<(), isize> {
        let origin = self.server_origin.ok_or(-EPERM)?;
        let bytes = origin.source.main_bytes.0;
        let range = abi::rootfs::InitialImageFileRangeV1 {
            digest: *origin.main_digest.as_bytes(),
            file_len: bytes.len() as u64,
            file_offset,
            target: address,
            len,
            permissions: u64::from(permissions),
        };
        self.image.stage_file_range(&range, bytes).map_err(|e| -e)
    }
    /// The owner's descriptor of a public boot file. The span is made
    /// present on first touch where the builder can keep it so, and copied
    /// into owned pages elsewhere; either way its bytes are the file's.
    fn map_fd(&mut self, span: OwnFileSpanV1) -> Result<(), isize> {
        if self.server_origin.is_some() {
            return Err(-EINVAL);
        }
        let bytes = (self.file_source)(span.fd)?;
        let start = usize::try_from(span.file_offset).map_err(|_| -EINVAL)?;
        let len = usize::try_from(span.len).map_err(|_| -EINVAL)?;
        let file = bytes
            .get(start..start.checked_add(len).ok_or(-EINVAL)?)
            .ok_or(-EINVAL)?;
        let range = abi::rootfs::InitialImageFileRangeV1 {
            digest: [0; 32],
            file_len: bytes.len() as u64,
            file_offset: span.file_offset,
            target: span.address,
            len: span.len,
            permissions: u64::from(span.permissions),
        };
        match self.image.stage_file_range(&range, bytes) {
            // Outside the window or past its references: copied, bounded.
            Err(errno)
                if (errno == EINVAL || errno == EBUSY)
                    && span.len <= MAX_OWN_MAP_FD_COPY_BYTES_V1 => {}
            Err(errno) if errno == EINVAL || errno == EBUSY => return Err(-EINVAL),
            other => return other.map_err(|e| -e),
        }
        for (index, page) in file.chunks(4096).enumerate() {
            self.image
                .stage_page_with_prefix(
                    span.address + (index as u64) * 4096,
                    span.permissions,
                    page,
                )
                .map_err(|e| -e)?;
        }
        Ok(())
    }
}

pub(crate) fn admit_server_ring(
    caller: u32,
    ticket: u64,
    origin: ServerBuildOriginV1,
) -> Result<(), isize> {
    OWN_IMAGES
        .lock()
        .admit_server_ring(caller, ticket, origin)
        .map_err(table_errno)
}

pub(crate) fn ring_server(
    caller: u32,
    ticket: u64,
    origin: ServerBuildOriginV1,
    record: impl FnOnce() -> Result<(), isize>,
) -> Result<(), isize> {
    let _binding = pin_server(origin)?;
    OWN_IMAGES
        .lock()
        .ring_server(caller, ticket, origin, record)
        .map_err(table_errno)?
}

type PreparedExchange = ImageExchange<Restriction, Grants, NetworkAuthority>;

/// Unpublished image or swap admission uses the current confinement and
/// credential mapping, without resolving any executable name.
fn check_exec_context(pid: u32) -> Result<(), isize> {
    let states = TASKS.lock();
    let state = states.get(&pid).ok_or(-abi::errno::EPERM)?;
    if super::directory_context::confined(state) {
        return Err(-abi::errno::ENOENT);
    }
    state.user_ns.exec_ids(state.creds)?;
    Ok(())
}

/// The auxiliary vector's IDs come from the same thread that owns the image.
pub(crate) fn image_build_grant(pid: u32) -> Option<BuildGrant> {
    let states = TASKS.lock();
    let state = states.get(&pid)?;
    let grant = state.grants.browser_net.candidate()?;
    if !state.permits(grant) {
        return None;
    }
    let creds = state.creds;
    let ids = abi::linux_forward::LinuxAuxIdsV1 {
        uid: creds.uid.real,
        euid: creds.uid.effective,
        gid: creds.gid.real,
        egid: creds.gid.effective,
    };
    Some((ids, grant.resource.main_digest, grant.resource.source))
}

/// The server's main executable must match the immutable content of the live grant.
fn delegate_admitted(
    state: &ResidentTask,
    grant: &connections::NetworkGrant,
    endorsed_image: Option<abi::proof::Digest256>,
) -> bool {
    grant.endorsed(
        state.creds,
        state.user_ns.is_initial(),
        super::directory_context::confined(state),
        grant.resource.main_digest,
        endorsed_image,
    )
}

/// The endorser must be the bound builder, and only its exact executable
/// can promote the caller's grant. The reservation travels intact to the
/// registry, which checks it against the frozen predecessor at the selector.
fn prepare_own_exchange(
    pid: u32,
    source: crate::proc::OwnSwapSourceV1,
    endorsed_image: Option<abi::proof::Digest256>,
) -> Result<PreparedExchange, ImagePrepareError> {
    TASKS.prepare_exchange(
        pid,
        source,
        |state| {
            if super::directory_context::confined(state) {
                return Err(-abi::errno::ENOENT);
            }
            Ok(())
        },
        |state| {
            state
                .grants
                .browser_net
                .prepare_exec(pid, |grant| delegate_admitted(state, grant, endorsed_image))
        },
    )
}

fn apply_attachments(
    state: &mut ResidentTask,
    next_net: NetworkAuthority,
) -> Option<abi::image_replacement::NetworkDelegateAtSwapV2> {
    let delegate = state.grants.browser_net.commit_exec(next_net).map(|grant| {
        abi::image_replacement::NetworkDelegateAtSwapV2 {
            leader: grant.leader,
            boot_entry: grant.resource.source.boot_entry,
            image_digest: grant.resource.main_digest,
        }
    });
    state.grants.initial_unix_service.revoke();
    state.grants.fido_grant.revoke();
    state.restriction.end_ticket();
    delegate
}
