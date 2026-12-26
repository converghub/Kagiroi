#![feature(allocator_api)]
#[path = "../src/proc/pid_domain.rs"]
mod coordinates;
use coordinates::Membership;

#[test]
fn pid_numbers_retain_every_ancestor_through_sender_exit_and_refuse_siblings() {
    let initial = Membership::Initial;
    let init = initial.child(4109, Some(100)).unwrap();
    let child = init.child(4110, None).unwrap();
    let nested = child.child(4111, Some(101)).unwrap();
    let renderer = nested.child(4112, None).unwrap();
    let sibling = initial.child(4113, Some(102)).unwrap();
    let numbers = renderer.group_numbers(9999);
    assert_eq!(numbers.visible(101), 2);
    assert_eq!(numbers.visible(100), 4);
    assert_eq!(numbers.visible(102), 0);
    assert_eq!(numbers.visible(0), 4112);
    assert_eq!(child.local_tid(9999), 2);
    assert_eq!(nested.local_tid(9999), 1);
    assert_ne!(init.domain_id(), initial.domain_id());
    assert_ne!(sibling.domain_id(), nested.domain_id());
    assert_eq!(nested.init(), Some(4111));
    assert!(!child.close_if_init());
    assert!(init.close_if_init());
    assert!(renderer.closing());
    assert_eq!(renderer.child(4114, None).unwrap_err(), -abi::errno::ENOMEM);
    drop(renderer);
    assert_eq!(numbers.visible(100), 4);
}

#[test]
fn thread_keeps_its_leaders_group_across_all_ancestors_with_a_unique_tid() {
    let initial = Membership::Initial;
    let outer = initial.child(4108, Some(111)).unwrap();
    let leader = outer.child(4109, Some(112)).unwrap();
    let thread = leader.thread(4110).unwrap();
    let next = thread.thread(4111).unwrap();
    assert_eq!(thread.group_numbers(4109), leader.group_numbers(4109));
    assert_eq!(next.group_numbers(4109), leader.group_numbers(4109));
    assert_eq!(thread.task_numbers(4110).visible(0), 4110);
    assert_eq!(thread.group_numbers(4109).visible(0), 4109);
    assert_eq!(thread.local_tid(4110), 2);
    assert_eq!(next.local_tid(4111), 3);
    assert_eq!(thread.group_numbers(4109).visible(112), 1);
    assert_eq!(thread.task_numbers(4110).visible(111), 3);
    assert_eq!(thread.group_numbers(4109).visible(111), 2);
    assert!(!thread.close_if_init());
    assert!(leader.close_if_init());
    assert_eq!(thread.thread(4112).unwrap_err(), -abi::errno::ENOMEM);
}

#[test]
fn a_visible_number_cannot_choose_a_sibling_or_a_thread_in_another_group() {
    use coordinates::Recipient::{Group, Thread};
    let root = Membership::Initial.child(4101, Some(111)).unwrap();
    let leader = root.child(4102, None).unwrap();
    let thread = leader.thread(4103).unwrap();
    assert!(leader.selected(111, 4102, 4102, Group(2)));
    assert!(!thread.selected(111, 4103, 4102, Group(2)));
    assert!(thread.selected(111, 4103, 4102, Thread(3, None)));
    assert!(thread.selected(111, 4103, 4102, Thread(3, Some(2))));
    assert!(!thread.selected(111, 4103, 4102, Thread(3, Some(1))));
    assert!(!thread.selected(112, 4103, 4102, Thread(3, None)));
    assert!(!thread.selected(112, 4103, 4102, Thread(0, None)));
    assert!(!leader.selected(112, 4102, 4102, Group(0)));
    assert!(thread.selected(0, 4103, 4102, Thread(4103, Some(4102))));
    assert!(!thread.selected(111, 4103, 4102, Thread(3, Some(0))));
}
