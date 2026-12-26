//! The records are built with their writers' own encoders. The two cases are
//! the ones Issue #510 starts from: `rustc` met EFAULT in a read and EBUSY in
//! an exec.
use super::*;
use refusal::{Refusal, peer};
use rejection::Record;
use std::fs;
use tempfile::TempDir;

const RUSTC: u32 = 94249;

fn row(request: u32, call: u32, errno: u16, site: Site) -> Row {
    Row {
        image: 77,
        process: RUSTC,
        thread: RUSTC,
        request,
        call,
        errno,
        refusal: Refusal {
            site: site as u16,
            errno,
            operation: 1,
            peer: peer(3, 41),
        },
        refusals: 1,
        lost: 0,
    }
}

/// A run directory with `rows` and the report that states their digest.
fn run_with(rows: &[u8]) -> TempDir {
    let run = tempfile::tempdir().unwrap();
    fs::write(run.path().join(REFUSALS_FILE), rows).unwrap();
    let digest = hex::encode(Sha256::digest(rows));
    let report = serde_json::json!({"milestones": {REFUSALS_SHA256: digest}});
    fs::write(
        run.path()
            .join("initial-export-self-host-s3-capture-failure.json"),
        report.to_string(),
    )
    .unwrap();
    run
}

fn timing_record(record: Record) -> Vec<u8> {
    let mut bytes = vec![0; timing::BYTES];
    let mut put = |at: usize, words: &[u64]| {
        for (slot, word) in bytes[at..].chunks_exact_mut(8).zip(words) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
    };
    let sizes = [
        timing::BYTES,
        timing::HEADER_BYTES,
        timing::RECORD_BYTES,
        timing::CAPACITY,
    ]
    .map(|size| size as u64);
    put(0, &[timing::MAGIC, timing::VERSION]);
    put(16, &sizes);
    let clones = [
        timing::CLONE_CAPACITY,
        timing::CLONE_RECORD_BYTES,
        timing::CLONE_OFFSET,
    ];
    put(96, &clones.map(|size| size as u64));
    let head = [
        rejection::MAGIC,
        rejection::VERSION,
        rejection::BYTES as u64,
    ];
    put(timing::EXECUTION_REJECTION_OFFSET, &head);
    let index = record.row().unwrap() * rejection::ROW_WORDS + rejection::HEADER_WORDS;
    put(
        timing::EXECUTION_REJECTION_OFFSET + index * 8,
        &record.words(),
    );
    bytes
}

#[test]
fn a_failed_call_is_followed_to_the_stage_that_refused_it() {
    let efault = row(1, 63, 14, Site::WorkspaceAdmission);
    let ebusy = row(2, 221, 16, Site::ExecImage);
    // The same errno and process, and no refusal this libOS decided: it gets
    // no stage from its neighbours.
    let unknown = Row {
        refusal: Refusal::default(),
        refusals: 0,
        lost: 2,
        ..row(3, 222, 16, Site::ExecImage)
    };
    let run = run_with(&[efault, ebusy, unknown].map(|row| row.encode()).concat());
    let clone = Record::new(KernelSite::CloneBusy, 6, 1)
        .value(5, RUSTC.into())
        .value(12, 7)
        .value(13, 1)
        .value(14, (-16i64) as u64);
    fs::write(run.path().join(TIMING_FILE), timing_record(clone)).unwrap();

    let report = build(run.path(), None).unwrap();
    let found = |failure: &Failure| (failure.request, failure.errno, failure.site.clone());
    assert_eq!(
        report.failures.iter().map(found).collect::<Vec<_>>(),
        [
            (Some(1), Some(14), Some("WorkspaceAdmission".into())),
            (Some(2), Some(16), Some("ExecImage".into())),
            (Some(3), Some(16), None),
            (None, Some(16), Some("CloneBusy".into())),
        ]
    );
    assert_eq!(report.failures[1].evidence.offset, ROW_BYTES);
    assert!(report.failures[2].undetermined[1].contains("2 件"));
    let statuses = report.sources.iter().map(|source| source.status);
    assert!(statuses.eq([Status::Read; 2]));
    // The text says what the JSON says.
    let text = text(&report);
    let json = serde_json::to_value(&report).unwrap();
    for failure in json["failures"].as_array().unwrap() {
        assert!(text.contains(failure["next_step"].as_str().unwrap()));
        for line in ["observed", "undetermined"].map(|key| failure[key].as_array().unwrap()) {
            assert!(
                line.iter()
                    .all(|line| text.contains(line.as_str().unwrap()))
            );
        }
    }
    // The process number carries its generation; another one is not it.
    assert_eq!(
        build(run.path(), Some(RUSTC.into()))
            .unwrap()
            .failures
            .len(),
        4
    );
    assert!(build(run.path(), Some(7)).unwrap().failures.is_empty());
}

#[test]
fn a_record_that_cannot_be_used_says_why() {
    let good = row(1, 63, 14, Site::WorkspaceAdmission).encode();
    let status = |run: &TempDir| {
        let report = build(run.path(), None).unwrap();
        (report.sources[0].status, report.failures.len())
    };
    assert_eq!(status(&run_with(&good)), (Status::Read, 1));
    // A probe's output that ends with rows.
    let output = [b"rustc failed", &good[..], &good[..]].concat();
    assert_eq!(trailing_rows(&output), &output[12..]);
    assert!(trailing_rows(&output[..100]).is_empty());
    assert_eq!(
        status(&run_with(&[&good[..], &good[..9]].concat())),
        (Status::Writing, 1)
    );
    let mut damaged = good;
    damaged[33] ^= 1;
    // The row next to a damaged one still counts.
    assert_eq!(
        status(&run_with(&[damaged, good].concat())),
        (Status::Corrupt, 1)
    );
    let other = run_with(&good);
    fs::write(other.path().join(REFUSALS_FILE), damaged).unwrap();
    assert_eq!(status(&other), (Status::DigestMismatch, 0));
    fs::remove_file(other.path().join(REFUSALS_FILE)).unwrap();
    assert_eq!(status(&other), (Status::Absent, 0));

    let kernel = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes =
            timing_record(Record::new(KernelSite::PathCopyIn, 4, 0).value(14, -14i64 as u64));
        change(&mut bytes);
        fs::write(other.path().join(TIMING_FILE), bytes).unwrap();
        let report = build(other.path(), None).unwrap();
        (report.sources[1].status, report.failures.len())
    };
    assert_eq!(kernel(&|_| {}), (Status::Read, 1));
    let at = timing::EXECUTION_REJECTION_OFFSET;
    assert_eq!(kernel(&|b| b[at + 8] = 10), (Status::UnsupportedVersion, 0));
    assert_eq!(kernel(&|b| b[at + 40] = 99), (Status::Corrupt, 0));
    assert_eq!(kernel(&|b| b.truncate(at)), (Status::Corrupt, 0));
    let revision = timing::REVISION_WORD * 8;
    assert_eq!(kernel(&|b| b[revision] = 1), (Status::Writing, 0));
}
