//! The owner's view of an external resident Task's candidate (#449): its
//! revision and base, the paths it changed, and a unified diff against the
//! base, computed here from the base commit and the saved manifest. Text
//! only and bounded; it names no host path. Only the owner's loopback API
//! serves it, never a resident's entrance.

use super::*;

/// The largest unified diff one view returns; files past it are listed as
/// omitted (`over_total`).
pub const MAX_DIFF_BYTES: usize = 256 * 1024;
/// A side larger than this is not diffed (`too_large`).
const MAX_SIDE_BYTES: usize = 512 * 1024;
/// Past this many line edits in the changed middle of a file, the middle is
/// shown removed and added whole: still exact, no longer shortest.
const MAX_EDIT_DISTANCE: usize = 1000;
const CONTEXT: usize = 3;

pub const VIEW_SCHEMA: &str = "kagiroi.resident.candidate_view.v1";

/// The candidate as the owner reviews it. A path whose diff is not shown is
/// listed in `diff_omitted` with a fixed reason (`binary`, `too_large`,
/// `base_not_regular`, `base_unreadable`, `over_total`). A side larger than
/// the bound is never read, whatever its size (a base file of any size, a
/// resident's write up to the artifact bound): it is listed, the rest of the
/// view goes on.
pub fn owner_view(store: &FileTaskStore, task_id: &str) -> Result<Value, TaskError> {
    let task = store.load(task_id)?;
    let Some(state) = task.external.as_ref() else {
        return Err(rejected("not_an_external_resident_task"));
    };
    let manifest = load_manifest(store, &task, state)?;
    let mut diff = String::new();
    let mut files = Vec::new();
    let mut omitted = Vec::new();
    for file in &manifest.files {
        let base = base_entry(&task, &file.path)?;
        let base_mode = base.as_ref().and_then(BaseEntry::regular_mode);
        files.push(json!({
            "path": file.path, "change": file.change, "bytes": file.bytes,
            "mode": file.mode.map(FileModeV1::as_str), "in_base": base.is_some(),
        }));
        let over = |size: Option<u64>| size.is_none_or(|size| size > MAX_SIDE_BYTES as u64);
        let section = match (&base, base_mode) {
            (Some(_), None) => Err("base_not_regular"),
            (Some(entry), Some(_)) if over(entry.size) => Err("too_large"),
            _ if file.change == FileChangeV1::Put && over(file.bytes) => Err("too_large"),
            (Some(entry), Some(_)) => match base_blob(&task, entry) {
                Ok(before) => file_section(store, &task, file, Some(before), base_mode)?,
                Err(_) => Err("base_unreadable"),
            },
            _ => file_section(store, &task, file, None, None)?,
        };
        match section {
            Ok(text) if diff.len() + text.len() <= MAX_DIFF_BYTES => diff.push_str(&text),
            Ok(_) => omitted.push(json!({"path": file.path, "reason": "over_total"})),
            Err(reason) => omitted.push(json!({"path": file.path, "reason": reason})),
        }
    }
    Ok(json!({
        "schema": VIEW_SCHEMA, "task_id": task.task_id,
        "base_commit": manifest.base_commit, "revision": manifest.revision,
        "candidate_head": state.candidate_head, "files": files,
        "diff": diff, "diff_omitted": omitted, "diff_max_bytes": MAX_DIFF_BYTES,
        "acceptance_eligible": false, "release_proof": false,
    }))
}

/// One file's diff section from its base bytes (if any) and its written
/// blob (for a put); a store failure fails the view, a file that cannot be
/// shown is its reason.
fn file_section(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    file: &ManifestFileV1,
    before: Option<Vec<u8>>,
    base_mode: Option<FileModeV1>,
) -> Result<Result<String, &'static str>, TaskError> {
    let after = match (&file.change, &file.blob) {
        (FileChangeV1::Put, Some(blob)) => Some(crate::runner::read_artifact_for_snapshot(
            store, task, blob,
        )?),
        _ => None,
    };
    Ok(file_diff(
        &file.path,
        before.as_deref().zip(base_mode),
        after.as_deref().zip(file.mode),
    ))
}

/// Text a diff can show: UTF-8 without NUL, within the size bound.
fn text(bytes: &[u8]) -> Result<&str, &'static str> {
    if bytes.len() > MAX_SIDE_BYTES {
        return Err("too_large");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "binary")?;
    if text.contains('\0') {
        return Err("binary");
    }
    Ok(text)
}

/// One file's section of a git-style unified diff: `before` and `after`
/// with their modes, either absent for an added or a deleted file.
pub(crate) fn file_diff(
    path: &str,
    before: Option<(&[u8], FileModeV1)>,
    after: Option<(&[u8], FileModeV1)>,
) -> Result<String, &'static str> {
    let old = before.map(|(bytes, _)| text(bytes)).transpose()?;
    let new = after.map(|(bytes, _)| text(bytes)).transpose()?;
    let mut out = format!("diff --git a/{path} b/{path}\n");
    match (before, after) {
        (None, Some((_, mode))) => out.push_str(&format!("new file mode {}\n", mode.as_str())),
        (Some((_, mode)), None) => out.push_str(&format!("deleted file mode {}\n", mode.as_str())),
        (Some((_, from)), Some((_, to))) if from != to => {
            out.push_str(&format!(
                "old mode {}\nnew mode {}\n",
                from.as_str(),
                to.as_str()
            ));
        }
        _ => {}
    }
    let (a, b) = (lines(old), lines(new));
    let hunks = unified(&edits(&a, &b));
    if !hunks.is_empty() {
        out.push_str(&match old {
            Some(_) => format!("--- a/{path}\n"),
            None => "--- /dev/null\n".into(),
        });
        out.push_str(&match new {
            Some(_) => format!("+++ b/{path}\n"),
            None => "+++ /dev/null\n".into(),
        });
        out.push_str(&hunks);
    }
    Ok(out)
}

fn lines(text: Option<&str>) -> Vec<&str> {
    text.map(|text| text.split_inclusive('\n').collect())
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edit<'a> {
    Same(&'a str),
    Removed(&'a str),
    Added(&'a str),
}

/// A line edit script from `a` to `b`: the common head and tail, and between
/// them a shortest script (Myers 1986) while it needs at most
/// `MAX_EDIT_DISTANCE` edits, else the middle removed and added whole.
pub(crate) fn edits<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Edit<'a>> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (middle_a, middle_b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut script: Vec<Edit<'a>> = a[..head].iter().map(|line| Edit::Same(*line)).collect();
    match shortest(middle_a, middle_b) {
        Some(middle) => script.extend(middle),
        None => {
            script.extend(middle_a.iter().map(|line| Edit::Removed(*line)));
            script.extend(middle_b.iter().map(|line| Edit::Added(*line)));
        }
    }
    script.extend(a[a.len() - tail..].iter().map(|line| Edit::Same(*line)));
    script
}

/// Myers' greedy shortest edit script, None past `MAX_EDIT_DISTANCE`. Each
/// step keeps only the diagonals it reached, so memory grows with the square
/// of the distance, not with the files.
fn shortest<'a>(a: &[&'a str], b: &[&'a str]) -> Option<Vec<Edit<'a>>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let limit = max.min(MAX_EDIT_DISTANCE) as isize;
    let offset = limit + 1;
    let mut v = vec![0isize; (2 * offset + 1) as usize];
    let at = |k: isize| (k + offset) as usize;
    // trace[d]: the furthest x of every diagonal in -d..=d before step d.
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    'search: for d in 0..=limit {
        trace.push(v[at(-d)..=at(d)].to_vec());
        for k in (-d..=d).step_by(2) {
            let mut x = if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) {
                v[at(k + 1)]
            } else {
                v[at(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'search;
            }
        }
    }
    let distance = found?;
    let mut script = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..=distance).rev() {
        let previous = &trace[d as usize];
        let get = |k: isize| previous[(k + d) as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && get(k - 1) < get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = get(prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            script.push(Edit::Same(a[(x - 1) as usize]));
            x -= 1;
            y -= 1;
        }
        if x == prev_x {
            script.push(Edit::Added(b[(y - 1) as usize]));
            y -= 1;
        } else {
            script.push(Edit::Removed(a[(x - 1) as usize]));
            x -= 1;
        }
    }
    while x > 0 && y > 0 {
        script.push(Edit::Same(a[(x - 1) as usize]));
        x -= 1;
        y -= 1;
    }
    script.reverse();
    Some(script)
}

/// The hunks of an edit script with `CONTEXT` lines around each change, in
/// unified form; a line without a final newline is marked as git marks it.
pub(crate) fn unified(script: &[Edit<'_>]) -> String {
    let changes: Vec<usize> = script
        .iter()
        .enumerate()
        .filter(|(_, edit)| !matches!(edit, Edit::Same(_)))
        .map(|(index, _)| index)
        .collect();
    let Some(&first) = changes.first() else {
        return String::new();
    };
    // Line numbers (1-based) of each edit's old and new side.
    let (mut old_at, mut new_at) = (
        Vec::with_capacity(script.len()),
        Vec::with_capacity(script.len()),
    );
    let (mut old, mut new) = (1usize, 1usize);
    for edit in script {
        old_at.push(old);
        new_at.push(new);
        match edit {
            Edit::Same(_) => {
                old += 1;
                new += 1;
            }
            Edit::Removed(_) => old += 1,
            Edit::Added(_) => new += 1,
        }
    }
    let mut ranges = Vec::new();
    let (mut start, mut end) = (
        first.saturating_sub(CONTEXT),
        (first + CONTEXT + 1).min(script.len()),
    );
    for &change in &changes[1..] {
        if change.saturating_sub(CONTEXT) <= end {
            end = (change + CONTEXT + 1).min(script.len());
        } else {
            ranges.push((start, end));
            start = change - CONTEXT;
            end = (change + CONTEXT + 1).min(script.len());
        }
    }
    ranges.push((start, end));
    let mut out = String::new();
    for (start, end) in ranges {
        let part = &script[start..end];
        let old_count = part
            .iter()
            .filter(|edit| !matches!(edit, Edit::Added(_)))
            .count();
        let new_count = part
            .iter()
            .filter(|edit| !matches!(edit, Edit::Removed(_)))
            .count();
        let old_start = if old_count == 0 {
            old_at[start] - 1
        } else {
            old_at[start]
        };
        let new_start = if new_count == 0 {
            new_at[start] - 1
        } else {
            new_at[start]
        };
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for edit in part {
            let (sign, line) = match edit {
                Edit::Same(line) => (' ', line),
                Edit::Removed(line) => ('-', line),
                Edit::Added(line) => ('+', line),
            };
            out.push(sign);
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_diff_is_git_style_unified_text_without_host_paths() {
        let regular = FileModeV1::Regular;
        let before = "fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}\nfn five() {}\nfn six() {}\nfn seven() {}\nfn eight() {}\n";
        let after = before.replace("fn two() {}", "fn two() { 2 }");
        let diff = file_diff(
            "src/lib.rs",
            Some((before.as_bytes(), regular)),
            Some((after.as_bytes(), regular)),
        )
        .unwrap();
        assert_eq!(
            diff,
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,5 +1,5 @@\n fn one() {}\n-fn two() {}\n+fn two() { 2 }\n fn three() {}\n fn four() {}\n fn five() {}\n"
        );
        let added = file_diff("new.txt", None, Some((&b"x"[..], regular))).unwrap();
        assert_eq!(
            added,
            "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,1 @@\n+x\n\\ No newline at end of file\n"
        );
        let deleted = file_diff("old.txt", Some((&b"gone\n"[..], regular)), None).unwrap();
        assert_eq!(
            deleted,
            "diff --git a/old.txt b/old.txt\ndeleted file mode 100644\n--- a/old.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-gone\n"
        );
        let mode = file_diff(
            "run.sh",
            Some((&b"echo\n"[..], regular)),
            Some((&b"echo\n"[..], FileModeV1::Executable)),
        )
        .unwrap();
        assert_eq!(
            mode,
            "diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n"
        );
        assert_eq!(
            file_diff("bin", None, Some((&b"a\0b"[..], regular))),
            Err("binary")
        );
        assert_eq!(
            file_diff(
                "big",
                None,
                Some((vec![b'a'; MAX_SIDE_BYTES + 1].as_slice(), regular))
            ),
            Err("too_large")
        );
        // Two changes far apart are two hunks.
        let long: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let changed = long
            .replace("line 2\n", "line two\n")
            .replace("line 19\n", "line nineteen\n");
        let diff = file_diff(
            "long.txt",
            Some((long.as_bytes(), regular)),
            Some((changed.as_bytes(), regular)),
        )
        .unwrap();
        assert_eq!(diff.matches("\n@@ ").count(), 2, "{diff}");
        assert!(
            diff.contains("@@ -1,5 +1,5 @@\n") && diff.contains("@@ -16,5 +16,5 @@\n"),
            "{diff}"
        );
    }
}
