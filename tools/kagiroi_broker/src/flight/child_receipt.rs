//! The singleflight child receipt an owner flight publishes (#289).
//!
//! The owner validates the child receipt and names it by digest in its own
//! receipt. Both come from one bounded read (`Blob::read`): the digest is the
//! digest of exactly the bytes that were validated, never of a second read
//! that could fail (an empty digest beside `verified=true`) or see a replaced
//! file. The owner checks that the file still holds those bytes before it
//! decides its verdict; a receipt that cannot be read, cannot be confirmed or
//! does not match is refused, never read as absent or as a pass.

use crate::evidence::CaptureJson;
use crate::fsio;
use crate::protected_data::Blob;
use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::Path;

/// A child receipt that passed `validate_child_receipt`, with the bytes the
/// checks ran on.
pub(crate) struct VerifiedChildReceipt {
    blob: Blob,
    digest: String,
    pub status: String,
    pub blocked: bool,
    pub reason: String,
    pub captured: String,
}

impl VerifiedChildReceipt {
    /// sha256 hex of exactly the validated bytes; never empty.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// The same bounded read and checks as the first read, and the same
    /// identity and bytes. Any error, including a missing file, is a change.
    pub fn unchanged(&self) -> bool {
        self.blob.unchanged()
    }
}

/// The child receipt facts an owner receipt publishes: either a verified
/// receipt (path, digest of the validated bytes, `verified=true`) or none
/// (empty path and digest, `verified=false`) with the refusal reason. The two
/// are never mixed.
pub(crate) struct OwnerChildReceipt {
    verified: Option<VerifiedChildReceipt>,
    reason: String,
}

impl OwnerChildReceipt {
    pub fn refused(reason: String) -> Self {
        Self {
            verified: None,
            reason,
        }
    }

    pub fn verified(receipt: VerifiedChildReceipt) -> Self {
        Self {
            reason: receipt.reason.clone(),
            verified: Some(receipt),
        }
    }

    pub fn is_verified(&self) -> bool {
        self.verified.is_some()
    }

    /// The child's own reason when verified, the refusal reason otherwise.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn status(&self) -> &str {
        self.verified
            .as_ref()
            .map_or("", |receipt| receipt.status.as_str())
    }

    pub fn blocked(&self) -> bool {
        self.verified.as_ref().is_none_or(|receipt| receipt.blocked)
    }

    pub fn path(&self) -> String {
        self.verified.as_ref().map_or_else(String::new, |receipt| {
            receipt.blob.path.to_string_lossy().into_owned()
        })
    }

    pub fn digest(&self) -> &str {
        self.verified
            .as_ref()
            .map_or("", VerifiedChildReceipt::digest)
    }

    /// Re-reads the verified receipt; a receipt that no longer holds the
    /// validated bytes (or cannot be read) is revoked with `reason`.
    pub fn revoke_if_changed(&mut self, reason: &str) {
        if self
            .verified
            .as_ref()
            .is_some_and(|receipt| !receipt.unchanged())
        {
            self.verified = None;
            self.reason = reason.to_string();
        }
    }
}

/// Reads, validates and digests the child receipt at `path` in one read.
pub(crate) fn read_child_receipt(
    path: &Path,
    expected_exit: i32,
    scope: &str,
    expected_capture: &CaptureJson,
    owner_pid: i64,
) -> io::Result<VerifiedChildReceipt> {
    read_child_receipt_with(
        path,
        expected_exit,
        scope,
        expected_capture,
        owner_pid,
        || {},
    )
}

/// `read_child_receipt` with a hook after the validation, where a test
/// replaces or removes the file.
fn read_child_receipt_with(
    path: &Path,
    expected_exit: i32,
    scope: &str,
    expected_capture: &CaptureJson,
    owner_pid: i64,
    after_validation: impl FnOnce(),
) -> io::Result<VerifiedChildReceipt> {
    let blob = Blob::read(path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let (status, blocked, reason, captured) =
        validate_child_receipt(&blob, expected_exit, scope, expected_capture, owner_pid)
            .ok_or_else(|| invalid("child_receipt_invalid"))?;
    after_validation();
    let digest = blob
        .digest
        .strip_prefix("sha256:")
        .filter(|digest| digest.len() == 64)
        .ok_or_else(|| invalid("child_receipt_digest_invalid"))?
        .to_string();
    Ok(VerifiedChildReceipt {
        blob,
        digest,
        status,
        blocked,
        reason,
        captured,
    })
}

fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail.to_string())
}

/// `glob(dir/*-<scope>-[pid].json)`, sorted absolute paths. Only a missing
/// directory is an empty set; any other error of the listing, or of one of
/// its entries, is returned: an unconfirmed set is not an empty one.
pub(crate) fn child_receipts(
    directory: &Path,
    scope: &str,
    pid: Option<u32>,
) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let infix = format!("-{scope}-");
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            // A name that is not UTF-8 cannot match the ASCII pattern.
            continue;
        };
        let matched = match pid {
            Some(pid) => {
                name.ends_with(&format!("-{scope}-{pid}.json"))
                    && name.len() > format!("-{scope}-{pid}.json").len()
            }
            None => {
                name.ends_with(".json")
                    && name.find(&infix).is_some_and(|index| index > 0)
                    && !name.starts_with('.')
            }
        };
        if matched {
            found.push(directory.join(name).to_string_lossy().into_owned());
        }
    }
    found.sort();
    Ok(found)
}

/// `validate_child_receipt`: status, blocked, reason and the sorted
/// captured_stdout_v1 JSON of the receipt bytes in `payload`. The caller
/// binds any digest it records to these same bytes (`payload.digest`).
pub(crate) fn validate_child_receipt(
    payload: &Blob,
    expected_exit: i32,
    scope: &str,
    expected_capture: &CaptureJson,
    owner_pid: i64,
) -> Option<(String, bool, String, String)> {
    let receipt = payload.json().ok()?;
    if receipt["schema"] != "kagiroi.build_singleflight.v1"
        || receipt["pid"].as_i64() != Some(owner_pid)
        || receipt["scope"].as_str() != Some(scope)
        || receipt["exit_code"].as_i64() != Some(expected_exit as i64)
    {
        return None;
    }
    let status = receipt["status"].as_str()?.to_string();
    let blocked = receipt["blocked"].as_bool()?;
    if status != "done" && status != "awaiting_review" {
        return None;
    }
    let successful = status == "done"
        && !blocked
        && receipt["exit_code"] == json!(0)
        && receipt["execution_v1"]["wrapper_exit_code"] == json!(0);
    if (status == "done") != successful
        || blocked == successful
        || receipt["acceptance_eligible"] != json!(false)
        || receipt["release_proof"] != json!(false)
    {
        return None;
    }
    let captured = &receipt["captured_stdout_v1"];
    if *captured != serde_json::from_str::<Value>(&expected_capture.stdout).ok()?
        || receipt["captured_stdout_producer_v1"]
            != serde_json::from_str::<Value>(&expected_capture.producer).ok()?
    {
        return None;
    }
    Some((
        status,
        blocked,
        receipt["blocking_reason"].as_str()?.to_string(),
        fsio::canonical_json(captured),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    const SCOPE: &str = "broker-0123456789abcdef";
    const PID: i64 = 4242;

    fn receipt(status: &str) -> Vec<u8> {
        let capture = CaptureJson::default();
        let successful = status == "done";
        let value = json!({
            "schema": "kagiroi.build_singleflight.v1",
            "pid": PID,
            "scope": SCOPE,
            "status": status,
            "blocked": !successful,
            "blocking_reason": if successful { "not_applicable" } else { "wrapped_command_failed" },
            "exit_code": 0,
            "execution_v1": {"wrapper_exit_code": if successful { 0 } else { 1 }},
            "acceptance_eligible": false,
            "release_proof": false,
            "captured_stdout_v1": serde_json::from_str::<Value>(&capture.stdout).unwrap(),
            "captured_stdout_producer_v1": serde_json::from_str::<Value>(&capture.producer).unwrap(),
        });
        format!("{}\n", fsio::canonical_json(&value)).into_bytes()
    }

    /// A canonical private directory (the temporary root may be a symlink).
    fn directory() -> (tempfile::TempDir, PathBuf) {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap();
        (temporary, root)
    }

    fn write_private(path: &Path, bytes: &[u8]) {
        let staged = path.with_extension("staged");
        fs::write(&staged, bytes).unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&staged, path).unwrap();
    }

    fn read_with(path: &Path, hook: impl FnOnce()) -> io::Result<VerifiedChildReceipt> {
        read_child_receipt_with(path, 0, SCOPE, &CaptureJson::default(), PID, hook)
    }

    #[test]
    fn the_digest_is_the_digest_of_the_validated_bytes() {
        let (_guard, root) = directory();
        let path = root.join(format!("20261117T000000Z-aa-{SCOPE}-{PID}.json"));
        let bytes = receipt("done");
        write_private(&path, &bytes);
        let verified = read_with(&path, || {}).unwrap();
        assert_eq!(verified.status, "done");
        assert!(!verified.blocked);
        assert_eq!(verified.digest(), fsio::sha256_hex(&bytes));
        assert!(verified.unchanged());
    }

    /// #289: a receipt removed after its validation never yields a verified
    /// receipt with an empty digest, and is not unchanged at publication.
    #[test]
    fn a_receipt_removed_after_validation_keeps_the_validated_digest_and_is_changed() {
        let (_guard, root) = directory();
        let path = root.join(format!("20261117T000000Z-aa-{SCOPE}-{PID}.json"));
        let bytes = receipt("done");
        write_private(&path, &bytes);
        let verified = read_with(&path, || fs::remove_file(&path).unwrap());
        let verified = verified.expect("the validated bytes are the receipt");
        assert_eq!(verified.digest(), fsio::sha256_hex(&bytes));
        assert!(!verified.unchanged(), "a removed receipt is a change");
    }

    /// #289: a receipt replaced by another valid receipt after its
    /// validation keeps the digest of the bytes that were validated, and the
    /// replacement is seen before the verdict.
    #[test]
    fn a_receipt_replaced_after_validation_keeps_the_validated_digest_and_is_changed() {
        let (_guard, root) = directory();
        let path = root.join(format!("20261117T000000Z-aa-{SCOPE}-{PID}.json"));
        let original = receipt("done");
        let replacement = receipt("awaiting_review");
        write_private(&path, &original);
        let verified = read_with(&path, || write_private(&path, &replacement)).unwrap();
        assert_eq!(verified.status, "done");
        assert_eq!(verified.digest(), fsio::sha256_hex(&original));
        assert!(!verified.unchanged(), "a replaced receipt is a change");
    }

    /// #289: what the owner publishes after a replacement is no receipt at
    /// all (empty path and digest, not verified, the refusal reason), never
    /// `verified=true` beside an empty or a different digest.
    #[test]
    fn an_owner_receipt_revokes_a_child_receipt_changed_before_the_verdict() {
        let (_guard, root) = directory();
        let path = root.join(format!("20261117T000000Z-aa-{SCOPE}-{PID}.json"));
        let original = receipt("done");
        write_private(&path, &original);
        let mut owner = OwnerChildReceipt::verified(read_with(&path, || {}).unwrap());
        owner.revoke_if_changed("child_receipt_invalid");
        assert!(owner.is_verified());
        assert_eq!(owner.digest(), fsio::sha256_hex(&original));
        assert_eq!(owner.path(), path.to_string_lossy());
        assert_eq!(owner.status(), "done");
        assert!(!owner.blocked());
        write_private(&path, &receipt("awaiting_review"));
        owner.revoke_if_changed("child_receipt_invalid");
        assert!(!owner.is_verified());
        assert_eq!(owner.reason(), "child_receipt_invalid");
        assert_eq!((owner.path().as_str(), owner.digest()), ("", ""));
        assert_eq!(owner.status(), "");
        assert!(owner.blocked());
    }

    #[test]
    fn an_unreadable_or_unconfirmed_receipt_is_refused() {
        let (_guard, root) = directory();
        let path = root.join(format!("20261117T000000Z-aa-{SCOPE}-{PID}.json"));
        // Missing.
        assert!(read_with(&path, || {}).is_err());
        // Not the private mode.
        fs::write(&path, receipt("done")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_with(&path, || {}).is_err());
        fs::remove_file(&path).unwrap();
        // A FIFO is refused without waiting for a writer.
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(read_with(&path, || {}).is_err());
        fs::remove_file(&path).unwrap();
        // Valid JSON that is not this owner's receipt.
        let mut other: Value = serde_json::from_slice(&receipt("done")).unwrap();
        other["pid"] = json!(PID + 1);
        write_private(&path, fsio::canonical_json(&other).as_bytes());
        let refused = read_with(&path, || {}).err().unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn child_receipt_globs_follow_bash_patterns() {
        let directory = tempfile::tempdir().unwrap();
        for name in [
            "20261025T000000Z-aa-broker-0123456789abcdef-42.json",
            "20261025T000000Z-bb-broker-0123456789abcdef-43.json",
            "20261025T000000Z-cc-other-42.json",
        ] {
            fs::write(directory.path().join(name), b"{}").unwrap();
        }
        let all = child_receipts(directory.path(), "broker-0123456789abcdef", None).unwrap();
        assert_eq!(all.len(), 2);
        let mine = child_receipts(directory.path(), "broker-0123456789abcdef", Some(42)).unwrap();
        assert_eq!(mine.len(), 1);
        assert!(mine[0].ends_with("-42.json"));
    }

    /// Only a missing directory is an empty set; a listing that fails for
    /// another reason is not read as "no receipt".
    #[test]
    fn an_unlistable_receipt_directory_is_an_error_not_an_empty_set() {
        let (_guard, root) = directory();
        assert!(
            child_receipts(&root.join("missing"), SCOPE, None)
                .unwrap()
                .is_empty()
        );
        let file = root.join("not-a-directory");
        fs::write(&file, b"").unwrap();
        assert!(child_receipts(&file, SCOPE, None).is_err());
    }
}
