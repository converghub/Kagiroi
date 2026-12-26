//! Test-volume retention of one service-owned, bounded reader. Snapshot
//! records name bytes to compare, never code, destinations or authority.
use super::*;
use abi::storage::reader::selection::{self as wire, Request, Selection};
use abi::storage_channel::STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1 as NS;

#[derive(Default)]
pub(super) struct Restart {
    images: Option<[[u8; 32]; 2]>,
    active: Option<Selection>,
    read: Option<(StorageFileRecordV1, u64)>,
    blocked: bool,
}

impl Restart {
    pub(super) fn served(&mut self, record: &StorageFileRecordV1) {
        let count = self
            .read
            .filter(|(previous, _)| previous == record)
            .map_or(1, |(_, n)| n.saturating_add(1));
        self.read = Some((*record, count));
    }

    pub(super) fn changed(&mut self) {
        self.read = None;
    }

    pub(super) fn retained(&self) -> bool {
        self.active.is_some()
    }

    /// Only the committed in-memory selection, updated after the final
    /// flush or reconstructed by this boot, is authoritative here. A
    /// matching record may also need retirement after a live withdrawal.
    pub(super) fn confirm(&self, namespace: u32, tag: &[u8]) -> Result<(), Fault> {
        if namespace != NS
            || tag.len() != 16
            || !tag.iter().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
            || self.blocked
            || self.images.is_none()
        {
            return Err(Fault::InvalidName);
        }
        match self.active {
            None => Err(Fault::NotFound),
            Some(record) if record.enabled && record.tag == tag => Ok(()),
            Some(_) => Err(Fault::InvalidName),
        }
    }
}

fn qualify(
    io: &mut dyn BlockIo,
    files: &[StorageFileRecordV1],
    row: Selection,
) -> Result<Program, Fault> {
    let record = visible_record(files, NS, &wire::canary_name(row.tag))?;
    if record.revision != row.revision
        || record.payload_digest != row.payload
        || record.byte_len != 2001
    {
        return Err(Fault::ReaderNotReady);
    }
    let program = Program::Module(Function::load(wire::MODULE).ok_or(Fault::ReaderInvalidProgram)?);
    program.validate()?;
    let bytes = file_store::load_record(io, record)?;
    if !bytes.ends_with(b"\n")
        || !bytes[..2000].chunks_exact(16).all(|p| p == row.tag)
        || program.execute(io, record, true)?.0 != bytes
    {
        return Err(Fault::ReaderNotReady);
    }
    Ok(program)
}

/// Only the successful final snapshot flush consumes this prepared action.
pub(crate) struct Change {
    row: Selection,
    pub(crate) bytes: [u8; Selection::SIZE],
    reply: Vec<u8>,
}
impl Change {
    pub(crate) fn commit(self, reader: &mut Reader) -> Vec<u8> {
        reader.restart.active = self.row.enabled.then_some(self.row);
        if !self.row.enabled {
            reader.generation = self.row.generation;
            reader.active = None;
            reader.restart.changed();
        }
        self.reply
    }
}

impl Reader {
    /// Called after the ordinary save's second flush, before dispatch of
    /// the next request. Replacing the exact sample voids its qualification
    /// even when the replacement has the same bytes. Do not start a second
    /// disk transaction here. The boot check independently sees the revision
    /// mismatch and the operator may still retire the recorded selection.
    pub(crate) fn file_committed(&mut self, record: &StorageFileRecordV1) {
        let Some(selection) = self.restart.active else {
            return;
        };
        if record.namespace_id == NS
            && (record.revision != selection.revision || record.payload_digest != selection.payload)
            && record.name_digest
                == file_store::file_name_digest(NS, &wire::canary_name(selection.tag))
        {
            self.withdraw();
        }
    }

    /// Only called by the original driver, after the existing snapshot
    /// selection. A quarantined disk must never reach this point.
    pub(crate) fn restore_selection(
        &mut self,
        io: &mut dyn BlockIo,
        files: &[StorageFileRecordV1],
        images: [[u8; 32]; 2],
    ) -> Result<(), Fault> {
        if self.restart.images.is_some()
            || self.generation != 0
            || self.active.is_some()
            || self.served != [0; 2]
            || images[0] == images[1]
            || images.contains(&[0; 32])
        {
            return Err(Fault::ReaderNotReady);
        }
        self.restart.images = Some(images);
        let Some(saved) = file_store::find_file(files, NS, wire::NAME) else {
            return Ok(());
        };
        self.restart.blocked = true;
        if saved.byte_len != Selection::SIZE as u32 || !saved.valid() {
            return Err(Fault::ReaderNotReady);
        }
        let bytes = file_store::load_record(io, saved)?;
        let row = Selection::decode(&bytes)
            .filter(|r| r.images == images)
            .ok_or(Fault::ReaderNotReady)?;
        if row.enabled {
            let program = qualify(io, files, row)?;
            self.active = Some(program);
            self.restart.active = Some(row);
        }
        self.generation = row.generation;
        self.restart.blocked = false;
        Ok(())
    }

    pub(crate) fn prepare_selection(
        &self,
        io: &mut dyn BlockIo,
        files: &[StorageFileRecordV1],
        command: &[u8],
        seq: u64,
    ) -> Result<Change, Fault> {
        let req = Request::parse(command).ok_or(Fault::InvalidName)?;
        if req.expected != self.generation {
            return Err(Fault::ReaderStaleGeneration);
        }
        let images = self.restart.images.ok_or(Fault::ReaderNotReady)?;
        if self.restart.blocked {
            return Err(Fault::ReaderNotReady);
        }
        let (row, next, generation) = if req.keep {
            let (record, reads) = self.restart.read.ok_or(Fault::ReaderNotReady)?;
            if self.restart.retained()
                || self.failures != 0
                || reads < wire::MIN_READS
                || !matches!(self.active,Some(Program::Module(ref m)) if m.digest()==wire::module_digest())
                || file_store::find_file(files, NS, &wire::canary_name(req.tag)) != Some(&record)
            {
                return Err(Fault::ReaderNotReady);
            }
            let row = Selection {
                enabled: true,
                generation: self
                    .generation
                    .checked_add(2)
                    .ok_or(Fault::ReaderNotReady)?,
                tag: req.tag,
                revision: record.revision,
                payload: record.payload_digest,
                images,
                reads,
                request_seq: seq,
            };
            qualify(io, files, row)?;
            (row, self.active.as_ref(), self.generation)
        } else {
            let active = self
                .restart
                .active
                .filter(|s| s.tag == req.tag)
                .ok_or(Fault::ReaderNotReady)?;
            let generation = self
                .generation
                .checked_add(u64::from(self.active.is_some()))
                .ok_or(Fault::ReaderNotReady)?;
            (
                Selection {
                    enabled: false,
                    generation,
                    request_seq: seq,
                    ..active
                },
                None,
                generation,
            )
        };
        let bytes = row.encode().ok_or(Fault::ReaderNotReady)?;
        let reply = self.reply(next, generation)?;
        Ok(Change { row, bytes, reply })
    }

    pub(crate) fn selection_commit_failed(&mut self) {
        // A missing flush completion has an unknown publication outcome.
        // Do not retry or make a second decision until a fresh boot reselects.
        self.restart.blocked = true;
    }
}
