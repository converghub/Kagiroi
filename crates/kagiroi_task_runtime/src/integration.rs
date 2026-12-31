//! Whether the branches of accepted Tasks fit the repository's HEAD and one
//! another, and which open Tasks may write the same place: a read-only view
//! for the owner (`kagiroi.task.integration_view.v1`, contract 8).
//!
//! Nothing here writes into the owner's repository or runs what a branch or
//! the repository's configuration names. The merges are `git merge-tree` in a
//! private bare repository of its own, which borrows the owner's objects and
//! has none of their configuration (merge drivers, hooks, remotes), takes
//! attributes from HEAD alone and is removed afterwards. Every git of this
//! module runs in a sandbox that can write only there: git would otherwise
//! renew the time of a borrowed object it was about to write.

use crate::FileTaskStore;
use crate::domain::{self, CommandReceipt};
use crate::model::{TaskError, TaskEventV1, TaskSnapshotV1, TaskState, TaskWorkV1};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

#[path = "integration_preview.rs"]
mod preview;

pub const SCHEMA: &str = "kagiroi.task.integration_view.v1";
/// The accepted branches one view checks; the ones not in HEAD come first.
pub const MAX_BRANCHES: usize = 32;
/// Conflicting paths named per branch, and overlapping places per pair.
const MAX_PATHS: usize = 20;
const MAX_PATH_CHARS: usize = 400;
const MAX_PAIRS: usize = 50;
/// How long one check may take, all of its git runs together.
const DEADLINE: Duration = Duration::from_secs(15);
/// How long a check that could not finish stands before it is tried again.
const RETRY: Duration = Duration::from_secs(60);
const OUTPUT_CAP: u64 = 1024 * 1024;
const WORK_DIR: &str = "integration";
const PROFILE: &str = r#"(version 1)(allow default)(deny network*)(deny file-write*)(allow file-write* (subpath (param "WORK")))(allow file-write-data (literal "/dev/null"))"#;

/// The branch an accepted Task's reflection created, as its record names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcceptedBranch {
    pub task_id: String,
    pub target_ref: String,
    pub commit: String,
    pub base: String,
    /// When the record last changed: the order where the commit is gone.
    pub recorded_at_unix_ms: u64,
}

impl AcceptedBranch {
    /// `None` for a Task that did not complete with a reflection.
    pub fn of(task: &TaskSnapshotV1, recorded_at_unix_ms: u64) -> Option<Self> {
        if task.state != TaskState::Completed {
            return None;
        }
        task.events
            .iter()
            .rev()
            .find_map(|event| match &event.payload {
                TaskEventV1::TaskCompleted { reflection }
                    if reflection["schema"] == "kagiroi.task.reflection.v1" =>
                {
                    let text = |key: &str| reflection[key].as_str().unwrap_or("").to_string();
                    Some(Self {
                        task_id: task.task_id.clone(),
                        target_ref: text("target_ref"),
                        commit: text("commit"),
                        base: text("parent"),
                        recorded_at_unix_ms,
                    })
                }
                _ => None,
            })
    }

    /// Whether git may be asked about it: a branch name and an object ID as
    /// long as HEAD's.
    fn usable(&self, head: &str) -> bool {
        self.target_ref
            .strip_prefix("refs/heads/")
            .is_some_and(crate::runner::designated_branch_is_valid)
            && self.commit.len() == head.len()
            && is_oid(&self.commit)
    }
}

/// The places an open Task may write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenScope {
    pub task_id: String,
    pub paths: Vec<String>,
}

impl OpenScope {
    /// `None` for a Task that ended, is being cancelled or changes no files.
    pub fn of(task: &TaskSnapshotV1) -> Option<Self> {
        if task.state.is_terminal() || task.cancel_requested {
            return None;
        }
        let paths = match &task.request.work {
            TaskWorkV1::ExplicitPatch { allowed_paths, .. } => allowed_paths,
            TaskWorkV1::Agent { path_scope, .. }
            | TaskWorkV1::ExternalResident { path_scope, .. } => path_scope,
            TaskWorkV1::GuestBuild { .. } => return None,
        };
        Some(Self {
            task_id: task.task_id.clone(),
            paths: paths.clone(),
        })
    }
}

/// The pairs of open Tasks whose scopes meet: the same path, or one inside
/// the other. The place named is the inner one.
pub fn overlaps(open: &[OpenScope]) -> Value {
    #[derive(Default)]
    struct Pair<'a> {
        places: Vec<&'a str>,
        total: usize,
        last: Option<&'a str>,
    }
    let mut holders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, task) in open.iter().enumerate() {
        for path in &task.paths {
            let held = holders.entry(path).or_default();
            if held.last() != Some(&index) {
                held.push(index);
            }
        }
    }
    let mut pairs: BTreeMap<(usize, usize), Pair<'_>> = BTreeMap::new();
    for (path, inner) in &holders {
        let above = path.match_indices('/').map(|(at, _)| &path[..at]);
        for outer in above.chain([*path]).filter_map(|path| holders.get(path)) {
            for (a, b) in outer.iter().flat_map(|a| inner.iter().map(move |b| (a, b))) {
                if a == b {
                    continue;
                }
                let pair = pairs.entry((*a.min(b), *a.max(b))).or_default();
                // One place counts once, however many of its parents meet it.
                if pair.last.replace(path) != Some(path) {
                    pair.total += 1;
                    if pair.places.len() < MAX_PATHS {
                        pair.places.push(path);
                    }
                }
            }
        }
    }
    let shown: Vec<Value> = pairs
        .iter()
        .take(MAX_PAIRS)
        .map(|((a, b), pair)| {
            json!({"tasks": [open[*a].task_id, open[*b].task_id],
                   "places": pair.places, "places_total": pair.total})
        })
        .collect();
    json!({"open_tasks": open.len(), "pairs": shown, "pairs_total": pairs.len(),
           "limit": MAX_PAIRS})
}

/// One word of a shell line, quoted where it needs to be.
pub fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'_' | b'-' | b'.' | b'/' | b':' | b'=' | b'@' | b'%' | b'+'
                )
        });
    if plain {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

fn is_oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What a check rests on: the same facts give the same answer.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Facts {
    head: String,
    head_tree: String,
    /// The owner's object directory.
    objects: String,
    accepted: Vec<AcceptedBranch>,
    /// Where the recorded branches point now; an absent one is not there.
    refs: HashMap<String, String>,
}

struct Kept {
    facts: Facts,
    at: Instant,
    finished: bool,
    view: Value,
}

/// The owner's view and its last answer. One check runs at a time, without
/// any lock another request or the dispatcher waits for.
#[derive(Default)]
pub struct IntegrationViews {
    kept: Mutex<Option<Kept>>,
    checking: Mutex<()>,
    previewing: Mutex<()>,
    stop: AtomicBool,
}

impl IntegrationViews {
    /// The server is ending: a running check stops, none starts.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// The view of `accepted` on the repository's HEAD as it is now. While
    /// another request checks the same, every branch reads as not checked.
    pub fn view(
        &self,
        store: &FileTaskStore,
        repository: &Path,
        accepted: Vec<AcceptedBranch>,
    ) -> Value {
        let git = Git {
            deadline: Instant::now() + DEADLINE,
            stop: &self.stop,
        };
        let facts = match git.facts(repository, accepted) {
            Ok(facts) => facts,
            Err((accepted, reason)) => {
                return unchecked_view(repository, None, &accepted, "incomplete", reason);
            }
        };
        let fresh = || {
            guard(&self.kept)
                .as_ref()
                .filter(|kept| kept.facts == facts && (kept.finished || kept.at.elapsed() < RETRY))
                .map(|kept| kept.view.clone())
        };
        if let Some(view) = fresh() {
            return view;
        }
        let _checking = match self.checking.try_lock() {
            Ok(checking) => checking,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let (head, all) = (Some(&facts), &facts.accepted);
                return unchecked_view(repository, head, all, "checking", "being_checked");
            }
        };
        // The one before may have ended between the two.
        if let Some(view) = fresh() {
            return view;
        }
        let (view, finished) = match Workspace::create(store, &git, &facts) {
            Ok(work) => work.check(repository),
            Err(reason) => (
                unchecked_view(
                    repository,
                    Some(&facts),
                    &facts.accepted,
                    "incomplete",
                    reason,
                ),
                false,
            ),
        };
        *guard(&self.kept) = Some(Kept {
            facts,
            at: Instant::now(),
            finished,
            view: view.clone(),
        });
        view
    }
}

/// A view in which nothing was checked: no branch fits, none conflicts.
fn unchecked_view(
    repository: &Path,
    facts: Option<&Facts>,
    accepted: &[AcceptedBranch],
    status: &str,
    reason: &str,
) -> Value {
    let mut newest: Vec<&AcceptedBranch> = accepted.iter().collect();
    newest.sort_by_key(|branch| {
        (
            std::cmp::Reverse(branch.recorded_at_unix_ms),
            &branch.task_id,
        )
    });
    newest.truncate(MAX_BRANCHES);
    let mut branches: Vec<Branch<'_>> = newest
        .into_iter()
        .map(|record| Branch {
            record,
            order: (record.recorded_at_unix_ms, 0),
            state: State::Unchecked(reason.into()),
        })
        .collect();
    branches.sort_by_key(|branch| (branch.order, &branch.record.task_id));
    render(repository, facts, accepted, &branches, None, status, &[])
}

enum State {
    /// `ancestor`, or `no_change`: merging it changes nothing.
    InHead(&'static str),
    Fits {
        tree: String,
    },
    Conflicts(Paths),
    RefMissing,
    RefMoved,
    Unchecked(String),
}

struct Paths {
    shown: Vec<String>,
    total: usize,
}

struct Branch<'a> {
    record: &'a AcceptedBranch,
    /// The commit's own time, then the record's.
    order: (u64, u64),
    state: State,
}

/// The branches that fit HEAD, taken one after another.
struct Together<'a> {
    taken: Vec<&'a AcceptedBranch>,
    tree: String,
    left_out: Vec<Value>,
}

enum Merge {
    Clean(String),
    Conflict(Paths),
}

struct Git<'a> {
    deadline: Instant,
    stop: &'a AtomicBool,
}

impl Git<'_> {
    /// The trusted git in `cwd`, able to write below `work` only: its output,
    /// its exit code and what it says went wrong, or a fixed reason.
    fn run(
        &self,
        cwd: &Path,
        work: Option<&Path>,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<CommandReceipt, &'static str> {
        let trusted = domain::git_command(cwd, args);
        let mut define = OsString::from("WORK=");
        define.push(work.unwrap_or(Path::new("/var/empty")));
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command.arg("-D").arg(define).args(["-p", PROFILE]);
        command
            .arg(trusted.get_program())
            .args(trusted.get_args())
            .current_dir(cwd);
        domain::clean_env(&mut command);
        command.env("GIT_NO_REPLACE_OBJECTS", "1");
        command.env("GIT_NO_LAZY_FETCH", "1");
        command.envs(env.iter().copied());
        let receipt = domain::execute(
            command,
            self.deadline,
            OUTPUT_CAP,
            || self.stop.load(Ordering::SeqCst),
            "host-trusted-git-diagnostic",
        )
        .map_err(|_| "git_unavailable")?;
        match receipt.outcome.as_str() {
            "exited" => Ok(receipt),
            "timed_out" => Err("deadline_passed"),
            "cancelled" => Err("server_stopping"),
            "output_budget_exceeded" => Err("output_limit"),
            _ => Err("git_failed"),
        }
    }

    fn text(
        &self,
        cwd: &Path,
        work: Option<&Path>,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<String, &'static str> {
        let receipt = self.run(cwd, work, args, env)?;
        if receipt.exit_code != Some(0) {
            return Err("git_failed");
        }
        String::from_utf8(receipt.stdout).map_err(|_| "git_failed")
    }

    /// HEAD, the object directory and the recorded branches, as they are now.
    fn facts(
        &self,
        repository: &Path,
        accepted: Vec<AcceptedBranch>,
    ) -> Result<Facts, (Vec<AcceptedBranch>, &'static str)> {
        let head = self.text(
            repository,
            None,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
                "HEAD^{commit}",
                "HEAD^{tree}",
            ],
            &[],
        );
        let read = head.as_deref().map(|text| text.lines().collect::<Vec<_>>());
        let (objects, head, head_tree) = match read.as_deref() {
            Ok([objects, head, tree]) if is_oid(head) && is_oid(tree) => (objects, head, tree),
            _ => return Err((accepted, "head_unreadable")),
        };
        let mut args = vec!["for-each-ref", "--format=%(objectname) %(refname)"];
        let usable = accepted.iter().filter(|branch| branch.usable(head));
        args.extend(usable.map(|branch| branch.target_ref.as_str()));
        // Without a name it would list every ref there is.
        let refs = if args.len() == 2 {
            Ok(String::new())
        } else {
            self.text(repository, None, &args, &[])
        };
        let Ok(refs) = refs else {
            return Err((accepted, "refs_unreadable"));
        };
        let refs = refs
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(oid, name)| (name.to_string(), oid.to_string()))
            .collect();
        Ok(Facts {
            head: head.to_string(),
            head_tree: head_tree.to_string(),
            objects: objects.to_string(),
            accepted,
            refs,
        })
    }
}

/// The private bare repository of one check, removed when the check ends. One
/// a server left behind when it was killed is removed by the next check.
struct Workspace<'a> {
    git: &'a Git<'a>,
    facts: &'a Facts,
    dir: PathBuf,
    alternates: String,
}

impl Drop for Workspace<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl<'a> Workspace<'a> {
    fn create(
        store: &FileTaskStore,
        git: &'a Git<'a>,
        facts: &'a Facts,
    ) -> Result<Self, &'static str> {
        let made = || -> Result<PathBuf, TaskError> {
            let dir = fs::canonicalize(store.maintenance_dir()?)?.join(WORK_DIR);
            if fs::symlink_metadata(&dir).is_ok() {
                fs::remove_dir_all(&dir)?;
            }
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
            Ok(dir)
        };
        let work = Self {
            git,
            facts,
            dir: made().map_err(|_| "workspace_unavailable")?,
            alternates: format!(
                "\"{}\"",
                facts.objects.replace('\\', "\\\\").replace('"', "\\\"")
            ),
        };
        let format = if facts.head.len() == 64 {
            "--object-format=sha256"
        } else {
            "--object-format=sha1"
        };
        work.git.text(
            &work.dir,
            Some(&work.dir),
            &["init", "--quiet", "--bare", "--template=", format, "."],
            &[],
        )?;
        Ok(work)
    }

    /// Git in the private repository, with the owner's objects readable and
    /// the attributes of HEAD, whatever a merged branch says about them.
    fn run(&self, args: &[&str]) -> Result<CommandReceipt, &'static str> {
        let dir = self.dir.to_str().ok_or("workspace_unavailable")?;
        self.git.run(
            &self.dir,
            Some(&self.dir),
            args,
            &[
                ("GIT_DIR", dir),
                ("GIT_ALTERNATE_OBJECT_DIRECTORIES", &self.alternates),
                ("GIT_ATTR_SOURCE", &self.facts.head),
                ("GIT_AUTHOR_NAME", "Kagiroi Task Runtime"),
                ("GIT_AUTHOR_EMAIL", "task-runtime@kagiroi.invalid"),
                ("GIT_COMMITTER_NAME", "Kagiroi Task Runtime"),
                ("GIT_COMMITTER_EMAIL", "task-runtime@kagiroi.invalid"),
            ],
        )
    }

    fn lines(&self, args: &[&str]) -> Result<Vec<String>, &'static str> {
        let receipt = self.run(args)?;
        if receipt.exit_code != Some(0) {
            return Err("git_failed");
        }
        let text = String::from_utf8(receipt.stdout).map_err(|_| "git_failed")?;
        Ok(text.lines().map(str::to_string).collect())
    }

    fn merge(&self, onto: &str, commit: &str) -> Result<Merge, &'static str> {
        let receipt = self.run(&[
            "merge-tree",
            "--write-tree",
            "-z",
            "--name-only",
            "--no-messages",
            onto,
            commit,
        ])?;
        let mut fields = receipt.stdout.split(|byte| *byte == 0);
        let tree = fields
            .next()
            .and_then(|tree| std::str::from_utf8(tree).ok())
            .filter(|tree| is_oid(tree));
        match (receipt.exit_code, tree) {
            (Some(0), Some(tree)) => Ok(Merge::Clean(tree.to_string())),
            (Some(1), Some(_)) => {
                let paths: Vec<&[u8]> = fields.filter(|path| !path.is_empty()).collect();
                let shown = paths.iter().take(MAX_PATHS).map(|path| {
                    let path = String::from_utf8_lossy(path);
                    path.chars().take(MAX_PATH_CHARS).collect()
                });
                Ok(Merge::Conflict(Paths {
                    shown: shown.collect(),
                    total: paths.len(),
                }))
            }
            _ if String::from_utf8_lossy(&receipt.stderr).contains("unrelated histories") => {
                Err("no_common_history")
            }
            _ => Err("git_failed"),
        }
    }

    /// The whole check, and whether all of it could be done.
    fn check(&self, repository: &Path) -> (Value, bool) {
        let facts = self.facts;
        let usable = |branch: &&AcceptedBranch| branch.usable(&facts.head);
        let commits: Vec<&str> = facts
            .accepted
            .iter()
            .filter(usable)
            .map(|branch| branch.commit.as_str())
            .collect();
        let list = |options: &[&str], tail: &[&str]| {
            if commits.is_empty() {
                return Ok(Vec::new());
            }
            self.lines(&[&["rev-list", "--ignore-missing"], options, &commits, tail].concat())
        };
        // Every commit that is there with its time, and those HEAD lacks.
        let known = list(&["--no-walk=unsorted", "--timestamp"], &[])
            .and_then(|there| Ok((there, list(&[], &["--not", &facts.head])?)));
        let (there, lacking) = match known {
            Ok(known) => known,
            Err(reason) => {
                let all = &facts.accepted;
                let view = unchecked_view(repository, Some(facts), all, "incomplete", reason);
                return (view, false);
            }
        };
        let times: HashMap<&str, u64> = there
            .iter()
            .filter_map(|line| line.split_once(' '))
            .filter_map(|(at, oid)| Some((oid, at.parse::<u64>().ok()?)))
            .collect();
        let lacking: HashSet<&str> = lacking.iter().map(String::as_str).collect();
        let mut branches: Vec<Branch<'_>> = facts
            .accepted
            .iter()
            .map(|record| {
                let at = times.get(record.commit.as_str());
                let recorded = record.recorded_at_unix_ms;
                let state = if !record.usable(&facts.head) {
                    State::Unchecked("record_invalid".into())
                } else if at.is_some() && !lacking.contains(record.commit.as_str()) {
                    State::InHead("ancestor")
                } else {
                    State::Unchecked("not_reached".into())
                };
                Branch {
                    record,
                    order: (at.map_or(recorded, |at| at * 1000), recorded),
                    state,
                }
            })
            .collect();
        // What HEAD lacks matters first, then the newest.
        branches.sort_by_key(|branch| {
            let in_head = matches!(branch.state, State::InHead(_));
            (in_head, std::cmp::Reverse(branch.order))
        });
        branches.truncate(MAX_BRANCHES);
        branches.sort_by_key(|branch| (branch.order, &branch.record.task_id));
        for branch in &mut branches {
            if matches!(&branch.state, State::Unchecked(reason) if reason == "not_reached") {
                let there = times.contains_key(branch.record.commit.as_str());
                branch.state = self.state(branch.record, there);
            }
        }
        let together = self.together(&branches);
        let finished = |reason: &str| {
            ["record_invalid", "commit_missing", "no_common_history"].contains(&reason)
        };
        let done = branches
            .iter()
            .all(|branch| !matches!(&branch.state, State::Unchecked(reason) if !finished(reason)))
            && together
                .left_out
                .iter()
                .all(|left| left["reason"] == "conflict" && !left["collides_with"].is_null());
        let status = if done { "checked" } else { "incomplete" };
        let lacking: Vec<&str> = lacking.into_iter().collect();
        let view = render(
            repository,
            Some(facts),
            &facts.accepted,
            &branches,
            Some(&together),
            status,
            &lacking,
        );
        (view, done)
    }

    /// The state of a branch whose commit HEAD does not contain.
    fn state(&self, record: &AcceptedBranch, there: bool) -> State {
        let away = match self.facts.refs.get(&record.target_ref) {
            None => Some(State::RefMissing),
            Some(now) if *now != record.commit => Some(State::RefMoved),
            Some(_) => None,
        };
        if !there {
            return away.unwrap_or(State::Unchecked("commit_missing".into()));
        }
        match (self.merge(&self.facts.head, &record.commit), away) {
            (Ok(Merge::Clean(tree)), _) if tree == self.facts.head_tree => {
                State::InHead("no_change")
            }
            (_, Some(away)) => away,
            (Ok(Merge::Clean(tree)), None) => State::Fits { tree },
            (Ok(Merge::Conflict(paths)), None) => State::Conflicts(paths),
            (Err(reason), None) => State::Unchecked(reason.into()),
        }
    }

    /// Takes the branches that fit HEAD one after another. One that does not
    /// fit what was taken is left out, with the Task after which it stopped
    /// fitting: it fits HEAD, so there is one.
    fn together<'b>(&self, branches: &[Branch<'b>]) -> Together<'b> {
        let mut steps = vec![self.facts.head.clone()];
        let mut result = Together {
            taken: Vec::new(),
            tree: self.facts.head_tree.clone(),
            left_out: Vec::new(),
        };
        for branch in branches {
            let State::Fits { tree } = &branch.state else {
                continue;
            };
            let commit = branch.record.commit.as_str();
            let tip = steps.last().expect("HEAD is the first step").clone();
            let merged = if steps.len() == 1 {
                Ok(Merge::Clean(tree.clone()))
            } else {
                self.merge(&tip, commit)
            };
            let taken = match merged {
                Ok(Merge::Clean(tree)) => self
                    .lines(&["commit-tree", &tree, "-p", &tip, "-p", commit, "-m", "step"])
                    .and_then(|made| match made.as_slice() {
                        [step] if is_oid(step) => Ok((tree, step.clone())),
                        _ => Err("git_failed"),
                    }),
                Ok(Merge::Conflict(paths)) => {
                    let (after, paths) = self.collision(&steps, commit, paths);
                    let with = after.map(|step| result.taken[step - 1]);
                    result.left_out.push(json!({
                        "task_id": branch.record.task_id, "reason": "conflict",
                        "collides_with": with.map(|with| json!({
                            "task_id": with.task_id, "target_ref": with.target_ref})),
                        "paths": paths.shown, "paths_total": paths.total}));
                    continue;
                }
                Err(reason) => Err(reason),
            };
            match taken {
                Ok((tree, step)) => {
                    steps.push(step);
                    result.taken.push(branch.record);
                    result.tree = tree;
                }
                Err(reason) => result.left_out.push(json!({
                    "task_id": branch.record.task_id, "reason": reason, "collides_with": null,
                    "paths": [], "paths_total": 0})),
            }
        }
        result
    }

    /// Between HEAD (step 0, which `commit` fits) and the last step (which it
    /// does not), a step it does not fit right after one it fits; `None` when
    /// a merge could not be done.
    fn collision(&self, steps: &[String], commit: &str, last: Paths) -> (Option<usize>, Paths) {
        let (mut fits, mut not, mut paths) = (0, steps.len() - 1, last);
        while not - fits > 1 {
            let middle = fits + (not - fits) / 2;
            match self.merge(&steps[middle], commit) {
                Ok(Merge::Clean(_)) => fits = middle,
                Ok(Merge::Conflict(found)) => (not, paths) = (middle, found),
                Err(_) => return (None, paths),
            }
        }
        (Some(not), paths)
    }
}

fn render(
    repository: &Path,
    facts: Option<&Facts>,
    accepted: &[AcceptedBranch],
    branches: &[Branch<'_>],
    together: Option<&Together<'_>>,
    status: &str,
    lacking: &[&str],
) -> Value {
    let rows: Vec<Value> = branches
        .iter()
        .map(|branch| {
            let record = branch.record;
            let mut row = json!({
                "task_id": record.task_id, "target_ref": record.target_ref,
                "commit": record.commit, "base": record.base,
                "completed_at_unix_ms": branch.order.0,
                // Null where the branch is gone or could not be looked up.
                "ref_commit": facts.and_then(|facts| facts.refs.get(&record.target_ref)),
            });
            row["state"] = json!(match &branch.state {
                State::InHead(by) => {
                    row["in_head_by"] = json!(by);
                    "in_head"
                }
                State::Fits { .. } => "fits_head",
                State::Conflicts(paths) => {
                    row["paths"] = json!(paths.shown);
                    row["paths_total"] = json!(paths.total);
                    "conflicts_with_head"
                }
                State::RefMissing => "ref_missing",
                State::RefMoved => "ref_moved",
                State::Unchecked(reason) => {
                    row["reason"] = json!(reason);
                    "unchecked"
                }
            });
            row
        })
        .collect();
    let shown: HashSet<&str> = branches.iter().map(|b| b.record.task_id.as_str()).collect();
    let cut: Vec<&AcceptedBranch> = accepted
        .iter()
        .filter(|record| !shown.contains(record.task_id.as_str()))
        .collect();
    let cut_lacking = cut
        .iter()
        .filter(|record| lacking.contains(&record.commit.as_str()))
        .count();
    let candidate = facts
        .zip(together)
        .filter(|(_, together)| !together.taken.is_empty())
        .map(|(facts, together)| candidate(repository, facts, together));
    json!({
        "schema": SCHEMA, "repository": repository, "status": status,
        "head": facts.map(|facts| json!({"commit": facts.head, "tree": facts.head_tree})),
        "checked_at_unix_ms": together.map(|_| crate::resident::now_unix_ms()),
        "branches": rows,
        "accepted": {"total": accepted.len(), "shown": rows.len(), "limit": MAX_BRANCHES,
                     "not_shown": cut.len(), "not_shown_not_in_head": cut_lacking},
        "together": together.map(|together| json!({
            "tasks": together.taken.iter().map(|record| &record.task_id).collect::<Vec<_>>(),
            "tree": together.tree, "left_out": together.left_out})),
        "candidate": candidate,
        "acceptance_eligible": false, "release_proof": false,
    })
}

/// How the owner builds one local branch of what goes together, by hand and
/// beside their working tree: text only, nothing here runs it. The last line
/// answers with `tree` when the result is the one that was checked.
fn candidate(repository: &Path, facts: &Facts, together: &Together<'_>) -> Value {
    let name = format!("kagiroi-integration-{}", &together.tree[..12]);
    let repository = repository.to_string_lossy();
    let worktree = format!("{repository}-{name}");
    let line = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|word| shell_word(word)).collect();
        words.join(" ")
    };
    let mut commands = vec![line(&[
        "git",
        "-C",
        &repository,
        "worktree",
        "add",
        "-b",
        &name,
        &worktree,
        &facts.head,
    ])];
    commands.extend(together.taken.iter().map(|record| {
        let branch = record.target_ref.trim_start_matches("refs/heads/");
        let message = format!("Merge kagiroi task {} ({branch})", record.task_id);
        let merge = ["git", "-C", &worktree, "merge", "--no-ff", "-m", &message];
        line(&[&merge[..], &[&record.commit]].concat())
    }));
    json!({
        "branch": name, "worktree": worktree, "base": facts.head, "tree": together.tree,
        "commands": commands,
        "verify": line(&["git", "-C", &worktree, "rev-parse", "HEAD^{tree}"]),
        "push": false,
    })
}

#[cfg(test)]
#[path = "integration_tests.rs"]
mod tests;
