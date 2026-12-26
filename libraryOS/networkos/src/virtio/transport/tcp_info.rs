//! Linux TCP_INFO fields provided by the TCP owner. Chromium tests the returned
//! length before using tcpi_rtt. Publish that field only after an RTT sample.
use super::{TcpSlot, send_window::SendWindow};
use crate::proto::tcp::TcpPhase;

const PREFIX: usize = 76;
const KEY: u64 = abi::net::stream::option_key(6, 11); // SOL_TCP, TCP_INFO

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct TcpInfo {
    pub(super) phase: u8,
    pub(super) congestion: u8,
    pub(super) retries: u8,
    pub(super) send_mss: u32,
    pub(super) receive_mss: u32,
    pub(super) rto_us: u32,
    pub(super) rtt_us: Option<u32>,
    pub(super) variance_us: u32,
}

impl TcpInfo {
    fn for_slot(phase: TcpPhase, ipv6: bool, window: Option<&SendWindow>) -> Self {
        let mut sample = window.map_or_else(Self::default, SendWindow::info);
        sample.phase = match phase {
            TcpPhase::Established => 1,
            TcpPhase::SynSent => 2,
            TcpPhase::FinWait1 => 4,
            TcpPhase::FinWait2 => 5,
            TcpPhase::Closed => 7,
            TcpPhase::CloseWait => 8,
            TcpPhase::LastAck => 9,
            TcpPhase::Closing => 11,
        };
        sample.receive_mss = u32::from(super::tcp::receive_mss(ipv6));
        sample
    }
    fn encode(self, out: &mut [u8; PREFIX]) -> usize {
        out[0] = self.phase;
        out[1] = self.congestion;
        out[2] = self.retries;
        out[4] = self.retries;
        out[8..12].copy_from_slice(&self.rto_us.to_le_bytes());
        out[16..20].copy_from_slice(&self.send_mss.to_le_bytes());
        out[20..24].copy_from_slice(&self.receive_mss.to_le_bytes());
        if let Some(rtt) = self.rtt_us {
            out[68..72].copy_from_slice(&rtt.to_le_bytes());
            out[72..76].copy_from_slice(&self.variance_us.to_le_bytes());
            PREFIX
        } else {
            24
        }
    }
}

impl TcpSlot {
    pub(super) fn publish_tcp_info(&mut self) {
        let Some(stream) = self.receive_stream.as_mut() else {
            return;
        };
        let next = TcpInfo::for_slot(self.conn.phase, self.is_v6, self.send_window.as_ref());
        if self.last_info != Some(next) {
            let mut bytes = [0; PREFIX];
            let len = next.encode(&mut bytes);
            if stream.publish_option(KEY, &bytes[..len]) {
                self.last_info = Some(next);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rtt_field_exists_only_after_an_ack_sample_and_uses_microseconds() {
        let mut window = SendWindow::new(100, 300, 65535, 1440, 1);
        let mut data = [0; PREFIX];
        let fresh = TcpInfo::for_slot(TcpPhase::Established, false, Some(&window));
        assert_eq!(fresh.encode(&mut data), 24);
        assert_eq!(data[0], 1);
        assert_eq!(u32::from_le_bytes(data[16..20].try_into().unwrap()), 1440);
        let segment = window
            .plan(400, 2)
            .expect("live window")
            .expect("queued data");
        window.published(segment, 2);
        assert_eq!(window.acknowledge(300, 500, 65535, true, 7), 400);
        let updated = TcpInfo::for_slot(TcpPhase::CloseWait, false, Some(&window));
        assert_eq!(updated.encode(&mut data), PREFIX);
        assert_eq!(data[0], 8);
        assert_eq!(
            u32::from_le_bytes(data[68..72].try_into().unwrap()),
            (5_000_000 / super::super::SCHED_HZ) as u32
        );
    }
}
