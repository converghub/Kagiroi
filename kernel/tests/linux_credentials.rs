#[path = "../src/cap/credentials.rs"]
mod credentials;
use abi::linux_credentials::decode_setres;
use credentials::Credentials;
#[test]
fn all_real_effective_and_saved_outer_ids_must_drop_root() {
    let user = Credentials::user(1000, 1001);
    assert!(!user.holds_root_id());
    for uid in [true, false] {
        for slot in 0..3 {
            let mut candidate = user;
            let ids = if uid {
                &mut candidate.uid
            } else {
                &mut candidate.gid
            };
            match slot {
                0 => ids.real = 0,
                1 => ids.effective = 0,
                _ => ids.saved = 0,
            }
            assert!(candidate.holds_root_id());
        }
    }
}

#[test]
fn signal_access_uses_only_sender_real_or_effective_against_target_real_or_saved() {
    let mut sender = Credentials::user(1, 44);
    sender.uid.effective = 2;
    sender.uid.saved = 3;
    let mut target = Credentials::user(4, 44);
    target.uid.effective = 2;
    target.uid.saved = 3;
    assert!(!sender.may_signal(target));
    for matching in [1, 2] {
        let mut by_real = target;
        by_real.uid.real = matching;
        assert!(sender.may_signal(by_real));
        let mut by_saved = target;
        by_saved.uid.saved = matching;
        assert!(sender.may_signal(by_saved));
    }
    assert!(!Credentials::default().may_signal(target));
}

#[test]
fn dropping_every_uid_is_irreversible_and_group_authority_is_lost() {
    let mut c = Credentials::default();
    assert!(c.apply_update(false, decode_setres([1000; 3])));
    assert!(c.apply_update(true, decode_setres([1000; 3])));
    assert_eq!(c, Credentials::user(1000, 1000));
    for (which, r) in [(true, [0; 3]), (true, [1000, 0, 1000]), (false, [0; 3])] {
        assert!(!c.apply_update(which, decode_setres(r)));
        assert_eq!(c, Credentials::user(1000, 1000));
    }
}
#[test]
fn a_successful_exec_drops_an_old_saved_root_id() {
    let mut creds = Credentials::default();
    assert!(creds.apply_update(false, decode_setres([1000, 1001, 0])));
    assert!(creds.apply_update(true, decode_setres([1000, 1001, 0])));
    creds.after_exec();
    assert_eq!(creds.uid.values(), [1000, 1001, 1001]);
    assert_eq!(creds.gid.values(), [1000, 1001, 1001]);
    assert!(!creds.apply_update(true, decode_setres([0; 3])));
}
