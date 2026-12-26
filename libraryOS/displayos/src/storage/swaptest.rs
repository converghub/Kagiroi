use crate::drivers::framebuffer;
use crate::namespace_registry;
use crate::orchestrator;
use crate::storage_bootstrap::{storage_bootstrap_flag, storage_bootstrap_request};
use crate::{LibOsFlavor, ramfs};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering as AtomicOrdering};
use kagiroi_compat_rt::storage_client;
use libos_common::Error;
use libos_common::fs::{FileSystem, O_CREATE, O_READ, O_TRUNC, O_WRITE};
use libos_common::task::WaitSet;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StorageSwapTestMode {
    RamFs = 0,
    StorageOs = 1,
}

impl StorageSwapTestMode {
    pub(crate) fn from_u8(value: u8) -> Self {
        match value {
            1 => StorageSwapTestMode::StorageOs,
            _ => StorageSwapTestMode::RamFs,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            StorageSwapTestMode::RamFs => "ramfs",
            StorageSwapTestMode::StorageOs => "storageos",
        }
    }
}

pub(crate) static STORAGE_SWAPTEST_PENDING: AtomicBool = AtomicBool::new(false);
static STORAGE_SWAPTEST_MODE: AtomicU8 = AtomicU8::new(StorageSwapTestMode::StorageOs as u8);

pub(crate) fn storage_swaptest_mode_current() -> StorageSwapTestMode {
    StorageSwapTestMode::from_u8(STORAGE_SWAPTEST_MODE.load(AtomicOrdering::SeqCst))
}

pub(crate) fn storage_swaptest_mode_set(mode: StorageSwapTestMode) {
    STORAGE_SWAPTEST_MODE.store(mode as u8, AtomicOrdering::SeqCst);
}

pub(crate) fn schedule_storage_swaptest(mode: StorageSwapTestMode) {
    crate::serial_println!("[SHELL] swaptest scheduled mode={}", mode.label());
    storage_swaptest_mode_set(mode);
    STORAGE_SWAPTEST_PENDING.store(true, AtomicOrdering::SeqCst);
    let prev = storage_bootstrap_request("swaptest_schedule");
    crate::serial_println!(
        "[FSDBG] swaptest schedule pending flag set prev_pending={}",
        prev as u8
    );
}

pub(crate) fn storage_swaptest_can_execute() -> bool {
    let bootstrap_busy = storage_bootstrap_flag();
    let ns_ready = namespace_registry::contains_flavor(LibOsFlavor::Storage);
    if bootstrap_busy {
        crate::serial_println!("[SHELL] swaptest wait: bootstrap pending");
    }
    if !ns_ready {
        crate::serial_println!("[SHELL] swaptest wait: storage namespace missing");
    }
    if !bootstrap_busy && ns_ready {
        crate::serial_println!("[SHELL] swaptest ready");
        true
    } else {
        false
    }
}

fn run_storage_swap_test_ramfs() -> bool {
    framebuffer::write_str("[storage] swap test (ramfs) start\n");
    crate::serial_println!("[FS] storage swap ramfs start");
    let mut pattern = [0u8; crate::swap::PAGE_SIZE];
    for (idx, byte) in pattern.iter_mut().enumerate() {
        *byte = idx as u8 ^ 0x5A;
    }
    const FILE_NAME: &str = "/swap-test.bin";
    let fs = ramfs();
    let mut result_ok = false;

    let write_fd = match fs.open(FILE_NAME, O_CREATE | O_TRUNC | O_WRITE) {
        Ok(fd) => fd,
        Err(err) => {
            framebuffer::write_str("[storage] swap open(write) failed\n");
            crate::serial_println!("[FS] storage swap open write err={:?}", err);
            return false;
        }
    };

    let mut written = 0usize;
    while written < pattern.len() {
        match fs.write(write_fd, &pattern[written..]) {
            Ok(bytes) if bytes > 0 => written += bytes,
            Ok(_) => {
                framebuffer::write_str("[storage] swap write stalled\n");
                crate::serial_println!("[FS] storage swap write stalled at={}", written);
                break;
            }
            Err(err) => {
                framebuffer::write_str("[storage] swap write failed\n");
                crate::serial_println!("[FS] storage swap write err={:?}", err);
                break;
            }
        }
    }

    let _ = fs.close(write_fd);

    if written == pattern.len() {
        let read_fd = match fs.open(FILE_NAME, O_READ) {
            Ok(fd) => fd,
            Err(err) => {
                framebuffer::write_str("[storage] swap read open failed\n");
                crate::serial_println!("[FS] storage swap read open err={:?}", err);
                return false;
            }
        };

        let mut read_buf = [0u8; crate::swap::PAGE_SIZE];
        let mut read_total = 0usize;
        while read_total < read_buf.len() {
            match fs.read(read_fd, &mut read_buf[read_total..pattern.len()]) {
                Ok(bytes) if bytes > 0 => read_total += bytes,
                Ok(_) => break,
                Err(err) => {
                    framebuffer::write_str("[storage] swap read failed\n");
                    crate::serial_println!("[FS] storage swap read err={:?}", err);
                    read_total = 0;
                    break;
                }
            }
        }
        let _ = fs.close(read_fd);

        if read_total == pattern.len() {
            if read_buf[..pattern.len()] == pattern {
                framebuffer::write_str("[storage] swap test ok\n");
                crate::serial_println!("[FS] storage swap ramfs verify ok bytes={}", read_total);
                result_ok = true;
            } else {
                framebuffer::write_str("[storage] swap data mismatch\n");
                crate::serial_println!("[FS] storage swap ramfs data mismatch len={}", read_total);
            }
        }
    }

    if !result_ok {
        // keep file for inspection but note failure
        crate::serial_println!("[FS] storage swap ramfs test incomplete");
    }

    result_ok
}

fn run_storage_swap_test_storageos() -> bool {
    framebuffer::write_str("[storage] swap test (storageOS) start\n");
    crate::serial_println!("[FS] storage swap storageos start");
    const PFN_TEST: u32 = 0x0010_0000;
    let token = crate::swap::reserve_token();
    let mut pattern = [0u8; crate::swap::PAGE_SIZE];
    for (idx, byte) in pattern.iter_mut().enumerate() {
        *byte = idx as u8 ^ 0x5A;
    }
    let mut result_ok = false;
    storage_client::wait_guard_stats_log("swaptest-pre-write");

    crate::serial_println!(
        "[FS] storage swap storageos issue write token=0x{:016x} pfn=0x{:x}",
        token,
        PFN_TEST
    );
    match crate::swap::write_page(token, &pattern, true, PFN_TEST) {
        Ok(offset) => {
            crate::serial_println!(
                "[FS] storage swap storageos write ok token=0x{:016x} offset=0x{:x}",
                token,
                offset
            );
            storage_client::wait_guard_stats_log("swaptest-post-write");
        }
        Err(err) => {
            framebuffer::write_str("[storage] swap write failed\n");
            crate::serial_println!(
                "[FS] storage swap storageos write err token=0x{:016x} err={:?}",
                token,
                err
            );
            return false;
        }
    }

    crate::serial_println!("[FS] storage swap storageos read token=0x{:016x}", token);
    crate::serial_println!(
        "[FSDBG] storage swap storageos waiting for read token=0x{:016x}",
        token
    );
    const STORAGE_SWAP_READ_WAIT_LIMIT: usize = 4096;
    let mut read_attempts = 0usize;
    let buf = loop {
        crate::serial_println!(
            "[FSDBG] storage swap storageos read attempt={} token=0x{:016x}",
            read_attempts + 1,
            token
        );
        storage_client::wait_guard_stats_log("swaptest-read-attempt");
        match crate::swap::read_page(token) {
            Ok(buf) => {
                crate::serial_println!(
                    "[FSDBG] storage swap storageos read ok attempt={} len={}",
                    read_attempts + 1,
                    buf.len()
                );
                break buf;
            }
            Err(Error::WouldBlock) => {
                crate::serial_println!(
                    "[FSDBG] storage swap storageos read would-block token=0x{:016x} attempt={}",
                    token,
                    read_attempts + 1
                );
                storage_client::resume_dispatch();
                kagiroi_rt::wait::wait_nohang(WaitSet::IPC_STOR | WaitSet::TIMER0);
                read_attempts += 1;
                if read_attempts >= STORAGE_SWAP_READ_WAIT_LIMIT {
                    framebuffer::write_str("[storage] swap read timeout\n");
                    crate::serial_println!(
                        "[FS] storage swap storageos read timeout token=0x{:016x}",
                        token
                    );
                    return false;
                }
            }
            Err(err) => {
                framebuffer::write_str("[storage] swap read failed\n");
                crate::serial_println!(
                    "[FS] storage swap storageos read err token=0x{:016x} err={:?}",
                    token,
                    err
                );
                return false;
            }
        }
    };
    if buf.len() < pattern.len() {
        framebuffer::write_str("[storage] swap read truncated\n");
        crate::serial_println!(
            "[FS] storage swap storageos read truncated len={} expected={}",
            buf.len(),
            pattern.len()
        );
    } else if buf[..pattern.len()] == pattern {
        framebuffer::write_str("[storage] swap test ok\n");
        crate::serial_println!(
            "[FS] storage swap storageos verify ok bytes={}",
            pattern.len()
        );
        result_ok = true;
    } else {
        framebuffer::write_str("[storage] swap data mismatch\n");
        crate::serial_println!(
            "[FS] storage swap storageos data mismatch len={}",
            pattern.len()
        );
    }

    if !result_ok {
        crate::serial_println!("[FS] storage swap storageos test incomplete");
    }

    crate::serial_println!(
        "[FS] storage swap storageos done token=0x{:016x} result={}",
        token,
        result_ok
    );

    result_ok
}

pub(crate) fn storage_cmd_swap_test(mode: StorageSwapTestMode) -> bool {
    if !storage_swaptest_can_execute() {
        framebuffer::write_str("[storage] waiting for StorageOS (swap test queued)\n");
        schedule_storage_swaptest(mode);
        return true;
    }

    STORAGE_SWAPTEST_PENDING.store(false, AtomicOrdering::SeqCst);
    storage_swaptest_mode_set(mode);
    let (drained, next_seq) = storage_completion_cache_reap("swaptest-pre", 16);
    if drained > 0 {
        if let Some(seq) = next_seq {
            crate::serial_println!(
                "[FSDBG] storage swaptest drain label=swaptest-pre drained={} next_seq=0x{:016x}",
                drained,
                seq
            );
        } else {
            crate::serial_println!(
                "[FSDBG] storage swaptest drain label=swaptest-pre drained={} cache_empty",
                drained
            );
        }
    }
    storage_client::wait_guard_stats_log("swaptest-pre-phase");
    crate::serial_println!("[SHELL] swaptest start mode={}", mode.label());
    crate::serial_println!("[SHELL] swaptest executing mode={}", mode.label());
    let success = match mode {
        StorageSwapTestMode::RamFs => run_storage_swap_test_ramfs(),
        StorageSwapTestMode::StorageOs => run_storage_swap_test_storageos(),
    };
    crate::serial_println!(
        "[SHELL] swaptest complete mode={} success={}",
        mode.label(),
        success
    );
    if success {
        orchestrator::record_swaptest_complete("swaptest_complete");
    } else {
        orchestrator::record_failure(
            "swaptest_failed",
            crate::orchestrator::FailureStage::Swaptest,
        );
    }
    let (post_drained, post_next_seq) = storage_completion_cache_reap("swaptest-post", 64);
    if post_drained > 0 {
        if let Some(seq) = post_next_seq {
            crate::serial_println!(
                "[FSDBG] storage swaptest drain label=swaptest-post drained={} next_seq=0x{:016x}",
                post_drained,
                seq
            );
        } else {
            crate::serial_println!(
                "[FSDBG] storage swaptest drain label=swaptest-post drained={} cache_empty",
                post_drained
            );
        }
    }
    storage_run_waitguard_sequence("swaptest", 4);
    storage_client::wait_guard_stats_log("swaptest-post");
    storage_client::wait_guard_stats_log("swaptest-post-cli");
    storage_client::wait_resume_slot_snapshot_log("swaptest-post-cli");
    success
}

fn storage_completion_cache_reap(label: &str, max_iters: usize) -> (usize, Option<u64>) {
    let mut drained = 0usize;
    for idx in 0..max_iters {
        let Some(seq) = crate::runtime::tasks::storage_completion_cache_peek_seq() else {
            break;
        };
        if seq == 0 {
            break;
        }
        crate::serial_println!(
            "[FSDBG] storage completion drain label={} idx={} seq=0x{:016x}",
            label,
            idx,
            seq
        );
        match storage_client::wait_for_completion(0) {
            Ok(entry) => {
                drained += 1;
                crate::serial_println!(
                    "[FSDBG] storage completion drain consumed seq=0x{:016x} status=0x{:04x}",
                    entry.seq_no,
                    entry.status
                );
            }
            Err(Error::NotFound) => {
                crate::serial_println!(
                    "[FSDBG] storage completion drain empty label={} idx={}",
                    label,
                    idx
                );
                break;
            }
            Err(err) => {
                crate::serial_println!(
                    "[FSDBG] storage completion drain err label={} idx={} err={:?}",
                    label,
                    idx,
                    err
                );
                break;
            }
        }
    }
    (
        drained,
        crate::runtime::tasks::storage_completion_cache_peek_seq(),
    )
}

pub(crate) fn storage_cmd_waitguard_stats() -> bool {
    framebuffer::write_str("[storage] waitguard stats requested\n");
    crate::serial_println!("[FS] storage waitguard stats (cli)");
    storage_client::wait_guard_stats_log("cli");
    true
}

pub(crate) fn storage_cmd_waitguard_recover(iterations: usize) -> bool {
    let count = iterations.clamp(1, 256);
    framebuffer::write_str("[storage] waitguard recover\n");
    crate::serial_println!("[FS] storage waitguard recover begin count={}", count);
    for idx in 0..count {
        storage_client::wait_guard_force_recover("cli");
        if idx + 1 < count {
            storage_client::resume_dispatch();
        }
    }
    true
}

fn storage_run_waitguard_sequence(label: &str, recover_iters: usize) {
    crate::serial_println!(
        "[SHELL] waitguard sequence label={} recover_iters={}",
        label,
        recover_iters
    );
    let _ = storage_cmd_waitguard_stats();
    let _ = storage_cmd_waitguard_recover(recover_iters);
    let _ = storage_cmd_waitguard_stats();
}
