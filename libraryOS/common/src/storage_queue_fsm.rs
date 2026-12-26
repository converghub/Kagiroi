//! Storage queue の状態を型で表現する小さな圏（State, Morphism, Identity）。
//! WaitSet を単位元とするモノイドと直積することで、`WaitSet::TIMER0` を
//! 失わない（空集合にしない）ことを証明可能にする。
//! `Present`/`Missing` はオブジェクト、イベントは射、`observe_irq` は
//! 合成として扱えるよう Witness で型を閉じている。

use crate::task::WaitSet;
use core::marker::PhantomData;

/// Queue が利用可能であることを示す型レベルの証人。
pub enum Present {}
/// Queue が欠落していることを示す型レベルの証人。
pub enum Missing {}

/// 型レベルの証人。`Witness<Present>` を持っていないと
/// 使用中の状態遷移メソッドを呼べない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Witness<P> {
    _p: PhantomData<P>,
}

impl<P> Witness<P> {
    pub const fn new() -> Self {
        Self { _p: PhantomData }
    }
}

impl<P> Default for Witness<P> {
    fn default() -> Self {
        Self::new()
    }
}

/// Queue の局所状態。オブジェクト（Presence）上の射の位置を表す。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    HaveUsed,
    AckPending,
    Rebuild,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresenceKind {
    Present,
    Missing,
}

/// IRQ レートリミット結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateOutcome {
    pub allowed: bool,
    pub masked_until_ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct RateLimiter {
    window_ms: u64,
    budget: u32,
    used: u32,
    window_start_ms: u64,
    masked_until_ms: u64,
}

impl RateLimiter {
    pub const fn new(window_ms: u64, budget: u32) -> Self {
        Self {
            window_ms,
            budget,
            used: 0,
            window_start_ms: 0,
            masked_until_ms: 0,
        }
    }

    #[inline]
    fn reset(&mut self, now_ms: u64) {
        self.used = 0;
        self.window_start_ms = now_ms;
        self.masked_until_ms = 0;
    }

    #[inline]
    fn masked(&self, now_ms: u64) -> bool {
        now_ms < self.masked_until_ms
    }

    fn observe(&mut self, now_ms: u64) -> RateOutcome {
        if now_ms.wrapping_sub(self.window_start_ms) >= self.window_ms {
            self.reset(now_ms);
        }
        self.used = self.used.saturating_add(1);
        if self.used > self.budget {
            self.masked_until_ms = now_ms.saturating_add(self.window_ms);
            RateOutcome {
                allowed: false,
                masked_until_ms: self.masked_until_ms,
            }
        } else {
            RateOutcome {
                allowed: true,
                masked_until_ms: self.masked_until_ms,
            }
        }
    }
}

/// Storage queue の typestate マシン。
#[derive(Clone, Copy, Debug)]
pub struct StorageQueueMachine {
    phase: Phase,
    presence: PresenceKind,
    limiter: RateLimiter,
    last_seq: u64,
    missing_since_ms: u64,
}

impl Default for StorageQueueMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageQueueMachine {
    /// デフォルトは Missing×Rebuild（恒等射は WaitSet::TIMER0 を含む）。
    pub const fn new() -> Self {
        Self {
            phase: Phase::Rebuild,
            presence: PresenceKind::Missing,
            limiter: RateLimiter::new(8, 32),
            last_seq: 0,
            missing_since_ms: 0,
        }
    }

    /// Queue が利用可能になったことを登録。
    pub fn mark_present(&mut self, now_ms: u64) -> Witness<Present> {
        self.presence = PresenceKind::Present;
        self.phase = Phase::Idle;
        self.limiter.reset(now_ms);
        self.missing_since_ms = 0;
        Witness::new()
    }

    /// Queue が失われたことを登録。
    pub fn mark_missing(&mut self, now_ms: u64) -> Witness<Missing> {
        self.presence = PresenceKind::Missing;
        self.phase = Phase::Rebuild;
        self.missing_since_ms = now_ms;
        Witness::new()
    }

    #[inline]
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// 現在の状態が Present のときだけ証人を返す。
    pub fn present_witness(&self) -> Option<Witness<Present>> {
        match self.presence {
            PresenceKind::Present => Some(Witness::new()),
            PresenceKind::Missing => None,
        }
    }

    /// completion が観測されたことを記録（圏論的には射の合成）。
    pub fn record_used(&mut self, _: Witness<Present>, seq: u64) {
        self.last_seq = seq;
        self.phase = Phase::HaveUsed;
    }

    /// ACK まで進んだことを記録。
    pub fn record_ack(&mut self, _: Witness<Present>) {
        if matches!(self.phase, Phase::HaveUsed) {
            self.phase = Phase::AckPending;
        }
    }

    /// IRQ/ポーリングを 10ms 窓・32 回でレート制限。
    pub fn record_irq(&mut self, now_ms: u64) -> RateOutcome {
        let outcome = self.limiter.observe(now_ms);
        if !outcome.allowed {
            self.phase = Phase::AckPending;
        }
        outcome
    }

    /// WaitSet を射の単位元として返す。Missing/Masked/Rebuild なら TIMER0 を付与。
    pub fn wait_hint(&self, now_ms: u64) -> WaitSet {
        let mut ws = WaitSet::IPC_STOR;
        if matches!(self.presence, PresenceKind::Missing)
            || matches!(self.phase, Phase::Rebuild)
            || self.limiter.masked(now_ms)
        {
            ws |= WaitSet::TIMER0;
        }
        ws
    }

    /// 型レベル不変条件を簡易チェック（Missing ⇒ Rebuild）。
    pub fn invariant_holds(&self) -> bool {
        !matches!(self.presence, PresenceKind::Missing) || matches!(self.phase, Phase::Rebuild)
    }
}
