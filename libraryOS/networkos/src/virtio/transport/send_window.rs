//! The TX ring retains every unacknowledged byte. Only a cumulative ACK can
//! advance its consumer. A NIC publication advances SND.NXT independently.
use super::SCHED_HZ;

const MAX_RETRIES: u8 = 8;

fn syn_option(mut options: &[u8], wanted: u8, value_len: usize) -> Option<&[u8]> {
    while let Some((&kind, tail)) = options.split_first() {
        match kind {
            0 => break,
            1 => options = tail,
            _ => {
                let n = usize::from(*tail.first()?);
                if n < 2 || n > options.len() {
                    return None;
                }
                if kind == wanted && n == 2 + value_len {
                    return Some(&options[2..n]);
                }
                options = &options[n..];
            }
        }
    }
    None
}
pub(super) fn peer_shift(options: &[u8]) -> Option<u8> {
    Some(syn_option(options, 3, 1)?[0].min(14))
}
pub(super) fn peer_mss(options: &[u8], ipv6: bool) -> usize {
    syn_option(options, 2, 2)
        .map(|v| u16::from_be_bytes([v[0], v[1]]))
        .filter(|v| *v != 0)
        .map(|v| usize::from(v.min(super::tcp::receive_mss(ipv6))))
        .unwrap_or(if ipv6 { 1220 } else { 536 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    New,
    Fast,
    Timeout,
    Reopen,
    Probe,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Segment {
    pub action: Action,
    pub offset: usize,
    pub sequence: u32,
    pub len: usize,
}
#[derive(Debug)]
pub(super) struct SendWindow {
    una: u32,
    flight: usize,
    window: usize,
    wl_seq: u32,
    wl_ack: u32,
    mss: usize,
    cwnd: usize,
    threshold: usize,
    avoidance_bytes: usize,
    duplicates: u8,
    recovery_end: Option<u32>,
    pending: Option<Action>,
    timer: u64,
    rto: u64,
    srtt: Option<u64>,
    variance: u64,
    sample: Option<(u32, u64)>,
    retries: u8,
    persist: u64,
}

impl SendWindow {
    pub fn new(una: u32, peer_seq: u32, window: u32, mss: usize, now: u64) -> Self {
        Self {
            una,
            flight: 0,
            window: window as usize,
            wl_seq: peer_seq,
            wl_ack: una,
            mss,
            cwnd: (4 * mss).min((2 * mss).max(4380)),
            threshold: usize::MAX,
            avoidance_bytes: 0,
            duplicates: 0,
            recovery_end: None,
            pending: None,
            timer: now,
            rto: SCHED_HZ,
            srtt: None,
            variance: 0,
            sample: None,
            retries: 0,
            persist: SCHED_HZ,
        }
    }
    pub(super) fn info(&self) -> super::tcp_info::TcpInfo {
        let micros = |ticks: u64| {
            (ticks.saturating_mul(1_000_000) / SCHED_HZ.max(1)).min(u64::from(u32::MAX)) as u32
        };
        super::tcp_info::TcpInfo {
            congestion: if self.retries != 0 {
                4
            } else if self.recovery_end.is_some() {
                3
            } else {
                0
            },
            retries: self.retries,
            send_mss: self.mss as u32,
            rto_us: micros(self.rto),
            rtt_us: self.srtt.map(micros),
            variance_us: micros(self.variance),
            ..Default::default()
        }
    }
    pub fn next_seq(&self) -> u32 {
        self.una.wrapping_add(self.flight as u32)
    }
    pub(super) fn next_deadline(&self, queued: usize, now: u64) -> Option<u64> {
        if queued == 0 {
            return None;
        }
        if self.window == 0 {
            return Some(self.timer.saturating_add(self.persist));
        }
        if self.pending.is_some() || self.flight < self.window.min(self.cwnd).min(queued) {
            return Some(now);
        }
        Some(self.timer.saturating_add(self.rto))
    }

    pub fn plan(&self, queued: usize, now: u64) -> Result<Option<Segment>, ()> {
        if queued == 0 {
            return Ok(None);
        }
        let elapsed = super::tcp_elapsed(now, self.timer);
        let (action, offset, len) = if self.window == 0 {
            if elapsed < self.persist {
                return Ok(None);
            }
            (Action::Probe, 0, 1)
        } else if self.flight != 0 && (self.pending.is_some() || elapsed >= self.rto) {
            let action = self.pending.unwrap_or(Action::Timeout);
            if action == Action::Timeout && self.retries >= MAX_RETRIES {
                return Err(());
            }
            (action, 0, self.flight.min(self.window).min(self.mss))
        } else {
            let limit = self.window.min(self.cwnd).min(queued);
            (
                Action::New,
                self.flight,
                limit.saturating_sub(self.flight).min(self.mss),
            )
        };
        Ok((len != 0).then_some(Segment {
            action,
            offset,
            sequence: self.una.wrapping_add(offset as u32),
            len,
        }))
    }
    // Call only after the device accepted this transmission.
    pub fn published(&mut self, seg: Segment, now: u64) -> usize {
        // Previously transmitted bytes in this actual NIC publication. A first
        // zero-window probe can be new data; only a repeated probe overlaps.
        let retransmitted = self.flight.saturating_sub(seg.offset).min(seg.len);
        match seg.action {
            Action::New => {
                if self.flight == 0 {
                    self.timer = now;
                }
                self.flight += seg.len;
                if self.sample.is_none() && self.retries == 0 && self.recovery_end.is_none() {
                    self.sample = Some((self.next_seq(), now));
                }
            }
            Action::Probe => {
                self.flight = self.flight.max(1);
                self.timer = now;
                self.sample = None;
                self.persist = (2 * self.persist).min(60 * SCHED_HZ);
            }
            Action::Timeout | Action::Fast | Action::Reopen => {
                self.sample = None;
                self.timer = now;
                self.pending = None;
                if seg.action == Action::Timeout {
                    if self.retries == 0 {
                        self.threshold = (self.flight / 2).max(2 * self.mss);
                    }
                    self.cwnd = self.mss;
                    self.avoidance_bytes = 0;
                    self.duplicates = 0;
                    self.recovery_end = None;
                    self.retries += 1;
                    self.rto = (self.rto * 2).min(60 * SCHED_HZ);
                }
            }
        }
        retransmitted
    }
    fn measure(&mut self, delta: u64) {
        let measured = delta.max(1);
        match self.srtt {
            Some(old) => {
                self.variance = (3 * self.variance + old.abs_diff(measured)) / 4;
                self.srtt = Some((7 * old + measured) / 8);
            }
            None => {
                self.variance = measured / 2;
                self.srtt = Some(measured);
            }
        }
        self.rto = (self.srtt.unwrap_or(measured) + (4 * self.variance).max(1))
            .clamp(SCHED_HZ, 60 * SCHED_HZ);
    }
    // Caller consumes the returned prefix once from the retained TX ring.
    pub fn acknowledge(
        &mut self,
        seq: u32,
        ack: u32,
        window: u32,
        pure_ack: bool,
        now: u64,
    ) -> usize {
        let newly = ack.wrapping_sub(self.una) as usize;
        if newly > self.flight {
            return 0;
        }
        let advertised = window as usize;
        let old_window = self.window;
        let seq_delta = seq.wrapping_sub(self.wl_seq) as i32;
        let recent = seq_delta > 0 || (seq_delta == 0 && ack.wrapping_sub(self.wl_ack) as i32 >= 0);
        if recent {
            self.window = advertised;
            self.wl_seq = seq;
            self.wl_ack = ack;
            if old_window != self.window {
                self.persist = SCHED_HZ;
                if old_window == 0 && self.flight > newly {
                    self.pending = Some(Action::Reopen);
                }
                if self.window == 0 {
                    self.timer = now;
                }
            }
        }
        if newly == 0 {
            if self.flight != 0 && pure_ack && recent && advertised == old_window && advertised != 0
            {
                self.duplicates = self.duplicates.saturating_add(1);
                if self.duplicates == 3 && self.recovery_end.is_none() {
                    self.threshold = (self.flight / 2).max(2 * self.mss);
                    self.cwnd = self.threshold + 3 * self.mss;
                    self.recovery_end = Some(self.next_seq());
                    self.pending = Some(Action::Fast);
                } else if self.duplicates > 3 && self.recovery_end.is_some() {
                    self.cwnd = self.cwnd.saturating_add(self.mss);
                }
            }
            return 0;
        }
        if let Some((until, start)) = self.sample
            && (ack.wrapping_sub(until) as i32) >= 0
        {
            self.measure(super::tcp_elapsed(now, start));
            self.sample = None;
        }
        self.una = ack;
        self.flight -= newly;
        self.timer = now;
        self.retries = 0;
        self.duplicates = 0;
        if let Some(end) = self.recovery_end {
            if (ack.wrapping_sub(end) as i32) >= 0 {
                self.cwnd = self.threshold;
                self.recovery_end = None;
                self.pending = None;
            } else {
                self.cwnd = self
                    .cwnd
                    .saturating_sub(newly)
                    .saturating_add(self.mss)
                    .max(self.mss);
                self.pending = Some(Action::Fast);
            }
        } else if self.cwnd < self.threshold {
            self.cwnd = self.cwnd.saturating_add(self.mss.min(newly));
        } else {
            self.avoidance_bytes = self.avoidance_bytes.saturating_add(newly);
            if self.avoidance_bytes >= self.cwnd {
                self.avoidance_bytes -= self.cwnd;
                self.cwnd = self.cwnd.saturating_add(self.mss);
            }
        }
        if self.flight == 0 {
            self.pending = None;
        }
        newly
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peer_shift_is_negotiated_on_the_syn_and_preserves_a_wide_window() {
        assert_eq!(peer_shift(&[2, 4, 5, 180, 1, 3, 3, 6]), Some(6));
        assert_eq!(peer_shift(&[3, 3, 255, 0]), Some(14));
        assert_eq!(peer_shift(&[0, 3, 3, 5]), None);
        assert_eq!(peer_shift(&[3, 5, 1]), None);
        let mut window = SendWindow::new(1, 2, 16, 1440, 0);
        window.acknowledge(3, 1, 1 << 18, true, 8);
        assert_eq!(window.window, 262144);
    }
    #[test]
    fn empty_and_full_windows_set_only_their_next_wire_deadline() {
        let mut w = SendWindow::new(10, 20, 1, 1440, 100);
        assert_eq!(w.next_deadline(0, 110), None);
        assert_eq!(w.next_deadline(200, 110), Some(110));
        let first = w.plan(200, 110).unwrap().unwrap();
        w.published(first, 110);
        assert_eq!(w.next_deadline(200, 120), Some(110 + SCHED_HZ));
        let closed = SendWindow::new(10, 20, 0, 1440, 100);
        assert_eq!(closed.next_deadline(200, 120), Some(100 + SCHED_HZ));
    }

    #[test]
    fn publication_after_poll_sample_has_no_elapsed_retransmit_time() {
        let mut s = SendWindow::new(10, 40, 8192, 1460, 100);
        let new = s.plan(1460, 100).unwrap().unwrap();
        s.published(new, 101);
        assert!(s.plan(1460, 100).unwrap().is_none());
        assert!(s.plan(1460, 101 + SCHED_HZ - 1).unwrap().is_none());
        assert_eq!(
            s.plan(1460, 101 + SCHED_HZ).unwrap().unwrap().action,
            Action::Timeout
        );
    }
    #[test]
    fn pipelines_wrapped_sequences_and_credits_only_cumulative_ack() {
        let una = u32::MAX - 2000;
        let mut s = SendWindow::new(una, 10, 9000, 1460, 0);
        for i in 0..3 {
            let seg = s.plan(9000, 0).unwrap().unwrap();
            assert_eq!(
                (seg.action, seg.len, seg.offset),
                (Action::New, 1460, 1460 * i)
            );
            s.published(seg, 0);
        }
        assert!(s.plan(9000, 1).unwrap().is_none());
        assert_eq!(s.acknowledge(10, una.wrapping_add(5000), 9000, true, 1), 0);
        let ack = una.wrapping_add(2180);
        assert_eq!(s.acknowledge(10, ack, 9000, true, 2), 2180);
        assert_eq!(s.acknowledge(9, ack, 12, true, 2), 0);
        assert_eq!(s.window, 9000);
        assert_eq!(
            s.plan(7000, 2).unwrap().unwrap().sequence,
            una.wrapping_add(4380)
        );
    }
    #[test]
    fn loss_replays_retained_bytes_and_closes_congestion_window() {
        let mut s = SendWindow::new(100, 10, 12000, 1000, 0);
        for _ in 0..4 {
            let seg = s.plan(5000, 0).unwrap().unwrap();
            s.published(seg, 0);
        }
        for _ in 0..3 {
            assert_eq!(s.acknowledge(10, 100, 12000, true, 1), 0);
        }
        let fast = s.plan(5000, 1).unwrap().unwrap();
        assert_eq!((fast.action, fast.offset), (Action::Fast, 0));
        assert_eq!(s.plan(5000, 1).unwrap(), Some(fast));
        s.published(fast, 1);
        assert_eq!(s.acknowledge(10, 1100, 12000, true, 3), 1000);
        let partial = s.plan(4000, 3).unwrap().unwrap();
        assert_eq!(partial.action, Action::Fast);
        s.published(partial, 3);
        assert_eq!(s.acknowledge(10, 4100, 12000, true, 4), 3000);
        assert_eq!(s.cwnd, 2000);
        assert!(s.srtt.is_none());
        let next = s.plan(2000, 5).unwrap().unwrap();
        s.published(next, 5);
        let retry = s.plan(2000, SCHED_HZ + 5).unwrap().unwrap();
        assert_eq!(retry.action, Action::Timeout);
        s.published(retry, SCHED_HZ + 5);
        assert_eq!((s.rto, s.cwnd), (2 * SCHED_HZ, 1000));
    }
    #[test]
    fn zero_window_probe_repeats_without_timeout_or_double_credit() {
        let mut s = SendWindow::new(99, 8, 0, 536, 0);
        for now in [SCHED_HZ, 3 * SCHED_HZ, 7 * SCHED_HZ] {
            let seg = s.plan(20, now).unwrap().unwrap();
            assert_eq!((seg.action, seg.len, seg.sequence), (Action::Probe, 1, 99));
            s.published(seg, now);
            assert_eq!(s.next_seq(), 100);
        }
        assert_eq!(s.acknowledge(8, 99, 2048, true, 8 * SCHED_HZ), 0);
        let seg = s.plan(20, 8 * SCHED_HZ).unwrap().unwrap();
        assert_eq!(seg.action, Action::Reopen);
        s.published(seg, 8 * SCHED_HZ);
        assert_eq!(s.acknowledge(8, 100, 2048, true, 8 * SCHED_HZ + 1), 1);
        assert_eq!(s.plan(19, 8 * SCHED_HZ + 1).unwrap().unwrap().len, 19);
    }
    #[test]
    fn mss_is_bounded_by_the_peer_option_and_path() {
        assert_eq!(peer_mss(&[1, 2, 4, 2, 0], false), 512);
        assert_eq!(peer_mss(&[2, 4, 255, 255], true), 1440);
        assert_eq!(peer_mss(&[2, 5, 0], false), 536);
        assert_eq!(peer_mss(&[0, 2, 4, 0, 1], true), 1220);
    }
}
