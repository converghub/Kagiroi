//! Live updates to the named-file reader. The owner keeps the queue, DMA
//! mappings, file table, verification and write authority across updates.
//! Neither reader is permitted to publish an effect on the block device.
use super::block_io::BlockIo;
use super::file_store::{self, FileStoreError as Fault, StorageFileRecordV1};
use super::runtime::try_copy;
use abi::storage::reader::ReaderStateV1;
use abi::storage_channel::STORAGE_CHANNEL_MAX_BLOCKS_V1 as CHANNEL_BLOCKS;
use alloc::vec::Vec;
use libos_common::wasm_scalar::{Function, MAX_MODULE};
const _: () = assert!(MAX_MODULE == abi::storage::reader::MAX_MODULE_BYTES);

#[cfg(feature = "reader-page")]
#[path = "reader_page.rs"]
mod page;
#[cfg(any(test, feature = "reader-restart"))]
#[path = "reader_restart.rs"]
mod restart;

#[derive(Default)]
pub(crate) struct Reader {
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "resident-images"
    ))]
    pub(crate) admissions: crate::resident::Admissions,
    #[cfg(any(test, feature = "reader-restart"))]
    restart: restart::Restart,
    generation: u64,
    active: Option<Program>,
    #[cfg(feature = "reader-page")]
    retired: Option<abi::storage::reader::page::PageTurn>,
    served: [u64; 2],
    failures: u64,
    transfers: u64,
}

// Every admitted instruction is a bounded contiguous transfer. The program
// never supplies a disk address or a pointer. All sectors come from the record.
#[derive(Debug)]
enum Program {
    Schedule {
        widths: [u8; 8],
        count: usize,
    },
    Module(Function),
    #[cfg(feature = "reader-page")]
    Native(page::Page),
}

impl Program {
    fn parse(text: &str) -> Option<Self> {
        if text.is_empty() || text.len() > 8 {
            return None;
        }
        let mut widths = [0u8; 8];
        for (byte, dst) in text.bytes().zip(&mut widths) {
            if !(b'1'..=b'8').contains(&byte) {
                return None;
            }
            *dst = byte - b'0';
        }
        Some(Self::Schedule {
            widths,
            count: text.len(),
        })
    }

    /// The width function has no imports or externally mutable state.
    /// Exercise every (offset, remaining) a single reply can encounter,
    /// including those that smaller device limits could make reachable.
    fn validate(&self) -> Result<(), Fault> {
        if !matches!(self, Self::Schedule { .. }) {
            for offset in 0..CHANNEL_BLOCKS {
                for remaining in 1..=CHANNEL_BLOCKS - offset {
                    self.scalar_width(offset, remaining)?;
                }
            }
        }
        Ok(())
    }

    fn scalar_width(&self, offset: u32, remaining: u32) -> Result<u32, Fault> {
        match self {
            Self::Module(function) => function.call(offset, remaining),
            #[cfg(feature = "reader-page")]
            Self::Native(page) => page.call(offset, remaining),
            Self::Schedule { .. } => None,
        }
        .filter(|n| (1..=CHANNEL_BLOCKS).contains(n))
        .ok_or(Fault::ReaderInvalidProgram)
    }

    fn execute(
        &self,
        io: &mut dyn BlockIo,
        record: &StorageFileRecordV1,
        coalesce: bool,
    ) -> Result<(Vec<u8>, u64), Fault> {
        if !record.valid() {
            return Err(Fault::CorruptionDigestMismatch);
        }
        let length = record.byte_len as usize;
        let mut content = Vec::new();
        content
            .try_reserve_exact(length)
            .map_err(|_| Fault::OutOfMemory)?;
        let mut offset = 0u32;
        let mut step = 0;
        let mut transfers = 0;
        while offset < record.block_count {
            let remaining = record.block_count - offset;
            let wanted = match self {
                Self::Schedule { widths, count } => {
                    let value = u32::from(widths[step]);
                    step = (step + 1) % count;
                    value
                }
                _ => self.scalar_width(offset, remaining)?,
            };
            let limit = io.max_read_blocks();
            let mut blocks = wanted.min(remaining).min(limit);
            if blocks == 0 {
                return Err(Fault::Device(libos_common::Error::IOError));
            }
            // Only the second native image batches physical reads. Preserve
            // all of the module's logical offsets (no partial next step) and
            // never speculatively cross a record or a device boundary.
            if coalesce && !matches!(self, Self::Schedule { .. }) {
                while blocks < remaining && blocks < limit {
                    let left = remaining - blocks;
                    let next = self.scalar_width(offset + blocks, left)?.min(left);
                    if next > limit - blocks {
                        break;
                    }
                    blocks += next;
                }
            }
            let lba = record
                .data_lba
                .checked_add(u64::from(offset))
                .ok_or(Fault::CorruptionDigestMismatch)?;
            let bytes = io.read_blocks_view(lba, blocks).map_err(Fault::Device)?;
            let expected = blocks as usize * abi::storage::file_record::FILE_BLOCK_BYTES;
            if bytes.len() != expected {
                return Err(Fault::CorruptionDigestMismatch);
            }
            let take = expected.min(length - content.len());
            content.extend_from_slice(&bytes[..take]);
            offset += blocks;
            transfers += 1;
        }
        if content.len() != length
            || file_store::file_payload_digest(&content) != record.payload_digest
        {
            return Err(Fault::CorruptionDigestMismatch);
        }
        Ok((content, transfers))
    }
}

/// A named-file response must fit one channel slot. Other internal file
/// consumers can have different limits and do not run this module.
fn visible_record<'a>(
    files: &'a [StorageFileRecordV1],
    namespace: u32,
    name: &[u8],
) -> Result<&'a StorageFileRecordV1, Fault> {
    file_store::validate_name(name)?;
    let record = file_store::find_file(files, namespace, name).ok_or(Fault::NotFound)?;
    if !record.valid() {
        return Err(Fault::CorruptionDigestMismatch);
    }
    if record.block_count > CHANNEL_BLOCKS {
        return Err(Fault::ContentTooLarge);
    }
    Ok(record)
}

impl Reader {
    // Every activation reserves its even successor. This is volatile and
    // infallible, including when the triggering operation has just committed.
    fn withdraw(&mut self) {
        if let Some(old) = self.active.take() {
            #[cfg(feature = "reader-page")]
            if let Program::Native(mut image) = old {
                // Never report retirement without a verified unmap.
                self.retired = image.retire().ok().map(|_| image.receipt(true));
            }
            #[cfg(not(feature = "reader-page"))]
            drop(old);
            self.generation += 1;
            self.failures = self.failures.saturating_add(1);
            #[cfg(any(test, feature = "reader-restart"))]
            self.restart.changed();
        }
    }

    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "resident-images"
    ))]
    pub(crate) fn next_image(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|p| !matches!(p, Program::Schedule { .. }))
    }

    pub(crate) fn load(
        &mut self,
        io: &mut dyn BlockIo,
        files: &[StorageFileRecordV1],
        namespace: u32,
        name: &[u8],
    ) -> Result<Vec<u8>, Fault> {
        let record = visible_record(files, namespace, name)?;
        if let Some(program) = &self.active {
            #[cfg(all(
                target_arch = "aarch64",
                target_os = "none",
                feature = "resident-images"
            ))]
            let coalesce = crate::resident::executing() == 2;
            #[cfg(not(all(
                target_arch = "aarch64",
                target_os = "none",
                feature = "resident-images"
            )))]
            let coalesce = false;
            match program.execute(io, record, coalesce) {
                Ok((bytes, transfers)) => {
                    self.transfers = self.transfers.saturating_add(transfers);
                    self.served[1] = self.served[1].saturating_add(1);
                    #[cfg(any(test, feature = "reader-restart"))]
                    self.restart.served(record);
                    return Ok(bytes);
                }
                Err(error) => {
                    // Reserve the successor epoch before every activation. Never
                    // conceal a bad read or retry an operation with an unknown outcome.
                    self.withdraw();
                    return Err(match error {
                        // On a normal load report a failed read, not a control response.
                        Fault::ReaderInvalidProgram => Fault::Device(libos_common::Error::IOError),
                        other => other,
                    });
                }
            }
        }
        let bytes = file_store::load_record(io, record)?;
        self.served[0] = self.served[0].saturating_add(1);
        Ok(bytes)
    }

    #[cfg(test)]
    fn control(
        &mut self,
        io: &mut dyn BlockIo,
        files: &[StorageFileRecordV1],
        namespace: u32,
        command: &[u8],
    ) -> Result<Vec<u8>, Fault> {
        self.control_with_module(io, files, namespace, command, None)
    }

    pub(crate) fn control_with_module(
        &mut self,
        io: &mut dyn BlockIo,
        files: &[StorageFileRecordV1],
        namespace: u32,
        command: &[u8],
        module: Option<&[u8]>,
    ) -> Result<Vec<u8>, Fault> {
        let text = core::str::from_utf8(command).map_err(|_| Fault::InvalidName)?;
        #[cfg(any(test, all(feature = "reader-restart", debug_assertions)))]
        if let Some(tag) = text.strip_prefix("retained ") {
            if module.is_some() {
                return Err(Fault::InvalidName);
            }
            self.restart.confirm(namespace, tag.as_bytes())?;
            return self.reply(self.active.as_ref(), self.generation);
        }
        #[cfg(any(test, feature = "reader-restart"))]
        if self.restart.retained() && text != "status" {
            // Retiring an acknowledged persistent choice is a durable
            // operation, never an ordinary volatile undo.
            return Err(Fault::InvalidName);
        }
        let native =
            cfg!(all(debug_assertions, feature = "reader-page")) && text.starts_with("native ");
        if module.is_some() != (text.starts_with("wasm ") || native) {
            return Err(Fault::InvalidName);
        }
        if text == "status" {
            return self.reply(self.active.as_ref(), self.generation);
        }
        let (next, generation) = {
            let mut fields = text.split(' ');
            let verb = fields.next();
            let field = fields.next().ok_or(Fault::InvalidName)?;
            if field.is_empty()
                || !field.bytes().all(|b| b.is_ascii_digit())
                || (field.len() > 1 && field.starts_with('0'))
            {
                return Err(Fault::InvalidName);
            }
            let expected = field.parse::<u64>().map_err(|_| Fault::InvalidName)?;
            let next = match verb {
                Some("apply" | "wasm" | "native") => {
                    if verb == Some("native") && !native {
                        return Err(Fault::InvalidName);
                    }
                    let schedule = if module.is_none() {
                        Some(
                            fields
                                .next()
                                .and_then(Program::parse)
                                .ok_or(Fault::InvalidName)?,
                        )
                    } else {
                        None
                    };
                    let name = fields.next().ok_or(Fault::InvalidName)?.as_bytes();
                    file_store::validate_name(name)?;
                    if fields.next().is_some()
                        || !abi::storage::owner_file::permitted_name(false, name)
                    {
                        return Err(Fault::InvalidName);
                    }
                    if expected != self.generation {
                        return Err(Fault::ReaderStaleGeneration);
                    }
                    #[cfg(feature = "reader-page")]
                    let replace = native && matches!(self.active, Some(Program::Native(_)));
                    #[cfg(not(feature = "reader-page"))]
                    let replace = false;
                    if (self.active.is_some() && !replace)
                        || self.generation >= u64::MAX - if replace { 2 } else { 1 }
                    {
                        return Err(Fault::InvalidName);
                    }
                    let record = visible_record(files, namespace, name)?;
                    let program = match module {
                        #[cfg(feature = "reader-page")]
                        Some(bytes) if native => Program::Native(page::Page::prepare(bytes)?),
                        Some(bytes) => Program::Module(
                            Function::load(bytes)
                                .filter(|f| f.digest() != [0; 32])
                                .ok_or(Fault::ReaderInvalidProgram)?,
                        ),
                        None => schedule.ok_or(Fault::InvalidName)?,
                    };
                    program.validate()?;
                    let original = file_store::load_record(io, record)?;
                    let staged = cfg!(all(
                        target_arch = "aarch64",
                        target_os = "none",
                        feature = "resident-images"
                    ));
                    if original.is_empty() || original != program.execute(io, record, staged)?.0 {
                        return Err(Fault::CorruptionDigestMismatch);
                    }
                    #[cfg(feature = "reader-page")]
                    if let (Some(Program::Native(old)), Program::Native(new)) =
                        (&self.active, &program)
                    {
                        // Both pages must still be independently readable after
                        // the incoming page completed the full-domain check.
                        new.confirm_distinct(old)?;
                    }
                    Some(program)
                }
                Some("undo") if fields.next().is_none() => {
                    if expected != self.generation {
                        return Err(Fault::ReaderStaleGeneration);
                    }
                    self.active.as_ref().ok_or(Fault::InvalidName)?;
                    None
                }
                _ => return Err(Fault::InvalidName),
            };
            // A direct replacement consumes the reserved even generation
            // but never dispatches a request to the fallback in between.
            let advance = if self.active.is_some() && next.is_some() {
                2
            } else {
                1
            };
            (
                next,
                self.generation
                    .checked_add(advance)
                    .ok_or(Fault::InvalidName)?,
            )
        };
        let result = self.reply(next.as_ref(), generation)?;
        #[cfg(feature = "reader-page")]
        {
            self.retired = None;
            if let Some(Program::Native(old)) = &mut self.active {
                if let Err(e) = old.retire() {
                    self.active = None;
                    // The old page is no longer callable. Do not advertise
                    // the candidate or reuse its expected generation.
                    self.generation += 1;
                    self.failures = self.failures.saturating_add(1);
                    return Err(e);
                }
                self.retired = Some(old.receipt(true));
            }
        }
        #[cfg(any(test, feature = "reader-restart"))]
        if self.generation != generation {
            self.restart.changed();
        }
        self.active = next;
        self.generation = generation;
        Ok(result)
    }

    fn reply(&self, next: Option<&Program>, generation: u64) -> Result<Vec<u8>, Fault> {
        let (widths, module_digest) = match next {
            None => ([0; 8], [0; 32]),
            Some(Program::Schedule { widths, .. }) => (*widths, [0; 32]),
            Some(Program::Module(f)) => ([0; 8], f.digest()),
            #[cfg(feature = "reader-page")]
            Some(Program::Native(page)) => ([0; 8], page.observed_digest()?),
        };
        let response = ReaderStateV1 {
            #[cfg(all(
                target_arch = "aarch64",
                target_os = "none",
                feature = "resident-images"
            ))]
            resident: Some(
                self.admissions
                    .observation()
                    .ok_or(Fault::Device(libos_common::Error::IOError))?,
            ),
            #[cfg(not(all(
                target_arch = "aarch64",
                target_os = "none",
                feature = "resident-images"
            )))]
            resident: None,
            generation,
            original_reads: self.served[0],
            candidate_reads: self.served[1],
            faults: self.failures,
            candidate_transfers: self.transfers,
            #[cfg(not(feature = "reader-page"))]
            page: None,
            #[cfg(feature = "reader-page")]
            page: match (next, self.active.as_ref()) {
                (Some(Program::Native(p)), _) => Some(p.receipt(false)),
                // Prepare bytes before the unmap. They are returned only
                // after retirement and the empty slot check succeeded.
                (None, Some(Program::Native(p))) => Some(p.receipt(true)),
                (None, None) => self.retired,
                _ => None,
            },
            #[cfg(not(feature = "reader-page"))]
            previous_page: None,
            #[cfg(feature = "reader-page")]
            previous_page: match (next, self.active.as_ref()) {
                (Some(Program::Native(_)), Some(Program::Native(old))) => {
                    if generation == self.generation {
                        self.retired
                    } else {
                        Some(old.receipt(true))
                    }
                }
                _ => None,
            },
            widths,
            module_digest,
        };
        let mut buf = [0; ReaderStateV1::MAX_BYTES];
        try_copy(response.encode(&mut buf), 0).map_err(|_| Fault::OutOfMemory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_core::block_io::BlockWrite;
    use abi::storage::file_record::{FILE_DATA_START_LBA, STORAGE_FILE_RECORD_VERSION_V1};
    use libos_common::Error;

    #[derive(Default)]
    struct Disk {
        calls: Vec<(u64, u32)>,
        corrupt_at: Option<usize>,
        limit: Option<u32>,
    }

    impl BlockIo for Disk {
        fn max_read_blocks(&self) -> u32 {
            self.limit.unwrap_or(8)
        }
        fn read_blocks(&mut self, lba: u64, blocks: u32) -> Result<Vec<u8>, Error> {
            self.calls.push((lba, blocks));
            let mut bytes = Vec::new();
            for n in lba..lba + u64::from(blocks) {
                bytes.extend_from_slice(&[n as u8; 512]);
            }
            if self.corrupt_at == Some(self.calls.len()) {
                bytes[0] ^= 1;
            }
            Ok(bytes)
        }
        fn write_source(&mut self, _: u64, _: u32, _: BlockWrite<'_>) -> Result<(), Error> {
            panic!("a live reader may never issue writes")
        }
        fn flush(&mut self) -> Result<(), Error> {
            panic!("unexpected flush")
        }
    }

    fn file() -> ([StorageFileRecordV1; 1], Vec<u8>) {
        let mut bytes = Disk::default().read_blocks(FILE_DATA_START_LBA, 4).unwrap();
        bytes.truncate(1730);
        (
            [StorageFileRecordV1 {
                version: STORAGE_FILE_RECORD_VERSION_V1,
                namespace_id: 0,
                data_lba: FILE_DATA_START_LBA,
                block_count: 4,
                byte_len: bytes.len() as u32,
                revision: 3,
                name_digest: file_store::file_name_digest(0, b"report"),
                payload_digest: file_store::file_payload_digest(&bytes),
            }],
            bytes,
        )
    }

    fn wasm(expr: &[u8]) -> Vec<u8> {
        let n = expr.len() as u8;
        let mut wasm=b"\0asm\x01\0\0\0\x01\x07\x01\x60\x02\x7f\x7f\x01\x7f\x03\x02\x01\0\x07\x08\x01\x04next\0\0\x0a".to_vec();
        wasm.extend([n + 4, 1, n + 2, 0]);
        wasm.extend_from_slice(expr);
        wasm.push(0x0b);
        wasm
    }

    #[test]
    fn native_batching_preserves_all_widths_offsets_and_device_limits() {
        for count in 1..=8 {
            let mut bytes = Disk::default()
                .read_blocks(FILE_DATA_START_LBA, count)
                .unwrap();
            bytes.truncate(bytes.len() - 127);
            let mut record = file().0[0];
            record.block_count = count;
            record.byte_len = bytes.len() as u32;
            record.payload_digest = file_store::file_payload_digest(&bytes);
            for limit in 1..=8 {
                for a in 1..=8 {
                    for b in 1..=8 {
                        let expr = [0x41, a, 0x41, b, 0x20, 0, 0x45, 0x1b];
                        let program = Program::Module(Function::load(&wasm(&expr)).unwrap());
                        let mut old = Disk {
                            limit: Some(limit),
                            ..Default::default()
                        };
                        let mut next = Disk {
                            limit: Some(limit),
                            ..Default::default()
                        };
                        let before = program.execute(&mut old, &record, false).unwrap();
                        let after = program.execute(&mut next, &record, true).unwrap();
                        assert_eq!(before.0, bytes);
                        assert_eq!(after.0, bytes);
                        assert!(after.1 <= before.1);
                        assert_eq!(after.1 as usize, next.calls.len());
                        if count <= limit {
                            assert_eq!(after.1, 1);
                        }
                        let mut cursor = record.data_lba;
                        for (address, length) in next.calls {
                            assert_eq!(address, cursor);
                            assert!(length <= limit);
                            assert!(old.calls.iter().any(|(lba, _)| *lba == address));
                            cursor += u64::from(length);
                        }
                        assert_eq!(cursor, record.data_lba + u64::from(count));
                    }
                }
            }
        }
        let (files, _) = file();
        let program = Program::Module(Function::load(&wasm(&[0x41, 1])).unwrap());
        let mut disk = Disk {
            corrupt_at: Some(1),
            ..Default::default()
        };
        assert_eq!(
            program.execute(&mut disk, &files[0], true),
            Err(Fault::CorruptionDigestMismatch)
        );
        assert_eq!(disk.calls.len(), 1);
    }

    #[test]
    fn module_is_executed_on_the_hot_path_only_after_canary_and_is_reversible() {
        let (files, bytes) = file();
        let mut io = Disk::default();
        let mut reader = Reader::default();
        let mut code = wasm(&[0x41, 3, 0x41, 1, 0x20, 1, 0x41, 2, 0x4b, 0x1b]); // remaining > 2 ? 3 : 1
        let sha = Function::load(&code).unwrap().digest();
        let state = reader
            .control_with_module(&mut io, &files, 0, b"wasm 0 report", Some(&code))
            .unwrap();
        code.fill(0);
        assert_eq!(
            ReaderStateV1::decode(&state),
            Some(ReaderStateV1 {
                generation: 1,
                module_digest: sha,
                ..ReaderStateV1::default()
            })
        );
        let base = FILE_DATA_START_LBA;
        assert_eq!(io.calls, [(base, 4), (base, 3), (base + 3, 1)]);
        io.calls.clear();
        assert_eq!(reader.load(&mut io, &files, 0, b"report").unwrap(), bytes);
        assert_eq!(io.calls, [(base, 3), (base + 3, 1)]);
        assert_eq!(
            reader.control(&mut io, &files, 0, b"undo 0"),
            Err(Fault::ReaderStaleGeneration)
        );
        let state = reader.control(&mut io, &files, 0, b"undo 1").unwrap();
        assert_eq!(
            ReaderStateV1::decode(&state),
            Some(ReaderStateV1 {
                generation: 2,
                candidate_reads: 1,
                candidate_transfers: 2,
                ..ReaderStateV1::default()
            })
        );
        io.calls.clear();
        assert_eq!(reader.load(&mut io, &files, 0, b"report").unwrap(), bytes);
        assert_eq!(io.calls, [(base, 4)]);
    }

    #[test]
    fn anonymous_code_is_refused_without_a_staged_read_or_generation_change() {
        let (files, _) = file();
        let mut io = Disk::default();
        let mut reader = Reader::default();
        for bytes in [vec![], vec![9; 16], vec![0; 24], wasm(&[0x20, 1])] {
            let outcome =
                reader.control_with_module(&mut io, &files, 0, b"native 0 report", Some(&bytes));
            if cfg!(all(debug_assertions, feature = "reader-page")) {
                assert_eq!(outcome, Err(Fault::ReaderInvalidProgram));
            } else {
                assert_eq!(outcome, Err(Fault::InvalidName));
            }
        }
        assert_eq!(
            reader.control(&mut io, &files, 0, b"native 0 report"),
            Err(Fault::InvalidName)
        );
        assert_eq!(reader.generation, 0);
        assert!(reader.active.is_none() && io.calls.is_empty());
    }

    #[test]
    fn refused_module_never_activates_or_consumes_a_generation() {
        let (files, _) = file();
        let mut io = Disk::default();
        let mut reader = Reader::default();
        for bytes in [
            wasm(&[0x41, 0]),
            wasm(&[0x41, 9]),
            wasm(&[0x41, 1, 0x41, 0, 0x70]),
            wasm(&[0x10, 0]),
        ] {
            assert_eq!(
                reader.control_with_module(&mut io, &files, 0, b"wasm 0 report", Some(&bytes)),
                Err(Fault::ReaderInvalidProgram)
            );
            assert!(reader.active.is_none());
            assert_eq!(
                (reader.generation, reader.transfers, reader.failures),
                (0, 0, 0)
            );
        }
        io.calls.clear();
        let module = wasm(&[0x41, 2]);
        for command in [
            "status",
            "undo 0",
            "apply 0 21 report",
            "wasm 0 report trailing",
        ] {
            assert_eq!(
                reader.control_with_module(&mut io, &files, 0, command.as_bytes(), Some(&module)),
                Err(Fault::InvalidName)
            );
        }
        assert!(io.calls.is_empty());
    }

    #[test]
    fn oversized_file_cannot_escape_the_validated_domain_or_throw_out_a_good_program() {
        let (mut files, _) = file();
        let mut reader = Reader::default();
        let mut io = Disk::default();
        let code = wasm(&[0x20, 1]);
        reader
            .control_with_module(&mut io, &files, 0, b"wasm 0 report", Some(&code))
            .unwrap();
        io.calls.clear();
        files[0].block_count = CHANNEL_BLOCKS + 1;
        files[0].byte_len = files[0].block_count * 512;
        assert!(files[0].valid());
        assert_eq!(
            reader.load(&mut io, &files, 0, b"report"),
            Err(Fault::ContentTooLarge)
        );
        assert!(reader.active.is_some());
        reader.control(&mut io, &files, 0, b"undo 1").unwrap();
        assert_eq!(
            reader.control_with_module(&mut io, &files, 0, b"wasm 2 report", Some(&code)),
            Err(Fault::ContentTooLarge)
        );
        assert!(io.calls.is_empty());
        assert_eq!((reader.generation, reader.failures), (2, 0));
    }

    #[test]
    fn trap_outside_the_canary_is_refused_before_io_for_all_36_scalar_inputs() {
        let (files, _) = file();
        let mut reader = Reader::default();
        let mut io = Disk::default();
        // On the real guest the four-sector trial returned 4. A later
        // one-sector read trapped in 4 % (remaining - 1) + 3.
        let real = wasm(&[0x41, 4, 0x20, 1, 0x41, 1, 0x6b, 0x70, 0x41, 3, 0x6a]);
        assert_eq!(Function::load(&real).unwrap().call(0, 4), Some(4));
        assert_eq!(
            reader.control_with_module(&mut io, &files, 0, b"wasm 0 report", Some(&real)),
            Err(Fault::ReaderInvalidProgram)
        );
        let mut cases = 0;
        for offset in 0..8u8 {
            for remaining in 1..=8 - offset {
                // Zero for exactly one pair, one for all other pairs.
                let module = wasm(&[
                    0x20, 0, 0x41, offset, 0x46, 0x20, 1, 0x41, remaining, 0x46, 0x71, 0x45,
                ]);
                assert_eq!(
                    reader.control_with_module(&mut io, &files, 0, b"wasm 0 report", Some(&module)),
                    Err(Fault::ReaderInvalidProgram)
                );
                cases += 1;
            }
        }
        assert_eq!(cases, 36);
        assert!(io.calls.is_empty());
        assert!(reader.active.is_none());
        assert_eq!(
            (reader.generation, reader.transfers, reader.failures),
            (0, 0, 0)
        );
    }

    #[test]
    fn runtime_fault_still_restores_if_an_invalid_function_reaches_the_live_path() {
        let (mut files, mut bytes) = file();
        let mut io = Disk::default();
        let mut reader = Reader::default();
        let code = wasm(&[0x41, 4, 0x20, 1, 0x41, 3, 0x6b, 0x70, 0x41, 4, 0x6a]);
        // Test-only injection underneath admission. Never expose this bypass
        // on the wire.
        reader.generation = 1;
        reader.active = Some(Program::Module(Function::load(&code).unwrap()));
        bytes.truncate(1280);
        files[0].block_count = 3;
        files[0].byte_len = bytes.len() as u32;
        files[0].payload_digest = file_store::file_payload_digest(&bytes);
        io.calls.clear();
        assert_eq!(
            reader.load(&mut io, &files, 0, b"report"),
            Err(Fault::Device(Error::IOError))
        );
        assert!(io.calls.is_empty());
        assert_eq!(
            (reader.generation, reader.failures, reader.transfers),
            (2, 1, 0)
        );
        assert!(reader.active.is_none());
        assert_eq!(reader.load(&mut io, &files, 0, b"report").unwrap(), bytes);
        assert_eq!(io.calls, [(FILE_DATA_START_LBA, 3)]);
    }

    #[test]
    fn interleaved_loads_observe_exactly_one_reader_and_undo_restores_original() {
        let mut reader = Reader::default();
        let (files, bytes) = file();
        let mut io = Disk::default();
        let base = FILE_DATA_START_LBA;
        for seq in 0..300 {
            if seq == 100 {
                reader
                    .control(&mut io, &files, 0, b"apply 0 21 report")
                    .unwrap();
            }
            if seq == 200 {
                assert!(reader.control(&mut io, &files, 0, b"undo 0").is_err());
                reader.control(&mut io, &files, 0, b"undo 1").unwrap();
            }
            io.calls.clear();
            assert_eq!(reader.load(&mut io, &files, 0, b"report").unwrap(), bytes);
            if (100..200).contains(&seq) {
                assert_eq!(io.calls, [(base, 2), (base + 2, 1), (base + 3, 1)]);
            } else {
                assert_eq!(io.calls, [(base, 4)]);
            }
        }
        assert_eq!(reader.served, [200, 100]);
        assert_eq!(reader.transfers, 300);
        assert_eq!(reader.generation, 2);
        assert!(
            reader
                .control(&mut io, &files, 0, b"apply 0 1 report")
                .is_err()
        );
    }

    #[test]
    fn failed_trial_is_inert_and_a_corrupt_live_read_restores_before_next_request() {
        let (files, bytes) = file();
        let mut reader = Reader::default();
        let mut io = Disk {
            corrupt_at: Some(2),
            ..Default::default()
        };
        assert!(
            reader
                .control(&mut io, &files, 0, b"apply 0 8 report")
                .is_err()
        );
        assert_eq!(reader.generation, 0);
        assert!(reader.active.is_none());
        reader
            .control(&mut io, &files, 0, b"apply 0 8 report")
            .unwrap();
        io.corrupt_at = Some(io.calls.len() + 1);
        let before = io.calls.len();
        assert_eq!(
            reader.load(&mut io, &files, 0, b"report"),
            Err(Fault::CorruptionDigestMismatch)
        );
        assert_eq!(io.calls.len(), before + 1);
        assert_eq!((reader.generation, reader.failures), (2, 1));
        assert_eq!(reader.load(&mut io, &files, 0, b"report").unwrap(), bytes);
        assert_eq!(reader.served, [1, 0]);
    }

    #[test]
    fn rejecting_the_third_generation_preserves_the_restored_reader_and_its_counts() {
        let (files, bytes) = file();
        let mut reader = Reader::default();
        let mut io = Disk::default();
        for request in [b"apply 0 21 report".as_slice(), b"undo 1"] {
            reader.control(&mut io, &files, 0, request).unwrap();
            assert_eq!(reader.load(&mut io, &files, 0, b"report").unwrap(), bytes);
        }
        let before = reader.control(&mut io, &files, 0, b"status").unwrap();
        assert_eq!(
            ReaderStateV1::decode(&before),
            Some(ReaderStateV1 {
                generation: 2,
                original_reads: 1,
                candidate_reads: 1,
                candidate_transfers: 3,
                ..ReaderStateV1::default()
            })
        );
        // One reference read and three candidate transfers. Fail the first,
        // middle and last transfer separately, including the short tail.
        for transfer in 1..=3 {
            io.corrupt_at = Some(io.calls.len() + 1 + transfer);
            assert_eq!(
                reader.control(&mut io, &files, 0, b"apply 2 21 report"),
                Err(Fault::CorruptionDigestMismatch)
            );
            assert_eq!(
                reader.control(&mut io, &files, 0, b"status").unwrap(),
                before
            );
            assert!(reader.control(&mut io, &files, 0, b"undo 3").is_err());
        }
        io.corrupt_at = None;
        io.calls.clear();
        let restored = reader.load(&mut io, &files, 0, b"report").unwrap();
        assert_eq!(
            file_store::file_payload_digest(&restored),
            files[0].payload_digest
        );
        assert_eq!(restored, bytes);
        assert_eq!(io.calls, [(FILE_DATA_START_LBA, 4)]);
        assert_eq!(reader.served, [2, 1]);
        // A new, valid proposal can still take the unconsumed generation.
        reader
            .control(&mut io, &files, 0, b"apply 2 4 report")
            .unwrap();
        assert_eq!(reader.generation, 3);
        assert_eq!(reader.load(&mut io, &files, 0, b"report").unwrap(), bytes);
        reader.control(&mut io, &files, 0, b"undo 3").unwrap();
        assert_eq!(reader.generation, 4);
    }

    #[test]
    fn stale_is_specific_to_valid_preconditions_and_performs_no_io() {
        let (files, _) = file();
        let mut reader = Reader::default();
        let mut io = Disk::default();
        reader
            .control(&mut io, &files, 0, b"apply 0 21 report")
            .unwrap();
        io.calls.clear();
        let state = reader.control(&mut io, &files, 0, b"status").unwrap();
        let decoded = ReaderStateV1::decode(&state).unwrap();
        assert_eq!((decoded.generation, decoded.candidate_transfers), (1, 0));
        for request in ["undo 0", "apply 0 21 report"] {
            assert_eq!(
                reader.control(&mut io, &files, 0, request.as_bytes()),
                Err(Fault::ReaderStaleGeneration)
            );
        }
        for request in [
            "undo +0",
            "undo 00",
            "undo 0 trailing",
            "apply 0 0 report",
            "bad 0",
            "undo -1",
            "undo 18446744073709551616",
        ] {
            assert_eq!(
                reader.control(&mut io, &files, 0, request.as_bytes()),
                Err(Fault::InvalidName)
            );
        }
        assert_eq!(
            reader.control(&mut io, &files, 0, b"status").unwrap(),
            state
        );
        assert!(io.calls.is_empty());
    }

    #[test]
    fn invalid_control_never_touches_the_disk() {
        let (files, _) = file();
        let mut reader = Reader::default();
        let mut io = Disk::default();
        for request in [
            "apply 0 0 report",
            "apply 0 9 report",
            "apply 0 111111111 report",
            "apply 0 8 report trailing",
            "undo 0",
            "apply 1 1 report",
            "apply 0 -2 report",
        ] {
            assert!(
                reader
                    .control(&mut io, &files, 0, request.as_bytes())
                    .is_err()
            );
        }
        reader.generation = u64::MAX - 1;
        assert!(
            reader
                .control(&mut io, &files, 0, b"apply 18446744073709551614 1 report")
                .is_err()
        );
        assert!(io.calls.is_empty());
    }
}
