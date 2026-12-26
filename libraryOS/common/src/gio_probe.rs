//! Fixed GIO diagnostic data. These codecs carry observations, never launch
//! authority, current liveness, GTK rendering or CPU-service acceptance.
extern crate alloc;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const VERSION: u16 = 1;
pub const SOURCE: &str = "gio_proxy_diagnostic_v1";
pub const APP_ID: &str = "org.kagiroi.GioProxyProbe";
pub const ENTRY_PATH: &str = "/usr/bin/gtk-dbus-proxy-probe";
pub const BUS_ADDRESS: &str = "unix:path=/run/user/0/bus";
pub const IDENTITY_RESPONSE_KIND: u32 = 6;
/// Entire registered Storage span, including its 24-byte header. Kernel's
/// strict sink owns at most 64 physical 4KiB pages; data capacity is smaller.
pub const OUTPUT_RING_BYTES: usize = 256 * 1024;
pub const MAX_STDOUT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_OBSERVER_BYTES: usize = 128 * 1024;
pub const OBSERVER_SCHEMA: u32 = 2;
/// Fixed JSON v2 producer bound: 128 * 7048 record bytes + 4096 summary bytes.
/// This bounds accumulation, not the burst a smaller live ring can retain.
/// Test-only documentation of the bound; no production code reads it.
#[cfg(test)]
const MAX_PRODUCER_STDOUT_BYTES: usize = 906_240;
pub const STOP_AFTER_MS: u64 = 120_000;
pub const RETIRE_AFTER_MS: u64 = 150_000;
const CHUNK_PAYLOAD_BYTES: usize = 1536;
#[cfg(test)]
const WRITER_BIT: u64 = 1 << 63;

fn nonzero(v: &[u8; 32]) -> bool {
    v.iter().any(|b| *b != 0)
}
pub fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// The sole fixed producer recipe. Executing these bytes still requires the
/// Orchestrator-private GIO admission and an actual strict stdout capability.
pub fn spawn_request(image: &[u8]) -> Option<Vec<u8>> {
    use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
    if !image.starts_with(b"\x7fELF") {
        return None;
    }
    let image_digest = digest(image);
    let mut b = crate::spawn_request::SpawnRequestBuilderV3::new();
    b.set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&image_digest)
        .set_image(ImageKind::ELF, image)
        // A direct ELF owns the UserPosix plan's private dynamic lease. The
        // OCI staging namespace is not an assertion about that leased owner.
        .set_namespace_hint(abi::namespace::NamespaceId::unbound())
        .set_dbus_flags(abi::spawn::DBUS_POLICY_FLAG_INTERNAL_BUS);
    for a in [ENTRY_PATH, "--address", BUS_ADDRESS] {
        b.add_arg(a);
    }
    for a in [
        "XDG_RUNTIME_DIR=/run/user/0",
        "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/0/bus",
        "HOME=/root",
        "LANG=C.UTF-8",
    ] {
        b.add_env(a);
    }
    b.build().ok()
}

/// Host supplies immutable inputs, never a synthetic guest clock epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpecSeedV1 {
    pub scope_digest: [u8; 32],
    pub rootfs_digest: [u8; 32],
    pub image_digest: [u8; 32],
    pub layout_digest: [u8; 32],
    pub observer_link_vaddr: u64,
    pub observer_bytes: u32,
    pub observer_schema: u32,
}
impl SpecSeedV1 {
    pub const BYTES: usize = 160;
    pub fn valid(&self) -> bool {
        nonzero(&self.scope_digest)
            && nonzero(&self.rootfs_digest)
            && nonzero(&self.image_digest)
            && nonzero(&self.layout_digest)
            && self.observer_link_vaddr != 0
            && self.observer_bytes != 0
            && self.observer_bytes as usize <= MAX_OBSERVER_BYTES
            && self.observer_schema == OBSERVER_SCHEMA
            && self
                .observer_link_vaddr
                .checked_add(self.observer_bytes as u64)
                .is_some()
    }
    /// Caller must pass one actual guest monotonic observation. The codec
    /// neither obtains time nor promotes this arithmetic to clock authority.
    pub fn at_guest_start(self, now: u64) -> Option<SpecV1> {
        if !self.valid() {
            return None;
        }
        Some(SpecV1 {
            scope_digest: self.scope_digest,
            rootfs_digest: self.rootfs_digest,
            image_digest: self.image_digest,
            layout_digest: self.layout_digest,
            observer_link_vaddr: self.observer_link_vaddr,
            observer_bytes: self.observer_bytes,
            observer_schema: self.observer_schema,
            start_ms: now,
            stop_ms: now.checked_add(STOP_AFTER_MS)?,
            retire_ms: now.checked_add(RETIRE_AFTER_MS)?,
        })
    }
    pub fn encode(&self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut out = [0; Self::BYTES];
        let mut w = Writer::new(&mut out, b"KGPGSD01", Self::BYTES);
        for h in [
            &self.scope_digest,
            &self.rootfs_digest,
            &self.image_digest,
            &self.layout_digest,
        ] {
            w.bytes(h);
        }
        w.u64(self.observer_link_vaddr);
        w.u32(self.observer_bytes);
        w.u32(self.observer_schema);
        Some(out)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes, b"KGPGSD01", Self::BYTES)?;
        let v = Self {
            scope_digest: r.hash()?,
            rootfs_digest: r.hash()?,
            image_digest: r.hash()?,
            layout_digest: r.hash()?,
            observer_link_vaddr: r.u64()?,
            observer_bytes: r.u32()?,
            observer_schema: r.u32()?,
        };
        (r.zero_tail() && v.valid()).then_some(v)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpecV1 {
    pub scope_digest: [u8; 32],
    pub rootfs_digest: [u8; 32],
    pub image_digest: [u8; 32],
    pub layout_digest: [u8; 32],
    pub observer_link_vaddr: u64,
    pub observer_bytes: u32,
    pub observer_schema: u32,
    pub start_ms: u64,
    pub stop_ms: u64,
    pub retire_ms: u64,
}
impl SpecV1 {
    pub const BYTES: usize = 192;
    pub fn seed(&self) -> SpecSeedV1 {
        SpecSeedV1 {
            scope_digest: self.scope_digest,
            rootfs_digest: self.rootfs_digest,
            image_digest: self.image_digest,
            layout_digest: self.layout_digest,
            observer_link_vaddr: self.observer_link_vaddr,
            observer_bytes: self.observer_bytes,
            observer_schema: self.observer_schema,
        }
    }
    pub fn valid(&self) -> bool {
        nonzero(&self.scope_digest)
            && nonzero(&self.rootfs_digest)
            && nonzero(&self.image_digest)
            && nonzero(&self.layout_digest)
            && self.observer_link_vaddr != 0
            && self.observer_bytes != 0
            && self.observer_bytes as usize <= MAX_OBSERVER_BYTES
            && self.observer_schema == OBSERVER_SCHEMA
            && self
                .observer_link_vaddr
                .checked_add(self.observer_bytes as u64)
                .is_some()
            && self.start_ms.checked_add(STOP_AFTER_MS) == Some(self.stop_ms)
            && self.start_ms.checked_add(RETIRE_AFTER_MS) == Some(self.retire_ms)
    }
    pub fn encode(&self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut out = [0; Self::BYTES];
        let mut w = Writer::new(&mut out, b"KGPGSP01", Self::BYTES);
        for hash in [
            &self.scope_digest,
            &self.rootfs_digest,
            &self.image_digest,
            &self.layout_digest,
        ] {
            w.bytes(hash);
        }
        w.u64(self.observer_link_vaddr);
        w.u32(self.observer_bytes);
        w.u32(self.observer_schema);
        w.u64(self.start_ms);
        w.u64(self.stop_ms);
        w.u64(self.retire_ms);
        Some(out)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes, b"KGPGSP01", Self::BYTES)?;
        let v = Self {
            scope_digest: r.hash()?,
            rootfs_digest: r.hash()?,
            image_digest: r.hash()?,
            layout_digest: r.hash()?,
            observer_link_vaddr: r.u64()?,
            observer_bytes: r.u32()?,
            observer_schema: r.u32()?,
            start_ms: r.u64()?,
            stop_ms: r.u64()?,
            retire_ms: r.u64()?,
        };
        (r.zero_tail() && v.valid()).then_some(v)
    }
}

/// Historical admission/loader receipt. A host must independently validate
/// the paused current-address mirror before using this root for a page walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnIdentityV1 {
    pub request_seq: u64,
    pub request_trace: u64,
    pub pid: u32,
    pub pid_generation: u32,
    pub transaction_generation: u64,
    pub mirror_generation: u64,
    pub address_root: u64,
    pub address_space_incarnation: u64,
    pub address_revision: u64,
    pub main_load_bias: u64,
    pub main_entry: u64,
    pub interpreter_load_bias: u64,
    pub dispatch_entry: u64,
    pub image_digest: [u8; 32],
    pub load_snapshot_digest: [u8; 32],
    pub admitted_receipt_digest: [u8; 32],
}
impl SpawnIdentityV1 {
    pub const BYTES: usize = 208;
    pub fn valid_draft(&self) -> bool {
        self.request_seq != 0
            && abi::proc::is_dynamic_pid_v1(self.pid)
            && self.pid_generation == abi::proc::pid_generation_v1(self.pid)
            && self.transaction_generation != 0
            && self.mirror_generation != 0
            && self.address_root != 0
            && self.address_root % 4096 == 0
            && self.address_space_incarnation != 0
            && self.address_revision != 0
            && self.main_entry != 0
            && self.dispatch_entry != 0
            && nonzero(&self.image_digest)
            && nonzero(&self.load_snapshot_digest)
            && nonzero(&self.admitted_receipt_digest)
    }
    pub fn valid(&self) -> bool {
        self.valid_draft()
            && abi::spawn::spawn_trace_requires_stdout_sink_binding(self.request_trace)
    }
    pub fn bind_trace(mut self, trace: u64) -> Option<Self> {
        if self.request_trace != 0 || !self.valid_draft() {
            return None;
        }
        self.request_trace = trace;
        self.valid().then_some(self)
    }
    pub fn observer_vaddr(&self, spec: &SpecV1) -> Option<u64> {
        if !self.valid() || !spec.valid() || self.image_digest != spec.image_digest {
            return None;
        }
        let start = self.main_load_bias.checked_add(spec.observer_link_vaddr)?;
        start.checked_add(spec.observer_bytes as u64)?;
        Some(start)
    }
    pub fn encode(&self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut out = [0; Self::BYTES];
        let mut w = Writer::new(&mut out, b"KGPGID01", Self::BYTES);
        w.u64(self.request_seq);
        w.u64(self.request_trace);
        w.u32(self.pid);
        w.u32(self.pid_generation);
        for value in [
            self.transaction_generation,
            self.mirror_generation,
            self.address_root,
            self.address_space_incarnation,
            self.address_revision,
            self.main_load_bias,
            self.main_entry,
            self.interpreter_load_bias,
            self.dispatch_entry,
        ] {
            w.u64(value);
        }
        w.bytes(&self.image_digest);
        w.bytes(&self.load_snapshot_digest);
        w.bytes(&self.admitted_receipt_digest);
        Some(out)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes, b"KGPGID01", Self::BYTES)?;
        let v = Self {
            request_seq: r.u64()?,
            request_trace: r.u64()?,
            pid: r.u32()?,
            pid_generation: r.u32()?,
            transaction_generation: r.u64()?,
            mirror_generation: r.u64()?,
            address_root: r.u64()?,
            address_space_incarnation: r.u64()?,
            address_revision: r.u64()?,
            main_load_bias: r.u64()?,
            main_entry: r.u64()?,
            interpreter_load_bias: r.u64()?,
            dispatch_entry: r.u64()?,
            image_digest: r.hash()?,
            load_snapshot_digest: r.hash()?,
            admitted_receipt_digest: r.hash()?,
        };
        (r.zero_tail() && v.valid()).then_some(v)
    }
}

/// Test-only model of a paused address mirror; it has no production caller.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PausedAddressMirrorV1 {
    pid: u32,
    root: u64,
    address_revision: u64,
    controls: u64,
}
#[cfg(test)]
impl PausedAddressMirrorV1 {
    /// Caller owns the all-vCPU pause and actual ELF/DWARF/RAM binding. This
    /// checks only the existing authoritative mirror values, never CPU TTBR.
    fn matches(&self, identity: &SpawnIdentityV1) -> bool {
        identity.valid()
            && self.pid == identity.pid
            && self.root == identity.address_root
            && self.address_revision == identity.address_revision
            && self.address_revision != 0
            && self.controls & WRITER_BIT == 0
    }
}

pub fn decode_identity_response(
    bytes: &[u8],
    trace: u64,
) -> Option<(abi::spawn::SpawnResponseV2, SpawnIdentityV1)> {
    let prefix = core::mem::size_of::<abi::spawn::SpawnResponseV2>();
    if prefix != 24 || bytes.len() != prefix + SpawnIdentityV1::BYTES {
        return None;
    }
    let response = abi::spawn::SpawnResponseV2 {
        status: u32::from_le_bytes(bytes[0..4].try_into().ok()?),
        reason: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
        pid: u32::from_le_bytes(bytes[8..12].try_into().ok()?),
        cap_count: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
        req_seq: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
    };
    let identity = SpawnIdentityV1::decode(&bytes[prefix..])?;
    (response.status == abi::spawn::SPAWN_RESP_STATUS_OK
        && response.reason == abi::spawn::SPAWN_REASON_NONE
        && response.cap_count == 0
        && response.pid == identity.pid
        && response.req_seq == identity.request_seq
        && trace == identity.request_trace)
        .then_some((response, identity))
}

/// Early historical identity for the host's fixed snapshot reserve. The
/// producer freezes this packet once and retains it through both records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnAcceptedV1 {
    pub spec: SpecV1,
    pub identity: SpawnIdentityV1,
    pub accepted_ms: u64,
}
impl SpawnAcceptedV1 {
    pub const BYTES: usize = 432;
    pub fn valid(&self) -> bool {
        self.spec.valid()
            && self.identity.valid()
            && self.identity.observer_vaddr(&self.spec).is_some()
            && self.accepted_ms >= self.spec.start_ms
    }
    #[cfg(test)]
    fn matches_spec(&self, spec: &SpecV1) -> bool {
        self.valid() && self.spec == *spec
    }
    pub fn encode(&self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut out = [0; Self::BYTES];
        let mut w = Writer::new(&mut out, b"KGPGAC01", Self::BYTES);
        w.bytes(&self.spec.encode()?);
        w.bytes(&self.identity.encode()?);
        w.u64(self.accepted_ms);
        Some(out)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes, b"KGPGAC01", Self::BYTES)?;
        let v = Self {
            spec: SpecV1::decode(r.bytes(SpecV1::BYTES)?)?,
            identity: SpawnIdentityV1::decode(r.bytes(SpawnIdentityV1::BYTES)?)?,
            accepted_ms: r.u64()?,
        };
        (r.zero_tail() && v.valid()).then_some(v)
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    StopReady = 1,
    Terminal = 2,
}
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    None = 0,
    Deadline = 1,
    SpawnLost = 2,
    SpawnRejected = 3,
    IdentityMissing = 4,
    StdoutLoss = 5,
    RetireDeadline = 6,
    Preparation = 7,
    Replay = 8,
    ProducerUnavailable = 9,
    HostReserve = 10,
}
impl Reason {
    fn decode(v: u32) -> Option<Self> {
        Some(match v {
            0 => Self::None,
            1 => Self::Deadline,
            2 => Self::SpawnLost,
            3 => Self::SpawnRejected,
            4 => Self::IdentityMissing,
            5 => Self::StdoutLoss,
            6 => Self::RetireDeadline,
            7 => Self::Preparation,
            8 => Self::Replay,
            9 => Self::ProducerUnavailable,
            10 => Self::HostReserve,
            _ => return None,
        })
    }
}
pub const FLAG_IDENTITY: u32 = 1;
pub const FLAG_EXIT: u32 = 2;
pub const FLAG_PRODUCER_CLOSED: u32 = 4;
pub const FLAG_POST_EXIT_DRAIN: u32 = 8;
pub const FLAG_KILL_ATTEMPTED: u32 = 16;
pub const FLAG_REAPED: u32 = 32;
pub const FLAG_SNAPSHOT_RELEASED: u32 = 64;
const FLAGS: u32 = 127;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordV1 {
    pub kind: RecordKind,
    pub spec: SpecV1,
    pub identity: Option<SpawnIdentityV1>,
    pub request_trace: u64,
    pub request_seq: u64,
    pub sequence: u64,
    pub emitted_ms: u64,
    pub target_pid: u32,
    pub target_generation: u32,
    pub flags: u32,
    pub exit_status: i32,
    /// 0=not attempted, 1=known accepted, 2=known error; never a reap proof.
    pub kill_status: u32,
    /// Actual consuming waitpid result, meaningful only with FLAG_REAPED.
    pub reap_status: i32,
    pub capture_loss: u32,
    pub overflow_bytes: u64,
    pub reason: Reason,
    pub stop_record_digest: [u8; 32],
    pub snapshot_digest: [u8; 32],
    pub snapshot_available: bool,
    /// Host-wall reserve parent, exclusively the immutable Accepted digest.
    pub reserve_record_digest: [u8; 32],
    pub stdout: Vec<u8>,
}
impl RecordV1 {
    pub const HEADER_BYTES: usize = 640;
    pub fn capture_closed(&self) -> bool {
        self.kind == RecordKind::Terminal
            && self.valid()
            && self.flags & (FLAG_EXIT | FLAG_PRODUCER_CLOSED | FLAG_POST_EXIT_DRAIN | FLAG_REAPED)
                == (FLAG_EXIT | FLAG_PRODUCER_CLOSED | FLAG_POST_EXIT_DRAIN | FLAG_REAPED)
            && self.capture_loss == 0
            && self.overflow_bytes == 0
    }
    pub fn valid(&self) -> bool {
        if !self.spec.valid()
            || !abi::spawn::spawn_trace_requires_stdout_sink_binding(self.request_trace)
            || !matches!(self.sequence, 1 | 2)
            || self.emitted_ms < self.spec.start_ms
            || self.flags & !FLAGS != 0
            || self.stdout.len() > MAX_STDOUT_BYTES
            || self.kill_status > 2
        {
            return false;
        }
        let id = self.flags & FLAG_IDENTITY != 0;
        if id != self.identity.is_some() {
            return false;
        }
        if let Some(v) = self.identity {
            if !v.valid()
                || v.request_trace != self.request_trace
                || v.request_seq != self.request_seq
                || v.pid != self.target_pid
                || v.pid_generation != self.target_generation
                || v.image_digest != self.spec.image_digest
                || v.observer_vaddr(&self.spec).is_none()
            {
                return false;
            }
        }
        if self.target_pid == 0 {
            if self.target_generation != 0
                || self.flags & (FLAG_IDENTITY | FLAG_EXIT | FLAG_REAPED | FLAG_KILL_ATTEMPTED) != 0
            {
                return false;
            }
        } else if !abi::proc::is_dynamic_pid_v1(self.target_pid)
            || self.target_generation != abi::proc::pid_generation_v1(self.target_pid)
            || self.request_seq == 0
        {
            return false;
        }
        if (self.flags & FLAG_EXIT == 0 && self.exit_status != 0)
            || (self.flags & FLAG_EXIT != 0 && self.exit_status < 0)
            || (self.flags & FLAG_KILL_ATTEMPTED == 0 && self.kill_status != 0)
            || (self.flags & FLAG_KILL_ATTEMPTED != 0 && self.kill_status == 0)
            || (self.flags & FLAG_KILL_ATTEMPTED != 0 && self.flags & FLAG_SNAPSHOT_RELEASED == 0)
            || (self.flags & FLAG_REAPED == 0 && self.reap_status != 0)
            || (self.flags & FLAG_REAPED != 0
                && (self.flags & FLAG_EXIT == 0 || self.reap_status != self.exit_status))
            || (self.flags & FLAG_PRODUCER_CLOSED != 0 && self.flags & FLAG_EXIT == 0)
            || (self.flags & FLAG_SNAPSHOT_RELEASED != 0) != nonzero(&self.snapshot_digest)
            || (self.flags & FLAG_SNAPSHOT_RELEASED == 0 && self.snapshot_available)
            || (self.flags & FLAG_POST_EXIT_DRAIN != 0
                && self.flags & (FLAG_EXIT | FLAG_PRODUCER_CLOSED)
                    != (FLAG_EXIT | FLAG_PRODUCER_CLOSED))
        {
            return false;
        }
        match self.kind {
            RecordKind::StopReady => {
                self.sequence == 1
                    && self.emitted_ms >= self.spec.stop_ms
                    && self.flags
                        & (FLAG_EXIT
                            | FLAG_PRODUCER_CLOSED
                            | FLAG_POST_EXIT_DRAIN
                            | FLAG_KILL_ATTEMPTED
                            | FLAG_REAPED
                            | FLAG_SNAPSHOT_RELEASED)
                        == 0
                    && self.stop_record_digest == [0; 32]
                    && self.reserve_record_digest == [0; 32]
            }
            RecordKind::Terminal => {
                let stop = nonzero(&self.stop_record_digest);
                let reserve = nonzero(&self.reserve_record_digest);
                let chain = !(stop && reserve)
                    && (self.sequence == 2) == (stop || reserve)
                    && (self.flags & (FLAG_SNAPSHOT_RELEASED | FLAG_KILL_ATTEMPTED) == 0
                        || self.sequence == 2)
                    && (!stop || self.emitted_ms >= self.spec.stop_ms)
                    && (self.reason != Reason::HostReserve || reserve);
                chain
                    && (self.reason != Reason::None
                        || (id
                            && self.capture_flags_closed()
                            && self.capture_loss == 0
                            && self.overflow_bytes == 0))
            }
        }
    }
    fn capture_flags_closed(&self) -> bool {
        let required = FLAG_EXIT | FLAG_PRODUCER_CLOSED | FLAG_POST_EXIT_DRAIN | FLAG_REAPED;
        self.flags & required == required
    }
    pub fn encode(&self) -> Option<Vec<u8>> {
        if !self.valid() {
            return None;
        }
        let mut out = alloc::vec![0;Self::HEADER_BYTES+self.stdout.len()];
        let mut w = Writer::new(
            &mut out[..Self::HEADER_BYTES],
            b"KGPGRC01",
            Self::HEADER_BYTES,
        );
        // The header kind is outside the reserved codec prefix.
        w.u32(self.kind as u32);
        w.u32(0);
        w.bytes(&self.spec.encode()?);
        match self.identity {
            Some(v) => w.bytes(&v.encode()?),
            None => w.bytes(&[0; SpawnIdentityV1::BYTES]),
        }
        w.u64(self.request_trace);
        w.u64(self.request_seq);
        w.u64(self.sequence);
        w.u64(self.emitted_ms);
        w.u32(self.target_pid);
        w.u32(self.target_generation);
        w.u32(self.flags);
        w.u32(self.exit_status as u32);
        w.u32(self.kill_status);
        w.u32(self.reap_status as u32);
        w.u32(self.capture_loss);
        w.u64(self.overflow_bytes);
        w.u32(self.stdout.len() as u32);
        w.u32(self.reason as u32);
        w.bytes(&digest(&self.stdout));
        w.bytes(&self.stop_record_digest);
        w.bytes(&self.snapshot_digest);
        w.u32(self.snapshot_available as u32);
        w.bytes(&self.reserve_record_digest);
        out[Self::HEADER_BYTES..].copy_from_slice(&self.stdout);
        Some(out)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::HEADER_BYTES || bytes.len() > Self::HEADER_BYTES + MAX_STDOUT_BYTES {
            return None;
        }
        let mut r = Reader::new(
            &bytes[..Self::HEADER_BYTES],
            b"KGPGRC01",
            Self::HEADER_BYTES,
        )?;
        let kind = match r.u32()? {
            1 => RecordKind::StopReady,
            2 => RecordKind::Terminal,
            _ => return None,
        };
        if r.u32()? != 0 {
            return None;
        }
        let spec = SpecV1::decode(r.bytes(SpecV1::BYTES)?)?;
        let idbytes = r.bytes(SpawnIdentityV1::BYTES)?;
        let identity = if idbytes.iter().all(|v| *v == 0) {
            None
        } else {
            Some(SpawnIdentityV1::decode(idbytes)?)
        };
        let mut v = Self {
            kind,
            spec,
            identity,
            request_trace: r.u64()?,
            request_seq: r.u64()?,
            sequence: r.u64()?,
            emitted_ms: r.u64()?,
            target_pid: r.u32()?,
            target_generation: r.u32()?,
            flags: r.u32()?,
            exit_status: r.u32()? as i32,
            kill_status: r.u32()?,
            reap_status: r.u32()? as i32,
            capture_loss: r.u32()?,
            overflow_bytes: r.u64()?,
            reason: Reason::None,
            stop_record_digest: [0; 32],
            snapshot_digest: [0; 32],
            snapshot_available: false,
            reserve_record_digest: [0; 32],
            stdout: Vec::new(),
        };
        let len = r.u32()? as usize;
        v.reason = Reason::decode(r.u32()?)?;
        let expected = r.hash()?;
        v.stop_record_digest = r.hash()?;
        v.snapshot_digest = r.hash()?;
        let available = r.u32()?;
        if available > 1 {
            return None;
        }
        v.snapshot_available = available == 1;
        v.reserve_record_digest = r.hash()?;
        if !r.zero_tail()
            || bytes.len() != Self::HEADER_BYTES + len
            || digest(&bytes[Self::HEADER_BYTES..]) != expected
        {
            return None;
        }
        v.stdout = bytes[Self::HEADER_BYTES..].to_vec();
        v.valid().then_some(v)
    }
    pub fn record_digest(&self) -> Option<[u8; 32]> {
        Some(digest(&self.encode()?))
    }
    pub fn freeze(self) -> Option<FrozenRecordV1> {
        let bytes = self.encode()?;
        Some(FrozenRecordV1 {
            scope_digest: self.spec.scope_digest,
            sequence: self.sequence,
            kind: self.kind,
            record_digest: digest(&bytes),
            bytes,
        })
    }
}

/// Encode/hash once before chunk publication. A 2MiB record must not be
/// re-encoded and hashed for every 1536-byte transport fragment.
pub struct FrozenRecordV1 {
    pub scope_digest: [u8; 32],
    pub sequence: u64,
    pub kind: RecordKind,
    pub record_digest: [u8; 32],
    bytes: Vec<u8>,
}
impl FrozenRecordV1 {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn chunk_count(&self) -> u32 {
        self.bytes.len().div_ceil(CHUNK_PAYLOAD_BYTES) as u32
    }
    pub fn chunk(&self, index: u32) -> Option<ChunkV1> {
        if index >= self.chunk_count() {
            return None;
        }
        let offset = index as usize * CHUNK_PAYLOAD_BYTES;
        let end = core::cmp::min(offset + CHUNK_PAYLOAD_BYTES, self.bytes.len());
        Some(ChunkV1 {
            scope_digest: self.scope_digest,
            record_digest: self.record_digest,
            sequence: self.sequence,
            index,
            count: self.chunk_count(),
            total_bytes: self.bytes.len() as u32,
            payload: self.bytes[offset..end].to_vec(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkV1 {
    pub scope_digest: [u8; 32],
    pub record_digest: [u8; 32],
    pub sequence: u64,
    pub index: u32,
    pub count: u32,
    pub total_bytes: u32,
    pub payload: Vec<u8>,
}
impl ChunkV1 {
    pub const HEADER_BYTES: usize = 160;
    pub const MAX_BYTES: usize = Self::HEADER_BYTES + CHUNK_PAYLOAD_BYTES;
    pub fn valid(&self) -> bool {
        let total = self.total_bytes as usize;
        let offset = self.index as usize * CHUNK_PAYLOAD_BYTES;
        nonzero(&self.scope_digest)
            && nonzero(&self.record_digest)
            && self.sequence != 0
            && total >= RecordV1::HEADER_BYTES
            && total <= RecordV1::HEADER_BYTES + MAX_STDOUT_BYTES
            && self.count as usize == total.div_ceil(CHUNK_PAYLOAD_BYTES)
            && self.index < self.count
            && self.payload.len()
                == core::cmp::min(CHUNK_PAYLOAD_BYTES, total.saturating_sub(offset))
    }
    pub fn encode(&self) -> Option<Vec<u8>> {
        if !self.valid() {
            return None;
        }
        let mut out = alloc::vec![0;Self::HEADER_BYTES+self.payload.len()];
        let mut w = Writer::new(
            &mut out[..Self::HEADER_BYTES],
            b"KGPGCH01",
            Self::HEADER_BYTES,
        );
        w.bytes(&self.scope_digest);
        w.bytes(&self.record_digest);
        w.u64(self.sequence);
        w.u32(self.index);
        w.u32(self.count);
        w.u32(self.total_bytes);
        w.u32((self.index as usize * CHUNK_PAYLOAD_BYTES) as u32);
        w.u32(self.payload.len() as u32);
        w.u32(0);
        w.bytes(&digest(&self.payload));
        out[Self::HEADER_BYTES..].copy_from_slice(&self.payload);
        Some(out)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::HEADER_BYTES || bytes.len() > Self::MAX_BYTES {
            return None;
        }
        let mut r = Reader::new(
            &bytes[..Self::HEADER_BYTES],
            b"KGPGCH01",
            Self::HEADER_BYTES,
        )?;
        let mut v = Self {
            scope_digest: r.hash()?,
            record_digest: r.hash()?,
            sequence: r.u64()?,
            index: r.u32()?,
            count: r.u32()?,
            total_bytes: r.u32()?,
            payload: Vec::new(),
        };
        let offset = r.u32()? as usize;
        let len = r.u32()? as usize;
        if r.u32()? != 0 {
            return None;
        }
        let expected = r.hash()?;
        if !r.zero_tail()
            || offset != v.index as usize * CHUNK_PAYLOAD_BYTES
            || bytes.len() != Self::HEADER_BYTES + len
            || digest(&bytes[Self::HEADER_BYTES..]) != expected
        {
            return None;
        }
        v.payload = bytes[Self::HEADER_BYTES..].to_vec();
        v.valid().then_some(v)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotReleasedV1 {
    pub scope_digest: [u8; 32],
    pub record_digest: [u8; 32],
    pub sequence: u64,
    pub snapshot_digest: [u8; 32],
    pub snapshot_available: bool,
}
impl SnapshotReleasedV1 {
    pub const BYTES: usize = 128;
    pub fn matches(&self, record: &RecordV1) -> bool {
        record.kind == RecordKind::StopReady
            && self.scope_digest == record.spec.scope_digest
            && self.sequence == record.sequence
            && record.record_digest() == Some(self.record_digest)
            && nonzero(&self.snapshot_digest)
    }
    pub fn matches_frozen(&self, record: &FrozenRecordV1) -> bool {
        record.kind == RecordKind::StopReady
            && self.scope_digest == record.scope_digest
            && self.sequence == record.sequence
            && self.record_digest == record.record_digest
            && nonzero(&self.snapshot_digest)
    }
    pub fn matches_accepted(&self, accepted: &SpawnAcceptedV1) -> bool {
        self.sequence == 0
            && accepted.valid()
            && self.scope_digest == accepted.spec.scope_digest
            && accepted.encode().map(|b| digest(&b)) == Some(self.record_digest)
            && nonzero(&self.snapshot_digest)
    }
    pub fn encode(&self) -> Option<[u8; Self::BYTES]> {
        if !nonzero(&self.scope_digest)
            || !nonzero(&self.record_digest)
            || !nonzero(&self.snapshot_digest)
            || self.sequence > 1
        {
            return None;
        }
        let mut out = [0; Self::BYTES];
        let mut w = Writer::new(&mut out, b"KGPGAK01", Self::BYTES);
        w.bytes(&self.scope_digest);
        w.bytes(&self.record_digest);
        w.u64(self.sequence);
        w.bytes(&self.snapshot_digest);
        w.u32(self.snapshot_available as u32);
        Some(out)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes, b"KGPGAK01", Self::BYTES)?;
        let scope_digest = r.hash()?;
        let record_digest = r.hash()?;
        let sequence = r.u64()?;
        let snapshot_digest = r.hash()?;
        let available = r.u32()?;
        if available > 1 || !r.zero_tail() {
            return None;
        }
        let v = Self {
            scope_digest,
            record_digest,
            sequence,
            snapshot_digest,
            snapshot_available: available != 0,
        };
        v.encode()?;
        Some(v)
    }
}

struct Writer<'a> {
    out: &'a mut [u8],
    offset: usize,
}
impl<'a> Writer<'a> {
    fn new(out: &'a mut [u8], magic: &[u8; 8], size: usize) -> Self {
        out[..8].copy_from_slice(magic);
        out[8..10].copy_from_slice(&VERSION.to_le_bytes());
        out[10..12].copy_from_slice(&(size as u16).to_le_bytes());
        Self { out, offset: 16 }
    }
    fn bytes(&mut self, v: &[u8]) {
        let end = self.offset + v.len();
        self.out[self.offset..end].copy_from_slice(v);
        self.offset = end;
    }
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
}
struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], magic: &[u8; 8], size: usize) -> Option<Self> {
        (bytes.len() == size
            && &bytes[..8] == magic
            && u16::from_le_bytes(bytes[8..10].try_into().ok()?) == VERSION
            && u16::from_le_bytes(bytes[10..12].try_into().ok()?) as usize == size
            && bytes[12..16].iter().all(|v| *v == 0))
        .then_some(Self { bytes, offset: 16 })
    }
    fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.offset.checked_add(len)?;
        let v = self.bytes.get(self.offset..end)?;
        self.offset = end;
        Some(v)
    }
    fn hash(&mut self) -> Option<[u8; 32]> {
        self.bytes(32)?.try_into().ok()
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }
    fn zero_tail(&self) -> bool {
        self.bytes[self.offset..].iter().all(|v| *v == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn spec() -> SpecV1 {
        SpecV1 {
            scope_digest: [1; 32],
            rootfs_digest: [2; 32],
            image_digest: [3; 32],
            layout_digest: [4; 32],
            observer_link_vaddr: 0x4000,
            observer_bytes: 97304,
            observer_schema: 2,
            start_ms: 10,
            stop_ms: 120010,
            retire_ms: 150010,
        }
    }
    fn id() -> SpawnIdentityV1 {
        SpawnIdentityV1 {
            request_seq: 7,
            request_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            pid: 4103,
            pid_generation: 1,
            transaction_generation: 1,
            mirror_generation: 1,
            address_root: 0x5000,
            address_space_incarnation: 2,
            address_revision: 3,
            main_load_bias: 0x330000000,
            main_entry: 0x330001000,
            interpreter_load_bias: 0x334000000,
            dispatch_entry: 0x334001000,
            image_digest: [3; 32],
            load_snapshot_digest: [5; 32],
            admitted_receipt_digest: [6; 32],
        }
    }
    fn record(kind: RecordKind) -> RecordV1 {
        let identity = id();
        RecordV1 {
            kind,
            spec: spec(),
            identity: Some(identity),
            request_trace: identity.request_trace,
            request_seq: 7,
            sequence: 1,
            emitted_ms: 120010,
            target_pid: 4103,
            target_generation: 1,
            flags: FLAG_IDENTITY,
            exit_status: 0,
            kill_status: 0,
            reap_status: 0,
            capture_loss: 0,
            overflow_bytes: 0,
            reason: Reason::Deadline,
            stop_record_digest: [0; 32],
            snapshot_digest: [0; 32],
            snapshot_available: false,
            reserve_record_digest: [0; 32],
            stdout: alloc::vec![b'x';4097],
        }
    }
    #[test]
    fn strict_spec_rejects_padding_version_and_extra() {
        let v = spec();
        let wire = v.encode().unwrap();
        assert_eq!(SpecV1::decode(&wire), Some(v));
        let mut bad = wire;
        bad[191] = 1;
        assert!(SpecV1::decode(&bad).is_none());
        bad = wire;
        bad[8] = 2;
        assert!(SpecV1::decode(&bad).is_none());
        assert!(SpecV1::decode(&wire[..191]).is_none());
        let mut extra = wire.to_vec();
        extra.push(0);
        assert!(SpecV1::decode(&extra).is_none());
        assert!(
            SpecV1 {
                observer_bytes: MAX_OBSERVER_BYTES as u32,
                ..v
            }
            .valid()
        );
        assert!(
            !SpecV1 {
                observer_bytes: MAX_OBSERVER_BYTES as u32 + 1,
                ..v
            }
            .valid()
        );
        assert!(
            !SpecV1 {
                observer_schema: 1,
                ..v
            }
            .valid()
        );
        assert!(
            !SpecV1 {
                observer_schema: 3,
                ..v
            }
            .valid()
        );
        assert_eq!(MAX_STDOUT_BYTES, 2 * 1024 * 1024);
    }
    #[test]
    fn seed_contains_no_clock_and_preserves_actual_start_arithmetic() {
        let seed = spec().seed();
        let bytes = seed.encode().unwrap();
        assert_eq!(SpecSeedV1::decode(&bytes), Some(seed));
        let v = seed.at_guest_start(9876).unwrap();
        assert_eq!(v.seed(), seed);
        assert_eq!(v.start_ms, 9876);
        assert_eq!(v.stop_ms, 129876);
        assert_eq!(v.retire_ms, 159876);
        assert!(seed.at_guest_start(u64::MAX).is_none());
        assert!(SpecSeedV1::decode(&bytes[..159]).is_none());
    }
    #[test]
    fn identity_requires_actual_complete_fields_and_single_trace_bind() {
        let v = id();
        assert_eq!(SpawnIdentityV1::decode(&v.encode().unwrap()), Some(v));
        let mut bad = v;
        bad.pid_generation = 2;
        assert!(!bad.valid());
        bad = v;
        bad.address_revision = 0;
        assert!(!bad.valid());
        assert!(v.bind_trace(v.request_trace).is_none());
        let mut draft = v;
        draft.request_trace = 0;
        assert!(draft.encode().is_none());
        assert_eq!(draft.bind_trace(v.request_trace), Some(v));
    }
    #[test]
    fn paused_mirror_rejects_reuse_and_retirement_writer() {
        let v = id();
        let good = PausedAddressMirrorV1 {
            pid: v.pid,
            root: v.address_root,
            address_revision: v.address_revision,
            controls: 0,
        };
        assert!(good.matches(&v));
        for bad in [
            PausedAddressMirrorV1 { pid: 8199, ..good },
            PausedAddressMirrorV1 {
                address_revision: 4,
                ..good
            },
            PausedAddressMirrorV1 {
                controls: WRITER_BIT,
                ..good
            },
            PausedAddressMirrorV1 { root: 0, ..good },
        ] {
            assert!(!bad.matches(&v));
        }
    }
    #[test]
    fn early_accepted_packet_binds_spec_and_historical_identity() {
        let v = SpawnAcceptedV1 {
            spec: spec(),
            identity: id(),
            accepted_ms: 11,
        };
        let bytes = v.encode().unwrap();
        assert_eq!(SpawnAcceptedV1::decode(&bytes), Some(v));
        assert!(v.matches_spec(&spec()));
        let mut other = spec();
        other.scope_digest = [8; 32];
        assert!(!v.matches_spec(&other));
        let mut bad = bytes;
        bad[431] = 1;
        assert!(SpawnAcceptedV1::decode(&bad).is_none());
        assert!(SpawnAcceptedV1::decode(&bytes[..431]).is_none());
        let mut bad = v;
        bad.identity.image_digest = [8; 32];
        assert!(!bad.valid());
    }
    #[test]
    fn record_is_raw_data_not_json_success() {
        let v = record(RecordKind::StopReady);
        let wire = v.encode().unwrap();
        assert_eq!(RecordV1::decode(&wire), Some(v));
        let mut bad = wire.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(RecordV1::decode(&bad).is_none());
        assert!(RecordV1::decode(&wire[..wire.len() - 1]).is_none());
    }
    #[test]
    fn terminal_requires_actual_exit_producer_close_and_drain() {
        let mut v = record(RecordKind::Terminal);
        v.reason = Reason::None;
        assert!(!v.valid());
        v.flags |= FLAG_EXIT | FLAG_POST_EXIT_DRAIN;
        assert!(!v.valid());
        v.flags |= FLAG_PRODUCER_CLOSED;
        assert!(!v.valid());
        v.flags |= FLAG_REAPED;
        assert!(v.valid());
        v.capture_loss = 1;
        assert!(!v.valid());
        v.reason = Reason::StdoutLoss;
        assert!(v.valid());
    }
    #[test]
    fn stop_ready_cannot_assert_exit_or_reap() {
        let mut v = record(RecordKind::StopReady);
        v.flags |= FLAG_EXIT;
        assert!(!v.valid());
        v.flags = FLAG_IDENTITY | FLAG_KILL_ATTEMPTED;
        assert!(!v.valid());
    }
    #[test]
    fn chunks_bind_offsets_all_bytes_and_digest() {
        let v = record(RecordKind::StopReady);
        let wire = v.encode().unwrap();
        let count = wire.len().div_ceil(CHUNK_PAYLOAD_BYTES) as u32;
        let frozen = v.freeze().unwrap();
        let mut joined = Vec::new();
        for index in 0..count {
            let chunk = frozen.chunk(index).unwrap();
            let bytes = chunk.encode().unwrap();
            assert!(bytes.len() <= ChunkV1::MAX_BYTES);
            assert_eq!(ChunkV1::decode(&bytes), Some(chunk.clone()));
            joined.extend_from_slice(&chunk.payload);
            let mut wrong = bytes;
            wrong[100] ^= 1; // explicit fragment offset, not reserved padding
            assert!(ChunkV1::decode(&wrong).is_none());
        }
        assert_eq!(joined, wire);
        assert!(frozen.chunk(count).is_none());
    }
    #[test]
    fn release_binds_durable_snapshot_and_exact_record() {
        let v = record(RecordKind::StopReady);
        let ack = SnapshotReleasedV1 {
            scope_digest: v.spec.scope_digest,
            record_digest: v.record_digest().unwrap(),
            sequence: 1,
            snapshot_digest: [7; 32],
            snapshot_available: false,
        };
        assert!(ack.matches(&v));
        assert_eq!(
            SnapshotReleasedV1::decode(&ack.encode().unwrap()),
            Some(ack)
        );
        assert!(
            !SnapshotReleasedV1 {
                record_digest: [8; 32],
                ..ack
            }
            .matches(&v)
        );
        assert!(!SnapshotReleasedV1 { sequence: 2, ..ack }.matches(&v));
        assert!(
            !SnapshotReleasedV1 {
                snapshot_digest: [0; 32],
                ..ack
            }
            .matches(&v)
        );
    }
    #[test]
    fn full_capture_bound_and_snapshot_terminal_are_exact() {
        assert!(MAX_PRODUCER_STDOUT_BYTES < MAX_STDOUT_BYTES);
        assert!(MAX_PRODUCER_STDOUT_BYTES > OUTPUT_RING_BYTES);
        let stop = record(RecordKind::StopReady).freeze().unwrap();
        let mut terminal = record(RecordKind::Terminal);
        terminal.sequence = 2;
        terminal.stop_record_digest = stop.record_digest;
        terminal.snapshot_digest = [9; 32];
        terminal.flags |= FLAG_EXIT
            | FLAG_REAPED
            | FLAG_PRODUCER_CLOSED
            | FLAG_POST_EXIT_DRAIN
            | FLAG_SNAPSHOT_RELEASED;
        terminal.stdout = alloc::vec![b'x';MAX_STDOUT_BYTES];
        assert!(terminal.capture_closed());
        let frozen = terminal.clone().freeze().unwrap();
        assert_eq!(RecordV1::decode(frozen.bytes()), Some(terminal.clone()));
        assert_eq!(frozen.record_digest, digest(frozen.bytes()));
        assert_eq!(
            frozen.chunk_count(),
            (RecordV1::HEADER_BYTES + MAX_STDOUT_BYTES).div_ceil(CHUNK_PAYLOAD_BYTES) as u32
        );
        terminal.stdout.push(0);
        assert!(!terminal.valid());
        terminal.stdout.pop();
        terminal.sequence = 1;
        assert!(!terminal.valid());
        terminal.sequence = 2;
        terminal.reap_status = 1;
        assert!(!terminal.valid());
    }
    #[test]
    fn reserve_ack_and_terminal_have_a_distinct_parent_and_clock_guard() {
        let accepted = SpawnAcceptedV1 {
            spec: spec(),
            identity: id(),
            accepted_ms: 11,
        };
        let ack = SnapshotReleasedV1 {
            scope_digest: accepted.spec.scope_digest,
            record_digest: digest(&accepted.encode().unwrap()),
            sequence: 0,
            snapshot_digest: [7; 32],
            snapshot_available: true,
        };
        assert!(ack.matches_accepted(&accepted));
        assert!(ack.encode().is_some());
        assert!(!SnapshotReleasedV1 { sequence: 1, ..ack }.matches_accepted(&accepted));
        assert!(SnapshotReleasedV1 { sequence: 2, ..ack }.encode().is_none());
        assert!(!ack.matches_frozen(&record(RecordKind::StopReady).freeze().unwrap()));
        let mut v = record(RecordKind::Terminal);
        v.sequence = 2;
        v.emitted_ms = v.spec.start_ms + 1;
        v.reason = Reason::HostReserve;
        v.reserve_record_digest = ack.record_digest;
        v.snapshot_digest = ack.snapshot_digest;
        v.flags |= FLAG_SNAPSHOT_RELEASED;
        assert!(v.valid());
        assert_eq!(RecordV1::decode(&v.encode().unwrap()), Some(v.clone()));
        v.stop_record_digest = [8; 32];
        assert!(!v.valid());
        v.reserve_record_digest = [0; 32];
        v.reason = Reason::Deadline;
        assert!(!v.valid());
    }

    #[test]
    fn identity_response_decodes_the_actual_abi_field_offsets() {
        use abi::spawn::SpawnResponseV2;
        let identity = id();
        let response = SpawnResponseV2 {
            status: 0,
            reason: 0,
            pid: identity.pid,
            cap_count: 0,
            req_seq: identity.request_seq,
        };
        let prefix = core::mem::size_of::<SpawnResponseV2>();
        let mut bytes = alloc::vec![0;prefix+SpawnIdentityV1::BYTES];
        for (offset, value) in [
            (
                core::mem::offset_of!(SpawnResponseV2, status),
                response.status,
            ),
            (
                core::mem::offset_of!(SpawnResponseV2, reason),
                response.reason,
            ),
            (core::mem::offset_of!(SpawnResponseV2, pid), response.pid),
            (
                core::mem::offset_of!(SpawnResponseV2, cap_count),
                response.cap_count,
            ),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        let seq_offset = core::mem::offset_of!(SpawnResponseV2, req_seq);
        bytes[seq_offset..seq_offset + 8].copy_from_slice(&response.req_seq.to_le_bytes());
        bytes[prefix..].copy_from_slice(&identity.encode().unwrap());
        assert_eq!(
            decode_identity_response(&bytes, identity.request_trace),
            Some((response, identity))
        );
        assert!(decode_identity_response(&bytes, identity.request_trace ^ 1).is_none());
        bytes[seq_offset] ^= 1;
        assert!(decode_identity_response(&bytes, identity.request_trace).is_none());
    }
}
