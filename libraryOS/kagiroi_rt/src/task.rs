//! Task/Poll/WaitSet による最小の非ブロッキング実行モデル。
//! libOS での依存・並行・タイムアウトを型と合成子で表現するための runtime substrate。

pub type WaitSet = abi::waitset::WaitSetFlags;

/// 非ブロッキング計算の結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll<T> {
    Ready(T),
    Pending(WaitSet),
}

/// Task が返し得るエラー。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepErr {
    Io(i32),
    Timeout,
    Cancelled,
    Protocol,
    Other(u32),
}

pub type StepResult<T> = core::result::Result<T, StepErr>;

#[inline]
pub fn waitset_without_cancel(waitset: WaitSet) -> WaitSet {
    waitset - WaitSet::CANCEL
}

/// Task 実行時のランタイム抽象。既定実装は no-op。
pub trait TaskRuntime {
    fn now_ms(&self) -> u64 {
        0
    }
    fn arm_timer(&mut self, _deadline_ms: u64) {}
    fn yield_now(&mut self) {}
    fn sched_handoff_to(&mut self, _pid: u64, _budget: u32) -> StepResult<()> {
        Ok(())
    }
}

impl TaskRuntime for () {}

/// 非ブロッキングで逐次進める計算単位。
pub trait Task<C, O, R: TaskRuntime = ()> {
    fn step(&mut self, ctx: &mut C, rt: &mut R) -> Poll<StepResult<O>>;
}

pub fn then<C, O2, R, F, G>(f: F, g: G) -> Then<F, G>
where
    R: TaskRuntime,
    F: Task<C, (), R>,
    G: Task<C, O2, R>,
{
    Then {
        f,
        g,
        phase: ThenPhase::First,
    }
}

pub struct Then<F, G> {
    f: F,
    g: G,
    phase: ThenPhase,
}

enum ThenPhase {
    First,
    Second,
    Done,
}

impl<C, O2, R, F, G> Task<C, O2, R> for Then<F, G>
where
    R: TaskRuntime,
    F: Task<C, (), R>,
    G: Task<C, O2, R>,
{
    fn step(&mut self, ctx: &mut C, rt: &mut R) -> Poll<StepResult<O2>> {
        match self.phase {
            ThenPhase::First => match self.f.step(ctx, rt) {
                Poll::Ready(Ok(())) => {
                    self.phase = ThenPhase::Second;
                    self.step(ctx, rt)
                }
                Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
                Poll::Pending(ws) => Poll::Pending(ws),
            },
            ThenPhase::Second => match self.g.step(ctx, rt) {
                Poll::Ready(res) => {
                    self.phase = ThenPhase::Done;
                    Poll::Ready(res)
                }
                Poll::Pending(ws) => Poll::Pending(ws),
            },
            ThenPhase::Done => Poll::Ready(Err(StepErr::Protocol)),
        }
    }
}

pub fn gate_pred<C, R, P>(pred: P, wait_hint: WaitSet) -> GatePred<P>
where
    R: TaskRuntime,
    P: Fn(&C) -> bool,
{
    GatePred { pred, wait_hint }
}

pub struct GatePred<P> {
    pred: P,
    wait_hint: WaitSet,
}

impl<C, R, P> Task<C, (), R> for GatePred<P>
where
    R: TaskRuntime,
    P: Fn(&C) -> bool,
{
    fn step(&mut self, ctx: &mut C, _rt: &mut R) -> Poll<StepResult<()>> {
        if (self.pred)(ctx) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending(self.wait_hint)
        }
    }
}

pub fn timeout<C, O, R, T>(task: T, deadline_ms: u64) -> Timeout<T>
where
    R: TaskRuntime,
    T: Task<C, O, R>,
{
    Timeout {
        task,
        deadline_ms,
        fired: false,
    }
}

pub struct Timeout<T> {
    task: T,
    deadline_ms: u64,
    fired: bool,
}

impl<C, O, R, T> Task<C, O, R> for Timeout<T>
where
    R: TaskRuntime,
    T: Task<C, O, R>,
{
    fn step(&mut self, ctx: &mut C, rt: &mut R) -> Poll<StepResult<O>> {
        if self.fired {
            return Poll::Ready(Err(StepErr::Timeout));
        }
        if rt.now_ms() >= self.deadline_ms {
            self.fired = true;
            return Poll::Ready(Err(StepErr::Timeout));
        }
        match self.task.step(ctx, rt) {
            Poll::Ready(res) => Poll::Ready(res),
            Poll::Pending(ws) => {
                rt.arm_timer(self.deadline_ms);
                Poll::Pending(ws | WaitSet::TIMER0)
            }
        }
    }
}

pub fn retry<C, O, R, T>(task: T, attempts: usize) -> Retry<T> {
    Retry {
        task,
        attempts,
        tries: 0,
        last_err: None,
    }
}

pub struct Retry<T> {
    task: T,
    attempts: usize,
    tries: usize,
    last_err: Option<StepErr>,
}

impl<C, O, R, T> Task<C, O, R> for Retry<T>
where
    R: TaskRuntime,
    T: Task<C, O, R> + Default,
{
    fn step(&mut self, ctx: &mut C, rt: &mut R) -> Poll<StepResult<O>> {
        loop {
            match self.task.step(ctx, rt) {
                Poll::Ready(Ok(v)) => return Poll::Ready(Ok(v)),
                Poll::Ready(Err(e)) => {
                    self.last_err = Some(e);
                    self.tries += 1;
                    if self.tries >= self.attempts {
                        return Poll::Ready(Err(e));
                    }
                    self.task = T::default();
                }
                Poll::Pending(ws) => return Poll::Pending(ws),
            }
        }
    }
}

pub fn par_join<C, O1, O2, R, F, G>(f: F, g: G) -> ParJoin<F, G, O1, O2>
where
    R: TaskRuntime,
    F: Task<C, O1, R>,
    G: Task<C, O2, R>,
{
    ParJoin {
        f,
        g,
        left: None,
        right: None,
    }
}

pub struct ParJoin<F, G, O1, O2> {
    f: F,
    g: G,
    left: Option<StepResult<O1>>,
    right: Option<StepResult<O2>>,
}

impl<C, O1, O2, R, F, G> Task<C, (StepResult<O1>, StepResult<O2>), R> for ParJoin<F, G, O1, O2>
where
    R: TaskRuntime,
    F: Task<C, O1, R>,
    G: Task<C, O2, R>,
    O1: Clone,
    O2: Clone,
{
    fn step(
        &mut self,
        ctx: &mut C,
        rt: &mut R,
    ) -> Poll<StepResult<(StepResult<O1>, StepResult<O2>)>> {
        let mut wait = WaitSet::NONE;
        if self.left.is_none() {
            match self.f.step(ctx, rt) {
                Poll::Ready(res) => self.left = Some(res),
                Poll::Pending(ws) => wait |= ws,
            }
        }
        if self.right.is_none() {
            match self.g.step(ctx, rt) {
                Poll::Ready(res) => self.right = Some(res),
                Poll::Pending(ws) => wait |= ws,
            }
        }
        if self.left.is_some() && self.right.is_some() {
            let l = self
                .left
                .take()
                .expect("left result must be present before join completes");
            let r = self
                .right
                .take()
                .expect("right result must be present before join completes");
            Poll::Ready(Ok((l, r)))
        } else {
            Poll::Pending(wait)
        }
    }
}

pub fn par_failfast<C, O1, O2, R, F, G>(f: F, g: G) -> ParFailfast<F, G, O1, O2>
where
    R: TaskRuntime,
    F: Task<C, O1, R>,
    G: Task<C, O2, R>,
{
    ParFailfast {
        f,
        g,
        left: None,
        right: None,
        cancelled: false,
    }
}

pub struct ParFailfast<F, G, O1, O2> {
    f: F,
    g: G,
    left: Option<StepResult<O1>>,
    right: Option<StepResult<O2>>,
    cancelled: bool,
}

impl<C, O1, O2, R, F, G> Task<C, (O1, O2), R> for ParFailfast<F, G, O1, O2>
where
    R: TaskRuntime,
    F: Task<C, O1, R>,
    G: Task<C, O2, R>,
    O1: Clone,
    O2: Clone,
{
    fn step(&mut self, ctx: &mut C, rt: &mut R) -> Poll<StepResult<(O1, O2)>> {
        let mut wait = WaitSet::NONE;

        if !self.cancelled && self.left.is_none() {
            match self.f.step(ctx, rt) {
                Poll::Ready(res) => self.left = Some(res),
                Poll::Pending(ws) => wait |= ws,
            }
        }
        if !self.cancelled && self.right.is_none() {
            match self.g.step(ctx, rt) {
                Poll::Ready(res) => self.right = Some(res),
                Poll::Pending(ws) => wait |= ws,
            }
        }

        if let Some(Err(e)) = self.left.as_ref() {
            self.cancelled = true;
            if self.right.is_none() {
                self.right = Some(Err(*e));
            }
        }
        if let Some(Err(e)) = self.right.as_ref() {
            self.cancelled = true;
            if self.left.is_none() {
                self.left = Some(Err(*e));
            }
        }

        if self.cancelled && wait != WaitSet::NONE {
            wait |= WaitSet::CANCEL;
        }

        if matches!(
            (self.left.as_ref(), self.right.as_ref()),
            (Some(Ok(_)), Some(Ok(_)))
        ) {
            let l = match self.left.take() {
                Some(Ok(v)) => v,
                _ => unreachable!("left success must be present"),
            };
            let r = match self.right.take() {
                Some(Ok(v)) => v,
                _ => unreachable!("right success must be present"),
            };
            self.cancelled = false;
            return Poll::Ready(Ok((l, r)));
        }
        if let Some(Err(e)) = self.left.take() {
            self.right = None;
            self.cancelled = false;
            return Poll::Ready(Err(e));
        }
        if let Some(Err(e)) = self.right.take() {
            self.left = None;
            self.cancelled = false;
            return Poll::Ready(Err(e));
        }
        Poll::Pending(wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Ctx {
        counter: u32,
    }

    #[derive(Default)]
    struct IncOnce;

    impl Task<Ctx, u32> for IncOnce {
        fn step(&mut self, ctx: &mut Ctx, _rt: &mut ()) -> Poll<StepResult<u32>> {
            ctx.counter += 1;
            Poll::Ready(Ok(ctx.counter))
        }
    }

    #[derive(Default)]
    struct PendingOnce(bool);

    impl Task<Ctx, ()> for PendingOnce {
        fn step(&mut self, _ctx: &mut Ctx, _rt: &mut ()) -> Poll<StepResult<()>> {
            if self.0 {
                Poll::Ready(Ok(()))
            } else {
                self.0 = true;
                Poll::Pending(WaitSet::TIMER0)
            }
        }
    }

    #[test]
    fn then_runs_both() {
        let mut t = then::<_, u32, (), _, _>(PendingOnce::default(), IncOnce);
        let mut ctx = Ctx::default();
        let mut rt = ();
        assert_eq!(t.step(&mut ctx, &mut rt), Poll::Pending(WaitSet::TIMER0));
        assert_eq!(t.step(&mut ctx, &mut rt), Poll::Ready(Ok(1)));
        assert_eq!(ctx.counter, 1);
    }

    #[test]
    fn permit_waitset_without_cancel_keeps_futex_eventfd_bits() {
        let ws = WaitSet::IRQ_KBD | WaitSet::FUTEX | WaitSet::EVENTFD | WaitSet::CANCEL;
        let stripped = waitset_without_cancel(ws);
        assert!(stripped.contains(WaitSet::IRQ_KBD));
        assert!(stripped.contains(WaitSet::FUTEX));
        assert!(stripped.contains(WaitSet::EVENTFD));
        assert!(!stripped.contains(WaitSet::CANCEL));
        assert_eq!(
            stripped,
            WaitSet::IRQ_KBD | WaitSet::FUTEX | WaitSet::EVENTFD
        );
    }

    #[test]
    fn permit_waitset_without_cancel_on_cancel_only_returns_none() {
        let stripped = waitset_without_cancel(WaitSet::CANCEL);
        assert_eq!(stripped, WaitSet::NONE);
    }
}
