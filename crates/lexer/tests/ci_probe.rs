//! Temporary: checks that CI reports and annotates a failing test.

#[test]
fn ci_probe_fails() {
    assert_eq!(1 + 1, 3, "deliberate failure");
}
