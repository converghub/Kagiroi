include!("publication.rs");

#[cfg(test)]
#[path = "publication/pair.rs"]
mod pair;

mod tests {
    use super::super::{Answer, Asker, Job, Store, Which};
    use super::*;

    #[test]
    fn loss_between_submissions_rebuilds_data_and_index_without_double_send() {
        let mut store = Store::new();
        store.index = Some(Index::new());
        let body = "墨".repeat(2000);
        let job = Job::Write {
            doc: Which::New("proof".into()),
            text: body.clone(),
            base: None,
        };
        store.request(Asker::Memo, job).unwrap();
        let first = store.next().unwrap();
        store.refused(super::super::Refused::Later);
        let lose = |store: &mut Store, i| {
            let Step::Write { publication } = &mut store.work.as_mut().unwrap().step else {
                panic!()
            };
            publication.payload.lose_owner(i).unwrap();
            assert!(publication.payload.read(i).is_none());
        };
        lose(&mut store, 0);
        assert_eq!(store.next().unwrap(), first);
        store.accepted();
        lose(&mut store, 3);
        assert!(store.next().is_none());
        store.answered(Answer::Saved);
        let second = store.next().unwrap();
        assert_eq!(second.content.unwrap(), body.as_bytes()[PIECE_BYTES..]);
        store.accepted();
        store.answered(Answer::Saved);
        lose(&mut store, INDEX);
        assert_eq!(store.next().unwrap().file, INDEX_FILE);
        store.accepted();
        store.answered(Answer::Saved);
        store.answered(Answer::Saved);
        assert!(matches!(
            store.take_news(),
            Some(News::Saved { version: 1, .. })
        ));
        assert!(store.take_news().is_none());
        assert!(store.idle());
    }

    fn saving() -> Store {
        let mut store = Store::new();
        store.index = Some(Index::new());
        store
            .request(
                Asker::Memo,
                Job::Write {
                    doc: Which::New("cursor".into()),
                    text: "消さない".into(),
                    base: None,
                },
            )
            .unwrap();
        store
    }

    fn cursor(store: &mut Store) -> &mut [u8; 5] {
        let Step::Write { publication } = &mut store.work.as_mut().unwrap().step else {
            panic!("expected a staged write")
        };
        publication.program.cells()
    }

    #[test]
    fn damaged_cursor_preserves_order_and_the_single_outstanding_write() {
        // Faults occur before acceptance, just after it, and while
        // waiting for the reply publishing the index itself.
        for i in 0..5 {
            for j in 0..i {
                let mut store = saving();
                let request = store.next().unwrap();
                let damage = |s: &mut Store| {
                    cursor(s)[i] ^= 0x7f;
                    cursor(s)[j] ^= 1;
                };
                damage(&mut store);
                store.refused(super::super::Refused::Later);
                assert_eq!(store.next(), Some(request));
                damage(&mut store);
                store.accepted();
                assert!(store.next().is_none());
                damage(&mut store);
                store.answered(Answer::Saved);
                assert_eq!(store.next().unwrap().file, INDEX_FILE);
                store.accepted();
                damage(&mut store);
                assert!(store.next().is_none());
                store.answered(Answer::Saved);
                assert!(matches!(
                    store.take_news(),
                    Some(News::Saved { version: 1, .. })
                ));
                assert!(store.take_news().is_none());
                assert!(store.next().is_none());
            }
        }
    }

    #[test]
    fn stale_majority_after_channel_acceptance_never_authorizes_a_retry() {
        for before in [false, true] {
            let mut store = saving();
            store.next().unwrap();
            let stale = *cursor(&mut store);
            store.accepted();
            store.answered(Answer::Saved);
            assert_eq!(store.next().unwrap().file, INDEX_FILE);
            let offered = *cursor(&mut store);
            if before {
                cursor(&mut store)[..3].copy_from_slice(&stale[..3]);
            }
            store.accepted();
            // A late repair cannot clear a latched failure. Rolling back
            // all five rows after acceptance also fails the current seal.
            *cursor(&mut store) = offered;
            assert!(store.next().is_none());
            store.answered(Answer::Saved);
            assert!(store.index().is_none());
            assert!(matches!(
                store.take_news(),
                Some(News::Failed {
                    why: Why::Damaged,
                    ..
                })
            ));
            assert!(store.next().is_none());
            assert!(store.take_news().is_none());
        }
    }

    #[test]
    fn every_size_has_one_ordered_commit_and_no_retry_after_uncertain_write() {
        use Signal::*;
        for pieces in 0..=super::super::MAX_PIECES {
            let mut program = controller(pieces).unwrap();
            assert_eq!(program.states(), 3 * (pieces + 1) + 1);
            for i in 0..=pieces {
                assert_eq!(program.advance(Event::Saved as usize), Some(Quiet));
                assert_eq!(program.advance(Event::Submit as usize), Some(Quiet));
                for _ in 0..2 {
                    assert_eq!(program.advance(Event::Poll as usize), Some(Offer(i)));
                    assert_eq!(program.advance(Event::Busy as usize), Some(Quiet));
                }
                assert_eq!(program.advance(Event::Poll as usize), Some(Offer(i)));
                assert_eq!(program.advance(Event::Submit as usize), Some(Sent));
                assert_eq!(program.advance(Event::Poll as usize), Some(Quiet));
                assert_eq!(program.advance(Event::Saved as usize), Some(Complete(i)));
            }
            for event in 0..5 {
                assert_eq!(program.advance(event), Some(Quiet));
            }
            let mut program = controller(pieces).unwrap();
            program.advance(Event::Poll as usize);
            program.advance(Event::Submit as usize);
            assert_eq!(program.advance(Event::Failed as usize), Some(Complete(0)));
            for event in 0..5 {
                assert_eq!(program.advance(event), Some(Quiet));
            }
        }
        assert!(controller(super::super::MAX_PIECES + 1).is_none());
    }

    #[test]
    fn the_same_index_can_publish_fused_paired_or_separate_content() {
        for (len, owners, parity) in [
            (0, [0, 0, 0, 0, 4], 64),
            (17, [0, 0, 0, 0, 4], 64),
            (96, [0, 0, 2, 2, 4], 64),
            (4096, [0, 1, 2, 3, 4], 1024),
        ] {
            let body: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let payload = stage_payload(u32::MAX, &body, &[0xa5; 64]).unwrap();
            assert_eq!(payload.plan().owners(), owners);
            assert_eq!(payload.plan().parity(), parity);
            assert_eq!(payload.plan().grants(INDEX), 2);
            let mut restored = Vec::new();
            for i in 0..CONTENT {
                assert_eq!(payload.plan().grants(i), 1);
                restored.extend_from_slice(payload.read(i).unwrap());
            }
            assert_eq!(restored, body);
            assert_eq!(payload.read(INDEX).unwrap(), &[0xa5; 64]);
        }
    }

    #[test]
    fn first_save_boundaries_follow_the_width_of_the_real_index() {
        // Four ordered fragments. An index can dominate a 3+1 split
        // until its first group grows beyond the index itself.
        for (len, index_len, owners, parity) in [
            (49, 46, [0, 0, 0, 0, 4], 49),
            (50, 46, [0, 0, 0, 3, 4], 46),
            (61, 46, [0, 0, 0, 3, 4], 46),
            (62, 46, [0, 0, 2, 2, 4], 46),
            (108, 47, [0, 0, 2, 2, 4], 54),
            (109, 47, [0, 1, 2, 3, 4], 47),
        ] {
            let mut store = Store::new();
            store.index = Some(Index::new());
            let job = Job::Write {
                doc: Which::New(String::from("continuity")),
                text: "a".repeat(len),
                base: None,
            };
            store.request(Asker::Memo, job).unwrap();
            let request = store.next().unwrap();
            assert_eq!(request.content.as_deref(), Some("a".repeat(len).as_bytes()));
            let Step::Write { publication } = &store.work.as_ref().unwrap().step else {
                panic!("expected a pending write")
            };
            let plan = publication.payload.plan();
            assert_eq!(plan.len_of(INDEX), index_len);
            assert_eq!(plan.owners(), owners);
            assert_eq!(plan.parity(), parity);
        }
    }

    #[test]
    fn a_different_but_parity_consistent_payload_cannot_replace_a_request() {
        for role in [0, INDEX] {
            let mut store = Store::new();
            store.index = Some(Index::new());
            let job = Job::Write {
                doc: Which::New(String::from("note")),
                text: String::from("文書"),
                base: None,
            };
            store.request(Asker::Memo, job.clone()).unwrap();
            let first = store.next().unwrap();
            assert_ne!(first.file, INDEX_FILE);
            if role == INDEX {
                store.accepted();
                store.answered(Answer::Saved);
            }
            let Step::Write { publication, .. } = &mut store.work.as_mut().unwrap().step else {
                panic!("expected a pending write")
            };
            publication.payload.patch(role, 0, &[0]).unwrap();
            assert!(store.next().is_none());
            assert!(store.idle());
            assert_eq!(store.index(), Some(&Index::new()));
            assert_eq!(
                store.take_news(),
                Some(News::Failed {
                    asker: Asker::Memo,
                    job,
                    why: Why::Damaged
                })
            );
        }
    }
}
