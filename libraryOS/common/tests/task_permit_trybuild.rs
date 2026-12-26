#[test]
fn task_permit_ui() {
    let t = trybuild::TestCases::new();
    t.pass("tests/trybuild/task_permit/pass_runner.rs");
    t.compile_fail("tests/trybuild/task_permit/compile_fail_*.rs");
}
