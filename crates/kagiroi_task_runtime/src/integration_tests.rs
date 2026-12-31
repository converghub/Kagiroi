//! The integration view over real, disposable repositories.

use super::*;
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::process::Command;

/// A file of a commit: its path and content, `None` to remove it.
type Change<'a> = (&'a str, Option<&'a str>);

struct World {
    _temp: tempfile::TempDir,
    root: PathBuf,
    repository: PathBuf,
    store: FileTaskStore,
    views: IntegrationViews,
    /// Seconds since a fixed time: each commit is one later.
    clock: std::cell::Cell<u64>,
    base: String,
}

const EPOCH: u64 = 1_800_000_000;

impl World {
    fn new(format: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        // A name a shell line and git's list of object directories must quote.
        let repository = root.join("it's a: repo");
        fs::create_dir(&repository).unwrap();
        let mut world = Self {
            _temp: temp,
            store: FileTaskStore::open(root.join("state")).unwrap(),
            root,
            repository,
            views: IntegrationViews::default(),
            clock: std::cell::Cell::new(0),
            base: String::new(),
        };
        world.git(&[
            "init",
            "--quiet",
            "--initial-branch=main",
            &format!("--object-format={format}"),
        ]);
        world.base = world.commit(
            "main",
            &[
                ("a.txt", Some("one\ntwo\nthree\n")),
                ("b.txt", Some("one\ntwo\nthree\n")),
                ("dir/c.txt", Some("c\n")),
            ],
        );
        world
    }

    fn git(&self, args: &[&str]) -> String {
        let date = format!("{} +0000", EPOCH + self.clock.get());
        let output = Command::new("/usr/bin/git")
            .args(["-c", "core.hooksPath=/dev/null", "-c", "init.templateDir="])
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(&self.repository)
            .env_clear()
            .envs([("PATH", "/usr/bin:/bin"), ("HOME", "/var/empty")])
            .envs([
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
            ])
            .envs([
                ("GIT_AUTHOR_NAME", "Fixture"),
                ("GIT_COMMITTER_NAME", "Fixture"),
            ])
            .envs([
                ("GIT_AUTHOR_EMAIL", "f@example.invalid"),
                ("GIT_COMMITTER_EMAIL", "f@example.invalid"),
            ])
            .envs([("GIT_AUTHOR_DATE", &date), ("GIT_COMMITTER_DATE", &date)])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {args:?}: {error}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    /// Commits `changes` on the checked-out branch `name`.
    fn commit(&self, name: &str, changes: &[Change<'_>]) -> String {
        self.clock.set(self.clock.get() + 1);
        for (path, content) in changes {
            let path = self.repository.join(path);
            match content {
                Some(content) => {
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, content).unwrap();
                }
                None => fs::remove_file(path).unwrap(),
            }
        }
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "-m", name]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// The branch an accepted Task `name` left: one commit on the base.
    fn accept(&self, name: &str, changes: &[Change<'_>]) -> AcceptedBranch {
        self.git(&["switch", "--quiet", "--detach", &self.base]);
        let commit = self.commit(name, changes);
        let target_ref = format!("refs/heads/kagiroi/{name}");
        self.git(&["update-ref", &target_ref, &commit]);
        self.git(&["switch", "--quiet", "main"]);
        AcceptedBranch {
            task_id: name.into(),
            target_ref,
            commit,
            base: self.base.clone(),
            recorded_at_unix_ms: (EPOCH + self.clock.get()) * 1000,
        }
    }

    fn view(&self, accepted: &[AcceptedBranch]) -> Value {
        self.views
            .view(&self.store, &self.repository, accepted.to_vec())
    }

    /// Every file of the repository and its working tree: bytes and times.
    fn files(&self) -> BTreeMap<PathBuf, (Vec<u8>, i64, i64, u32)> {
        let mut found = BTreeMap::new();
        let mut open = vec![self.repository.clone()];
        while let Some(dir) = open.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = fs::symlink_metadata(&path).unwrap();
                let bytes = if meta.is_dir() {
                    open.push(path.clone());
                    Vec::new()
                } else {
                    fs::read(&path).unwrap()
                };
                let times = (meta.mtime(), meta.mtime_nsec());
                found.insert(path, (bytes, times.0, times.1, meta.mode()));
            }
        }
        found
    }

    fn left_behind(&self) -> bool {
        let dir = self.store.maintenance_dir().unwrap().join(WORK_DIR);
        fs::symlink_metadata(dir).is_ok()
    }
}

/// `task: state` of each branch, in the view's order.
fn states(view: &Value) -> Vec<String> {
    let text = |value: &Value| value.as_str().unwrap_or("-").to_string();
    view["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let detail = ["in_head_by", "reason"].map(|key| text(&row[key]));
            let detail = detail.into_iter().find(|detail| detail != "-");
            let detail = detail.map(|detail| format!(" {detail}"));
            let state = text(&row["state"]);
            format!(
                "{}: {state}{}",
                text(&row["task_id"]),
                detail.unwrap_or_default()
            )
        })
        .collect()
}

const A_FIRST: Change<'_> = ("a.txt", Some("ONE\ntwo\nthree\n"));
const A_FIRST_OTHER: Change<'_> = ("a.txt", Some("eins\ntwo\nthree\n"));
const A_LAST: Change<'_> = ("a.txt", Some("one\ntwo\nTHREE\n"));
const B_FIRST: Change<'_> = ("b.txt", Some("ONE\ntwo\nthree\n"));
const B_FIRST_OTHER: Change<'_> = ("b.txt", Some("eins\ntwo\nthree\n"));

#[test]
fn preview_reads_one_committed_tree_counts_each_file_once_and_does_not_touch_it() {
    let world = World::new("sha1");
    let manifest = crate::canonical::IMPACT_MANIFEST;
    let rule = |root: &str, cmd: &str| {
        json!({
            "rule_id": root, "match": "exact", "path_root": root, "class": "host",
            "scenario": "preview", "baseline_effect": "host", "verification": cmd,
        })
    };
    let mut live = rule("b.txt", "cargo test --package abi");
    live["requires_live"] = json!(true);
    live["live_evidence_contract"] = json!("example.v1");
    let rules = json!({
        "schema": "kagiroi.autogenesis.impact_manifest.v1",
        "rules": [rule("a.txt", "cargo test --package abi"), live, rule("dir/c.txt", "cargo check --workspace")],
    });
    world.commit("rules", &[(manifest, Some(&rules.to_string()))]);
    assert_eq!(
        world
            .views
            .verification_preview(&world.repository, &["dir".into()]),
        Err("planner_unavailable")
    );
    let base = world.commit(
        "planner",
        &[
            (crate::canonical::HELPER, Some("# helper")),
            (crate::canonical::BROKER_INSTALL, Some("# install")),
            (
                "tools/kagiroi_dev_controller/Cargo.toml",
                Some("# controller"),
            ),
            ("crates/autogenesis_core/src/gate_plan.rs", Some("// plan")),
            (
                "crates/autogenesis_core/src/gate_executor.rs",
                Some("// executor"),
            ),
        ],
    );
    fs::write(world.repository.join(manifest), "not committed").unwrap();
    let before = world.files();
    let ask = |roots: &[&str]| {
        world.views.verification_preview(
            &world.repository,
            &roots.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    };
    for roots in [&["a", "../b"][..], &["a", "a"], &[".git/index"], &[]] {
        assert_eq!(ask(roots), Err("invalid_scope"));
    }
    assert_eq!(ask(&["a.txt", "directory"]), Err("no_tracked_match"));
    let mut result = ask(&["dir", "dir/c.txt", "a.txt", "b.txt"]).unwrap();
    let combined = result.as_object_mut().unwrap().remove("combined").unwrap();
    assert_eq!(combined["route"], "outside");
    assert_eq!(combined["reason"], "os");
    assert_eq!(combined["gates"].as_array().unwrap().len(), 2);
    let shared = ask(&["a.txt", "b.txt"]).unwrap();
    assert_eq!(shared["combined"]["gates"].as_array().unwrap().len(), 1);
    assert!(ask(&["a.txt"]).unwrap()["combined"].is_null());
    let items = result.as_object_mut().unwrap().remove("items").unwrap();
    let items = items.as_array().unwrap();
    assert_eq!(items.len(), 3);
    for (item, (path, route, reason, os)) in items.iter().zip([
        ("a.txt", "isolated_only", "isolated", false),
        ("b.txt", "outside", "os", true),
        ("dir/c.txt", "manual", "no_isolated_gate", false),
    ]) {
        assert_eq!(item["path"], path);
        assert_eq!(item["route"], route);
        assert_eq!(item["reason"], reason);
        assert_eq!(item["live"], os);
        let gates = item["gates"].as_array().unwrap();
        assert_eq!(gates.len(), 1);
        assert!(gates[0].get("command").is_none());
        assert_eq!(gates[0]["isolated"], route != "manual");
        if route == "manual" {
            assert!(gates[0]["package"].is_null());
        } else {
            assert_eq!(gates[0]["package"], "abi");
        }
    }
    assert_eq!(items[0]["gates"], items[1]["gates"]);
    assert_eq!(ask(&["b.txt"]).unwrap()["items"], json!([items[1]]));
    assert_eq!(
        result,
        json!({
            "schema":"kagiroi.task.verification_preview.v1", "role":"diagnostic_candidate",
            "acceptance_eligible":false, "release_proof":false, "base":base, "files":3,
            "isolated_only":1, "outside":1, "manual":1, "unknown":0, "live":1,
        })
    );
    assert_eq!(before, world.files());
    let _held = world.views.previewing.lock().unwrap();
    assert_eq!(ask(&["a.txt"]), Err("preview_busy"));
    drop(_held);
    world.views.stop();
    assert!(ask(&["a.txt"]).is_err());
}

#[test]
fn every_state_is_told_apart_and_the_owners_repository_stays_as_it_is() {
    for format in ["sha1", "sha256"] {
        let world = World::new(format);
        let merged = world.accept("merged", &[("m.txt", Some("m\n"))]);
        let merged_gone = world.accept("merged-gone", &[("n.txt", Some("n\n"))]);
        let squashed = world.accept("squashed", &[("s.txt", Some("s\n"))]);
        let fits = world.accept("fits", &[A_LAST]);
        let conflicts = world.accept("conflicts", &[B_FIRST, ("dir/c.txt", None)]);
        let missing = world.accept("missing", &[("x.txt", Some("x\n"))]);
        let moved = world.accept("moved", &[("y.txt", Some("y\n"))]);
        let mut lost = world.accept("lost", &[("z.txt", Some("z\n"))]);
        let mut invalid = world.accept("invalid", &[("i.txt", Some("i\n"))]);
        for name in ["merged", "merged-gone"] {
            let branch = format!("kagiroi/{name}");
            world.git(&["merge", "--quiet", "--no-ff", "-m", "merge", &branch]);
        }
        world.git(&["merge", "--quiet", "--squash", "kagiroi/squashed"]);
        world.git(&["commit", "--quiet", "-m", "squash"]);
        world.commit(
            "head",
            &[B_FIRST_OTHER, A_FIRST, ("dir/c.txt", Some("d\n"))],
        );
        world.git(&["branch", "--quiet", "-D", "kagiroi/merged-gone"]);
        world.git(&["branch", "--quiet", "-D", "kagiroi/missing"]);
        world.git(&["update-ref", &moved.target_ref, &fits.commit]);
        lost.commit = "1".repeat(lost.commit.len());
        invalid.target_ref = "--output=/tmp/x".into();

        let before = world.files();
        // What a server killed during a check left is no obstacle.
        let work = world.store.maintenance_dir().unwrap().join(WORK_DIR);
        fs::create_dir(&work).unwrap();
        fs::write(work.join("HEAD"), "left behind").unwrap();
        // Handed over in no order; shown in the order they completed.
        let accepted = [
            &invalid,
            &fits,
            &merged,
            &moved,
            &squashed,
            &conflicts,
            &missing,
            &merged_gone,
            &lost,
        ]
        .map(Clone::clone);
        let view = world.view(&accepted);
        assert_eq!(world.files(), before, "{format}: the repository changed");
        assert!(
            !world.left_behind(),
            "the private repository is still there"
        );

        assert_eq!(view["schema"], SCHEMA);
        assert_eq!(view["status"], "checked", "{view:#}");
        assert_eq!(
            view["head"]["commit"],
            world.git(&["rev-parse", "HEAD"]).as_str()
        );
        assert_eq!(
            states(&view),
            [
                "merged: in_head ancestor",
                "merged-gone: in_head ancestor",
                "squashed: in_head no_change",
                "fits: fits_head",
                "conflicts: conflicts_with_head",
                "missing: ref_missing",
                "moved: ref_moved",
                // Its branch names another commit than the record.
                "lost: ref_moved",
                "invalid: unchecked record_invalid",
            ],
            "{format}"
        );
        let row = |index: usize| &view["branches"][index];
        assert_eq!(row(4)["paths"], json!(["b.txt", "dir/c.txt"]));
        assert_eq!(row(4)["paths_total"], 2);
        assert_eq!(row(5)["ref_commit"], Value::Null);
        assert_eq!(row(6)["ref_commit"], fits.commit.as_str());
        assert_eq!(row(6)["commit"], moved.commit.as_str());
        // Only what fits HEAD is offered.
        assert_eq!(view["together"]["tasks"], json!(["fits"]));
        assert_eq!(view["together"]["left_out"], json!([]));
        assert_eq!(view["accepted"]["not_shown"], 0);
    }
}

#[test]
fn one_that_fits_head_but_not_the_ones_before_it_names_the_task_it_collides_with() {
    let world = World::new("sha1");
    let accepted = [
        world.accept("first", &[A_LAST]),
        world.accept("second", &[B_FIRST]),
        world.accept("third", &[("dir/c.txt", Some("C\n"))]),
        world.accept("fourth", &[B_FIRST_OTHER, ("new.txt", Some("n\n"))]),
        world.accept("fifth", &[A_FIRST]),
        // The same change as the second one's: nothing to collide with.
        world.accept("sixth", &[B_FIRST]),
        world.accept("seventh", &[A_FIRST_OTHER]),
    ];
    let view = world.view(&accepted);
    assert!(
        states(&view)
            .iter()
            .all(|state| state.ends_with(": fits_head"))
    );
    assert_eq!(view["status"], "checked");
    assert_eq!(
        view["together"]["tasks"],
        json!(["first", "second", "third", "fifth", "sixth"])
    );
    assert_eq!(
        view["together"]["left_out"],
        json!([
            {"task_id": "fourth", "reason": "conflict", "paths": ["b.txt"], "paths_total": 1,
             "collides_with": {"task_id": "second", "target_ref": "refs/heads/kagiroi/second"}},
            {"task_id": "seventh", "reason": "conflict", "paths": ["a.txt"], "paths_total": 1,
             "collides_with": {"task_id": "fifth", "target_ref": "refs/heads/kagiroi/fifth"}},
        ])
    );

    // The lines, given to a shell as they are, build exactly that, beside
    // the owner's working tree and on no branch of theirs.
    let candidate = &view["candidate"];
    let head = world.git(&["rev-parse", "refs/heads/main"]);
    let shell = |line: &Value| {
        let output = Command::new("/bin/sh")
            .args(["-c", line.as_str().unwrap()])
            .env_clear()
            .envs([("PATH", "/usr/bin:/bin"), ("HOME", "/var/empty")])
            .envs([
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
            ])
            .envs([
                ("GIT_AUTHOR_NAME", "Owner"),
                ("GIT_COMMITTER_NAME", "Owner"),
            ])
            .envs([
                ("GIT_AUTHOR_EMAIL", "o@example.invalid"),
                ("GIT_COMMITTER_EMAIL", "o@example.invalid"),
            ])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{line}: {error}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    let commands = candidate["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 6, "{commands:#?}");
    assert!(
        commands
            .iter()
            .all(|line| !line.as_str().unwrap().contains("push"))
    );
    commands.iter().for_each(|line| drop(shell(line)));
    assert_eq!(
        shell(&candidate["verify"]),
        candidate["tree"].as_str().unwrap()
    );
    assert_eq!(world.git(&["rev-parse", "refs/heads/main"]), head);
    assert_eq!(world.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_branch_cannot_choose_how_it_is_merged_and_no_configured_command_runs() {
    let mut world = World::new("sha1");
    let ran = world.root.join("RAN");
    let driver = format!("touch '{}'; exit 0", ran.display());
    world.git(&["config", "merge.evil.driver", &driver]);
    // The owner's own attributes: both sides' lines of a log are kept, and a
    // driver of their configuration is named for one file.
    world.base = world.commit(
        "attributes",
        &[
            (
                ".gitattributes",
                Some("log.txt merge=union\nd.txt merge=evil\n"),
            ),
            ("log.txt", Some("start\n")),
            ("d.txt", Some("one\n")),
        ],
    );
    let union = "* merge=union\n";
    let accepted = [
        world.accept("union", &[(".gitattributes", Some(union)), A_FIRST_OTHER]),
        world.accept(
            "evil",
            &[(".gitattributes", Some("* merge=evil\n")), A_FIRST_OTHER],
        ),
        world.accept("log", &[("log.txt", Some("start\ntask\n"))]),
        world.accept("driver", &[("d.txt", Some("task\n"))]),
    ];
    world.commit(
        "head",
        &[
            A_FIRST,
            ("log.txt", Some("start\nowner\n")),
            ("d.txt", Some("owner\n")),
        ],
    );
    let before = world.files();
    let view = world.view(&accepted);
    assert_eq!(world.files(), before);
    assert_eq!(
        states(&view),
        [
            "union: conflicts_with_head",
            "evil: conflicts_with_head",
            "log: fits_head",
            // Merged as text instead, never by the command.
            "driver: conflicts_with_head",
        ]
    );
    assert_eq!(view["branches"][0]["paths"], json!(["a.txt"]));
    assert!(!ran.exists(), "a configured merge driver was run");
}

#[test]
fn more_branches_than_the_bound_are_cut_and_what_head_lacks_stays() {
    let world = World::new("sha1");
    let mut accepted = Vec::new();
    for index in 0..MAX_BRANCHES + 1 {
        let path = format!("file-{index}.txt");
        accepted.push(world.accept(&format!("task-{index:02}"), &[(&path, Some("x\n"))]));
    }
    // The newest two are in HEAD already.
    for name in ["in-1", "in-2"] {
        accepted.push(world.accept(name, &[(name, Some("x\n"))]));
        let branch = format!("kagiroi/{name}");
        world.git(&["merge", "--quiet", "--no-ff", "-m", "merge", &branch]);
    }
    let view = world.view(&accepted);
    let shown = states(&view);
    assert_eq!(shown.len(), MAX_BRANCHES);
    assert_eq!(shown[0], "task-01: fits_head", "the oldest one was cut");
    assert_eq!(shown[MAX_BRANCHES - 1], "task-32: fits_head");
    assert_eq!(
        view["accepted"],
        json!({"total": 35, "shown": 32, "limit": 32, "not_shown": 3, "not_shown_not_in_head": 1})
    );
    assert_eq!(view["status"], "checked");
    assert_eq!(
        view["together"]["tasks"].as_array().unwrap().len(),
        MAX_BRANCHES
    );
}

#[test]
fn the_answer_is_kept_until_head_or_a_branch_changes_and_nothing_unchecked_fits() {
    let world = World::new("sha1");
    let accepted = [world.accept("one", &[A_FIRST])];
    // Another request is at it: told so at once, and nothing is claimed.
    let checking = guard(&world.views.checking);
    let busy = world.view(&accepted);
    assert_eq!(busy["status"], "checking");
    assert_eq!(states(&busy), ["one: unchecked being_checked"]);
    assert_eq!(
        [
            &busy["together"],
            &busy["candidate"],
            &busy["checked_at_unix_ms"]
        ],
        [&Value::Null; 3]
    );
    drop(checking);

    let first = world.view(&accepted);
    assert_eq!(states(&first), ["one: fits_head"]);
    // Answered from memory: a check would have to leave its marks here.
    let refuse = world.store.maintenance_dir().unwrap().join(WORK_DIR);
    fs::write(&refuse, "in the way").unwrap();
    assert_eq!(world.view(&accepted), first);
    // A new HEAD is a new question, and one that cannot be answered now.
    world.commit("head", &[A_FIRST_OTHER]);
    let unanswered = world.view(&accepted);
    assert_eq!(unanswered["status"], "incomplete");
    assert_eq!(
        states(&unanswered),
        ["one: unchecked workspace_unavailable"]
    );
    fs::remove_file(&refuse).unwrap();
    // It is not asked again on every poll.
    assert_eq!(world.view(&accepted), unanswered);
    world.git(&["update-ref", "-d", &accepted[0].target_ref]);
    assert_eq!(states(&world.view(&accepted)), ["one: ref_missing"]);
    world.git(&["update-ref", &accepted[0].target_ref, &accepted[0].commit]);
    let view = world.view(&accepted);
    assert_eq!(states(&view), ["one: conflicts_with_head"]);
    assert_eq!(view["candidate"], Value::Null);

    // The server is ending: no check runs any more.
    world.views.stop();
    let ended = world.view(&accepted);
    assert_eq!(
        (&ended["status"], &ended["head"]),
        (&json!("incomplete"), &Value::Null)
    );
    assert_eq!(states(&ended), ["one: unchecked head_unreadable"]);
}

#[test]
fn a_history_of_its_own_or_a_missing_commit_is_unchecked_and_never_fits() {
    let world = World::new("sha1");
    let mut other = world.accept("other", &[A_FIRST]);
    let tree = world.git(&["rev-parse", &format!("{}^{{tree}}", other.commit)]);
    other.commit = world.git(&["commit-tree", &tree, "-m", "root"]);
    world.git(&["update-ref", &other.target_ref, &other.commit]);
    let view = world.view(&[other.clone()]);
    assert_eq!(states(&view), ["other: unchecked no_common_history"]);
    assert_eq!(view["together"]["tasks"], json!([]));
    assert_eq!(view["candidate"], Value::Null);

    // Without a commit in HEAD there is nothing to fit.
    world.git(&["symbolic-ref", "HEAD", "refs/heads/none"]);
    let view = world.view(&[other]);
    assert_eq!(view["head"], Value::Null);
    assert_eq!(states(&view), ["other: unchecked head_unreadable"]);
}

#[test]
fn open_tasks_meet_where_one_scope_is_inside_the_other() {
    let task = |id: &str, paths: &[&str]| OpenScope {
        task_id: id.into(),
        paths: paths.iter().map(|path| path.to_string()).collect(),
    };
    let open = [
        task("a", &["src", "docs/guide.md"]),
        task("b", &["src/lib.rs", "src/net/tcp.rs", "tests"]),
        // Beside `src` and `tests`, not inside them.
        task("c", &["srclib", "tests2", "docs"]),
        task("d", &["src/net", "src/net/tcp.rs"]),
        task("e", &["src"]),
    ];
    let view = overlaps(&open);
    let pair = |tasks: [&str; 2], places: &[&str]| json!({"tasks": tasks, "places": places, "places_total": places.len()});
    assert_eq!(
        view["pairs"],
        json!([
            pair(["a", "b"], &["src/lib.rs", "src/net/tcp.rs"]),
            pair(["a", "c"], &["docs/guide.md"]),
            pair(["a", "d"], &["src/net", "src/net/tcp.rs"]),
            pair(["a", "e"], &["src"]),
            pair(["b", "d"], &["src/net/tcp.rs"]),
            pair(["b", "e"], &["src/lib.rs", "src/net/tcp.rs"]),
            pair(["d", "e"], &["src/net", "src/net/tcp.rs"]),
        ])
    );
    assert_eq!(
        (&view["open_tasks"], &view["pairs_total"]),
        (&json!(5), &json!(7))
    );

    // Both lists are cut, and say how many there were.
    let paths: Vec<String> = (0..30).map(|index| format!("p{index}")).collect();
    let many: Vec<OpenScope> = (0..12)
        .map(|index| OpenScope {
            task_id: format!("t{index}"),
            paths: paths.clone(),
        })
        .collect();
    let view = overlaps(&many);
    assert_eq!(view["pairs"].as_array().unwrap().len(), MAX_PAIRS);
    assert_eq!(view["pairs_total"], 66);
    assert_eq!(
        view["pairs"][0]["places"].as_array().unwrap().len(),
        MAX_PATHS
    );
    assert_eq!(view["pairs"][0]["places_total"], 30);
}
