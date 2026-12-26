//! Shell メインループの一意起動ガード。
//! Permit を線形トークンとして保持し、二重起動を型レベルで防ぐ。

use core::sync::atomic::{AtomicBool, Ordering};
use kagiroi_rt::WaitSet;
use kagiroi_rt::permit::{Continue, Driver, Hooks, Pending};
use kagiroi_rt::wait;

static TAKEN: AtomicBool = AtomicBool::new(false);

/// 一度だけ生成される線形トークン。Copy/Clone 不可。
pub struct ShellToken {
    _priv: (),
}

/// CAS で一意にトークンを発行するガード。
pub struct ShellOnce;

impl ShellOnce {
    pub fn enter<D: Driver>(drv: &mut D) -> Option<ShellToken> {
        if TAKEN
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            drv.start();
            Some(ShellToken { _priv: () })
        } else {
            None
        }
    }

    pub fn is_active() -> bool {
        TAKEN.load(Ordering::Acquire)
    }
}

/// ガード専用の最小 Driver 実装。境界を強制するだけでヒントは送らない。
pub struct GateDriver {
    pending_next: Option<u32>,
    pending_nohang: bool,
}

impl GateDriver {
    pub const fn new() -> Self {
        Self {
            pending_next: None,
            pending_nohang: false,
        }
    }

    #[inline]
    fn take_next(&mut self) -> Option<u32> {
        self.pending_next.take()
    }

    #[inline]
    fn take_nohang(&mut self) -> bool {
        let hint = self.pending_nohang;
        self.pending_nohang = false;
        hint
    }
}

impl Driver for GateDriver {
    fn start(&mut self) {
        // no-op
    }

    fn cont(&mut self, _c: Continue) {
        self.pending_nohang = false;
        if let Some(pid) = self.take_next() {
            let _ = kagiroi_rt::process::sched_set_next(0, pid);
            let _ = kagiroi_rt::process::sched_set_next(1, pid);
        } else {
            wait::wait(WaitSet::TIMER0);
        }
    }

    fn wait(&mut self, p: Pending) {
        let next = self.take_next();
        if self.take_nohang() {
            wait::cooperate_nohang(next, p.waitset());
        } else {
            wait::cooperate(next, p.waitset());
        }
    }

    fn hooks(&mut self) -> Hooks<'_> {
        Hooks::new(&mut self.pending_next, &mut self.pending_nohang)
    }
}
