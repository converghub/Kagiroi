//! A finished owner is read again only as the broker published it: its signed
//! records, its retirement anchor and its exact set of files.
use super::*;
use kagiroi_broker::{
    completed_owner::CompletedOwner, fsio, gitio::Git, policy, protected_data as data,
    scheduler::StateRoots,
};

fn finished(fixture: &Checkout, command: &str) -> PathBuf {
    let output = binary(
        &fixture.root,
        &flight_args("finished-owner", &["--timeout-secs", "30"], &[command]),
    )
    .output()
    .unwrap();
    assert_eq!(
        output.status.success(),
        command == "/usr/bin/true",
        "{output:?}"
    );
    let path = evidence(&output)
        .into_iter()
        .find(|p| json_at(&fixture.root, p)["schema"] == "kagiroi.build_flight_broker.terminal.v2")
        .unwrap();
    fixture.root.join(path).parent().unwrap().to_path_buf()
}

fn open(fixture: &Checkout, owner: &Path) -> std::io::Result<CompletedOwner> {
    let loaded = policy::load_from(&fixture.root).unwrap();
    let git = Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    let roots = StateRoots::discover(&git, &fixture.root, &Vec::new()).unwrap();
    let digest = fsio::sha256_label(&fs::read(owner.join("terminal.json")).unwrap());
    CompletedOwner::open(&fixture.root, &roots, owner, &digest)
}

fn put(path: &Path, value: &Value) {
    fs::write(path, data::encode(value)).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn rewrite(path: &Path, change: impl FnOnce(&mut Value)) {
    let mut value = json_at(Path::new("/"), path.to_str().unwrap());
    change(&mut value);
    put(path, &value);
}

fn label(path: &Path) -> Value {
    json!(fsio::sha256_label(&fs::read(path).unwrap()))
}

#[test]
fn a_finished_owner_stays_readable_until_a_new_file_appears() {
    for command in ["/usr/bin/true", "/usr/bin/false"] {
        let fixture = checkout();
        let owner = finished(&fixture, command);
        // The sources of today do not decide whether an old record is valid.
        fs::write(fixture.root.join("seed.txt"), "new source\n").unwrap();
        git(&fixture.root, &["commit", "-qam", "new source"]);
        for relative in [
            "native-process-supervision-v1/.supervision-terminal.stage.json",
            "native-process-supervision-v1/.supervision-launch.write.json",
            ".result.stage.json",
            "native-publication-reservations/unknown.stage.json",
        ] {
            let held = open(&fixture, &owner).unwrap();
            held.check().unwrap();
            assert_eq!(held.successful, command == "/usr/bin/true");
            let stage = owner.join(relative);
            put(&stage, &json!({"injected_after_open": true}));
            assert!(held.check().is_err(), "new file accepted: {relative}");
            assert!(stage.exists(), "the reader removed {relative}");
            fs::remove_file(&stage).unwrap();
        }
    }
}

#[test]
fn an_owner_with_a_changed_signature_key_or_anchor_is_refused_and_kept() {
    for fault in [
        "signature",
        "new-key-rehash",
        "both-formats",
        "anchor-missing",
        "anchor-duplicate",
    ] {
        let fixture = checkout();
        let owner = finished(&fixture, "/usr/bin/true");
        open(&fixture, &owner).unwrap();
        let terminal = json_at(&fixture.root, owner.join("terminal.json").to_str().unwrap());
        let supervision = owner.join("native-process-supervision-v1");
        let launch = supervision.join("supervision-launch.json");
        let prebound = supervision.join("supervision-prebound.json");
        let custody = supervision.join("supervision-terminal.json");
        // Every digest that names the changed record is computed again.
        let rebind = |field: &dyn Fn(&mut Value)| {
            rewrite(&custody, |v| field(v));
            rewrite(&owner.join("terminal.json"), |v| {
                v["process_custody"]["terminal_digest"] = label(&custody)
            });
        };
        match fault {
            "signature" => {
                rewrite(&launch, |v| v["signature"] = json!("0".repeat(128)));
                rebind(&|v| v["launch_record"]["digest"] = label(&launch));
            }
            "new-key-rehash" => {
                rewrite(&prebound, |v| {
                    v["launch_verification_key"] = json!("1".repeat(64))
                });
                rebind(&|v| v["prebound_digest"] = label(&prebound));
            }
            "both-formats" => {
                let path = owner.join("process-custody-v1");
                fs::create_dir(&path).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
            _ => {
                let directory = fixture
                    .root
                    .join(".git/kagiroi/build-broker/active-retirements-v2")
                    .join(terminal["action_id"].as_str().unwrap());
                let anchor = fs::read_dir(&directory).unwrap().next().unwrap();
                let anchor = anchor.unwrap().path();
                if fault == "anchor-missing" {
                    fs::rename(&anchor, fixture.scratch.join("anchor.json")).unwrap();
                } else {
                    let name = format!(
                        "{}.{}.{}.json",
                        terminal["lease_epoch"],
                        terminal["owner_nonce"].as_str().unwrap(),
                        "0".repeat(64)
                    );
                    fs::copy(anchor, directory.join(name)).unwrap();
                }
            }
        }
        let before = fs::read(owner.join("terminal.json")).unwrap();
        assert!(open(&fixture, &owner).is_err(), "{fault} was opened");
        assert_eq!(
            fs::read(owner.join("terminal.json")).unwrap(),
            before,
            "{fault}"
        );
    }
}
