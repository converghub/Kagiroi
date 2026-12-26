use super::*;
use std::{cell::Cell, collections::BTreeSet, os::unix::fs::MetadataExt};

fn sample(inode: u64) -> Entry {
    Entry {
        identity: data::Identity {
            device: 7,
            inode,
            size: 13,
            nlink: 1,
            mode: 0o100400,
            uid: 501,
            mtime: (-2, 3),
            ctime: (-5, 9),
        },
        birth: 17,
    }
}
fn observed(names: &[(&CStr, Entry)]) -> Roster {
    let mut builder = RosterBuilder::new(c"receipt");
    for (name, entry) in names {
        builder.entry(name, entry.clone()).unwrap();
    }
    builder.finish().unwrap()
}

#[test]
fn ordered_observation_fixes_domain_lengths_integer_widths_and_counts() {
    let original = observed(&[(c"alpha", sample(11)), (c"beta", sample(12))]);
    // Independently encoded with Python struct '<QQQQQQqqqqQ' and hashlib.
    assert_eq!(
        hex::encode(original.other_digest),
        "de7ad7198ef5acea0a15e894159d75565377256dca05012d10201d013cae9806"
    );
    let frame = sample(11).frame();
    assert_eq!(frame.len(), 88);
    assert_eq!(&frame[48..56], &[254, 255, 255, 255, 255, 255, 255, 255]);
    assert_eq!(&frame[64..72], &[251, 255, 255, 255, 255, 255, 255, 255]);
    assert_eq!(&frame[80..88], &[17, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!((original.other_count, original.target_count), (2, 0));
    let with_target = observed(&[
        (c"receipt", sample(31)),
        (c"alpha", sample(11)),
        (c"beta", sample(12)),
    ]);
    assert!(original.same_others(&with_target));
    assert_eq!(
        (with_target.target_count, with_target.target),
        (1, Some(sample(31)))
    );
    assert!(!original.same_others(&observed(&[(c"beta", sample(12)), (c"alpha", sample(11))])));
    assert!(
        !observed(&[(c"ab", sample(11)), (c"c", sample(11))])
            .same_others(&observed(&[(c"a", sample(11)), (c"bc", sample(11))]))
    );
    for changed in 0..11 {
        let mut value = sample(11);
        match changed {
            0 => value.identity.device += 1,
            1 => value.identity.inode += 1,
            2 => value.identity.size += 1,
            3 => value.identity.nlink += 1,
            4 => value.identity.mode ^= 1,
            5 => value.identity.uid += 1,
            6 => value.identity.mtime.0 += 1,
            7 => value.identity.mtime.1 += 1,
            8 => value.identity.ctime.0 += 1,
            9 => value.identity.ctime.1 += 1,
            10 => value.birth += 1,
            _ => unreachable!(),
        }
        assert!(
            !original.same_others(&observed(&[(c"alpha", value), (c"beta", sample(12))])),
            "field {changed}"
        );
    }
}

#[test]
fn duplicate_target_and_both_counts_fail_instead_of_wrapping_or_replacing() {
    let mut builder = RosterBuilder::new(c"receipt");
    builder.entry(c"receipt", sample(11)).unwrap();
    assert!(builder.entry(c"receipt", sample(11)).is_err());
    let mut builder = RosterBuilder::new(c"receipt");
    builder.other_count = u64::MAX;
    assert!(builder.entry(c"other", sample(11)).is_err());
    let mut builder = RosterBuilder::new(c"receipt");
    builder.target_count = u64::MAX;
    assert!(builder.entry(c"receipt", sample(11)).is_err());
    let mut builder = RosterBuilder::new(c"receipt");
    builder.other_count = u64::MAX;
    builder.entry(c"receipt", sample(11)).unwrap();
    assert!(builder.finish().is_err());
}

#[test]
fn a_partial_iterator_or_directory_record_never_produces_an_observation() {
    let mut steps = 0;
    let result = read_roster(
        c"receipt",
        &mut || {
            steps += 1;
            if steps == 1 {
                Ok(Step::Entry(c"first".to_owned(), sample(11)))
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "injected partial read",
                ))
            }
        },
        &mut || Ok(()),
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(steps, 2);
    for bytes in [
        &b""[..],
        &b"unterminated"[..],
        &vec![b'a'; NAME_CAPACITY + 1],
    ] {
        assert!(directory_name(bytes).is_err());
    }
    assert_eq!(directory_name(b"entry\0padding").unwrap(), c"entry");
}

#[test]
fn the_original_budget_checks_before_every_step_and_keeps_constant_roster_storage() {
    for stop in [1, 5, 9] {
        let checks = Cell::new(0);
        let steps = Cell::new(0);
        let result = read_roster(
            c"receipt",
            &mut || {
                steps.set(steps.get() + 1);
                Ok(Step::Entry(
                    CString::new(format!("entry-{}", steps.get())).unwrap(),
                    sample(11),
                ))
            },
            &mut || {
                checks.set(checks.get() + 1);
                if checks.get() == stop {
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "original absolute deadline",
                    ))
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(checks.get(), stop);
        assert!(steps.get() < stop);
    }
    let steps = Cell::new(0);
    let roster = read_roster(
        c"receipt",
        &mut || {
            let n = steps.get();
            steps.set(n + 1);
            if n == 20_000 {
                Ok(Step::End)
            } else {
                Ok(Step::Entry(
                    CString::new(format!("entry-{n}")).unwrap(),
                    sample(n),
                ))
            }
        },
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(roster.other_count, 20_000);
    // These are fixed type footprints, not a newly imposed roster capacity.
    assert!(std::mem::size_of::<Roster>() < 256);
    assert!(std::mem::size_of::<RosterBuilder<'_>>() < 512);
    assert!(roster.target.is_none());
}

fn matching_fds(identity: (u64, u64)) -> BTreeSet<i32> {
    fs::read_dir("/dev/fd")
        .unwrap()
        .filter_map(|entry| {
            let fd = entry.ok()?.file_name().to_str()?.parse::<i32>().ok()?;
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // Read-only inspection of this fixture's uniquely named inode. No
            // descriptor is closed or signalled based on this inventory.
            if unsafe { libc::fstat(fd, &mut st) } == 0 && (st.st_dev as u64, st.st_ino) == identity
            {
                Some(fd)
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn cancellation_drops_both_scan_and_held_directory_descriptors() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for n in 0..128 {
        fs::write(root.join(format!("foreign-{n}")), b"preserve").unwrap();
    }
    let meta = fs::metadata(&root).unwrap();
    let id = (meta.dev(), meta.ino());
    assert!(matching_fds(id).is_empty());
    let seen = std::cell::RefCell::new(BTreeSet::new());
    let steps = Cell::new(0);
    let result = Capture::open(&root.join("receipt"), &mut || {
        steps.set(steps.get() + 1);
        seen.borrow_mut().extend(matching_fds(id));
        if steps.get() == 12 {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "same original interrupt",
            ))
        } else {
            Ok(())
        }
    });
    assert!(matches!(result, Err(ref e) if e.kind() == io::ErrorKind::Interrupted));
    assert!(seen.borrow().len() >= 2);
    assert!(
        matching_fds(id).is_empty(),
        "both RAII descriptors must be gone"
    );
    assert_eq!(fs::read_dir(&root).unwrap().count(), 128);
    assert!(!root.join("receipt").exists());
    let capture = Capture::open(&root.join("receipt"), &mut || Ok(())).unwrap();
    assert_eq!(matching_fds(id).len(), 1, "finished scan closed its DIR");
    drop(capture);
    assert!(matching_fds(id).is_empty());
}

#[test]
fn a_late_observation_callback_namespace_change_is_not_a_new_baseline() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    fs::write(root.join("payload"), b"original").unwrap();
    let count = Cell::new(0);
    drop(
        Capture::open(&root.join("receipt"), &mut || {
            count.set(count.get() + 1);
            Ok(())
        })
        .unwrap(),
    );
    let total = count.get();
    count.set(0);
    let result = Capture::open(&root.join("receipt"), &mut || {
        count.set(count.get() + 1);
        if count.get() == total {
            crate::test_files::next_file_time();
            fs::write(root.join("unknown"), b"keep late original")?;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(
        fs::read(root.join("unknown")).unwrap(),
        b"keep late original"
    );
    assert_eq!(fs::read(root.join("payload")).unwrap(), b"original");
}
