use libos_common::bootinfo::{BootInfo, bootinfo_base};
use libos_common::task::{WaitSet, waitset_without_cancel};

#[inline(always)]
fn waitset_v1_enabled() -> bool {
    if matches!(option_env!("KAGIROI_WAITSET_V1"), Some(v) if v == "0") {
        return false;
    }
    let boot_info = unsafe { BootInfo::from_ptr(bootinfo_base() as *const u8) };
    if let Some(info) = boot_info {
        return info.has_abi_feature(abi::version::EXO_ABI_FEATURE_WAITSET_V1);
    }
    true
}

/// イベント待ちを伴う軽量プリミティブ。待つ対象はヒントのみで、現状は
/// カーネル境界を確実に踏むことを目的として `waitpid` を呼ぶ。
#[inline(always)]
pub fn wait(ws: WaitSet) {
    #[cfg(target_arch = "wasm32")]
    {
        #[link(wasm_import_module = "kagiroi")]
        unsafe extern "C" {
            fn wait(mask: u64);
        }
        unsafe { wait(ws.bits()) };
    }
    #[cfg(not(target_arch = "wasm32"))]
    wait_for(0, false, ws);
}

/// nohang で境界を踏む（待ち対象はヒントのみ）。
#[inline(always)]
pub fn wait_nohang(ws: WaitSet) {
    wait_for(0, true, ws);
}

/// pid/nohang を指定して境界を踏む（現状はヒント扱い）。
#[inline(always)]
pub fn wait_for(pid: u32, nohang: bool, ws: WaitSet) {
    wait_for_with(
        pid,
        nohang,
        ws,
        waitset_v1_enabled,
        |mask| {
            let _ = crate::sys_exo_waitset_wait(mask, 0, None);
        },
        |pid, nohang| {
            let _ = crate::waitpid(pid, nohang);
        },
    );
}

// The exact production dispatcher. A feature query cannot select a waitset for
// nohang or an explicit PID, so do not validate the entire BootInfo just to
// discard its result. Kernel calls/arguments and all blocking guards are kept.
#[inline(always)]
fn wait_for_with(
    pid: u32,
    nohang: bool,
    ws: WaitSet,
    feature: impl FnOnce() -> bool,
    waitset: impl FnOnce(u64),
    waitpid: impl FnOnce(u32, bool),
) {
    let mut ws = waitset_without_cancel(ws); // 将来の wait_any 拡張に備えてヒントを保持
    if !nohang && pid == 0 && feature() {
        #[cfg(target_arch = "aarch64")]
        {
            // 単一コア協調系で無期限 kernel wait に張り付かないよう、周期復帰を保証する。
            ws |= WaitSet::TIMER0;
        }
        if ws.is_empty() {
            ws = WaitSet::TIMER0;
        }
        let mask = ws.bits();
        waitset(mask);
        return;
    }
    if nohang && cfg!(target_arch = "aarch64") && pid == 0 {
        // pid=0 はカーネル側の軽量協調境界（next hint への切替）として扱う。
        waitpid(0, true);
        return;
    }
    waitpid(pid, nohang);
}

/// スケジューラへのヒントと wait をまとめた共通プリミティブ。
/// next を指定すると `sys_sched_set_next` を呼び、続けて `wait` する。
#[inline(always)]
pub fn cooperate(next: Option<u32>, ws: WaitSet) {
    cooperate_with(next, ws, false);
}

/// nohang で cooperate を行う。
#[inline(always)]
pub fn cooperate_nohang(next: Option<u32>, ws: WaitSet) {
    cooperate_with(next, ws, true);
}

#[inline(always)]
fn cooperate_with(next: Option<u32>, ws: WaitSet, nohang: bool) {
    if let Some(pid) = next {
        let _ = crate::sys_sched_set_next(0, pid);
    }
    // aarch64 の nohang 協調は pid=0 経路でのみ切替が発生する。
    // next は sys_sched_set_next で与えるため、wait 側 pid ヒントは 0 固定にする。
    let pid_hint = 0;
    wait_for(pid_hint, nohang, ws);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    #[derive(Debug, PartialEq, Eq)]
    enum Effect {
        WaitSet(u64),
        WaitPid(u32, bool),
    }
    #[test]
    fn dispatcher_preserves_one_exact_effect_and_queries_only_the_selected_feature() {
        for pid in [0, 41] {
            for nohang in [false, true] {
                for enabled in [false, true] {
                    for hint in [
                        WaitSet::empty(),
                        WaitSet::CANCEL,
                        WaitSet::IPC_STOR | WaitSet::TIMER0 | WaitSet::CANCEL,
                    ] {
                        let queries = Cell::new(0);
                        let effects = RefCell::new(std::vec::Vec::new());
                        wait_for_with(
                            pid,
                            nohang,
                            hint,
                            || {
                                queries.set(queries.get() + 1);
                                enabled
                            },
                            |mask| effects.borrow_mut().push(Effect::WaitSet(mask)),
                            |pid, nohang| effects.borrow_mut().push(Effect::WaitPid(pid, nohang)),
                        );
                        let candidate = !nohang && pid == 0;
                        assert_eq!(queries.get(), u32::from(candidate));
                        let expected = if candidate && enabled {
                            let mut ws = waitset_without_cancel(hint);
                            if cfg!(target_arch = "aarch64") {
                                ws |= WaitSet::TIMER0;
                            }
                            if ws.is_empty() {
                                ws = WaitSet::TIMER0;
                            }
                            Effect::WaitSet(ws.bits())
                        } else {
                            Effect::WaitPid(pid, nohang)
                        };
                        assert_eq!(effects.into_inner(), std::vec![expected]);
                    }
                }
            }
        }
    }
    #[test]
    fn nohang_and_explicit_pid_never_evaluate_bootinfo_even_if_it_would_fail() {
        for (pid, nohang) in [(0, true), (41, true), (41, false)] {
            let called = Cell::new(0);
            wait_for_with(
                pid,
                nohang,
                WaitSet::empty(),
                || panic!("irrelevant BootInfo access"),
                |_| panic!("wrong waitset effect"),
                |p, n| {
                    assert_eq!((p, n), (pid, nohang));
                    called.set(called.get() + 1);
                },
            );
            assert_eq!(called.get(), 1);
        }
    }
}
