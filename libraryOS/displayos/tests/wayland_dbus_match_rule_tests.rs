extern crate alloc;

#[path = "../src/runtime/tasks/wayland_runtime/dbus_match_rule.rs"]
mod dbus_match_rule;

use alloc::collections::BTreeMap;
use dbus_match_rule::{
    DbusMatchError as Error, DbusSignalMatch, dbus_add_match_rule as add,
    dbus_parse_match_rule as parse, dbus_remove_match_rule as remove,
    dbus_signal_rule_matches as matches,
};

const XFCE_WATCH: &str = "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',path='/org/freedesktop/DBus',arg0='org.xfce.SessionManager'";
const PORTAL_WATCH: &str = "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',path='/org/freedesktop/DBus',arg0='org.freedesktop.portal.Desktop'";

fn owner_changed(arg0: Option<&str>) -> DbusSignalMatch<'_> {
    DbusSignalMatch {
        msg_type: 4,
        sender: "org.freedesktop.DBus",
        interface: "org.freedesktop.DBus",
        member: "NameOwnerChanged",
        path: "/org/freedesktop/DBus",
        destination: None,
        arg0,
    }
}

#[test]
fn dbus_watch_rules_keep_distinct_targets_and_remove_reordered_xfce() {
    let xfce = parse(XFCE_WATCH).unwrap();
    let portal = parse(PORTAL_WATCH).unwrap();
    assert!(matches(
        &xfce,
        owner_changed(Some("org.xfce.SessionManager"))
    ));
    assert!(!matches(
        &xfce,
        owner_changed(Some("org.freedesktop.portal.Desktop"))
    ));
    let reordered_raw = " arg0 = 'org.xfce.SessionManager', path='/org/freedesktop/DBus', member = NameOwnerChanged, interface='org.freedesktop.DBus', sender = org.freedesktop.DBus, type=signal ";
    assert_eq!(xfce, parse(reordered_raw).unwrap());
    let mut installed = BTreeMap::new();
    add(&mut installed, 1, PORTAL_WATCH).unwrap();
    add(&mut installed, 1, XFCE_WATCH).unwrap();
    remove(&mut installed, 1, reordered_raw).unwrap();
    assert_eq!(installed.get(&1).unwrap(), &vec![portal]);
}

#[test]
fn remove_consumes_only_first_equal_subscription_and_keeps_other_rules() {
    let watch = parse(XFCE_WATCH).unwrap();
    let portal = parse(PORTAL_WATCH).unwrap();
    let mut installed = BTreeMap::new();
    add(&mut installed, 1, XFCE_WATCH).unwrap();
    add(&mut installed, 1, PORTAL_WATCH).unwrap();
    add(&mut installed, 1, XFCE_WATCH).unwrap();
    remove(&mut installed, 1, XFCE_WATCH).unwrap();
    assert_eq!(installed.get(&1).unwrap(), &vec![portal.clone(), watch]);
    remove(&mut installed, 1, XFCE_WATCH).unwrap();
    let before = installed.clone();
    assert_eq!(remove(&mut installed, 1, XFCE_WATCH), Err(Error::NotFound));
    assert_eq!(installed, before);
    assert_eq!(installed.get(&1).unwrap(), &vec![portal]);
}

#[test]
fn quote_grammar_preserves_comma_apostrophe_and_literal_backslashes() {
    for (raw, expected) in [
        (r"arg0=','", ","),
        (r"arg0='a,b',type='signal'", "a,b"),
        (r"arg0=''\'''", "'"),
        (r"arg0=\'", "'"),
        (r"arg0='\'", "\\"),
        (r"arg0=\", "\\"),
        (r"arg0='\\'", "\\\\"),
        (r"arg0=\\", "\\\\"),
        (r"arg0='a'\''b'", "a'b"),
        (r"arg0='a\b'", "a\\b"),
        ("arg0=' 日本語,値 '", " 日本語,値 "),
        ("arg0=\"value\"", "\"value\""),
    ] {
        let rule = parse(raw).unwrap_or_else(|error| panic!("{raw}: {error:?}"));
        assert_eq!(rule.arg0.as_deref(), Some(expected));
        assert!(matches(&rule, owner_changed(Some(expected))));
        assert!(!matches(&rule, owner_changed(Some("different"))));
    }
}

#[test]
fn equivalent_quote_spellings_identify_the_same_rule() {
    for (first, second) in [
        (r"arg0=''\'''", r"arg0=\'"),
        (r"arg0='\'", r"arg0=\"),
        (r"arg0='\\'", r"arg0=\\"),
        ("arg0='Foo',type='signal'", "type=signal, arg0=Foo"),
    ] {
        assert_eq!(parse(first), parse(second));
    }
}

#[test]
fn empty_argument_is_a_constraint_and_not_an_omitted_key() {
    let empty = parse("arg0=''").unwrap();
    let wildcard = parse("").unwrap();
    assert_eq!(empty, parse("arg0=").unwrap());
    assert_ne!(empty, wildcard);
    assert!(matches(&empty, owner_changed(Some(""))));
    assert!(!matches(&empty, owner_changed(None)));
    assert!(!matches(&empty, owner_changed(Some("nonempty"))));
    assert!(matches(&wildcard, owner_changed(None)));
    let mut installed = BTreeMap::new();
    add(&mut installed, 1, "arg0=''").unwrap();
    assert_eq!(remove(&mut installed, 1, ""), Err(Error::NotFound));
    remove(&mut installed, 1, "arg0=''").unwrap();
    assert!(installed.is_empty());
}

#[test]
fn supported_message_types_and_names_are_validated() {
    for (kind, value) in [
        ("method_call", 1),
        ("method_return", 2),
        ("error", 3),
        ("signal", 4),
    ] {
        assert_eq!(
            parse(&format!("type='{kind}'")).unwrap().msg_type,
            Some(value)
        );
    }
    for raw in [
        "sender=':1.27'",
        "sender='org.example.App-1'",
        "interface='org.example.Interface1'",
        "member='_Ready1'",
        "path='/'",
        "path='/a/123/_b'",
        "destination=':1.27'",
    ] {
        assert!(parse(raw).is_ok(), "{raw}");
    }
    for raw in [
        "type='unknown'",
        "type=''",
        "sender=''",
        "sender='no_dot'",
        "sender='1org.example'",
        "interface='org.example-hyphen'",
        "interface='org.1Bad'",
        "member='1Bad'",
        "member='Bad.Name'",
        "path=''",
        "path='relative'",
        "path='/a/'",
        "path='/a//b'",
        "path='/a-b'",
        "destination='org.example.App'",
        "destination=':single'",
        "member='é'",
    ] {
        assert_eq!(parse(raw), Err(Error::InvalidValue), "{raw}");
    }
    assert_eq!(
        parse(&format!("member='{}'", "x".repeat(256))),
        Err(Error::InvalidValue)
    );
    assert_eq!(
        parse(&format!("sender=':{}'", format!("x.{}", "x".repeat(253)))),
        Err(Error::InvalidValue)
    );
}

#[test]
fn unsupported_keys_cannot_install_or_equal_a_broader_subscription() {
    for raw in [
        "unknown='x'",
        "arg1='x'",
        "arg0path='/a'",
        "path_namespace='/a'",
        "eavesdrop='true'",
        "type='signal',unknown='a'",
        "type='signal',unknown='b'",
    ] {
        assert_eq!(parse(raw), Err(Error::UnsupportedKey), "{raw}");
    }
}

#[test]
fn malformed_or_duplicate_pairs_are_rejected_without_silent_overwrite() {
    for raw in [
        ",",
        "type='signal',",
        ",type=signal",
        "type='signal',,arg0=x",
        "type",
        "=signal",
        "arg0='unterminated",
        "arg0='x'\0",
    ] {
        assert_eq!(parse(raw), Err(Error::Syntax), "{raw:?}");
    }
    for raw in [
        "type=signal,type=signal",
        "sender='org.example.App',sender=':1.2'",
        "arg0='',arg0='x'",
        "path='/',path='/a'",
        "interface='org.example.App',interface='org.example.App'",
        "member='Foo',member='Bar'",
        "destination=':1.2',destination=':1.3'",
    ] {
        assert_eq!(parse(raw), Err(Error::DuplicateKey), "{raw}");
    }
}

#[test]
fn typed_errors_select_real_dbus_reply_names() {
    assert_eq!(
        Error::NotFound.name(),
        "org.freedesktop.DBus.Error.MatchRuleNotFound"
    );
    for error in [
        Error::Syntax,
        Error::UnsupportedKey,
        Error::DuplicateKey,
        Error::InvalidValue,
    ] {
        assert_eq!(error.name(), "org.freedesktop.DBus.Error.MatchRuleInvalid");
        assert!(!error.detail().is_empty());
    }
}

#[test]
fn rejected_rules_leave_all_installed_subscriptions_unchanged() {
    let mut installed = BTreeMap::new();
    add(&mut installed, 1, XFCE_WATCH).unwrap();
    add(&mut installed, 2, PORTAL_WATCH).unwrap();
    let before = installed.clone();
    for (raw, expected) in [
        ("arg0='unterminated", Error::Syntax),
        ("arg0='',arg0='x'", Error::DuplicateKey),
        ("type=unknown", Error::InvalidValue),
        ("unknown=x", Error::UnsupportedKey),
    ] {
        for owner in [1, 3] {
            assert_eq!(add(&mut installed, owner, raw), Err(expected));
            assert_eq!(installed, before);
            assert_eq!(remove(&mut installed, owner, raw), Err(expected));
            assert_eq!(installed, before);
        }
    }
}

#[test]
fn removal_is_connection_local_and_retires_the_empty_entry() {
    let mut installed = BTreeMap::new();
    add(&mut installed, 1, XFCE_WATCH).unwrap();
    add(&mut installed, 2, XFCE_WATCH).unwrap();
    let before = installed.clone();
    assert_eq!(remove(&mut installed, 3, XFCE_WATCH), Err(Error::NotFound));
    assert_eq!(installed, before);
    remove(&mut installed, 1, XFCE_WATCH).unwrap();
    assert!(!installed.contains_key(&1));
    assert_eq!(installed.get(&2), before.get(&2));
}
