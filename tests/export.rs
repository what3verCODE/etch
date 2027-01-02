//! Export the starter document through the real launcher in an isolated profile.
#[path = "support/profile.rs"]
mod profile;
use std::{fs, process::Command};

#[test]
fn multipage_pdf_exports_each_top_level_board_without_overwriting_earlier_results() {
    let dir = tempfile::tempdir().expect("folder");
    profile::prepare(&dir.path().join("profile"));
    let run = |file: &str, flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_etch"))
            .env_remove("ETCH_DATABASE_URL")
            .arg("--profile")
            .arg(dir.path().join("profile"))
            .arg("export")
            .arg(dir.path().join(file))
            .args(["--document", "studio", "--page", "posters", "--multipage"])
            .args(flags)
            .output()
            .expect("export")
    };
    let written = run("all.pdf", &["--width", "205", "--height", "333"]);
    assert!(
        written.status.success(),
        "{}",
        String::from_utf8_lossy(&written.stderr)
    );
    let bytes = fs::read(dir.path().join("all.pdf")).expect("read");
    let info = String::from_utf8_lossy(&bytes);
    assert!(info.starts_with("%PDF-"));
    assert!(info.contains("/Count 2"));
    assert_eq!(info.matches("/MediaBox [0 0 205 333]").count(), 2);
    assert!(info.contains("/Subtype /Form"));
    assert!(info.contains("/FontFile"));
    assert!(!run("all.pdf", &[]).status.success());
    assert_eq!(
        fs::read(dir.path().join("all.pdf")).expect("original"),
        bytes
    );
    let single = run("one.pdf", &["--layer", "event"]);
    assert!(
        single.status.success(),
        "{}",
        String::from_utf8_lossy(&single.stderr)
    );
    let one = fs::read(dir.path().join("one.pdf")).expect("one board");
    assert_eq!(
        String::from_utf8_lossy(&one).matches("/MediaBox").count(),
        1
    );
    for (name, args) in [
        ("other.png", &[][..]),
        ("wrong.pdf", &["--layer", "event", "--layer", "cover"]),
        ("repeated.pdf", &["--layer", "event", "--layer", "event"]),
        ("wrong.zip", &["--layer", "event", "--format", "pdf"]),
    ] {
        assert!(!run(name, args).status.success(), "{name}");
        assert!(!dir.path().join(name).exists());
    }
}

#[test]
fn repeatable_layer_option_exports_one_selection_or_a_zip_of_sized_assets() {
    let dir = tempfile::tempdir().expect("directory");
    profile::prepare(&dir.path().join("profile"));
    let run = |file: &str, flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_etch"))
            .env_remove("ETCH_DATABASE_URL")
            .arg("--profile")
            .arg(dir.path().join("profile"))
            .args(["--role", "viewer", "export"])
            .arg(dir.path().join(file))
            .args([
                "--document",
                "studio",
                "--page",
                "sample",
                "--layer",
                "a",
                "--layer",
                "b",
            ])
            .args(flags)
            .output()
            .expect("run export")
    };
    let result = run("both.png", &["--width", "240"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let png = resvg::tiny_skia::Pixmap::load_png(dir.path().join("both.png")).expect("png");
    assert_eq!((png.width(), png.height()), (240, 90));
    assert_eq!(png.pixel(120, 45).expect("gap").alpha(), 0);
    let result = run(
        "assets.zip",
        &[
            "--format",
            "jpg",
            "--width",
            "45",
            "--height",
            "30",
            "--quality",
            "75",
            "--suffix",
            "-small",
        ],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(dir.path().join("assets.zip")).expect("read zip");
    for name in ["a-small.jpg", "b-small.jpg"] {
        assert!(
            bytes
                .windows(name.len())
                .any(|part| part == name.as_bytes())
        );
    }
    for (flags, reason) in [
        (
            &["--width", "80", "--scale", "2"][..],
            "--scale or pixel dimensions",
        ),
        (&["--quality", "50"], "JPEG and WebP"),
        (&["--quality", "101"], "1 to 100"),
        (&["--width", "0"], "1 to 8192"),
        (&["--height", "8193"], "1 to 8192"),
        (&["--suffix", "-small"], "ZIP archive"),
        (&["--format", "svg"], "ZIP archive"),
        (&["--scale", "NaN"], "finite scale"),
    ] {
        let failed = run("bad.png", flags);
        assert!(!failed.status.success(), "{flags:?}");
        let error = String::from_utf8_lossy(&failed.stderr);
        assert!(error.contains(reason), "{flags:?} reported {error}");
        assert!(!dir.path().join("bad.png").exists());
    }
}
