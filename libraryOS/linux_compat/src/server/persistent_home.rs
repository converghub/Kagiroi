//! LinuxCompat is the sole filesystem client of the boot-granted page device.
//!
//! The volume there is `/home` for everybody: the private workspace sees it
//! through a route, and the groups without one through a mount of their own
//! beside the overlay (`for_files`, held by `files::Files`).
use abi::capability::CapToken;

/// The mount's number, and where it is seen.
pub(crate) const HOME: u16 = 1;
pub(super) const PREFIX: &str = "/home";
/// The mount that shows a group its own folder of the same volume
/// (`abi::withheld::own`). Only the groups without a workspace have it.
pub(super) const OWN: u16 = 4;

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod native {
    use super::*;
    use crate::server::shared_backend::SharedBackend;
    use crate::server::vfs_mount::BackendMount;
    use abi::linux_workspace::WorkspaceRequest;
    use abi::storage::{StorageOpcode, persistent_pages as wire, workspace_pages::SharedWindow};
    use core::sync::atomic::{
        AtomicBool, AtomicU8,
        Ordering::{Acquire, Relaxed, Release},
    };
    use kagiroi_vfs::{
        Backend, Error, Timestamp,
        volume::{Page, PageDevice, Volume},
    };
    use spin::Mutex;

    const BASE: usize = 0x0000_0003_2780_0000;
    use super::{HOME, PREFIX};

    /// Open files of the groups without a workspace together.
    const FILES_OPEN: usize = 1024;
    /// What a program changed is on the disk after this long, closed or not.
    const SETTLE_SECONDS: u64 = 1;

    /// How long one page operation may stay unanswered before the channel closes.
    const REPLY_SECONDS: u64 = 10;

    static NEED_ROUTE: AtomicBool = AtomicBool::new(false);

    // This service is not a Linux subject: it reads the counter itself.
    fn ticks() -> u64 {
        let now: u64;
        unsafe {
            core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) now, options(nomem, nostack))
        };
        now
    }

    fn frequency() -> u64 {
        let frequency: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) frequency, options(nomem, nostack))
        };
        frequency.max(1)
    }

    pub(super) fn receive(caps: [CapToken; 2]) -> crate::Result<()> {
        crate::map_caps_slice(
            &caps,
            BASE,
            libos_common::cap::Perm::R | libos_common::cap::Perm::W,
        )?;
        let ctrl = unsafe { &*(BASE as *const wire::Control) };
        let raw = unsafe { &*((BASE + wire::PAGE_BYTES) as *const [AtomicU8; wire::PAGE_BYTES]) };
        let mut state = STATE.lock();
        if state.device.is_some() || state.volume.is_some() || state.failed {
            return Err(libos_common::Error::PermissionDenied);
        }
        state.device = Some(Device {
            ctrl,
            data: raw,
            sequence: 0,
            pages: 0,
        });
        NEED_ROUTE.store(true, Release);
        Ok(())
    }

    struct Device {
        ctrl: &'static wire::Control,
        data: &'static [AtomicU8; wire::PAGE_BYTES],
        sequence: u64,
        pages: u32,
    }

    impl Device {
        fn call(
            &mut self,
            op: StorageOpcode,
            page: u32,
            input: Option<&Page>,
            out: Option<&mut Page>,
        ) -> kagiroi_vfs::Result<()> {
            if page >= self.pages || self.ctrl.state.load(Acquire) != wire::IDLE {
                return Err(Error::Io);
            }
            let sequence = self.sequence.checked_add(1).ok_or(Error::Io)?;
            let deadline = ticks().saturating_add(frequency().saturating_mul(REPLY_SECONDS));
            let window = SharedWindow::Bytes(self.data);
            if let Some(bytes) = input {
                window.store(0, bytes).ok_or(Error::Io)?;
            }
            self.ctrl.page.store(page, Relaxed);
            self.ctrl.operation.store(op as u32, Relaxed);
            self.ctrl.sequence.store(sequence, Relaxed);
            self.ctrl
                .state
                .compare_exchange(wire::IDLE, wire::REQUEST, Release, Relaxed)
                .map_err(|_| Error::Io)?;
            self.sequence = sequence;
            let mut target = libos_common::spawn_policy::STORAGEOS_PID;
            loop {
                match self.ctrl.state.load(Acquire) {
                    wire::REPLY if self.ctrl.sequence.load(Relaxed) == sequence => break,
                    wire::REQUEST => {}
                    _ => return Err(Error::Io),
                }
                if ticks() >= deadline {
                    self.ctrl.state.store(wire::CLOSED, Release);
                    return Err(Error::Io);
                }
                let rc = unsafe {
                    crate::arch::kagiroi_exo_syscall2(
                        abi::syscall::SYS_EXO_YIELD_TO,
                        target as usize,
                        0,
                    )
                };
                target = if rc == -abi::errno::EAGAIN && target != 0 {
                    0
                } else {
                    libos_common::spawn_policy::STORAGEOS_PID
                };
            }
            let result = self.ctrl.result.load(Relaxed);
            if result == 0
                && let Some(out) = out
            {
                window.load(0, out).ok_or(Error::Io)?;
            }
            self.ctrl
                .state
                .compare_exchange(wire::REPLY, wire::IDLE, Release, Relaxed)
                .map_err(|_| Error::Io)?;
            if result == 0 { Ok(()) } else { Err(Error::Io) }
        }
    }
    impl PageDevice for Device {
        fn pages(&self) -> u32 {
            self.pages
        }
        fn read(&mut self, n: u32, out: &mut Page) -> kagiroi_vfs::Result<()> {
            self.call(StorageOpcode::Read, n, None, Some(out))
        }
        fn write(&mut self, n: u32, data: &Page) -> kagiroi_vfs::Result<()> {
            self.call(StorageOpcode::Write, n, Some(data), None)
        }
        fn flush(&mut self) -> kagiroi_vfs::Result<()> {
            self.call(StorageOpcode::Flush, 0, None, None)
        }
    }

    struct State {
        device: Option<Device>,
        volume: Option<SharedBackend>,
        mount: Option<BackendMount>,
        failed: bool,
        /// The device answers: names below the prefix are the volume's.
        served: bool,
        settled: u64,
    }
    static STATE: Mutex<State> = Mutex::new(State {
        device: None,
        volume: None,
        mount: None,
        failed: false,
        served: false,
        settled: 0,
    });

    impl State {
        /// The volume, read from the device at its first use.
        fn volume(&mut self) -> Result<SharedBackend, isize> {
            if let Some(volume) = &self.volume {
                return Ok(volume.clone());
            }
            if self.failed {
                return Err(-abi::errno::EIO);
            }
            let device = self.device.as_ref().ok_or(-abi::errno::ENODEV)?;
            if device.ctrl.state.load(Acquire) != wire::IDLE {
                return Err(-abi::errno::EAGAIN);
            }
            let mut device = self.device.take().ok_or(-abi::errno::ENODEV)?;
            device.pages = device.ctrl.pages.load(Relaxed);
            let volume = Volume::mount(device).map_err(|_| {
                self.failed = true;
                -abi::errno::EIO
            })?;
            let volume = SharedBackend::new(alloc::boxed::Box::new(volume));
            self.volume = Some(volume.clone());
            Ok(volume)
        }
    }

    /// Wall-clock time of the boot plus the counter since then.
    fn clock() -> Timestamp {
        let base = unsafe {
            crate::arch::kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_BOOT_WALLCLOCK_BASE_V1,
                0,
                0,
                0,
                0,
                0,
                0,
            )
        };
        let (ticks, frequency) = (ticks(), frequency());
        let since_boot = (ticks / frequency)
            .saturating_mul(1_000_000_000)
            .saturating_add((ticks % frequency).saturating_mul(1_000_000_000) / frequency);
        let ns = (base.max(0) as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(since_boot);
        Timestamp(i64::try_from(ns).unwrap_or(i64::MAX))
    }

    pub(crate) fn register_if_ready() {
        if !NEED_ROUTE.load(Relaxed) {
            return;
        }
        let mut state = STATE.lock();
        let Some(device) = state.device.as_ref() else {
            return;
        };
        let status = device.ctrl.state.load(Acquire);
        if status == wire::CLOSED {
            NEED_ROUTE.store(false, Release);
        } else if status == wire::IDLE
            && crate::workspace_client::register_mount_route(HOME, PREFIX.as_bytes()) == 0
        {
            state.served = true;
            NEED_ROUTE.store(false, Release);
        }
    }

    /// The mounts of the volume for the groups without a workspace, whole and
    /// of a program's own folder; `None` when this machine has no disk for it.
    pub(crate) fn for_files(
        identity: abi::linux_workspace::WorkspaceIdentity,
    ) -> Result<Option<[BackendMount; 2]>, isize> {
        let mut state = STATE.lock();
        if !state.served {
            return match NEED_ROUTE.load(Acquire) {
                // Not known yet: nothing is kept in memory meanwhile, where it
                // would be lost.
                true => Err(-abi::errno::EAGAIN),
                false => Ok(None),
            };
        }
        super::mounts(identity, state.volume()?, clock, FILES_OPEN).map(Some)
    }

    /// Closing a changed file commits it; this commits what else changed.
    /// Costs nothing when nothing did.
    pub(crate) fn settle() {
        let mut state = STATE.lock();
        let now = ticks();
        if now.wrapping_sub(state.settled) < frequency().saturating_mul(SETTLE_SECONDS) {
            return;
        }
        state.settled = now;
        if let Some(volume) = &mut state.volume {
            volume.settle(clock());
            // A volume that failed says so to the next request.
            let _ = volume.sync();
        }
    }

    /// `veiled`: the group does not see the programs' own folders.
    pub(crate) fn dispatch(
        request: WorkspaceRequest<'_>,
        out: &mut [u8],
        veiled: bool,
    ) -> Result<i64, isize> {
        let mut state = STATE.lock();
        let scope = request.header.workspace;
        if state.mount.is_none() {
            let volume = state.volume()?;
            let backend = alloc::boxed::Box::new(volume.clone());
            let mount = BackendMount::new(scope, HOME, PREFIX, backend, clock, 256)?;
            state.mount = Some(mount.telling(&volume));
        }
        let mount = state.mount.as_mut().ok_or(-abi::errno::EIO)?;
        mount.change_workspace(scope)?;
        mount.veiled = veiled;
        let value = mount.dispatch(request, out);
        mount.veiled = false;
        value
    }

    /// A direct request on a bound home description (stage 5b-5): the same
    /// mount operation as its projection, served only for the home's current
    /// workspace generation. It never changes the generation (only the
    /// Kernel's projection of the live workspace does), so a request of an
    /// ended generation cannot retire the live one's descriptions.
    pub(crate) fn dispatch_bound(
        request: WorkspaceRequest<'_>,
        out: &mut [u8],
    ) -> Result<i64, isize> {
        let mut state = STATE.lock();
        let mount = state.mount.as_mut().ok_or(-abi::errno::ESTALE)?;
        if mount.identity() != request.header.workspace {
            return Err(-abi::errno::ESTALE);
        }
        mount.dispatch(request, out)
    }

    /// The home description `token` as the home holds it (stage 5b-5): its
    /// workspace generation and access mode.
    pub(crate) fn held(
        token: u64,
    ) -> Result<(abi::linux_workspace::WorkspaceIdentity, u32), isize> {
        let state = STATE.lock();
        let mount = state.mount.as_ref().ok_or(-abi::errno::ENODEV)?;
        Ok((mount.identity(), mount.access_mode(token)?))
    }

    pub(super) fn release(token: u64) -> Result<(), isize> {
        let mut state = STATE.lock();
        state
            .mount
            .as_mut()
            .ok_or(-abi::errno::ENODEV)?
            .release(token)
    }
}

/// The volume as `/home`, and as the one folder of a program ([`OWN`]).
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(super) fn mounts(
    identity: abi::linux_workspace::WorkspaceIdentity,
    volume: super::shared_backend::SharedBackend,
    clock: fn() -> kagiroi_vfs::Timestamp,
    max_open: usize,
) -> Result<[super::vfs_mount::BackendMount; 2], isize> {
    let mount = |number, prefix| {
        let backend = alloc::boxed::Box::new(volume.clone());
        super::vfs_mount::BackendMount::new(identity, number, prefix, backend, clock, max_open)
            .map(|mount| mount.lending(volume.clone()))
    };
    let own = mount(OWN, abi::withheld::OWN_FOLDERS)?.of_folders(HOME);
    Ok([mount(HOME, PREFIX)?, own])
}

pub(crate) fn receive(caps: [CapToken; 2]) -> crate::Result<()> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        native::receive(caps)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = caps;
        Err(libos_common::Error::NotFound)
    }
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) use native::{dispatch, dispatch_bound, for_files, held, register_if_ready, settle};

/// Close a home description whose last Kernel descriptor was closed.
pub(crate) fn release(token: u64) -> Result<(), isize> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        native::release(token)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = token;
        Err(-abi::errno::ENODEV)
    }
}

/// Mount numbers are carried by directory and file tokens already admitted
/// for the caller. Operations spanning mounts fail before either backend runs.
pub(super) fn selected_mount(
    op: abi::linux_workspace::WorkspaceOperation,
    header: &abi::linux_workspace::WorkspaceRequestHeader,
) -> Result<u16, isize> {
    use abi::{linux_workspace::WorkspaceOperation as Op, vfs_mount::mount_of_token};
    let mount = mount_of_token(header.handle).max(mount_of_token(header.directory));
    let other = match op {
        Op::Rename | Op::Link => mount_of_token(header.other_directory),
        Op::CopyRange => mount_of_token(header.offset),
        _ => mount,
    };
    if mount != other {
        return Err(-super::vfs_mount::EXDEV);
    }
    Ok(mount)
}
