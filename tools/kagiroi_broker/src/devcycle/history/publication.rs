//! One terminal-bound history update. A durable plan keeps the exact old
//! inputs; each install record binds the new inode before its atomic move.
//! Recovery never treats a matching payload in a foreign inode as its write.
use crate::{
    fsio,
    native_recovery::publication::{Fixed, PinnedBinding},
    native_resources::DirectoryBinding,
    protected_data as data,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use data::{Blob, Identity};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const PLAN: &str = "development-history-plan.json";
const TERMINAL: &str = "development-history-terminal.json";
const NAMES: [&str; 3] = ["broker-history", "child-sample", "current-pointer"];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    identity: Identity,
    created_unix_ns: u64,
    digest: String,
    payload_b64: String,
}
impl Stored {
    fn observe(path: &Path) -> io::Result<Self> {
        let blob = Blob::read(path, fsio::MAX_RECEIPT_BYTES, None)?;
        let created_unix_ns = birth(path)?;
        if !blob.unchanged() {
            return Err(data::invalid("development_history_original_changed"));
        }
        Ok(Self {
            identity: blob.identity,
            created_unix_ns,
            digest: blob.digest,
            payload_b64: STANDARD.encode(blob.bytes),
        })
    }
    fn bytes(&self) -> io::Result<Vec<u8>> {
        if self.payload_b64.len() > (fsio::MAX_RECEIPT_BYTES + 2) / 3 * 4 {
            return Err(data::invalid("development_history_saved_input_oversized"));
        }
        let bytes = STANDARD
            .decode(&self.payload_b64)
            .map_err(|_| data::invalid("development_history_saved_input_invalid"))?;
        if bytes.len() > fsio::MAX_RECEIPT_BYTES
            || STANDARD.encode(&bytes) != self.payload_b64
            || fsio::sha256_label(&bytes) != self.digest
            || self.identity.size != bytes.len() as u64
            || self.identity.nlink != 1
            || self.identity.mode & libc::S_IFMT as u32 != libc::S_IFREG as u32
            || self.identity.mode & 0o022 != 0
            || self.identity.uid != unsafe { libc::geteuid() } as u32
            || self.identity.inode == 0
            || self.created_unix_ns == 0
        {
            return Err(data::invalid(
                "development_history_saved_input_binding_invalid",
            ));
        }
        data::unique_json(&bytes)?;
        Ok(bytes)
    }
    fn require_current(&self, path: &Path) -> io::Result<()> {
        let blob = Blob::read(path, fsio::MAX_RECEIPT_BYTES, None)?;
        if blob.identity != self.identity
            || blob.bytes != self.bytes()?
            || birth(path)? != self.created_unix_ns
            || !blob.unchanged()
        {
            return Err(data::invalid("development_history_original_rebound"));
        }
        Ok(())
    }
}
fn birth(path: &Path) -> io::Result<u64> {
    let stamp = fs::symlink_metadata(path)?
        .created()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| data::invalid("development_history_creation_invalid"))?;
    u64::try_from(stamp.as_nanos())
        .map_err(|_| data::invalid("development_history_creation_overflow"))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    path: PathBuf,
    parent: DirectoryBinding,
    original: Option<Stored>,
}
impl Input {
    fn require_original(&self) -> io::Result<()> {
        if !self.parent.unchanged(false) {
            return Err(data::invalid("development_history_target_parent_changed"));
        }
        match &self.original {
            Some(old) => old.require_current(&self.path),
            None if !fsio::lexists(&self.path) => Ok(()),
            None => Err(data::invalid("development_history_unplanned_target")),
        }
    }
}

pub(super) struct Transaction {
    root: PathBuf,
    terminal: Blob,
    inputs: [Input; 3],
    saved: Option<Value>,
}
impl Transaction {
    pub fn load(
        terminal: &Blob,
        paths: [PathBuf; 3],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        fence()?;
        let root = terminal
            .path
            .parent()
            .ok_or_else(|| data::invalid("development_history_owner_missing"))?;
        let saved = Fixed::new(root, PLAN)?
            .candidate()?
            .map(|b| data::unique_json(&b))
            .transpose()?;
        let inputs = if let Some(value) = &saved {
            if value["owner_terminal"] != json!({"path":terminal.path,"digest":terminal.digest}) {
                return Err(data::invalid("development_history_other_terminal_plan"));
            }
            serde_json::from_value::<[Input; 3]>(value["inputs"].clone())
                .map_err(|_| data::invalid("development_history_plan_inputs_invalid"))?
        } else {
            // Only this history directory may be created by the broker. The
            // child sample's directory and artifact root must already exist.
            let history = paths[0].parent().unwrap();
            if !fsio::lexists(history) {
                fence()?;
                fsio::create_private_dirs(history)?;
                fsio::fsync_dir(history.parent().unwrap())?;
                fence()?;
            }
            paths
                .iter()
                .map(|path| {
                    Ok(Input {
                        path: path.clone(),
                        parent: DirectoryBinding::observe(path.parent().unwrap(), false)?,
                        original: if fsio::lexists(path) {
                            Some(Stored::observe(path)?)
                        } else {
                            None
                        },
                    })
                })
                .collect::<io::Result<Vec<_>>>()?
                .try_into()
                .map_err(|_| data::invalid("development_history_input_count"))?
        };
        for (input, path) in inputs.iter().zip(&paths) {
            if input.path != *path
                || input.parent.path != path.parent().unwrap()
                || !input.parent.valid(false)
                || !input.parent.unchanged(false)
            {
                return Err(data::invalid("development_history_plan_namespace_invalid"));
            }
            if let Some(old) = &input.original {
                old.bytes()?;
            }
        }
        fence()?;
        Ok(Self {
            root: root.into(),
            terminal: terminal.clone(),
            inputs,
            saved,
        })
    }
    pub fn original(&self, index: usize) -> io::Result<Option<Value>> {
        self.inputs[index]
            .original
            .as_ref()
            .map(|old| data::unique_json(&old.bytes()?))
            .transpose()
    }
    fn plan(&self, next: &[Value; 3]) -> Value {
        json!({"schema":"kagiroi.build_broker.development_history_plan.v1","contract":"DevelopmentHistoryPlanV1",
            "owner_terminal":{"path":self.terminal.path,"digest":self.terminal.digest},"inputs":self.inputs,"next":next,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
    pub fn publish(
        &self,
        next: &[Value; 3],
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<super::Publication> {
        self.publish_with(next, fence, &mut |_, _| Ok(()))
    }
    fn publish_with(
        &self,
        next: &[Value; 3],
        fence: &mut impl FnMut() -> io::Result<()>,
        edge: &mut impl FnMut(usize, &str) -> io::Result<()>,
    ) -> io::Result<super::Publication> {
        let value = self.plan(next);
        if self.saved.as_ref().is_some_and(|saved| *saved != value) {
            return Err(data::invalid("development_history_plan_changed"));
        }
        if self.saved.is_none() {
            for input in &self.inputs {
                input.require_original()?;
            }
            for name in NAMES {
                for suffix in ["candidate", "install"] {
                    if Fixed::new(&self.root, &format!("history-{name}-{suffix}.json"))?
                        .topology()?
                        .0
                        != 0
                    {
                        return Err(data::invalid("development_history_unplanned_publication"));
                    }
                }
            }
            if Fixed::new(&self.root, TERMINAL)?.topology()?.0 != 0 {
                return Err(data::invalid("development_history_terminal_without_plan"));
            }
        }
        let mut guarded = || {
            fence()?;
            if !self.terminal.unchanged() || self.inputs.iter().any(|i| !i.parent.unchanged(false))
            {
                return Err(data::invalid(
                    "development_history_publication_inputs_changed",
                ));
            }
            Ok(())
        };
        let plan = Fixed::new(&self.root, PLAN)?.publish(&data::encode(&value), &mut guarded)?;
        edge(0, "plan")?;
        let plan_ref = json!({"path":plan.path,"digest":plan.digest});
        let mut results = Vec::new();
        let mut final_inputs = vec![plan.clone()];
        for (index, input) in self.inputs.iter().enumerate() {
            let candidate = Fixed::new(
                &self.root,
                &format!("history-{}-candidate.json", NAMES[index]),
            )?;
            let install = Fixed::new(
                &self.root,
                &format!("history-{}-install.json", NAMES[index]),
            )?;
            if self.original(index)?.as_ref() == Some(&next[index]) {
                if candidate.topology()?.0 != 0 || install.topology()?.0 != 0 {
                    return Err(data::invalid(
                        "development_history_unplanned_noop_publication",
                    ));
                }
                input.require_original()?;
                let unchanged = Blob::read(&input.path, fsio::MAX_RECEIPT_BYTES, None)?;
                input.require_original()?;
                final_inputs.push(unchanged);
                results.push(json!({"path":input.path,"unchanged":true}));
                continue;
            }
            let bytes = data::encode(&next[index]);
            let mut step_fence = || {
                guarded()?;
                if !plan.unchanged() {
                    return Err(data::invalid("development_history_plan_rebound"));
                }
                Ok(())
            };
            step_fence()?;
            let saved_install = install
                .candidate()?
                .map(|b| data::unique_json(&b))
                .transpose()?;
            let binding: PinnedBinding = if let Some(saved) = &saved_install {
                serde_json::from_value(saved["new_binding"].clone())
                    .map_err(|_| data::invalid("development_history_install_binding_invalid"))?
            } else {
                input.require_original()?;
                candidate.publish(&bytes, &mut step_fence)?;
                edge(index, "candidate")?;
                Fixed::new(
                    &self.root,
                    candidate.path.file_name().unwrap().to_str().unwrap(),
                )?
                .pin()?
                .binding()?
            };
            binding.validate(&candidate.path, &bytes)?;
            let install_value = json!({"schema":"kagiroi.build_broker.development_history_install.v1","plan":plan_ref,
                "path":input.path,"new_binding":binding});
            if saved_install
                .as_ref()
                .is_some_and(|saved| *saved != install_value)
            {
                return Err(data::invalid("development_history_install_changed"));
            }
            let installed = install.publish(&data::encode(&install_value), &mut step_fence)?;
            edge(index, "install")?;
            if candidate.topology()?.0 != 0 {
                let pin = Fixed::new(
                    &self.root,
                    candidate.path.file_name().unwrap().to_str().unwrap(),
                )?
                .pin()?;
                if pin.binding()? != binding || pin.bytes != bytes {
                    return Err(data::invalid("development_history_candidate_rebound"));
                }
                let ready = pin.publish(&mut step_fence)?;
                input.require_original()?;
                step_fence()?;
                if !ready.unchanged() || !installed.unchanged() {
                    return Err(data::invalid("development_history_install_rebound"));
                }
                if input.original.is_none() {
                    crate::devcycle::snapshot::rename_exclusive(&candidate.path, &input.path)?;
                } else {
                    fs::rename(&candidate.path, &input.path)?;
                }
                edge(index, "renamed")?;
            }
            let result = binding.verify_at(&input.path, &bytes)?;
            fsio::fsync_dir(input.path.parent().unwrap())?;
            fsio::fsync_dir(&self.root)?;
            step_fence()?;
            if candidate.topology()?.0 != 0 || !installed.unchanged() || !result.unchanged() {
                return Err(data::invalid("development_history_install_incomplete"));
            }
            results.push(json!({"path":result.path,"digest":result.digest,"new_binding":binding}));
            final_inputs.push(result);
            final_inputs.push(installed);
            edge(index, "durable")?;
        }
        let closed = json!({"schema":"kagiroi.build_broker.development_history_terminal.v1","contract":"DevelopmentHistoryPublicationV1",
            "owner_terminal":value["owner_terminal"],"plan":plan_ref,"results":results,"complete":true,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        guarded()?;
        let terminal =
            Fixed::new(&self.root, TERMINAL)?.publish(&data::encode(&closed), &mut guarded)?;
        let proof = super::Publication {
            terminal,
            inputs: final_inputs,
        };
        proof.require_current_closed()?;
        Ok(proof)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (tempfile::TempDir, Blob, [PathBuf; 3], [Value; 3]) {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let owner = root.join("owner");
        let artifact = root.join("artifact");
        fsio::create_private_dirs(&owner).unwrap();
        fsio::create_private_dirs(&artifact.join("history")).unwrap();
        let terminal = owner.join("terminal.json");
        data::write_json(&terminal, &json!({"fixture":true})).unwrap();
        let paths = [
            artifact.join("broker-history/cycle.json"),
            artifact.join("history/cycle.json"),
            artifact.join("current.json"),
        ];
        data::write_json(&paths[1], &json!({"pending":true})).unwrap();
        data::write_json(&paths[2], &json!({"older":true})).unwrap();
        let next = [
            json!({"history":true}),
            json!({"pending":false}),
            json!({"current":true}),
        ];
        (
            temp,
            Blob::read(&terminal, 1024, Some(0o600)).unwrap(),
            paths,
            next,
        )
    }
    fn interrupt() -> io::Error {
        io::Error::new(io::ErrorKind::Interrupted, "fixture stop")
    }

    #[test]
    fn each_history_install_frontier_resumes_exact_inodes_without_rewriting() {
        for (index, stop) in std::iter::once((0, "plan")).chain(
            (0..3)
                .flat_map(|i| ["candidate", "install", "renamed", "durable"].map(move |s| (i, s))),
        ) {
            let (_temp, terminal, paths, next) = fixture();
            let transaction = Transaction::load(&terminal, paths.clone(), &mut || Ok(())).unwrap();
            let result = transaction.publish_with(&next, &mut || Ok(()), &mut |i, edge| {
                if i == index && edge == stop {
                    Err(interrupt())
                } else {
                    Ok(())
                }
            });
            assert_eq!(
                result.unwrap_err().kind(),
                io::ErrorKind::Interrupted,
                "{index}:{stop}"
            );
            let resumed = Transaction::load(&terminal, paths.clone(), &mut || Ok(())).unwrap();
            assert_eq!(resumed.original(1).unwrap(), Some(json!({"pending":true})));
            let closed = resumed.publish(&next, &mut || Ok(())).unwrap();
            let identities = paths
                .iter()
                .map(|p| Blob::read(p, 1024, Some(0o600)).unwrap())
                .collect::<Vec<_>>();
            let again = Transaction::load(&terminal, paths.clone(), &mut || Ok(()))
                .unwrap()
                .publish(&next, &mut || Ok(()))
                .unwrap();
            assert_eq!(again.terminal.identity, closed.terminal.identity);
            for ((path, expected), original) in paths.iter().zip(&next).zip(identities) {
                assert_eq!(fs::read(path).unwrap(), data::encode(expected));
                assert!(original.unchanged(), "{index}:{stop}: {path:?}");
            }
        }
    }

    #[test]
    fn same_bytes_foreign_preimage_candidate_or_installed_inode_is_rejected() {
        for stop in ["plan", "install", "renamed"] {
            let (_temp, terminal, paths, next) = fixture();
            let transaction = Transaction::load(&terminal, paths.clone(), &mut || Ok(())).unwrap();
            transaction
                .publish_with(&next, &mut || Ok(()), &mut |i, edge| {
                    if (stop == "plan" || i == 1) && edge == stop {
                        Err(interrupt())
                    } else {
                        Ok(())
                    }
                })
                .unwrap_err();
            let path = if stop == "install" {
                terminal
                    .path
                    .parent()
                    .unwrap()
                    .join("history-child-sample-candidate.json")
            } else {
                paths[1].clone()
            };
            let bytes = fs::read(&path).unwrap();
            let original = path.with_extension("original");
            fs::rename(&path, &original).unwrap();
            fs::write(&path, &bytes).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let before = Blob::read(&path, 1024, Some(0o600)).unwrap();
            let resumed = Transaction::load(&terminal, paths.clone(), &mut || Ok(())).unwrap();
            assert!(resumed.publish(&next, &mut || Ok(())).is_err(), "{stop}");
            assert!(before.unchanged());
            assert_eq!(fs::read(original).unwrap(), bytes);
            assert!(!terminal.path.parent().unwrap().join(TERMINAL).exists());
        }
    }

    #[test]
    fn unplanned_candidate_and_partial_plan_never_authorize_replacement() {
        for partial_plan in [false, true] {
            let (_temp, terminal, paths, next) = fixture();
            let transaction = Transaction::load(&terminal, paths.clone(), &mut || Ok(())).unwrap();
            let root = terminal.path.parent().unwrap();
            if partial_plan {
                fs::write(root.join(format!(".{PLAN}.write")), b"{\"schema\":").unwrap();
                fs::set_permissions(
                    root.join(format!(".{PLAN}.write")),
                    fs::Permissions::from_mode(0o600),
                )
                .unwrap();
                assert!(Transaction::load(&terminal, paths.clone(), &mut || Ok(())).is_err());
            } else {
                data::write_json(
                    &root.join("history-broker-history-candidate.json"),
                    &next[0],
                )
                .unwrap();
                assert!(transaction.publish(&next, &mut || Ok(())).is_err());
            }
            assert_eq!(
                fs::read(&paths[1]).unwrap(),
                data::encode(&json!({"pending":true}))
            );
            assert!(!paths[0].exists());
            assert!(!root.join(TERMINAL).exists());
        }
    }
}
