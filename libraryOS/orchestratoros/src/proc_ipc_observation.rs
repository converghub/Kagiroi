//! What the launching parent observed of one process IPC launch, as data.
//!
//! On the native target the creator (OrchestratorOS) holds the receiver and
//! the requester (DisplayOS) holds the record stream. This is the one message
//! that carries the observation from the first to the second on the spawn
//! response ring, and the app-effect edges the second writes for it. Counts
//! and reply bytes only: no capability travels here, and nothing in this
//! module grants or decides anything.
use abi::klog2::KlogAppEffectEdge;
use abi::proc_ipc::PROC_IPC_REPLY_MAX;

/// Response-ring entry kind. Never a `SpawnResponseV2`.
pub const RESPONSE_KIND: u32 = 0x103;
pub const BYTES: usize = 128;
const MAGIC: &[u8; 8] = b"KGPIPCO1";
const VERSION: u16 = 1;

/// App-effect codes ("PI"). One launch writes each of the first three once.
pub const EFFECT_PARENT: u32 = 0x5049_0001;
pub const EFFECT_REPLY: u32 = 0x5049_0002;
pub const EFFECT_REAP: u32 = 0x5049_0003;
/// A message of this kind that did not decode or did not match a launch.
pub const EFFECT_INVALID: u32 = 0x5049_00ff;

/// The parent's final observation, taken when the child has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParentObservationV1 {
    pub spawn_trace: u64,
    pub spawn_seq: u64,
    pub pid: u32,
    /// Low half of the registered request token: the tag the child prints.
    pub trace_tag: u32,
    /// Notifications the Kernel counted on the parent's EventTx for this launch.
    pub signals: u32,
    /// Replies the receiver adopted for the registered request: none or one.
    pub adopted: u32,
    pub reply_len: u32,
    pub reply: [u8; PROC_IPC_REPLY_MAX],
}

impl ParentObservationV1 {
    pub const fn new(spawn_trace: u64, spawn_seq: u64, pid: u32, trace_tag: u32) -> Self {
        Self {
            spawn_trace,
            spawn_seq,
            pid,
            trace_tag,
            signals: 0,
            adopted: 0,
            reply_len: 0,
            reply: [0; PROC_IPC_REPLY_MAX],
        }
    }

    pub fn reply(&self) -> &[u8] {
        &self.reply[..(self.reply_len as usize).min(PROC_IPC_REPLY_MAX)]
    }

    fn canonical(&self) -> bool {
        self.spawn_seq != 0
            && abi::proc::is_dynamic_pid_v1(self.pid)
            && self.trace_tag != 0
            && self.adopted <= 1
            && self.reply_len as usize <= PROC_IPC_REPLY_MAX
            && (self.adopted == 1 || self.reply_len == 0)
            && self.reply[self.reply_len as usize..]
                .iter()
                .all(|byte| *byte == 0)
    }

    pub fn encode(&self) -> Option<[u8; BYTES]> {
        if !self.canonical() {
            return None;
        }
        let mut bytes = [0; BYTES];
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..10].copy_from_slice(&VERSION.to_le_bytes());
        bytes[10..12].copy_from_slice(&(BYTES as u16).to_le_bytes());
        bytes[12..16].copy_from_slice(&self.pid.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.spawn_trace.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.spawn_seq.to_le_bytes());
        bytes[32..36].copy_from_slice(&self.trace_tag.to_le_bytes());
        bytes[36..40].copy_from_slice(&self.signals.to_le_bytes());
        bytes[40..44].copy_from_slice(&self.adopted.to_le_bytes());
        bytes[44..48].copy_from_slice(&self.reply_len.to_le_bytes());
        bytes[48..48 + PROC_IPC_REPLY_MAX].copy_from_slice(&self.reply);
        Some(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; BYTES] = bytes.try_into().ok()?;
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let wide = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        if &bytes[..8] != MAGIC
            || bytes[8..10] != VERSION.to_le_bytes()
            || bytes[10..12] != (BYTES as u16).to_le_bytes()
            || bytes[48 + PROC_IPC_REPLY_MAX..]
                .iter()
                .any(|byte| *byte != 0)
        {
            return None;
        }
        let mut reply = [0; PROC_IPC_REPLY_MAX];
        reply.copy_from_slice(&bytes[48..48 + PROC_IPC_REPLY_MAX]);
        let value = Self {
            pid: word(12),
            spawn_trace: wide(16),
            spawn_seq: wide(24),
            trace_tag: word(32),
            signals: word(36),
            adopted: word(40),
            reply_len: word(44),
            reply,
        };
        value.canonical().then_some(value)
    }

    /// The two edges of the parent's side. The reply edge carries the reply's
    /// length and its first eight bytes; a longer reply shows as its length.
    pub fn edges(&self) -> [KlogAppEffectEdge; 2] {
        let mut head = [0; 8];
        let shown = self.reply().len().min(8);
        head[..shown].copy_from_slice(&self.reply()[..shown]);
        [
            KlogAppEffectEdge {
                line_seq: self.spawn_seq,
                effect_code: EFFECT_PARENT,
                status_code: self.signals,
                target_entity_id: self.pid,
                flags: self.adopted,
            },
            KlogAppEffectEdge {
                line_seq: u64::from_le_bytes(head),
                effect_code: EFFECT_REPLY,
                status_code: self.reply_len,
                target_entity_id: self.pid,
                flags: self.trace_tag,
            },
        ]
    }
}

/// The requester's own edge: what its first and its second take of the
/// child's exit status returned (the second as the Kernel's signed result).
pub const fn reap_edge(spawn_seq: u64, pid: u32, first: i32, second: i32) -> KlogAppEffectEdge {
    KlogAppEffectEdge {
        line_seq: spawn_seq,
        effect_code: EFFECT_REAP,
        status_code: second as u32,
        target_entity_id: pid,
        flags: first as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ParentObservationV1 {
        let mut value = ParentObservationV1::new(
            abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            4,
            (1 << abi::proc::PID_INDEX_BITS_V1) | 7,
            0x0123_4567,
        );
        value.signals = 1;
        value.adopted = 1;
        value.reply_len = 4;
        value.reply[..4].copy_from_slice(b"pong");
        value
    }

    #[test]
    fn the_observation_survives_the_ring_unchanged() {
        let value = sample();
        let bytes = value.encode().unwrap();
        assert_eq!(ParentObservationV1::decode(&bytes), Some(value));
        assert_eq!(ParentObservationV1::decode(&bytes[..BYTES - 1]), None);
        for at in [0, 8, 10, BYTES - 1] {
            let mut changed = bytes;
            changed[at] ^= 1;
            assert_eq!(ParentObservationV1::decode(&changed), None);
        }
    }

    #[test]
    fn a_reply_without_an_adoption_is_not_an_observation() {
        let mut value = sample();
        value.adopted = 0;
        assert!(value.encode().is_none());
        value.reply_len = 0;
        assert!(value.encode().is_none(), "bytes beyond the length");
        value.reply = [0; PROC_IPC_REPLY_MAX];
        assert!(value.encode().is_some());
        value.adopted = 2;
        assert!(value.encode().is_none());
        let mut fixed = sample();
        fixed.pid = 3;
        assert!(fixed.encode().is_none(), "a fixed service is not a launch");
    }

    #[test]
    fn the_edges_carry_counts_and_the_reply_but_no_capability() {
        let value = sample();
        let [parent, reply] = value.edges();
        assert_eq!(
            (parent.effect_code, parent.status_code, parent.flags),
            (EFFECT_PARENT, 1, 1)
        );
        assert_eq!(parent.line_seq, 4);
        assert_eq!(reply.line_seq.to_le_bytes(), *b"pong\0\0\0\0");
        assert_eq!((reply.status_code, reply.flags), (4, 0x0123_4567));
        let reap = reap_edge(4, value.pid, 0, -abi::errno::ENOENT as i32);
        assert_eq!(reap.status_code as i32, -(abi::errno::ENOENT as i32));
        assert_eq!(reap.flags, 0);
    }
}
