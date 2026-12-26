//! Resolve the native loader's executable name in the public boot view.
extern crate alloc;

use super::MechanismResult;
use abi::{errno, rootfs as wire};
use alloc::{borrow::Cow, string::String, vec::Vec};

const MAX_LINKS: usize = 40;
const MAX_LOOKUP_ATTEMPTS: usize = 3;

pub(crate) fn boot_facts(path: &str) -> MechanismResult<wire::MetadataValuesV2> {
    for _ in 1..MAX_LOOKUP_ATTEMPTS {
        let result = resolve(path, read_component);
        if result != Err(errno::ESTALE as i32) {
            return result;
        }
    }
    resolve(path, read_component)
}

fn read_component(
    name: &str,
    parent: u64,
    out: &mut [u8; wire::PUBLIC_COMPONENT_BYTES_V2],
) -> MechanismResult<usize> {
    let args = kagiroi_rt::Syscall6Args::new(
        abi::syscall::SYS_EXO_ROOTFS_METADATA_V1,
        name.as_ptr() as usize,
        name.len(),
        out.as_mut_ptr() as usize,
        out.len(),
        wire::PUBLIC_COMPONENT_QUERY_V2 as usize,
        parent as usize,
    );
    kagiroi_rt::sys::syscall6_with_trace(args, kagiroi_rt::trace::next_trace_id())
        .map_err(|error| error.errno)
}

fn resolve(
    path: &str,
    mut read: impl FnMut(
        &str,
        u64,
        &mut [u8; wire::PUBLIC_COMPONENT_BYTES_V2],
    ) -> MechanismResult<usize>,
) -> MechanismResult<wire::MetadataValuesV2> {
    if !path.starts_with('/')
        || path.trim() != path
        || path.as_bytes().contains(&0)
        || path[1..]
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(errno::EINVAL as i32);
    }
    let mut pending = Cow::Borrowed(path);
    let mut directories = Vec::new();
    let mut revision = None;
    let mut followed = 0;
    let mut reply = [0; wire::PUBLIC_COMPONENT_BYTES_V2];

    'links: loop {
        if pending.len() > abi::boot_view::PATH_MAX_V1 {
            return Err(errno::ENAMETOOLONG as i32);
        }
        let mut parts = pending
            .split('/')
            .filter(|name| !name.is_empty())
            .peekable();
        while let Some(part) = parts.next() {
            match part {
                "." => continue,
                ".." => {
                    directories.pop();
                    continue;
                }
                _ => {}
            }
            let entry = directories.last().copied().unwrap_or(0);
            let parent = revision.map_or(wire::PUBLIC_COMPONENT_START_V2, |rev: u32| {
                (u64::from(rev) << 32) | u64::from(entry)
            });
            let count = read(part, parent, &mut reply)?;
            let bytes = reply.get(..count).ok_or(errno::EIO as i32)?;
            let header = wire::PublicComponentV2::decode(bytes).ok_or(errno::EIO as i32)?;
            if revision.is_some_and(|current| current != header.revision) {
                return Err(errno::ESTALE as i32);
            }
            revision = Some(header.revision);
            let payload = &bytes[wire::PUBLIC_COMPONENT_HEADER_V2..];
            match header.kind {
                wire::KIND_DIRECTORY_V1 => directories.push(header.entry),
                wire::KIND_FILE_V1 => {
                    if parts.peek().is_some() {
                        return Err(errno::ENOTDIR as i32);
                    }
                    let facts = wire::MetadataV2::decode(payload)
                        .map_err(|_| errno::EIO as i32)?
                        .values();
                    if facts.kind != wire::KIND_FILE_V1
                        || facts.view != wire::PUBLIC_EXEC_VIEW_V1
                        || facts.mode & 0o005 != 0o005
                        || facts.mode & 0o6000 != 0
                    {
                        return Err(errno::EACCES as i32);
                    }
                    return Ok(facts);
                }
                wire::KIND_SYMLINK_V1 => {
                    if followed == MAX_LINKS {
                        return Err(errno::ELOOP as i32);
                    }
                    followed += 1;
                    let target = core::str::from_utf8(payload).map_err(|_| errno::EINVAL as i32)?;
                    if target.as_bytes().contains(&0) {
                        return Err(errno::EINVAL as i32);
                    }
                    if target.starts_with('/') {
                        directories.clear();
                    }
                    let mut rest = String::from(target);
                    for part in parts {
                        rest.push('/');
                        rest.push_str(part);
                    }
                    pending = Cow::Owned(rest);
                    continue 'links;
                }
                _ => return Err(errno::EIO as i32),
            }
        }
        return Err(errno::EACCES as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_links_use_the_containing_directory_and_keep_the_same_revision() {
        let facts = wire::MetadataValuesV2 {
            kind: wire::KIND_FILE_V1,
            mode: 0o755,
            archive_member: 17,
            byte_len: 93,
            view: wire::PUBLIC_EXEC_VIEW_V1,
            content_digest: [4; 32],
        };
        let encoded = wire::MetadataV2::build(facts).unwrap();
        let root = 5u64 << 32;
        let lookups = [
            (
                "bin",
                wire::PUBLIC_COMPONENT_START_V2,
                7,
                wire::KIND_DIRECTORY_V1,
                &[][..],
            ),
            ("app", root | 7, 8, wire::KIND_SYMLINK_V1, b"../real"),
            ("real", root, 9, wire::KIND_FILE_V1, &encoded.bytes()[..]),
        ];
        let mut calls = lookups.into_iter();
        let result = resolve("/bin/app", |part, dir, out| {
            let (name, parent, entry, kind, bytes) = calls.next().unwrap();
            assert_eq!((part, dir), (name, parent));
            let reply = wire::PublicComponentV2 {
                revision: 5,
                entry,
                kind,
                payload_len: bytes.len() as u32,
            };
            let end = wire::PUBLIC_COMPONENT_HEADER_V2 + bytes.len();
            out[..wire::PUBLIC_COMPONENT_HEADER_V2].copy_from_slice(&reply.encode());
            out[wire::PUBLIC_COMPONENT_HEADER_V2..end].copy_from_slice(bytes);
            Ok(end)
        });
        assert_eq!(result, Ok(facts));
        assert!(calls.next().is_none());
    }

    #[test]
    fn a_changed_revision_cannot_select_a_leaf() {
        let mut revision = 9;
        let result = resolve("/boot/app", |_, _, out| {
            revision += 1;
            let reply = wire::PublicComponentV2 {
                revision,
                entry: 2,
                kind: wire::KIND_DIRECTORY_V1,
                payload_len: 0,
            };
            out[..wire::PUBLIC_COMPONENT_HEADER_V2].copy_from_slice(&reply.encode());
            Ok(wire::PUBLIC_COMPONENT_HEADER_V2)
        });
        assert_eq!(result, Err(errno::ESTALE as i32));
    }
}
