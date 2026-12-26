#[path = "../../linux_compat_guest_app/src/diagnostic.rs"]
mod guest_failure_diagnostic;

#[test]
fn resident_terminal_detail_preserves_the_error_and_optional_image_phase() {
    let failed_call = (3u64 << 32) | u64::from((-7i32) as u32);
    let reported = guest_failure_diagnostic::format_terminal_detail(
        10,
        -22,
        (-1, failed_call),
        Some((2, 4, -7, 13)),
    )
    .unwrap();
    assert_eq!(
        reported.as_bytes(),
        b"LCQ2 a -22 2 4 -7 13 ack=-1 failed_call=3 errno=-7\n"
    );
    let absent = guest_failure_diagnostic::format_terminal_detail(0, 0, (0, 0), None).unwrap();
    assert_eq!(
        absent.as_bytes(),
        b"LCQ2 0 0 ff ff 0 0 ack=0 failed_call=0 errno=0\n"
    );
}

#[test]
fn resident_failure_line_preserves_all_retained_numeric_fields_as_diagnostic_only() {
    let line = guest_failure_diagnostic::format_failure(-22, [2, u64::MAX - 21, 0, 0x300000004, 7])
        .unwrap();
    assert_eq!(
        core::str::from_utf8(line.as_bytes()).unwrap(),
        "[LINUX_COMPAT_GUEST] failure_diagnostic error=-22 phase=0x2 waitset=0xffffffffffffffea reserved=0x0 event=0x300000004 sequence=0x7 role=diagnostic_fallback acceptance_eligible=0 release_proof=0\n"
    );
}

#[test]
fn resident_failure_line_never_exports_reserved_private_slot() {
    let line =
        guest_failure_diagnostic::format_failure(-5, [1, 0, 0xabcdef0123456789, 2, 3]).unwrap();
    let text = core::str::from_utf8(line.as_bytes()).unwrap();
    assert!(text.contains("reserved=0x0"));
    assert!(!text.contains("abcdef0123456789"));
}
