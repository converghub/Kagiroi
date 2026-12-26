use sha2::{Digest, Sha256};

pub const COMMIT_CERT_VERSION_V1: u32 = 1;
pub const COMMIT_CERT_VERSION_V2: u32 = 2;
pub const COMMIT_RESULT_VERSION_V1: u32 = 1;
pub const COMMIT_WITNESS_VERSION_V1: u32 = 1;

pub const COMMIT_WITNESS_LEN_MAX_V1: u32 = 4096;
pub const COMMIT_TX_HASH_DOMAIN_V2: &[u8] = b"kagiroi.commit.tx.v2";
pub const COMMIT_WITNESS_HASH_DOMAIN_V2: &[u8] = b"kagiroi.commit.witness.v2";

pub const COMMIT_TX_FAILED_INDEX_NONE: u32 = 0xFFFF_FFFF;

pub type Hash256V1 = [u8; 32];
pub type ConstitutionHashV1 = Hash256V1;
pub type TxHashV1 = Hash256V1;
pub type WitnessHashV1 = Hash256V1;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitKindV1 {
    MapTx = 1,
    IommuTx = 2,
    EventTx = 3,
    CapGraphTx = 4,
    SchedReservationTx = 5,
    StorageCommitTx = 6,
}

impl CommitKindV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::MapTx),
            2 => Some(Self::IommuTx),
            3 => Some(Self::EventTx),
            4 => Some(Self::CapGraphTx),
            5 => Some(Self::SchedReservationTx),
            6 => Some(Self::StorageCommitTx),
            _ => None,
        }
    }

    pub const fn as_raw(self) -> u32 {
        self as u32
    }
}

pub type TxKindV1 = CommitKindV1;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitWitnessKindV1 {
    None = 0,
    MapTx = 1,
    IommuTx = 2,
    EventTx = 3,
    CapGraphTx = 4,
    SchedReservationTx = 5,
    StorageCommitTx = 6,
}

impl CommitWitnessKindV1 {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::None),
            1 => Some(Self::MapTx),
            2 => Some(Self::IommuTx),
            3 => Some(Self::EventTx),
            4 => Some(Self::CapGraphTx),
            5 => Some(Self::SchedReservationTx),
            6 => Some(Self::StorageCommitTx),
            _ => None,
        }
    }

    pub const fn as_raw(self) -> u32 {
        self as u32
    }
}

pub type WitnessKindV1 = CommitWitnessKindV1;

pub const fn expected_witness_kind_for_tx(kind: CommitKindV1) -> CommitWitnessKindV1 {
    match kind {
        CommitKindV1::MapTx => CommitWitnessKindV1::MapTx,
        CommitKindV1::IommuTx => CommitWitnessKindV1::IommuTx,
        CommitKindV1::EventTx => CommitWitnessKindV1::EventTx,
        CommitKindV1::CapGraphTx => CommitWitnessKindV1::CapGraphTx,
        CommitKindV1::SchedReservationTx => CommitWitnessKindV1::SchedReservationTx,
        CommitKindV1::StorageCommitTx => CommitWitnessKindV1::StorageCommitTx,
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitRejectReasonV1 {
    Ok = 0,
    Invalid = 1,
    WrongVersion = 2,
    SpecMismatch = 3,
    TxHashMismatch = 4,
    WitnessTooLarge = 5,
    WitnessUnsupported = 6,
    UnsupportedKind = 7,
    TxRejected = 8,
    WitnessKindMismatch = 9,
    WitnessMalformed = 10,
    WitnessHashMismatch = 11,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitCertHeaderV1 {
    pub version: u32,
    pub kind: u32,
    pub constitution_hash: ConstitutionHashV1,
    pub tx_hash: TxHashV1,
}

pub type CertHeaderV1 = CommitCertHeaderV1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitCertV1 {
    pub header: CommitCertHeaderV1,
    pub witness_len: u32,
    /// V1 interprets the historical reserved word as CommitWitnessKindV1.
    pub reserved0: u32,
}

impl CommitCertV1 {
    pub const fn witness_kind_raw(&self) -> u32 {
        self.reserved0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitCertHeaderV2 {
    pub version: u32,
    pub kind: u32,
    pub flags: u32,
    pub witness_kind: u32,
    pub constitution_hash: ConstitutionHashV1,
    pub tx_hash: TxHashV1,
    pub witness_hash: WitnessHashV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitCertV2 {
    pub header: CommitCertHeaderV2,
    pub witness_len: u32,
    pub reserved0: u32,
}

impl CommitCertV2 {
    pub const fn witness_kind_raw(&self) -> u32 {
        self.header.witness_kind
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitCertV2BuildError {
    WitnessTooLarge,
}

pub fn issue_commit_cert_v2(
    kind: CommitKindV1,
    witness_kind: CommitWitnessKindV1,
    constitution_hash: ConstitutionHashV1,
    tx: &[u8],
    witness: &[u8],
) -> Result<CommitCertV2, CommitCertV2BuildError> {
    let witness_len =
        u32::try_from(witness.len()).map_err(|_| CommitCertV2BuildError::WitnessTooLarge)?;
    if witness_len > COMMIT_WITNESS_LEN_MAX_V1 {
        return Err(CommitCertV2BuildError::WitnessTooLarge);
    }
    Ok(CommitCertV2 {
        header: CommitCertHeaderV2 {
            version: COMMIT_CERT_VERSION_V2,
            kind: kind.as_raw(),
            flags: 0,
            witness_kind: witness_kind.as_raw(),
            constitution_hash,
            tx_hash: commit_tx_hash_v2(tx),
            witness_hash: commit_witness_hash_v2(witness),
        },
        witness_len,
        reserved0: 0,
    })
}

pub fn commit_tx_hash_v2(tx: &[u8]) -> TxHashV1 {
    commit_domain_hash_v2(COMMIT_TX_HASH_DOMAIN_V2, tx)
}

pub fn commit_witness_hash_v2(witness: &[u8]) -> WitnessHashV1 {
    commit_domain_hash_v2(COMMIT_WITNESS_HASH_DOMAIN_V2, witness)
}

fn commit_domain_hash_v2(domain: &[u8], bytes: &[u8]) -> Hash256V1 {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update([0]);
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitResultV1 {
    pub version: u32,
    pub flags: u32,
    pub reason: u32,
    pub kind: u32,
    pub tx_failed_index: u32,
    pub tx_reason: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitWitnessHeaderV1 {
    pub version: u32,
    pub witness_kind: u32,
    pub tx_kind: u32,
    pub step_count: u32,
    pub flags: u32,
    pub reserved0: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapGraphTxHeaderV1 {
    pub version: u32,
    pub flags: u32,
    pub op_count: u32,
    pub reserved0: u32,
}

pub const CAPGRAPH_TX_VERSION_V1: u32 = 1;
pub const CAPGRAPH_OP_GRANT: u16 = 1;
pub const CAPGRAPH_OP_REVOKE: u16 = 2;
pub const CAPGRAPH_OP_ATTENUATE: u16 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapGraphOpV1 {
    pub kind: u16,
    pub flags: u16,
    pub parent_res_id: u32,
    pub child_res_id: u32,
    pub rights: u32,
    pub lease_epoch: u64,
    pub expiry_tick: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IommuTxHeaderV1 {
    pub version: u32,
    pub flags: u32,
    pub op_count: u32,
    pub reserved0: u32,
}

pub const IOMMU_TX_VERSION_V1: u32 = 1;
pub const IOMMU_TX_OP_MAP: u16 = 1;
pub const IOMMU_TX_OP_UNMAP: u16 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IommuTxOpV1 {
    pub kind: u16,
    pub flags: u16,
    pub pool_id: u32,
    pub iova: u64,
    pub pfn: u64,
    pub page_count: u64,
    pub perm_bits: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventTxHeaderV1 {
    pub version: u32,
    pub flags: u32,
    pub op_count: u32,
    pub reserved0: u32,
}

pub const EVENT_TX_VERSION_V1: u32 = 1;
pub const EVENT_TX_OP_CREATE: u16 = 1;
pub const EVENT_TX_OP_SIGNAL: u16 = 2;
pub const EVENT_TX_OP_QUERY: u16 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventTxOpV1 {
    pub kind: u16,
    pub flags: u16,
    pub event_id: u32,
    pub owner_pid: u32,
    pub target_pid: u32,
    pub rate: u32,
    pub burst: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchedReservationTxHeaderV1 {
    pub version: u32,
    pub flags: u32,
    pub op_count: u32,
    pub reserved0: u32,
}

pub const SCHED_RESERVATION_TX_VERSION_V1: u32 = 1;
pub const SCHED_RESERVATION_TX_OP_CREATE: u16 = 1;
pub const SCHED_RESERVATION_TX_OP_UPDATE: u16 = 2;
pub const SCHED_RESERVATION_TX_OP_ATTACH: u16 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchedReservationTxOpV1 {
    pub kind: u16,
    pub flags: u16,
    pub pid: u32,
    pub period_ns: u64,
    pub budget_ns: u64,
    pub deadline_ns: u64,
    pub core_mask: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageCommitTxHeaderV1 {
    pub version: u32,
    pub flags: u32,
    pub op_count: u32,
    pub reserved0: u32,
}

pub const STORAGE_COMMIT_TX_VERSION_V1: u32 = 1;
pub const STORAGE_COMMIT_OP_WRITE_OBJECT: u16 = 1;
pub const STORAGE_COMMIT_OP_SEAL_OBJECT: u16 = 2;
pub const STORAGE_COMMIT_OP_RECEIPT: u16 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageCommitOpV1 {
    pub kind: u16,
    pub flags: u16,
    pub object_kind: u32,
    pub object_id: u64,
    pub parent_id: u64,
    pub owner_pid: u32,
    pub digest_len: u32,
    pub digest: Hash256V1,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_commit_cert_v2_computes_domain_separated_hashes() {
        let tx = [1u8, 2, 3, 4];
        let witness = [5u8, 6, 7, 8];
        let cert = issue_commit_cert_v2(
            CommitKindV1::StorageCommitTx,
            CommitWitnessKindV1::StorageCommitTx,
            [9; 32],
            &tx,
            &witness,
        )
        .unwrap();

        assert_eq!(cert.header.version, COMMIT_CERT_VERSION_V2);
        assert_eq!(cert.header.flags, 0);
        assert_eq!(cert.header.tx_hash, commit_tx_hash_v2(&tx));
        assert_eq!(cert.header.witness_hash, commit_witness_hash_v2(&witness));
        assert_ne!(cert.header.tx_hash, commit_witness_hash_v2(&tx));
        assert_eq!(cert.witness_len, witness.len() as u32);
    }

    #[test]
    fn issue_commit_cert_v2_rejects_oversized_witness() {
        let witness = [0u8; COMMIT_WITNESS_LEN_MAX_V1 as usize + 1];
        assert_eq!(
            issue_commit_cert_v2(
                CommitKindV1::StorageCommitTx,
                CommitWitnessKindV1::StorageCommitTx,
                [0; 32],
                &[],
                &witness,
            ),
            Err(CommitCertV2BuildError::WitnessTooLarge)
        );
    }
}
