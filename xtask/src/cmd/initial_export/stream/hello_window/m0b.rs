//! Decode the fixed binary stdout from the guest, including partial failures.
#[derive(Debug, serde::Serialize)]
pub(super) struct M0bObservation {
    pid: u32,
    mkdir: i32,
    chdir: i32,
    create: i32,
    write: i32,
    close_written: i32,
    rename: i32,
    old_lookup: i32,
    open_renamed: i32,
    read: i32,
    eof: i32,
    close_read: i32,
    pipe: i32,
    child_pid: i32,
    close_writer: i32,
    waited: i32,
    wait_status: i32,
    child_output_count: i32,
    close_reader: i32,
    file_bytes: [u8; 8],
    child_bytes: [u8; 32],
    open_before_rename: i32,
    read_held: i32,
    close_held: i32,
    held_bytes: [u8; 8],
}

impl M0bObservation {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 144 || &bytes[..8] != b"K237M0B\x02" {
            return None;
        }
        let words = bytes[8..84].as_chunks::<4>().0;
        let [
            pid,
            mkdir,
            chdir,
            create,
            write,
            close_written,
            rename,
            old_lookup,
            open_renamed,
            read,
            eof,
            close_read,
            pipe,
            child_pid,
            close_writer,
            waited,
            wait_status,
            child_output_count,
            close_reader,
        ] = <[[u8; 4]; 19]>::try_from(words)
            .ok()?
            .map(i32::from_le_bytes);
        Some(Self {
            pid: u32::try_from(pid).ok()?,
            mkdir,
            chdir,
            create,
            write,
            close_written,
            rename,
            old_lookup,
            open_renamed,
            read,
            eof,
            close_read,
            pipe,
            child_pid,
            close_writer,
            waited,
            wait_status,
            child_output_count,
            close_reader,
            file_bytes: bytes[84..92].try_into().ok()?,
            child_bytes: bytes[92..124].try_into().ok()?,
            open_before_rename: i32::from_le_bytes(bytes[124..128].try_into().ok()?),
            read_held: i32::from_le_bytes(bytes[128..132].try_into().ok()?),
            close_held: i32::from_le_bytes(bytes[132..136].try_into().ok()?),
            held_bytes: bytes[136..].try_into().ok()?,
        })
    }

    pub(super) fn passes(&self, actual_pid: u32) -> bool {
        let stdout = b"/tmp/k237-m0b\n";
        actual_pid != 0
            && self.pid == actual_pid
            && self.mkdir == 0
            && self.chdir == 0
            && self.create >= 0
            && self.write == 8
            && self.close_written == 0
            && self.rename == 0
            && self.old_lookup == -2
            && self.open_renamed >= 0
            && self.read == 8
            && self.eof == 0
            && self.close_read == 0
            && &self.file_bytes == b"237-m0b!"
            && self.open_before_rename >= 0
            && self.read_held == 8
            && self.close_held == 0
            && &self.held_bytes == b"237-m0b!"
            && self.pipe == 0
            && self.child_pid > 0
            && self.child_pid as u32 != actual_pid
            && self.close_writer == 0
            && self.waited == self.child_pid
            && self.wait_status == 23 << 8
            && self.child_output_count == stdout.len() as i32
            && self.close_reader == 0
            && self.child_bytes.starts_with(stdout)
            && self.child_bytes[stdout.len()..].iter().all(|&v| v == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_disappeared_old_name_exact_readback_and_waited_child_output() {
        let mut frame = [0; 144];
        frame[..8].copy_from_slice(b"K237M0B\x02");
        let fields: [i32; 19] = [
            81,
            0,
            0,
            4,
            8,
            0,
            0,
            -2,
            4,
            8,
            0,
            0,
            0,
            82,
            0,
            82,
            23 << 8,
            14,
            0,
        ];
        for (bytes, n) in frame[8..84].chunks_exact_mut(4).zip(fields) {
            bytes.copy_from_slice(&n.to_le_bytes());
        }
        frame[84..92].copy_from_slice(b"237-m0b!");
        frame[92..106].copy_from_slice(b"/tmp/k237-m0b\n");
        frame[124..128].copy_from_slice(&4i32.to_le_bytes());
        frame[128..132].copy_from_slice(&8i32.to_le_bytes());
        frame[136..144].copy_from_slice(b"237-m0b!");
        assert!(M0bObservation::parse(&frame).unwrap().passes(81));
        assert!(!M0bObservation::parse(&frame).unwrap().passes(82));
        assert!(M0bObservation::parse(&frame[..123]).is_none());
        for (offset, change) in [
            (8 + 6 * 4, 38),
            (8 + 7 * 4, 0),
            (8 + 15 * 4, 83),
            (8 + 16 * 4 + 1, 124),
            (84, 0),
            (92, 0),
            (106, 1),
            (127, 255),
            (128, 0),
            (132, 1),
            (136, 0),
        ] {
            let mut wrong = frame;
            wrong[offset] = change;
            assert!(!M0bObservation::parse(&wrong).unwrap().passes(81));
        }
    }
}
