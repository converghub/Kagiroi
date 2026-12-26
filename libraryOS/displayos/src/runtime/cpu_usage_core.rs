//! CPU use of programs, from two samples of the Kernel's executed time.
//!
//! `ProcStatEntryV1::total_ticks` counts only time a process executed, so the
//! difference of two samples over the time between them is its share of one
//! core. A thread that ended in between takes its last part with it: the
//! result can be low by at most one interval, and is never negative.

/// Processes one sample can hold. A sample with more is refused as a whole:
/// a partial one would show a busy machine as idle.
pub(crate) const MAX_ROWS: usize = 256;
/// Shorter intervals would turn the 1 ms steps of the counter into jumps.
const MIN_INTERVAL_MS: u64 = 250;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Row {
    /// Executed milliseconds since the process started.
    pub(crate) executed_ms: u64,
    pub(crate) pid: u32,
    /// Thread group, or the PID itself.
    pub(crate) group: u32,
    /// Share of one core in the last interval, in permille.
    permille: u32,
    // A zero total is also what SYS_EXO_PROC_STATS reports if the
    // scheduler cannot supply the counter. Never infer 0% from that.
    positive_before: bool,
}

#[repr(C)]
pub(crate) struct CpuUsage {
    rows: [Row; MAX_ROWS],
    len: usize,
    at_ms: u64,
    busy_permille: u32,
    sampled: bool,
    /// Rows carry the share of an interval: a second sample was taken.
    measured: bool,
    // A display cell must belong to the same complete program at both ends.
    stable: bool,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(MAX_ROWS == 256 && size_of::<Row>() == 24);
    assert!(offset_of!(Row, executed_ms) == 0);
    assert!(offset_of!(Row, pid) == 8 && offset_of!(Row, group) == 12);
    const META: usize = 256 * 24;
    assert!(offset_of!(CpuUsage, rows) == 0);
    assert!(offset_of!(CpuUsage, len) == META);
    assert!(offset_of!(CpuUsage, at_ms) == META + 8);
    assert!(offset_of!(CpuUsage, busy_permille) == META + 16);
    assert!(offset_of!(CpuUsage, sampled) == META + 20);
    assert!(offset_of!(CpuUsage, measured) == META + 21);
    assert!(size_of::<CpuUsage>() == META + 24);
};

impl CpuUsage {
    pub(crate) const fn new() -> Self {
        Self {
            rows: [Row {
                pid: 0,
                group: 0,
                executed_ms: 0,
                permille: 0,
                positive_before: false,
            }; MAX_ROWS],
            len: 0,
            at_ms: 0,
            sampled: false,
            measured: false,
            stable: false,
            busy_permille: 0,
        }
    }

    /// Take the processes `(pid, group, executed_ms)` as they were at `at_ms`.
    /// False when the sample was not usable and the previous one stays.
    pub(crate) fn sample(
        &mut self,
        at_ms: u64,
        processes: impl Iterator<Item = (u32, u32, u64)>,
        truncated: bool,
    ) -> bool {
        if truncated {
            // Nothing true can be said until everything fits again.
            *self = Self::new();
            return false;
        }
        let interval = at_ms.saturating_sub(self.at_ms);
        if self.sampled && interval < MIN_INTERVAL_MS {
            return false;
        }
        let mut next = [Row::default(); MAX_ROWS];
        let mut len = 0;
        let mut busy: u64 = 0;
        for (pid, group, executed_ms) in processes {
            if pid == 0 || len == MAX_ROWS {
                continue;
            }
            let before = self.rows[..self.len].iter().find(|row| row.pid == pid);
            // A process that was not there before started in this interval.
            let executed = match before {
                Some(row) => executed_ms.saturating_sub(row.executed_ms),
                None => executed_ms,
            }
            .min(interval);
            let permille = if self.sampled {
                executed * 1000 / interval
            } else {
                0
            };
            busy += permille;
            next[len] = Row {
                pid,
                group: if group == 0 { pid } else { group },
                executed_ms,
                permille: permille as u32,
                positive_before: before.is_some_and(|row| row.executed_ms != 0),
            };
            len += 1;
        }
        self.stable = self.sampled
            && len == self.len
            && next[..len].iter().zip(&self.rows).all(|(now, old)| {
                now.pid == old.pid && now.group == old.group && now.executed_ms >= old.executed_ms
            });
        self.rows = next;
        self.len = len;
        self.at_ms = at_ms;
        self.measured = self.sampled;
        self.sampled = true;
        self.busy_permille = u32::try_from(busy).unwrap_or(u32::MAX);
        true
    }

    /// Share of one core that the program of `pid` used, all its threads
    /// together, in permille (1000: one whole core). None before the second
    /// sample and for a process the last one did not have.
    pub(crate) fn usage(&self, pid: u32) -> Option<u32> {
        if !self.measured {
            return None;
        }
        let rows = &self.rows[..self.len];
        let group = rows.iter().find(|row| row.pid == pid)?.group;
        Some(
            rows.iter()
                .filter(|row| row.group == group)
                .map(|row| row.permille)
                .sum(),
        )
    }

    /// Reconcile the whole second sample with the process table being shown.
    /// Keep full PIDs (including their generations). Reject churn, stale or
    /// partial observations to avoid assigning one task another's share.
    /// Only the leader contributes: usage() already includes every thread.
    pub(crate) fn display_shares(
        &self,
        now_ms: u64,
        max_age_ms: u64,
        entries: impl ExactSizeIterator<Item = (u32, u32, u64)>,
    ) -> Option<[Option<u16>; MAX_ROWS]> {
        if !self.stable
            || entries.len() != self.len
            || now_ms.checked_sub(self.at_ms)? >= max_age_ms
        {
            return None;
        }
        let mut shares = [None; MAX_ROWS];
        for (i, ((pid, group, executed), row)) in entries.zip(&self.rows).enumerate() {
            let group = if group == 0 { pid } else { group };
            if pid != row.pid
                || group != row.group
                || executed < row.executed_ms
                || self.rows[..i].iter().any(|prior| prior.pid == pid)
            {
                return None;
            }
            if pid == group
                && self.rows[..self.len]
                    .iter()
                    .all(|thread| thread.group != group || thread.positive_before)
            {
                shares[i] = u16::try_from(self.usage(pid)?).ok();
            }
        }
        Some(shares)
    }

    /// Cores' worth of work of everything together, in permille of one core.
    pub(crate) fn busy_permille(&self) -> Option<u32> {
        self.measured.then_some(self.busy_permille)
    }
}
