//! Only the resident-files development profile has this observer. The child
//! creates a new file in the volatile overlay and opens our write-only
//! receipt file for reading. It unlinks both before the first real read.
//! Existing files, ordinary reads and all private mounts stay untouched.
use super::private_workspace::mount::WorkspaceMount;
use abi::compat_connection as ring;
use abi::compat_turn::{self as wire, BLOCK, Receipt};
use abi::linux_workspace::{WorkspaceOperation as Op, WorkspaceRequestHeader as Header};
use sha2::{Digest, Sha256};

#[derive(Default)]
pub(super) struct Trial {
    active: Option<Active>,
    spent: bool,
}
struct Active {
    nonce: [u8; 16],
    connection: u64,
    reference: u64,
    token: u64,
    output: u64,
    previous: Option<Receipt>,
    images: [Option<[u8; 32]>; 2],
}

pub(super) struct Execution {
    pub image: u8,
    pub code: [u8; 32],
    pub polls: u64,
    pub skipped: u64,
    pub probed: bool,
}

fn nonce(path: &[u8], header: Header) -> Option<[u8; 16]> {
    let value = path.strip_prefix(b"tmp/kagiroi-lx-")?;
    let exclusive = 0o300;
    if header.operation != Op::Open as u16
        || header.flags & (exclusive | 3) != (exclusive | 2)
        || header.directory != 0
        || !value.iter().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
    {
        return None;
    }
    value.try_into().ok()
}

impl Trial {
    pub(super) fn opened(
        &mut self,
        fs: &mut WorkspaceMount,
        header: Header,
        path: &[u8],
        binding: (u64, u64, u64),
    ) {
        if self.spent {
            return;
        }
        let Some(nonce) = nonce(path, header) else {
            return;
        };
        let (connection, reference, token) = binding;
        if connection == 0 || reference == 0 || token == 0 {
            return;
        }
        self.spent = true;
        let out = [path, b".reads"].concat();
        let writer = Header {
            first_len: out.len() as u16,
            flags: 0o301,
            offset: 0o400,
            output_limit: 0,
            ..header
        };
        let Some(request) = writer.parse(&out) else {
            return;
        };
        let Ok(fd) = fs.dispatch(request, &mut []) else {
            return;
        };
        if fd <= 0 {
            return;
        }
        self.active = Some(Active {
            nonce,
            connection,
            reference,
            token,
            output: fd as u64,
            previous: None,
            images: [None; 2],
        });
    }
    pub(super) fn close(&mut self, fs: &mut WorkspaceMount, token: u64) {
        if self.active.as_ref().is_some_and(|t| t.token == token)
            && let Some(t) = self.active.take()
        {
            let _ = fs.release(t.output);
            #[cfg(all(
                feature = "resident-images",
                target_arch = "aarch64",
                target_os = "none"
            ))]
            super::resident::select(false);
        }
    }

    pub(super) fn revoked(&mut self, fs: &mut WorkspaceMount, connection: u64) {
        if let Some(t) = self.active.as_ref().filter(|t| t.connection == connection) {
            self.close(fs, t.token);
        }
    }

    pub(super) fn observes(&self, e: &ring::EventV1, h: Header) -> bool {
        e.kind == ring::EVENT_RUNG_V1
            && e.operation == ring::OP_READ_V1
            && h.operation == Op::Read as u16
            && self.active.as_ref().is_some_and(|t| {
                t.connection == e.connection && t.reference == e.reference && t.token == h.handle
            })
    }

    // Invoked only after Direct has published the response. Faults stop
    // the trial, never retry the read, and select the original code.
    pub(super) fn published(
        &mut self,
        fs: &mut WorkspaceMount,
        h: Header,
        body: Option<[u8; BLOCK]>,
        execution: Option<Execution>,
    ) -> bool {
        let Some(mut t) = self.active.take() else {
            return false;
        };
        let Some(row) = t.append(fs, h, body, execution) else {
            let _ = fs.release(t.output);
            return false;
        };
        t.previous = Some(row);
        t.images[usize::from(row.image - 1)] = Some(row.code);
        if row.ordinal + 1 == wire::READS {
            let _ = fs.release(t.output);
            return false;
        }
        self.active = Some(t);
        // Only the first read of each pair advances to a different image.
        if row.ordinal % 2 == 0 {
            row.image == 1
        } else {
            row.image == 2
        }
    }
}

impl Active {
    fn append(
        &self,
        fs: &mut WorkspaceMount,
        h: Header,
        body: Option<[u8; BLOCK]>,
        execution: Option<Execution>,
    ) -> Option<Receipt> {
        let ordinal = self.previous.map_or(0, |p| p.ordinal + 1);
        let bytes = body?;
        let run = execution?;
        if h.flags != 0
            || h.operation != Op::Read as u16
            || h.output_limit != BLOCK as u32
            || h.handle != self.token
            || bytes != wire::sample(self.nonce, ordinal)
            || !(1..=2).contains(&run.image)
            || self.images[usize::from(run.image - 1)].is_some_and(|c| c != run.code)
        {
            return None;
        }
        let (inode, position) = fs.unlinked_cursor(self.token)?;
        let (other, cursor) = fs.unlinked_cursor(self.output)?;
        if inode == other || cursor as usize != usize::from(ordinal) * Receipt::SIZE {
            return None;
        }
        let mut digest = Sha256::new();
        digest.update(b"LinuxCompat/Files/v1");
        digest.update(self.nonce);
        for id in [
            self.connection,
            self.reference,
            self.token,
            h.workspace.generation,
            inode,
        ] {
            digest.update(id.to_le_bytes());
        }
        let row = Receipt {
            ordinal,
            image: run.image,
            probed: run.probed,
            nonce: self.nonce,
            server: h.workspace.root_pid,
            position,
            generation: h.workspace.generation,
            inode,
            polls: run.polls,
            skipped: run.skipped,
            code: run.code,
            binding: digest.finalize().into(),
            content: Sha256::digest(bytes).into(),
        };
        if !row.follows(self.previous) {
            return None;
        }
        let raw = row.encode()?;
        let header = Header {
            operation: Op::Write as u16,
            handle: self.output,
            input_len: raw.len() as u32,
            output_limit: 0,
            offset: 0,
            ..h
        };
        let written = fs.dispatch(header.parse(&raw)?, &mut []).ok()?;
        (written == Receipt::SIZE as i64).then_some(row)
    }
}
