//! Combine a child-observed Unix cursor with one LinuxCompat receipt.
//! Never give a child line access to the shell, a process or a file.
use super::{Mark, Observer};
use abi::compat_turn::{Observed, Receipt};

#[derive(Default)]
pub(super) struct Session {
    previous: Option<Observed>,
    images: [Option<[u8; 32]>; 2],
}

impl Session {
    pub(super) fn count(&self) -> u32 {
        self.previous.map_or(0, |p| u32::from(p.row.ordinal) + 1)
    }

    pub(super) fn receive(
        &mut self,
        line: &[u8],
        first: Mark,
        generation: u32,
        seq: u64,
        child: u32,
        job: u64,
    ) -> Option<Observed> {
        let mut parts = core::str::from_utf8(line).ok()?.split(' ');
        if parts.next()? != "lx" || child != first.pid || job != first.job {
            return None;
        }
        let fd = parts.next()?.parse::<u32>().ok()?;
        let position = parts.next()?.parse::<u32>().ok()?;
        let inode = parts.next()?.parse::<u64>().ok()?;
        let raw = Observer::read_hex::<{ Receipt::SIZE }>(parts.next()?.as_bytes())?;
        let row = Receipt::decode(&raw)?;
        let obs = Observed {
            row,
            child,
            fd,
            job,
            request_seq: seq,
        };
        let slot = usize::from(row.image - 1);
        if parts.next().is_some()
            || [first.send_fd, first.receive_fd, first.file_fd].contains(&fd)
            || position != row.position
            || inode != row.inode
            || u32::from(row.ordinal / 2) + 1 != generation
            || first.nonce != row.nonce
            || !obs.follows(self.previous)
            || self.images[slot].is_some_and(|old| old != row.code)
        {
            return None;
        }
        self.images[slot] = Some(row.code);
        self.previous = Some(obs);
        Some(obs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::compat_turn::sample;
    use alloc::format;
    use sha2::{Digest, Sha256};
    #[test]
    fn file_pair_is_one_child_and_one_open_after_the_bound_supervisor_reply() {
        let tag = "0123456789abcdef";
        let nonce = *b"0123456789abcdef";
        let first = Mark {
            generation: 0,
            pid: 4104,
            job: 25,
            request_seq: 0,
            nonce,
            send_fd: 5,
            receive_fd: 6,
            file_fd: 3,
            position: 3,
            source_port: 3311,
            listener_port: 3312,
            received_hash: [0; 32],
        };
        let mut session = Session::default();
        for i in 0..8u8 {
            let generation = u32::from(i / 2) + 1;
            let seq = u64::from(generation) * 7;
            let image = 1 + ((i + 1) / 2) % 2;
            let pos = u32::from(i + 1) * 64;
            let row = Receipt {
                server: 4102,
                ordinal: i,
                image,
                nonce,
                position: pos,
                generation: 1,
                inode: 8,
                polls: 70 + u64::from(i),
                skipped: 0,
                probed: false,
                code: [image; 32],
                binding: [21; 32],
                content: Sha256::digest(sample(nonce, i)).into(),
            };
            let code = row
                .encode()
                .unwrap()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<alloc::string::String>();
            let line = format!("lx 7 {pos} 8 {code}");
            let get = |s: &mut Session, raw: &str| {
                s.receive(raw.as_bytes(), first, generation, seq, 4104, 25)
            };
            for bad in [
                format!("lx 5 {pos} 8 {code}"),
                format!("lx 7 {pos} 9 {code}"),
                format!("lx 7 0 8 {code}"),
                format!("{line} {tag}"),
                format!("lx 7 {pos} 8 {}", code.to_uppercase()),
            ] {
                assert_eq!(get(&mut session, &bad), None);
            }
            assert!(
                session
                    .receive(line.as_bytes(), first, generation, seq, 4105, 25)
                    .is_none()
            );
            assert!(
                session
                    .receive(line.as_bytes(), first, generation, seq, 4104, 26)
                    .is_none()
            );
            assert!(
                session
                    .receive(line.as_bytes(), first, generation + 1, seq, 4104, 25)
                    .is_none()
            );
            assert_eq!(get(&mut session, &line).unwrap().row, row);
            assert_eq!(get(&mut session, &line), None);
        }
        assert_eq!(session.count(), 8);
    }
}
