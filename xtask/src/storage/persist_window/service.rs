//! A fixed, owner-challenged Dawn tool. The oracle never gives the second boot its input.
use super::*;
use crate::cmd::storage_authority::StorageFileRecordView;

pub(super) struct Expected {
    name: [u8; 32],
    opcode: u32,
    // None requires the typed not-found reply on an attached channel.
    body: Option<String>,
    prior_save: Option<(RuntimeEvent, StorageFileRecordView)>,
}

fn canonical(mut v: Value) -> String {
    v.sort_all_objects();
    serde_json::to_string(&v).expect("JSON value")
}

impl Expected {
    fn new(name: &str, op: StorageOperation, body: Option<String>) -> Self {
        Self {
            name: file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, name.as_bytes()),
            opcode: op.opcode(),
            body,
            prior_save: None,
        }
    }

    pub(super) fn matches(&self, event: &RuntimeEvent) -> bool {
        if let Some(body) = &self.body {
            return event.event_id == KlogEventId::StorageFileCompleted as u32
                && decode_storage_file_completed_payload_v1(&event.payload).is_some_and(|r| {
                    r.opcode == self.opcode
                        && r.name_digest == self.name
                        && r.payload_digest == file_payload_digest(body.as_bytes())
                        && r.byte_len as usize == body.len()
                        && self.prior_save.as_ref().is_none_or(|(save, file)| {
                            kagiroi_proof::storage_file::verify_storage_file_readback_v1(
                                save,
                                event,
                                &file.record,
                                &file.save_receipt_digest,
                            )
                            .is_ok()
                        })
                });
        }
        event.event_id == KlogEventId::StorageFileRejected as u32
            && KlogStorageFileRejectedV1::decode(&event.payload).is_some_and(|r| {
                r.opcode == self.opcode
                    && r.name_digest == self.name
                    && r.request_seq != 0
                    && r.channel_generation != 0
                    && r.reason == abi::storage_channel::StorageFileRejectionV1::FileNotFound
            })
    }
}

pub(in crate::storage) fn probe(
    run: &str,
    phase: &str,
    files: &[StorageFileRecordView],
    saves: &[(&RuntimeEvent, &StorageFileRecordView)],
) -> Result<StorageFileProbe> {
    use StorageOperation::{Read, Save};
    let key = hex::encode(&Sha256::digest(run.as_bytes())[..12]);
    let tool = format!("tool.{key}");
    let job = format!("job.{key}");
    let recipe = json!({"schema":"kagiroi.text_tool.v1","operation":"length","reduce":"sum"});
    let command = json!([
        "/usr/bin/python3.11",
        "-I",
        "-S",
        "-B",
        "/usr/bin/kagiroi-tools",
        "worker"
    ]);
    let worker = hex::encode(Sha256::digest(
        canonical(json!([command, recipe])).as_bytes(),
    ));
    let input = json!({"recipe":recipe,"items":[key, "abc"]});
    let record = |generation: u32, step: u32, done: bool| {
        let state = match step {
            0 => Value::Null,
            1 => json!({"values":[key.len()],"engine":null}),
            _ => json!({"values":[key.len(),3],"engine":null}),
        };
        canonical(
            json!({"schema":"kagiroi.job.v1","job":key,"worker":worker,"input":input,
            "step":step,"generation":generation,"phase":if done {"done"} else {"ready"},
            "state":state,"result":done.then_some(key.len()+3)}),
        )
    };
    let plan = canonical(recipe);
    let mut rows = Vec::new();
    let (text, name, op, body) = match phase {
        "boot1" => {
            rows.push(Expected::new(&tool, Read, None));
            (
                format!("tool make {key} count bytes in each line and sum"),
                &tool,
                Save,
                plan,
            )
        }
        "boot2" => {
            rows.push(Expected::new(&tool, Read, Some(plan)));
            rows.push(Expected::new(&job, Read, None));
            rows.push(Expected::new(&job, Save, Some(record(1, 0, false))));
            (
                format!(r#"tool step {key} {key} '["{key}","abc"]'"#),
                &job,
                Save,
                record(1, 1, false),
            )
        }
        "boot3" => {
            rows.push(Expected::new(&tool, Read, Some(plan)));
            rows.push(Expected::new(&job, Read, Some(record(1, 1, false))));
            rows.push(Expected::new(&job, Save, Some(record(2, 1, false))));
            rows.push(Expected::new(&job, Save, Some(record(2, 2, false))));
            (
                format!("tool resume {key} {key}"),
                &job,
                Save,
                record(2, 2, true),
            )
        }
        "boot4" => {
            rows.push(Expected::new(&tool, Read, Some(plan)));
            (
                format!("tool resume {key} {key}"),
                &job,
                Read,
                record(2, 2, true),
            )
        }
        _ => anyhow::bail!("unexpected job boot"),
    };
    // Every positive intermediate load is a read of the preceding boot's exact commit.
    for row in &mut rows {
        if row.opcode == Read.opcode() && row.body.is_some() {
            let saved = files
                .iter()
                .find(|r| r.record.name_digest == row.name)
                .context("job input was not on the previous disk")?;
            let (event, _) = saves
                .iter()
                .rev()
                .find(|(_, record)| *record == saved)
                .context("no earlier guest save for the current disk record")?;
            row.prior_save = Some(((*event).clone(), saved.clone()));
        }
    }
    Ok(StorageFileProbe {
        // Each boot starts with a fresh shell. A pasted route plus tool
        // would parse as a single command and never reach the job owner.
        confirm_route: true,
        operation: op,
        command: Some(format!("route 0\n{text}\n")),
        name_digest: file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, name.as_bytes()),
        payload_digest: file_payload_digest(body.as_bytes()),
        payload: body,
        build_volume: false,
        process_limit: None,
        preceding: rows,
    })
}
