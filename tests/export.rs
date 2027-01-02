//! Export the starter document through the real launcher in an isolated profile.
#[path = "support/profile.rs"]
mod profile;
use std::{fs, process::Command};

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
    for (name, flags) in [
        ("unsupported.gif", &[][..]),
        ("unsupported.zip", &["--format", "gif"]),
    ] {
        let rejected = run(name, flags);
        assert!(!rejected.status.success());
        assert!(!dir.path().join(name).exists());
    }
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
