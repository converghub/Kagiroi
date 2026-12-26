include!("retained_tokens.rs");

mod tests {
    use super::*;
    use alloc::{sync::Arc, vec};

    #[test]
    fn shared_owners_and_new_drops_in_the_scanned_prefix_are_not_lost() {
        struct File<'a>(&'a AtomicBool);
        impl Drop for File<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let dirty = AtomicBool::new(false);
        let owners: Vec<_> = (0..5).map(|_| Arc::new(File(&dirty))).collect();
        let mut files = RetainedTokens::new();
        for (token, owner) in owners.iter().enumerate() {
            assert!(files.record(token as u64, owner));
        }
        let mut live = owners.into_iter().map(Some).collect::<Vec<_>>();
        let retained = live[0].clone();
        assert_eq!(files.take_retired(&dirty), None);
        assert_eq!(files.next, files.entries.len());
        drop(live[0].take());
        assert!(!dirty.load(Ordering::Acquire));
        drop(live[2].take());
        drop(live[4].take());
        assert_eq!(files.take_retired(&dirty), Some(2));
        drop(retained);
        // Retirement of 0 arrives behind the cursor; 4 was swapped into 2.
        let mut more = vec![];
        while let Some(token) = files.take_retired(&dirty) {
            more.push(token);
        }
        more.sort_unstable();
        assert_eq!(more, [0, 4]);
        let new = Arc::new(File(&dirty));
        assert!(files.record(7, &new));
        assert!(!files.record(7, &new));
        assert_eq!(files.take_retired(&dirty), None);
        // A notification from a detached mount can never retire a live token.
        dirty.store(true, Ordering::Release);
        assert_eq!(files.take_retired(&dirty), None);
        drop(new);
        let replacement = Arc::new(File(&dirty));
        assert!(!files.record(7, &replacement));
        assert_eq!(files.take_retired(&dirty), Some(7));
        assert!(files.record(7, &replacement));
        files.clear();
        assert!(!files.has_record(7));
        assert_eq!(files.take_retired(&dirty), None);
    }
}
