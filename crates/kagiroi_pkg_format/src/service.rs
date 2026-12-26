//! 動かしたまま入れ替えるサービスの決まり（説明書きの `[service]`）。
//!
//! 監督（`swapd`、`apps/live_swap/`）が、Linux 互換の中で動く協調サービスを、協定 `kagiroi.service.v1`
//! （`apps/guest_service` の世代・checkpoint・`begin_effect`）で入れ替えるときの値。監督は新しい版を試用にし、
//! `trial_secs` 秒のうちに `healthy_checkpoints` 回の確定を返せば「入れた」、返さない・終わる・協定に反する
//! なら前の版に戻す。確定の間が `progress_secs` 秒を超えたら止まったとみなす。
//!
//! 書けるのは `runtime = "linux"`、`apply = "live-swap"`、`layout = "prefix"` の `server` か `elf` で、
//! 入口は 1 つ（監督が起動する子）。`runtime = "linux"` の `server` と、`apply = "live-swap"` の `elf` は、
//! この表か、監督そのものの `[supervisor]`（`server` だけ）が要る。どちらも説明書きの一部なので
//! パッケージの ID に入る。

/// 今の協定の名前。
pub const SERVICE_PROTOCOL_V1: &str = "kagiroi.service.v1";

/// `healthy_checkpoints` の上限。
pub const MAX_HEALTHY_CHECKPOINTS: u64 = 1000;
/// `trial_secs`・`progress_secs` の上限（1 時間）。
pub const MAX_SERVICE_SECS: u64 = 3600;

/// `[service]` の値。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    /// 試用の間に返す確定の回数（1 以上）。
    pub healthy_checkpoints: u32,
    /// 試用の長さ（秒、1 以上）。
    pub trial_secs: u32,
    /// 確定の間があいてよい長さ（秒、1 以上）。
    pub progress_secs: u32,
    /// 途中結果の形を前の版が読めない形に変える版（片道）。監督は自動で戻さず、止めて人の判断を待つ。
    pub one_way: bool,
}

/// 監督そのものの状態の受け渡しの形の名前（今の版）。
pub const SUPERVISOR_STATE_V1: &str = "kagiroi.live_swap.supervisor_state.v1";

/// `[supervisor]` の値: 監督（`swapd`）そのものを、動かしたまま新しい版に替えるときの決まり。
/// 監督は `kagiroi.service.v1` のサービスではなく、状態（`state` の形）を新しい版に渡し、新しい版が
/// `healthy_secs` 秒のうちに動いていると知らせなければ、前の版に戻る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supervisor {
    /// 新しい版が動いていると知らせるまでの長さ（秒、1 以上）。
    pub healthy_secs: u32,
}
