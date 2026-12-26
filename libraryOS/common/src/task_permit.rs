//! Permit/Step/Hooks/Driver による証明可能ランナー骨子（v0.9 ドラフト準拠）。
//! `kagiroi_rt::permit` を runtime SSoT とし、ここでは互換 facade だけを残す。
//!
//! ## PermitRunner 規約（必須）
//! - Task から直接 wait/exo_wait を呼ばず、`Pending` を返して Driver に委譲する。
//! - nohang が必要な場合は `Hooks::hint_nohang()` を使い、Driver が境界を踏む。

pub use kagiroi_rt::permit::{
    Continue, Driver, Hooks, Pending, Permit, Step, Task, TaskRunner, pending, ready, run_forever,
};
