//! Fail closed on ambiguous deep links, including when benchmarking by layer.
use std::process::Command;

#[test]
fn missing_layer_never_retargets_or_overwrites_the_last_good_document() {
    let dir = tempfile::tempdir().expect("profile");
    let last = dir.path().join("last-document");
    std::fs::write(&last, "previous").expect("remember document");
    for (args, message) in [
        (
            &["--document", "studio", "--layer", "absent"][..],
            "layer not found",
        ),
        (&["--layer", "a"], "--document"),
        (&["--page", "sample"], "--document"),
        (
            &["--document", "studio", "--page", "absent"],
            "page not found",
        ),
        (
            &["--page", "sample", "--layer", "a", "--document", "studio"],
            "select one",
        ),
        (
            &["etch://document/studio/page/sample?board-id=a"],
            "board not found",
        ),
        (
            &["etch://document/studio/page/sample?board-id=board&board-id=missing"],
            "board not found",
        ),
        (
            &["   etch://document/studio/page/not_here  "],
            "page not found",
        ),
        (
            &["etch://document/studio/page/sample?board-id=not here"],
            "board-id",
        ),
        (
            &["etch://document/studio/page/sample?board-id=board&wrong=missing"],
            "board-id",
        ),
        (
            &[
                "etch://document/studio/page/sample?board-id=board",
                "--document",
                "studio",
            ],
            "select one",
        ),
        (
            &[
                "etch://document/studio/page/sample",
                "etch://document/studio/page/sample",
            ],
            "select one",
        ),
        (
            &["--thread", "etch://document/studio/page/sample"],
            "thread",
        ),
        (&["--measure", "--measure-open"], "measurement"),
        (&["плакат.ETCH", "--document", "studio"], "select one"),
        (&["плакат.etch", "--measure-open"], "measurement"),
        (
            &[
                "плакат.penpot",
                "--thread",
                "etch://document/studio/page/sample/thread/thread",
            ],
            "select one",
        ),
        (&["плакат.penpot", "другой.etch"], "select one"),
        (&["плакат.penpot"], "cannot open"),
        (&["mcp", "плакат.etch"], "window options"),
        (&["--measure", "--document", "studio"], "--layer"),
        (
            &[
                "--measure-open",
                "--document",
                "studio",
                "--layer",
                "absent",
            ],
            "layer not found",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_etch"))
            .arg("--profile")
            .arg(dir.path())
            .args(args)
            .env_remove("ETCH_DATABASE_URL")
            .output()
            .expect("launch");
        let reason = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && reason.contains(message),
            "{args:?} {reason}"
        );
        assert_eq!(std::fs::read_to_string(&last).expect("last"), "previous");
    }
}
