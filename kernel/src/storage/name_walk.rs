//! Walk a retained name tree for capability resolution and alias exclusion.
use super::boot_files::{FsNode, FsNodeData, FsNodeKind, FsNodes};
use alloc::string::{String, ToString};

/// Append one lexical component to an already normalized absolute path.
fn push_path_component(path: &mut String, component: &str) {
    match component {
        "" | "." => {}
        ".." => {
            let end = path.rfind('/').unwrap_or(0).max(1);
            path.truncate(end);
        }
        name => {
            if path.len() > 1 {
                path.push('/');
            }
            path.push_str(name);
        }
    }
}

pub(crate) fn normalize_path(raw: &str) -> String {
    let mut path = String::with_capacity(raw.len().saturating_add(1));
    path.push('/');
    for part in raw.split('/') {
        push_path_component(&mut path, part);
    }
    path
}

pub(crate) fn join_path(base: &str, rel: &str) -> String {
    if rel.starts_with('/') {
        return normalize_path(rel);
    }
    let mut path = normalize_path(base);
    for part in rel.split('/') {
        push_path_component(&mut path, part);
    }
    path
}

fn resolve_path_components_for_mutation_with_fs(
    nodes: &FsNodes,
    base: &str,
    raw: &str,
    follow_final: bool,
    max_depth: usize,
) -> Result<String, isize> {
    resolve_path_components_with_fs_mode(nodes, base, raw, follow_final, max_depth, true)
}

pub(crate) fn resolve_path_components_with_fs_mode(
    nodes: &FsNodes,
    base: &str,
    raw: &str,
    follow_final: bool,
    max_depth: usize,
    allow_missing_tail: bool,
) -> Result<String, isize> {
    let mut base = if raw.starts_with('/') {
        String::from("/")
    } else {
        normalize_path(base)
    };
    base.reserve(raw.len());
    walk_boot_components::<false>(
        nodes,
        base,
        alloc::borrow::Cow::Borrowed(raw),
        follow_final,
        max_depth,
        allow_missing_tail,
    )
}

/// Walk names retained under the filesystem lock. A public capability must
/// pass the search check for every traversed directory, including the ones
/// its relative base and its dot components name.
fn walk_boot_components<const PUBLIC: bool>(
    nodes: &FsNodes,
    mut cur: String,
    mut pending: alloc::borrow::Cow<'_, str>,
    follow_final: bool,
    max_depth: usize,
    allow_missing_tail: bool,
) -> Result<String, isize> {
    let mut depth = 0;
    'resolve: loop {
        if PUBLIC && pending.len() > 4096 {
            return Err(-36 /* ENAMETOOLONG */);
        }
        let mut parts = pending
            .split('/')
            .filter(|part| !part.is_empty() && (PUBLIC || *part != "."))
            .peekable();
        while let Some(part) = parts.next() {
            if PUBLIC {
                let directory = nodes.get(&cur).ok_or(-abi::errno::ENOENT)?;
                if directory.kind != FsNodeKind::Dir {
                    return Err(-abi::errno::ENOTDIR);
                }
                if directory.mode & 1 == 0 {
                    return Err(-abi::errno::EACCES);
                }
            }
            let parent_end = cur.len();
            push_path_component(&mut cur, part);
            if matches!(part, "." | "..") {
                continue;
            }
            let is_last = parts.peek().is_none();
            if is_last && !follow_final {
                return Ok(cur);
            }
            match nodes.get(&cur) {
                Some(node) if node.kind == FsNodeKind::Symlink => {
                    if depth >= max_depth {
                        return Err(-abi::errno::ELOOP);
                    }
                    depth += 1;
                    let target = core::str::from_utf8(node.data.as_slice())
                        .map_err(|_| -abi::errno::EINVAL)?;
                    let target = if PUBLIC {
                        target
                    } else {
                        target.trim_end_matches('\0')
                    };
                    if target.is_empty() {
                        return Err(-abi::errno::ENOENT);
                    }
                    cur.truncate(if target.starts_with('/') {
                        1
                    } else {
                        parent_end
                    });
                    let mut redirected = String::from(target);
                    for rest in parts {
                        redirected.push('/');
                        redirected.push_str(rest);
                    }
                    pending = alloc::borrow::Cow::Owned(redirected);
                    continue 'resolve;
                }
                Some(node) if !is_last && node.kind != FsNodeKind::Dir => {
                    return Err(-abi::errno::ENOTDIR);
                }
                None if !is_last && (PUBLIC || !nodes.contains_directory(&cur)) => {
                    if !allow_missing_tail {
                        return Err(-abi::errno::ENOENT);
                    }
                    for rest in parts {
                        push_path_component(&mut cur, rest);
                    }
                    return Ok(cur);
                }
                _ => {}
            }
        }
        return Ok(cur);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathIdentity {
    requested: String,
    lexical: String,
    direct: String,
    resolved: String,
}

impl PathIdentity {
    pub(crate) fn resolved(&self) -> &str {
        &self.resolved
    }

    pub(crate) fn is_exact_private_leaf(&self, path: &str) -> bool {
        self.requested == path
            && self.lexical == path
            && self.direct == path
            && self.resolved == path
    }

    pub(crate) fn namespace_identities(&self) -> [&str; 3] {
        [
            self.lexical.as_str(),
            self.direct.as_str(),
            self.resolved.as_str(),
        ]
    }
}

pub(crate) fn protected_path_identity(
    nodes: &FsNodes,
    base: &str,
    requested: &str,
) -> Result<PathIdentity, isize> {
    if requested.is_empty() {
        return Err(-abi::errno::EINVAL);
    }
    let direct = resolve_path_components_for_mutation_with_fs(nodes, base, requested, false, 8)?;
    // Both observations use this one retained filesystem. Only the final
    // symbolic link can make the followed result differ from the direct one.
    // In that case walk the original request so its link budget, parent
    // components and missing-tail rules are identical to an ordinary lookup.
    let resolved = if nodes
        .get(&direct)
        .is_some_and(|node| node.kind == FsNodeKind::Symlink)
    {
        resolve_path_components_for_mutation_with_fs(nodes, base, requested, true, 8)?
    } else {
        direct.clone()
    };
    Ok(PathIdentity {
        requested: requested.to_string(),
        lexical: join_path(base, requested),
        direct,
        resolved,
    })
}

/// A public boot name can grant an actual directory or an immutable file.
pub(crate) fn resolve_public(
    nodes: &FsNodes,
    base: &str,
    raw: &str,
    follow_final: bool,
) -> Result<(String, FsNode), isize> {
    if raw.is_empty() {
        return Err(-abi::errno::ENOENT);
    }
    let pending = if raw.starts_with('/') {
        alloc::borrow::Cow::Borrowed(raw)
    } else {
        alloc::borrow::Cow::Owned(alloc::format!("{base}/{raw}"))
    };
    let path =
        walk_boot_components::<true>(nodes, String::from("/"), pending, follow_final, 40, false)?;
    let node = nodes.get(&path).ok_or(-abi::errno::ENOENT)?;
    // Public capabilities are backed by immutable archive extents.
    if node.kind != FsNodeKind::Dir && !matches!(node.data, FsNodeData::InitramfsRange { .. }) {
        return Err(-abi::errno::EACCES);
    }
    Ok((path, node.into_owned()))
}

/// A service may only transfer an explicitly exported, still-visible file.
/// Walk from the catalog's canonical name, so an override of an ancestor or
/// another file with identical bytes cannot acquire the original grant.
pub(crate) fn exported_member(
    nodes: &FsNodes,
    member: u32,
    digest: &[u8; 32],
) -> Result<(String, FsNode), isize> {
    let slot = member.checked_sub(1).ok_or(-abi::errno::EINVAL)?;
    let (name, pinned) = nodes.archive_entry(slot).ok_or(-abi::errno::ENOENT)?;
    let grant = pinned.archive_file()?;
    if !grant.readonly_export {
        return Err(-abi::errno::EACCES);
    }
    if grant.content_digest != digest || !nodes.retains_archive_node(name, &pinned) {
        return Err(-abi::errno::ESTALE);
    }
    let (path, node) = resolve_public(nodes, "/", name, false)?;
    if path != name || node.archive_file()?.slot != slot {
        return Err(-abi::errno::ESTALE);
    }
    Ok((path, node))
}
