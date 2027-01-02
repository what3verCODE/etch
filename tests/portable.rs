//! Move just one document between occupied profiles without copying account data.
#[path = "support/profile.rs"]
mod profile;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn etch(directory: &Path, profile: &str, options: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etch"))
        .env_remove("ETCH_DATABASE_URL")
        .current_dir(directory)
        .arg("--profile")
        .arg(directory.join(profile))
        .args(options)
        .output()
        .expect("etch CLI")
}

fn succeeded(output: &Output) -> Vec<Value> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone())
        .expect("stdout")
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON"))
        .collect()
}

#[test]
fn saved_layer_presets_export_both_the_page_and_an_explicit_selection_from_a_portable_copy() {
    use etch_core::edit::Operation;
    let changes: Vec<Operation> = serde_json::from_value(serde_json::json!([
        {"op":"set","id":"a","fields":{"exports":[
            {"format":"png","size":{"width":128},"suffix":"-small"},
            {"format":"jpeg","quality":80}
        ]}},
        {"op":"set","id":"b","fields":{"exports":[{"format":"svg"}]}}
    ]))
    .expect("preset edits");
    let doc = profile::studio().apply(&changes).expect("edited").document;
    let dir = tempfile::tempdir().expect("folder");
    let path = dir.path();
    etch_exchange::portable::save(&doc, &path.join("prepared.etch")).expect("save");
    let output = succeeded(&etch(
        path,
        "destination",
        &["import", "prepared.etch", "--apply"],
    ));
    let id = output[1]["document"].as_str().expect("new ID");
    let run = |file: &str, flags: &[&str]| {
        let mut options = vec![
            "export",
            file,
            "--document",
            id,
            "--page",
            "sample",
            "--presets",
        ];
        options.extend_from_slice(flags);
        etch(path, "destination", &options)
    };
    let archive = |file: &str, flags: &[&str]| {
        let result = run(file, flags);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let bytes = fs::read(path.join(file)).expect("read ZIP");
        assert!(bytes.starts_with(b"PK\x03\x04"));
        bytes
    };
    let contains =
        |data: &[u8], name: &str| data.windows(name.len()).any(|part| part == name.as_bytes());
    let all = archive("all.zip", &[]);
    for name in ["a-small.png", "a.jpg", "b.svg"] {
        assert!(contains(&all, name), "{name}");
    }
    let selected = archive("one.zip", &["--layer", "b"]);
    assert!(contains(&selected, "b.svg"));
    assert!(!contains(&selected, "a-small.png") && !contains(&selected, "a.jpg"));
    assert!(!run("all.zip", &["--layer", "b"]).status.success());
    assert_eq!(fs::read(path.join("all.zip")).expect("preserved"), all);
    for flags in [
        &["--width", "120"][..],
        &["--height", "120"],
        &["--scale", "1"],
        &["--quality", "90"],
        &["--suffix", "-a"],
        &["--format", "svg"],
        &["--multipage"],
        &["--layer", "board"],
    ] {
        let attempt = run("invalid.zip", flags);
        assert!(!attempt.status.success(), "{flags:?}");
        assert!(!path.join("invalid.zip").exists());
    }
    assert!(!run("wrong.png", &[]).status.success());
    assert!(!path.join("wrong.png").exists());
    let help = etch(path, "destination", &["--help"]);
    assert!(String::from_utf8_lossy(&help.stdout).contains("--presets"));
}

#[test]
fn an_external_library_becomes_local_only_after_explicit_confirmation() {
    use etch_core::{
        component::{Component, Definition},
        document::{Bounds, Document, Kind, Layer, Page},
        library::{self, Mode},
    };
    use std::sync::Arc;
    let mut assets = Page::new("source", "Assets");
    let mut main = Layer::new(
        "main",
        "Card",
        Kind::Board { children: vec![] },
        Bounds::new(0., 0., 160., 80.),
        "#223344",
    );
    main.component = Component::Main(Box::new(Definition {
        id: "card".into(),
        ..Definition::default()
    }));
    assets.layers.push(Arc::new(main));
    // The target profile already has an unrelated local document named "studio".
    let remote = Document::new("studio", "Remote library", vec![assets]);
    let consumer = Document::new("consumer", "Uses cards", vec![Page::new("page", "Work")]);
    let linked = library::sync(&consumer, &remote, 2, Mode::Link)
        .expect("sync")
        .document;
    let dir = tempfile::tempdir().expect("folder");
    let path = dir.path();
    etch_exchange::portable::save(&linked, &path.join("linked.etch")).expect("save");
    let refused = etch(path, "destination", &["import", "linked.etch", "--apply"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--accept-losses"));
    assert!(!path.join("destination").exists());
    profile::prepare(&path.join("destination"));
    let saved = succeeded(&etch(
        path,
        "destination",
        &["import", "linked.etch", "--apply", "--accept-losses"],
    ));
    assert_eq!(saved[0]["issues"].as_array().expect("report").len(), 1);
    let id = saved[1]["document"].as_str().expect("new ID");
    let exported = succeeded(&etch(
        path,
        "destination",
        &["export", "local.etch", "--document", id],
    ));
    assert_eq!(exported[0]["issues"], serde_json::json!([]));
    let bytes = fs::read(path.join("local.etch")).expect("local");
    let copy = etch_exchange::portable::read(bytes.as_slice()).expect("read");
    assert_eq!(copy.document.pages.len(), 2);
    assert!(library::linked(&copy.document).next().is_none());
    let main = copy.document.pages[1].layers[0]
        .component
        .definition()
        .expect("local component");
    assert!(main.library.is_none());
}

#[test]
fn a_new_copy_of_every_page_opens_alongside_existing_documents() {
    let dir = tempfile::tempdir().expect("sandbox");
    let path = dir.path();
    for profile in ["from", "to"] {
        profile::prepare(&path.join(profile));
    }
    let export = |profile, file, id| etch(path, profile, &["export", file, "--document", id]);
    let read = |file: &str| -> Value {
        serde_json::from_slice(&fs::read(path.join(file)).expect("saved")).expect("format")
    };
    let report = succeeded(&export("from", "Studio.ETCH", "studio"));
    assert!(report[0]["pages"].as_u64().expect("pages") >= 2);
    let source = read("Studio.ETCH");
    assert_eq!(source["type"], "etch/document");
    assert_eq!(source["version"], 1);
    assert_eq!(source["document"]["id"], "studio");
    assert!(!export("from", "Studio.ETCH", "studio").status.success());
    assert_eq!(read("Studio.ETCH"), source);
    let inspect = succeeded(&etch(path, "preview", &["import", "Studio.ETCH"]));
    assert_eq!(inspect.len(), 1);
    assert_eq!(inspect[0]["pages"], report[0]["pages"]);
    assert!(!path.join("preview").exists());

    succeeded(&export("to", "first.etch", "studio"));
    let create = || succeeded(&etch(path, "to", &["import", "Studio.ETCH", "--apply"]));
    let created = create();
    let id = created[1]["document"].as_str().expect("id");
    assert_ne!(id, "studio");
    assert_ne!(create()[1]["document"], id);
    succeeded(&export("to", "copy.etch", id));
    let mut copy = read("copy.etch");
    assert_eq!(copy["document"]["id"], id);
    copy["document"]["id"] = serde_json::json!("studio");
    assert_eq!(copy, source);
    succeeded(&export("to", "unchanged.etch", "studio"));
    assert_eq!(read("first.etch"), read("unchanged.etch"));
    for flags in [
        &[
            "--role",
            "spectator",
            "export",
            "blocked.etch",
            "--document",
            "studio",
        ][..],
        &[
            "export",
            "blocked.etch",
            "--document",
            "studio",
            "--page",
            "sample",
        ],
        &["import", "Studio.ETCH", "--file", "studio"],
    ] {
        assert!(!etch(path, "from", flags).status.success(), "{flags:?}");
        assert!(!path.join("blocked.etch").exists());
    }
}
