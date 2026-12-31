//! A missing diagnostic fails compilation via `unfulfilled_lint_expectations`.
#![cfg(dylint_lib = "etch_lints")]
#![deny(unknown_lints, unfulfilled_lint_expectations)]

#[test]
fn editor_cannot_launch_processes() {
    #[expect(
        etch_process_ownership,
        reason = "check the process ownership diagnostic"
    )]
    let _result = std::process::Command::new("unused").status();
}
