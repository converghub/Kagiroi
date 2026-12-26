//! The forwarded FIDO device's changes for a Linux libOS (stage B7-4,
//! `SYS_EXO_FIDO_DEVICE_V1`).
//!
//! A libOS answers a `NETLINK_KOBJECT_UEVENT` monitor itself: its
//! subscription, port, socket options, filter and the libudev packet it
//! reads are the libOS's. What only the Kernel holds is asked here: a
//! descriptor that rings when the device was attached or removed
//! (`OP_OPEN_EVENTS_V1`, the waiting end of a bell pair whose other end the
//! Kernel holds; `abi::poll_arm` waits on it and acknowledges it), whether
//! the caller may receive the device's changes (`OP_SUBSCRIBE_V1`: only a
//! process holding the FIDO grant of its initial image), and the changes
//! themselves as fixed records (`OP_NEXT_EVENT_V1`, the same grant). A
//! process without the grant opens a descriptor that never rings and reads
//! nothing. Every record is fixed-size and little-endian.

/// x0: a new descriptor in the caller's table, the waiting end of a bell
/// whose other end the Kernel holds; x1 = 0 or `EVENTS_CLOEXEC_V1`, x2..x5
/// zero. It rings only once subscribed. Returns the descriptor.
pub const OP_OPEN_EVENTS_V1: u64 = 1;
/// x0: x1 = such a descriptor of the caller's table, x2..x5 zero. With the
/// caller's FIDO grant, each later change of the device rings it. Returns
/// the cursor of the latest change (the libOS reads after it); EACCES
/// without the grant, EINVAL for another descriptor.
pub const OP_SUBSCRIBE_V1: u64 = 2;
/// x0: x1 = a cursor, x2 = the output, x3 = its size (`EVENT_RECORD_BYTES_V1`),
/// x4..x5 zero. With the caller's FIDO grant: 0 when no change follows the
/// cursor; `NEXT_EVENT_V1` with the first change after it written; or
/// `NEXT_LOST_V1` when changes after it were lost (the record's `seq` is the
/// cursor to read after). EACCES without the grant.
pub const OP_NEXT_EVENT_V1: u64 = 3;

/// Query an already claimed handle. x1 is the held number, x2 one field.
/// Scalar fields use the return register. Only FIELD_DESCRIPTOR copies to
/// x3 with the capacity in x4. x5 and all unused arguments must be zero.
pub const OP_HANDLE_V1: u64 = 4;
pub const FIELD_DESCRIPTOR_LENGTH: u64 = 1;
pub const FIELD_DESCRIPTOR: u64 = 2;
pub const FIELD_PRODUCT: u64 = 3;
pub const FIELD_PRESENT: u64 = 4;
pub const FIELD_PORT: u64 = 5;

/// Caller-local endpoint. With x1 = PROBE_V1 and x2 = 0, succeed only
/// for the current grant holder and a present device. With x1 = CLAIM_V1
/// and x2 an admissible description word, allocate a fresh handle. No
/// caller supplies an owner, an identity or a hotplug generation. x3..5
/// are zero. EOPNOTSUPP leaves the original operation to its normal route.
pub const OP_ENDPOINT_V1: u64 = 5;
pub const PROBE_V1: u64 = 0;
pub const CLAIM_V1: u64 = 1;

/// A retained description has one of three access modes. Nothing else
/// except the supported status and close-on-exec bits may be installed.
pub const fn admissible_word(word: u32) -> bool {
    use crate::boot_view::{O_CLOEXEC, O_LARGEFILE, O_NOFOLLOW, O_NONBLOCK};
    word & !(3 | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC | O_LARGEFILE) == 0 && word & 3 != 3
}

pub const EVENTS_CLOEXEC_V1: u64 = 0o2_000_000;
pub const NEXT_EVENT_V1: i64 = 1;
pub const NEXT_LOST_V1: i64 = 2;
pub const EVENT_RECORD_BYTES_V1: usize = 32;

/// One change of the device: its sequence number, whether it was attached
/// (or removed), and the identity it had.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventRecordV1 {
    pub seq: u64,
    pub generation: u64,
    pub vendor: u16,
    pub product: u16,
    pub port: u8,
    pub interface: u8,
    pub added: bool,
}

impl EventRecordV1 {
    pub fn to_bytes(self) -> [u8; EVENT_RECORD_BYTES_V1] {
        let mut out = [0u8; EVENT_RECORD_BYTES_V1];
        out[0..8].copy_from_slice(&self.seq.to_le_bytes());
        out[8..16].copy_from_slice(&self.generation.to_le_bytes());
        out[16..18].copy_from_slice(&self.vendor.to_le_bytes());
        out[18..20].copy_from_slice(&self.product.to_le_bytes());
        out[20] = self.port;
        out[21] = self.interface;
        out[22] = u8::from(self.added);
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        let raw: &[u8; EVENT_RECORD_BYTES_V1] =
            raw.get(..EVENT_RECORD_BYTES_V1)?.try_into().ok()?;
        if raw[22] > 1 || raw[23..] != [0; 9] {
            return None;
        }
        Some(Self {
            seq: u64::from_le_bytes(raw[0..8].try_into().ok()?),
            generation: u64::from_le_bytes(raw[8..16].try_into().ok()?),
            vendor: u16::from_le_bytes([raw[16], raw[17]]),
            product: u16::from_le_bytes([raw[18], raw[19]]),
            port: raw[20],
            interface: raw[21],
            added: raw[22] == 1,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_record_round_trips_and_refuses_unknown_bytes() {
        let event = EventRecordV1 {
            seq: 7,
            generation: 0x22,
            vendor: 0x1050,
            product: 0x0407,
            port: 1,
            interface: 2,
            added: true,
        };
        let bytes = event.to_bytes();
        assert_eq!(EventRecordV1::from_bytes(&bytes), Some(event));
        assert_eq!(EventRecordV1::from_bytes(&bytes[..31]), None);
        let mut odd = bytes;
        odd[22] = 2;
        assert_eq!(EventRecordV1::from_bytes(&odd), None);
        let mut padded = bytes;
        padded[31] = 1;
        assert_eq!(EventRecordV1::from_bytes(&padded), None);
    }
}
