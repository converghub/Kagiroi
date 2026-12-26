//! Permit/Step/Hooks/Driver による証明可能ランナー骨子（v0.9 ドラフト準拠）。
//!
//! ## PermitRunner 規約（必須）
//! - Task から直接 wait/exo_wait を呼ばず、`Pending` を返して Driver に委譲する。
//! - nohang が必要な場合は `Hooks::hint_nohang()` を使い、Driver が境界を踏む。

use abi::waitset::WaitSetFlags as WaitSet;

#[inline]
fn normalize_pending_waitset(ws: WaitSet) -> WaitSet {
    if crate::waitset::without_cancel(ws).is_empty() {
        ws | WaitSet::TIMER0
    } else {
        ws
    }
}

/// kernel boundary を挟んだ後にのみ発行される線形トークン。
#[must_use]
pub struct Permit {
    _priv: (),
}

impl Permit {
    #[inline]
    pub(crate) fn new() -> Self {
        Self { _priv: () }
    }
}

/// Ready 続行用トークン（待ちを挟まない継続を明示）。
#[must_use]
pub struct Continue {
    _priv: (),
}

/// 待ち状態を表す。Permit を消費した後にのみ生成される。
#[must_use]
pub struct Pending {
    ws: WaitSet,
    timeout_ms: Option<u64>,
    _priv: (),
}

impl Pending {
    #[inline]
    pub fn waitset(&self) -> WaitSet {
        self.ws
    }

    /// The task's own deadline for TIMER0, in milliseconds from now. `None`
    /// keeps the Kernel's TIMER0 default (the next tick).
    #[inline]
    pub fn timeout_ms(&self) -> Option<u64> {
        self.timeout_ms
    }
}

/// Task の 1 ステップ結果。
#[must_use]
pub enum Step<Out> {
    Ready(Out, Continue),
    Pending(Pending),
}

/// Task に露出する制限ビュー。Permit 鋳造はできない。
pub struct Hooks<'a> {
    pending_next: &'a mut Option<u32>,
    pending_nohang: &'a mut bool,
}

impl<'a> Hooks<'a> {
    #[inline]
    pub fn new(pending_next: &'a mut Option<u32>, pending_nohang: &'a mut bool) -> Self {
        Self {
            pending_next,
            pending_nohang,
        }
    }

    #[inline]
    pub fn hint_next(&mut self, pid: u32) {
        *self.pending_next = Some(pid);
    }

    /// 次の wait を nohang で行うように要求する（PermitRunner へのヒント）。
    #[inline]
    pub fn hint_nohang(&mut self) {
        *self.pending_nohang = true;
    }

    #[inline]
    pub fn trace(&mut self, _tag: &'static str) {
        // 計測・デバッグ用。現状 no-op。
    }
}

/// How a Driver crosses the Kernel boundary for one `Pending`. The choice
/// depends only on the task's own hints; no budget, counter or architecture
/// may turn a blocking registered wait into a nohang boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitBoundary {
    /// The task asked for an intentional non-blocking boundary.
    Nohang,
    /// Advisory scheduler hint followed by the blocking registered wait.
    Cooperate,
    /// The blocking registered wait.
    Registered,
}

impl WaitBoundary {
    #[inline]
    pub fn select(nohang: bool, next: Option<u32>) -> Self {
        if nohang {
            Self::Nohang
        } else if next.is_some() {
            Self::Cooperate
        } else {
            Self::Registered
        }
    }
}

/// libOS 側で保持する唯一の Permit 鋳造器。
pub trait Driver {
    fn start(&mut self);
    fn cont(&mut self, c: Continue);
    fn wait(&mut self, p: Pending); // MUST: kernel boundary を踏む
    fn hooks(&mut self) -> Hooks<'_>;
}

/// Permit を消費して 1 ステップ進める計算単位。
pub trait Task<C> {
    type Out;
    fn step(&mut self, ctx: &mut C, h: &mut Hooks<'_>, permit: Permit) -> Step<Self::Out>;
}

/// Pending 後に必ず wait を通ることを型で強制するランナー。
pub fn run_forever<C, T, D>(mut task: T, ctx: &mut C, drv: &mut D) -> !
where
    T: Task<C, Out = ()>,
    D: Driver,
{
    drv.start();
    loop {
        let permit = Permit::new();
        let mut hooks = drv.hooks();
        match task.step(ctx, &mut hooks, permit) {
            Step::Ready((), c) => drv.cont(c),
            Step::Pending(p) => drv.wait(p),
        }
    }
}

/// 単一 Task を 1 ステップずつ駆動する軽量ランナー（Permit の鋳造は crate 内に閉じる）。
pub struct TaskRunner<T, C, D>
where
    T: Task<C>,
    D: Driver,
{
    task: T,
    ctx: C,
    driver: D,
}

impl<T, C, D> TaskRunner<T, C, D>
where
    T: Task<C>,
    D: Driver,
{
    pub fn new(task: T, ctx: C, mut driver: D) -> Self {
        driver.start();
        Self { task, ctx, driver }
    }

    /// `true` は Ready、`false` は Pending を意味する。
    pub fn drive_once(&mut self) -> bool {
        let permit = Permit::new();
        let mut hooks = self.driver.hooks();
        match self.task.step(&mut self.ctx, &mut hooks, permit) {
            Step::Ready(_, c) => {
                self.driver.cont(c);
                true
            }
            Step::Pending(p) => {
                self.driver.wait(p);
                false
            }
        }
    }

    pub fn ctx_mut(&mut self) -> &mut C {
        &mut self.ctx
    }
}

/// ヘルパ: 待ちを生成。
#[inline]
pub fn pending(ws: WaitSet) -> Step<()> {
    pending_step(ws)
}

/// 任意の `Out` 向けに待ち状態を生成する。
#[inline]
pub fn pending_step<Out>(ws: WaitSet) -> Step<Out> {
    Step::Pending(Pending {
        ws: normalize_pending_waitset(ws),
        timeout_ms: None,
        _priv: (),
    })
}

/// Pending whose TIMER0 is the task's own deadline (`timeout_ms` from now).
/// TIMER0 is added, because the deadline is what ends this wait.
#[inline]
pub fn pending_with_timeout(ws: WaitSet, timeout_ms: u64) -> Step<()> {
    Step::Pending(Pending {
        ws: normalize_pending_waitset(ws) | WaitSet::TIMER0,
        timeout_ms: Some(timeout_ms),
        _priv: (),
    })
}

/// ヘルパ: 即時 Ready を生成。
#[inline]
pub fn ready(out: ()) -> Step<()> {
    ready_step(out)
}

/// 任意の `Out` 向けに即時 Ready を生成する。
#[inline]
pub fn ready_step<Out>(out: Out) -> Step<Out> {
    Step::Ready(out, Continue { _priv: () })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_boundary_follows_only_task_hints() {
        assert_eq!(WaitBoundary::select(true, None), WaitBoundary::Nohang);
        assert_eq!(WaitBoundary::select(true, Some(4)), WaitBoundary::Nohang);
        assert_eq!(
            WaitBoundary::select(false, Some(4)),
            WaitBoundary::Cooperate
        );
        assert_eq!(WaitBoundary::select(false, None), WaitBoundary::Registered);
    }

    #[test]
    fn pending_with_timeout_carries_the_task_deadline() {
        let timed = match pending_with_timeout(WaitSet::IPC_STOR, 10) {
            Step::Pending(p) => p,
            Step::Ready(_, _) => panic!("expected pending"),
        };
        assert_eq!(timed.waitset(), WaitSet::IPC_STOR | WaitSet::TIMER0);
        assert_eq!(timed.timeout_ms(), Some(10));
        let plain = match pending(WaitSet::IPC_STOR) {
            Step::Pending(p) => p,
            Step::Ready(_, _) => panic!("expected pending"),
        };
        assert_eq!(plain.timeout_ms(), None);
    }

    #[test]
    fn pending_step_adds_timer_for_empty_waitset() {
        let pending = match pending_step::<()>(WaitSet::NONE) {
            Step::Pending(p) => p,
            Step::Ready(_, _) => panic!("expected pending"),
        };

        assert_eq!(pending.waitset(), WaitSet::TIMER0);
    }

    #[test]
    fn pending_step_preserves_non_empty_waitset() {
        let pending = match pending_step::<()>(WaitSet::EVENTFD | WaitSet::CANCEL) {
            Step::Pending(p) => p,
            Step::Ready(_, _) => panic!("expected pending"),
        };

        assert_eq!(pending.waitset(), WaitSet::EVENTFD | WaitSet::CANCEL);
    }
}
