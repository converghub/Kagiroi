//! LinuxCompat builds the unpublished image for a live browser candidate.
//! The Kernel binds the build ticket to the connection's waiting thread and
//! supplies its credentials. The loader reads the exact public executable
//! into that image. Only the network-service invocation earns an endorsement
//! of its executable. The Kernel compares it with the candidate's grant at
//! the swap.

use super::direct_read::Pages;
use super::stat_owner::WorkspaceOwner;
use crate::workspace_client::{ImageBuildInput, ImageBuilder};
use abi::compat_connection::{self as ring, ImageBuildRequestV1};
use abi::linux_workspace::WorkspaceIdentity;
use alloc::vec::Vec;

use abi::image_replacement as image;

static BUILDER: spin::Mutex<Option<ImageBuilder>> = spin::Mutex::new(None);

pub(crate) struct CompletedImageSwap(image::ImageSwappedRecordV2);

impl CompletedImageSwap {
    pub(crate) fn consume(self) -> image::ImageSwappedRecordV2 {
        self.0
    }
}

/// The oldest completed swap for LinuxCompat's lifecycle ledger.
pub(crate) fn take_swapped() -> Result<Option<CompletedImageSwap>, ()> {
    let mut bytes = [0u8; image::IMAGE_SWAPPED_RECORD_BYTES_V2];
    let rc = operation(
        image::OP_TAKE_SWAPPED_V2,
        [0, bytes.as_mut_ptr() as usize, bytes.len(), 0, 0],
    );
    match rc {
        1 => image::ImageSwappedRecordV2::decode(&bytes)
            .map(CompletedImageSwap)
            .map(Some)
            .map_err(|_| ()),
        0 => Ok(None),
        _ => Err(()),
    }
}

pub(crate) fn install(builder: ImageBuilder) {
    *BUILDER.lock() = Some(builder);
}

/// Serve only the exec event described by the Kernel, without learning its
/// window as a file connection or publishing any filesystem state to it.
pub(super) fn serve_ring(server: u32, event: &ring::EventV1, info: &ring::ConnectInfoV1) {
    if event.kind != ring::EVENT_RUNG_V1
        || event.operation != ring::FILES_OP_IMAGE_BUILD_V1
        || event.slot != 0
        || event.reference == 0
        || info.connection != event.connection
        || info.server_window == 0
        || info.pages != ring::RING_PAGES_V1 as u64
        || info.root_pid != server
        || info.fs_namespace != abi::namespace::NAMESPACE_ROOT
        || info.workspace == 0
    {
        return;
    }
    // SAFETY: the bound server just described its own live window through
    // the Kernel. Its next poll is the only operation that can unmap it.
    let pages = unsafe { Pages::at(info.server_window as usize) };
    let request = pages.request(0);
    if request.seq != event.reference
        || request.op != event.operation
        || request.reference | request.offset | request.arg != 0
    {
        return;
    }
    let Some(length) = ring::ring_length_v1(request.length) else {
        return;
    };
    let mut frame = Vec::new();
    if frame.try_reserve_exact(length).is_err() {
        return;
    }
    frame.resize(length, 0);
    pages.input(0, &mut frame);
    let workspace = WorkspaceIdentity {
        root_pid: info.root_pid,
        fs_namespace: info.fs_namespace,
        generation: info.workspace,
    };
    let owner = WorkspaceOwner {
        uid: info.owner_uid,
        gid: info.owner_gid,
    };
    let builder = *BUILDER.lock();
    let result = serve_with(
        (workspace, owner),
        &frame,
        builder,
        |ticket| {
            if ticket != event.reference {
                return Err(-abi::errno::EPERM);
            }
            claim((event.connection, 0), ticket)
        },
        endorse,
    );
    pages.respond(0, event.operation, event.reference, result, &[]);
}

fn operation(op: u64, args: [usize; 5]) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        crate::arch::kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1,
            op as usize,
            args[0],
            args[1],
            args[2],
            args[3],
            args[4],
        )
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (op, args);
        -abi::errno::ENOSYS
    }
}

fn claim(
    (connection, slot): (u64, usize),
    ticket: u64,
) -> Result<(u32, image::ClaimRecordV5), isize> {
    let mut record = [0; image::CLAIM_RECORD_BYTES_V5];
    let rc = operation(
        image::OP_CLAIM_SERVER_BUILD_V5,
        [
            connection as usize,
            slot,
            ticket as usize,
            record.as_mut_ptr() as usize,
            record.len(),
        ],
    );
    if rc < 0 {
        return Err(rc);
    }
    let owner = u32::try_from(rc)
        .ok()
        .filter(|pid| abi::proc::exact_pid_identity_is_valid_v1(*pid))
        .ok_or(-abi::errno::EIO)?;
    Ok((
        owner,
        image::ClaimRecordV5::from_bytes(&record).ok_or(-abi::errno::EIO)?,
    ))
}

fn endorse(owner: u32, ticket: u64, digest: abi::proof::Digest256) -> isize {
    operation(
        image::OP_ENDORSE_IMAGE_V3,
        [
            owner as usize,
            digest.0.as_ptr() as usize,
            digest.0.len(),
            ticket as usize,
            image::ROLE_NETWORK_SERVICE_V1 as usize,
        ],
    )
}

fn serve_with(
    (workspace, stamped): (WorkspaceIdentity, WorkspaceOwner),
    frame: &[u8],
    builder: Option<ImageBuilder>,
    claim: impl FnOnce(u64) -> Result<(u32, image::ClaimRecordV5), isize>,
    endorse: impl FnOnce(u32, u64, abi::proof::Digest256) -> isize,
) -> i64 {
    let errno = |e: isize| -(e as i64);
    let Some(builder) = builder else {
        return errno(abi::errno::ENOSYS);
    };
    let Some(request) = ImageBuildRequestV1::parse(frame) else {
        return errno(abi::errno::EINVAL);
    };
    if workspace.fs_namespace == abi::namespace::NAMESPACE_UNBOUND {
        return errno(abi::errno::EACCES);
    }
    let Ok(path) = core::str::from_utf8(request.path) else {
        return errno(abi::errno::EINVAL);
    };
    let mut strings = Vec::new();
    if strings
        .try_reserve_exact(request.argc() + request.envc())
        .is_err()
    {
        return errno(abi::errno::ENOMEM);
    }
    for string in request.strings() {
        let Ok(string) = core::str::from_utf8(string) else {
            return errno(abi::errno::EINVAL);
        };
        strings.push(string);
    }
    let (argv, env) = strings.split_at(request.argc());
    if (stamped.uid, stamped.gid) == (0, 0)
        || !crate::network_service::network_service_invocation(
            path,
            argv.get(1..).unwrap_or(&[]).iter().map(|s| s.as_bytes()),
            env.iter().map(|s| s.as_bytes()),
        )
    {
        return errno(abi::errno::EACCES);
    }
    let (owner, claim) = match claim(request.ticket) {
        Ok(subject) => subject,
        Err(rc) => return rc as i64,
    };
    if [claim.ids.euid, claim.ids.egid] != [stamped.uid, stamped.gid] {
        return errno(abi::errno::EACCES);
    }
    let input = ImageBuildInput {
        owner,
        ticket: request.ticket,
        path,
        argv,
        env,
        claim,
    };
    let digest = match builder(&input) {
        Ok(digest) => digest,
        Err(e) if (1..4096).contains(&e) => return errno(e as isize),
        Err(_) => return errno(abi::errno::EIO),
    };
    // A finished image that cannot take the endorsement (its owner discarded
    // it meanwhile) is not answered as built: the caller builds its own.
    match endorse(input.owner, input.ticket, digest) {
        0 => ring::IMAGE_BUILD_ENDORSED_V1,
        rc if rc < 0 => rc as i64,
        _ => errno(abi::errno::EIO),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use alloc::vec;
    use core::sync::atomic::{AtomicU32, Ordering};

    const WS: WorkspaceIdentity = WorkspaceIdentity {
        root_pid: 4103,
        fs_namespace: 3,
        generation: 9,
    };
    const BROWSER: WorkspaceOwner = WorkspaceOwner {
        uid: 1000,
        gid: 1000,
    };
    const OWNER: u32 = 4114;
    const TICKET: u64 = 7;

    fn subject(ticket: u64) -> Result<(u32, image::ClaimRecordV5), isize> {
        assert_eq!(ticket, TICKET);
        Ok((
            OWNER,
            image::ClaimRecordV5 {
                ids: abi::linux_forward::LinuxAuxIdsV1 {
                    uid: 1000,
                    euid: 1000,
                    gid: 1000,
                    egid: 1000,
                },
                boot_len: 8192,
                boot_digest: MAIN_DIGEST,
                boot_entry: 1,
                boot_member: 7,
            },
        ))
    }
    const EXE: &str = libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH;
    const NETWORK: [&str; 4] = [
        "chromium",
        "--type=utility",
        "--utility-sub-type=network.mojom.NetworkService",
        "--service-sandbox-type=none",
    ];

    pub(in crate::server) fn frame(ticket: u64, path: &str, argv: &[&str]) -> Vec<u8> {
        let env = ["HOME=/tmp/dawn"];
        let strings: usize = argv.iter().chain(&env).map(|s| s.len() + 1).sum();
        let mut out = vec![0u8; ring::image_build_bytes_v1(path.len(), strings)];
        let mut at = ring::image_build_head_v1(
            &mut out,
            ticket,
            path.as_bytes(),
            argv.len() as u32,
            env.len() as u32,
        )
        .unwrap();
        for s in argv.iter().chain(&env) {
            out[at..at + s.len()].copy_from_slice(s.as_bytes());
            at += s.len() + 1;
        }
        out
    }

    static BUILT: AtomicU32 = AtomicU32::new(0);

    const MAIN_DIGEST: abi::proof::Digest256 = abi::proof::Digest256::from_bytes([0xb4; 32]);

    fn builds(input: &ImageBuildInput<'_>) -> Result<abi::proof::Digest256, i32> {
        assert_eq!(input.ticket, TICKET);
        assert_eq!(input.claim, subject(TICKET).unwrap().1);
        assert_eq!((input.path, input.env), (EXE, &["HOME=/tmp/dawn"][..]));
        BUILT.store(input.owner, Ordering::Relaxed);
        Ok(MAIN_DIGEST)
    }

    fn refuses(_: &ImageBuildInput<'_>) -> Result<abi::proof::Digest256, i32> {
        Err(abi::errno::ENOEXEC as i32)
    }

    fn fails(_: &ImageBuildInput<'_>) -> Result<abi::proof::Digest256, i32> {
        panic!("built")
    }

    const BUILDS: Option<ImageBuilder> = Some(builds);
    const REFUSES: Option<ImageBuilder> = Some(refuses);
    const FAILS: Option<ImageBuilder> = Some(fails);

    #[test]
    fn only_the_network_service_of_restricted_credentials_is_endorsed() {
        let endorsed = core::cell::Cell::new(0);
        let endorse = |owner, ticket, digest| {
            assert_eq!((ticket, digest), (TICKET, MAIN_DIGEST));
            endorsed.set(owner);
            0
        };
        let network = frame(TICKET, EXE, &NETWORK);
        assert_eq!(
            serve_with((WS, BROWSER), &network, BUILDS, subject, endorse),
            ring::IMAGE_BUILD_ENDORSED_V1
        );
        assert_eq!(
            (BUILT.load(Ordering::Relaxed), endorsed.get()),
            (OWNER, OWNER)
        );

        let zygote = frame(TICKET, EXE, &["chromium", "--type=zygote"]);
        let never = |_, _, _| -> isize { panic!("endorsed") };
        let eacces = -(abi::errno::EACCES as i64);
        assert_eq!(
            serve_with((WS, BROWSER), &zygote, FAILS, subject, never),
            eacces
        );
        let root = WorkspaceOwner { uid: 0, gid: 0 };
        assert_eq!(
            serve_with((WS, root), &network, FAILS, subject, never),
            eacces
        );
        let gone = |_, _, _| -abi::errno::ENOENT;
        assert_eq!(
            serve_with((WS, BROWSER), &network, BUILDS, subject, gone),
            -(abi::errno::ENOENT as i64)
        );
    }

    #[test]
    fn building_needs_a_kernel_confirmed_waiter_and_its_credentials() {
        let never = |_, _, _| -> isize { panic!("endorsed") };
        let eacces = -(abi::errno::EACCES as i64);
        let network = frame(TICKET, EXE, &NETWORK);
        let stale = |_| Err(-abi::errno::ESTALE);
        assert_eq!(
            serve_with((WS, BROWSER), &network, FAILS, stale, never),
            -(abi::errno::ESTALE as i64)
        );
        let changed = WorkspaceOwner { uid: 0, ..BROWSER };
        assert_eq!(
            serve_with((WS, changed), &network, FAILS, subject, never),
            eacces
        );
        let unbound = WorkspaceIdentity {
            fs_namespace: abi::namespace::NAMESPACE_UNBOUND,
            ..WS
        };
        assert_eq!(
            serve_with((unbound, BROWSER), &network, FAILS, subject, never),
            eacces
        );
        assert_eq!(
            serve_with((WS, BROWSER), &network[..40], FAILS, subject, never),
            -(abi::errno::EINVAL as i64)
        );
        assert_eq!(
            serve_with((WS, BROWSER), &network, None, subject, never),
            -(abi::errno::ENOSYS as i64)
        );
        assert_eq!(
            serve_with((WS, BROWSER), &network, REFUSES, subject, never),
            -(abi::errno::ENOEXEC as i64)
        );
    }
}
