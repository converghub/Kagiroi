//! Build the name index LinuxCompat maps from the boot image.

use crate::boot_view_wire as index;

/// A canonical absolute key: `/`, or `/` followed by components that are
/// neither empty, `.` nor `..`. The public root's walk builds only these.
fn boot_view_canonical(path: &str) -> bool {
    path == "/"
        || (path.starts_with('/')
            && path[1..]
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..")))
}

/// The canonical part of a key: its components up to the first empty, `.`
/// or `..` one.
fn boot_view_canonical_prefix(path: &str) -> &str {
    let mut end = 0;
    for part in path.split('/').skip(1) {
        if matches!(part, "" | "." | "..") {
            break;
        }
        end += 1 + part.len();
    }
    if end == 0 { "/" } else { &path[..end] }
}

/// The nodes the public root can reach, in key order (every parent before
/// its children, siblings in name order), and the directories under which
/// a name has a node but no parent node: a lookup of a missing name there
/// goes back to the Kernel (its other walk continues through such names).
pub fn nodes<'a>(
    keys: Vec<(&'a str, index::Node<'a>)>,
) -> Option<(Vec<index::Node<'a>>, Vec<u32>, Vec<u32>)> {
    let mut index = vec![u32::MAX; keys.len()];
    let mut nodes: Vec<index::Node<'_>> = Vec::new();
    let mut catalog_slots = Vec::new();
    let mut orphans = Vec::new();
    let find = |path: &str| keys.binary_search_by(|(k, _)| (*k).cmp(path)).ok();
    for (pos, &(path, node)) in keys.iter().enumerate() {
        if !boot_view_canonical(path) {
            orphans.push(boot_view_canonical_prefix(path));
            continue;
        }
        let (parent_index, name) = if path == "/" {
            if node.kind != index::KIND_DIR || !nodes.is_empty() {
                return None;
            }
            (0, &b""[..])
        } else {
            if nodes.is_empty() {
                return None;
            }
            let cut = path.rfind('/').unwrap_or(0);
            let parent = if cut == 0 { "/" } else { &path[..cut] };
            let Some(parent_pos) = find(parent) else {
                orphans.push(parent);
                continue;
            };
            let i = index[parent_pos];
            if i == u32::MAX || nodes[i as usize].kind != index::KIND_DIR {
                continue;
            }
            (i, path[cut + 1..].as_bytes())
        };
        index[pos] = nodes.len() as u32;
        catalog_slots.push(u32::try_from(pos).ok()?);
        nodes.push(index::Node {
            parent: parent_index,
            name,
            ino: index::path_inode(path.as_bytes()),
            ..node
        });
    }
    if nodes.is_empty() {
        return None;
    }
    // A key below an absent (or non-canonical) directory makes that
    // directory look present to the Kernel's other walk: its deepest
    // present ancestor, when indexed as a directory, refers missing names
    // to the Kernel.
    let mut missing = Vec::new();
    for orphan in orphans {
        let mut up = orphan;
        loop {
            if let Some(at) = find(up) {
                let i = index[at];
                if i != u32::MAX && nodes[i as usize].kind == index::KIND_DIR {
                    missing.push(i);
                }
                break;
            }
            if up == "/" {
                break;
            }
            let cut = up.rfind('/').unwrap_or(0);
            up = if cut == 0 { "/" } else { &up[..cut] };
        }
    }
    Some((nodes, missing, catalog_slots))
}

/// Serialize and mark the names routed outside the archive.
pub fn encode(keys: Vec<(&str, index::Node<'_>)>) -> Option<(Vec<u8>, Vec<u8>)> {
    let (nodes, missing, catalog_slots) = nodes(keys)?;
    let bytes = index::bytes_needed(&nodes)?;
    let mut storage = vec![0u64; bytes.div_ceil(8)];
    // SAFETY: the aligned word buffer covers the full byte slice.
    let out = unsafe { core::slice::from_raw_parts_mut(storage.as_mut_ptr().cast::<u8>(), bytes) };
    index::write(&nodes, out).ok()?;
    // SAFETY: the view is used only while the buffer is alive and exclusive.
    let view = unsafe { index::ViewMut::new(out.as_mut_ptr(), bytes) }?;
    for dir in missing {
        view.mark(dir, index::MARK_MISSING);
    }
    for route in [b"/proc".as_slice(), b"/sys", b"/dev"] {
        view.mark_path(route);
    }
    let slots = catalog_slots
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    Some((out.to_vec(), slots))
}
