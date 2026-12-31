//! Drive the SVG import and export commands with an isolated, disposable profile.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etch"))
        .env_remove("ETCH_DATABASE_URL")
        .current_dir(dir)
        .arg("--profile")
        .arg(dir.join("profile"))
        .args(args)
        .output()
        .expect("run etch")
}

fn lines(output: &Output) -> Vec<Value> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone())
        .expect("utf8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("json output"))
        .collect()
}

#[test]
fn unsupported_svg_content_requires_an_explicit_choice_before_writing() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path();
    let source = r#"<svg viewBox="0 0 64 32">
        <rect width="8" height="8" filter="url(#custom)"/>
        <image width="10" height="10" href="file:///not-an-import.png"/>
        <script>throw 1</script>
    </svg>"#;
    fs::write(path.join("loss.svg"), source).expect("fixture");
    let preview = lines(&run(path, &["import", "loss.svg"]));
    assert!(preview[0]["issues"].as_array().expect("issues").len() >= 3);
    assert_eq!(preview[0]["images"], 0);
    let denied = run(path, &["import", "loss.svg", "--apply"]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("--accept-losses"));
    let invalid = run(path, &["import", "loss.svg", "--file", "fileid"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("--file"));
    assert!(!path.join("profile").exists());
    let saved = lines(&run(
        path,
        &["import", "loss.svg", "--apply", "--accept-losses"],
    ));
    assert_eq!(saved.len(), 2);
    assert!(saved[1]["document"].is_string());
}

#[test]
fn svg_preview_is_read_only_and_applying_it_creates_reexportable_layers() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path();
    let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" viewBox="10 20 60 40">
      <g transform="translate(10 20)" fill="#1466de">
        <rect x="10" y="5" width="20" height="10"/>
        <circle cx="45" cy="30" r="5"/>
      </g>
    </svg>"##;
    fs::write(path.join("Badge.SVG"), source).expect("fixture");
    let preview = lines(&run(path, &["import", "Badge.SVG"]));
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0]["name"], "Badge");
    assert_eq!(preview[0]["layers"], 4);
    assert_eq!(preview[0]["images"], 0);
    assert_eq!(preview[0]["issues"], serde_json::json!([]));
    assert!(!path.join("profile").exists());

    let saved = lines(&run(path, &["import", "Badge.SVG", "--apply"]));
    assert_eq!(saved.len(), 2);
    let doc = saved[1]["document"].as_str().expect("document ID");
    let page = saved[0]["page"].as_str().expect("page ID");
    let board = saved[0]["root"].as_str().expect("board ID");
    let out = run(
        path,
        &[
            "export",
            "badge.png",
            "--document",
            doc,
            "--page",
            page,
            "--layer",
            board,
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let image = resvg::tiny_skia::Pixmap::load_png(path.join("badge.png")).expect("png");
    assert_eq!((image.width(), image.height()), (120, 80));
    assert_eq!(image.pixel(1, 1).expect("negative space").alpha(), 0);
    let pixel = image.pixel(22, 12).expect("rectangle");
    assert_eq!(
        [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()],
        [20, 102, 222, 255]
    );
    assert_eq!(image.pixel(90, 60).expect("circle").blue(), 222);
    assert_eq!(
        fs::read_to_string(path.join("Badge.SVG")).expect("source"),
        source
    );
}
