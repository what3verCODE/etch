//! Check the workspace as a whole, independently of any application crate.
use std::{path::Path, process::Command};

const MEMBERS: [&str; 11] = [
    "etch",
    "etch-client",
    "etch-core",
    "etch-desktop",
    "etch-editor",
    "etch-exchange",
    "etch-mcp",
    "etch-server",
    "etch-ui",
    "etch-web",
    "xtask",
];

fn renders(package: &str) -> bool {
    matches!(
        package,
        "etch-desktop" | "etch-editor" | "etch-ui" | "etch-web"
    )
}

fn output(program: &str, args: &[&str]) -> String {
    let result = Command::new(program)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(args)
        .output()
        .expect("run workspace check");
    assert!(
        result.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).expect("workspace paths and package names must be UTF-8")
}

#[test]
fn direct_dependencies_respect_crate_ownership() {
    // Includes build, dev, renamed and target-specific dependencies.
    let metadata = output(
        env!("CARGO"),
        &["metadata", "--locked", "--format-version=1", "--no-deps"],
    );
    let graph: serde_json::Value = serde_json::from_str(&metadata).expect("Cargo metadata");
    let mut members = Vec::new();
    for package in graph["packages"].as_array().expect("workspace packages") {
        let name = package["name"].as_str().expect("package name");
        members.push(name);
        for dep in package["dependencies"].as_array().expect("dependencies") {
            let other = dep["name"].as_str().expect("dependency name");
            if MEMBERS.contains(&other) {
                assert!(
                    matches!(
                        (name, other),
                        (
                            "etch",
                            "etch-core"
                                | "etch-client"
                                | "etch-server"
                                | "etch-desktop"
                                | "etch-exchange"
                                | "etch-mcp"
                        ) | (
                            "etch-desktop" | "etch-web",
                            "etch-client" | "etch-core" | "etch-editor" | "etch-ui"
                        ) | (
                            "etch-editor",
                            "etch-core" | "etch-client" | "etch-exchange" | "etch-ui"
                        ) | (
                            "etch-server" | "etch-mcp",
                            "etch-core" | "etch-client" | "etch-exchange"
                        ) | ("etch-server", "etch-mcp")
                            | ("etch-client" | "etch-exchange", "etch-core")
                    ),
                    "Forbidden dependency {name} -> {other}"
                );
            }
            if !renders(name) {
                assert!(!is_ui(other), "Keep {other} out of {name}");
            }
            if name != "etch-server" {
                assert!(!is_storage(other), "Keep {other} out of {name}");
            }
        }
    }
    members.sort_unstable();
    assert_eq!(
        members, MEMBERS,
        "Define boundaries for each workspace member"
    );
}

fn is_ui(name: &str) -> bool {
    name.starts_with("gpui") || matches!(name, "eframe" | "egui" | "wgpu" | "winit")
}

fn is_storage(name: &str) -> bool {
    matches!(
        name,
        "rusqlite" | "libsqlite3-sys" | "postgres" | "tokio-postgres"
    )
}

#[test]
fn production_dependencies_stay_in_their_process() {
    for package in MEMBERS {
        let tree = output(
            env!("CARGO"),
            &[
                "tree", "--locked", "--target", "all", "--edges", "normal", "--prefix", "none",
                "--format", "{p}", "-p", package,
            ],
        );
        for name in tree
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            if name == package {
                continue;
            }
            assert!(
                !matches!(name, "xtask" | "portable-pty" | "process-wrap"),
                "{package} depends on {name}"
            );
            if !matches!(package, "etch" | "etch-server") {
                assert_ne!(name, "etch-server", "{package} embeds the backend");
                assert!(!is_storage(name), "{package} depends on {name}");
            }
            if package != "etch" && !renders(package) {
                assert!(!is_ui(name), "{package} depends on {name}");
            }
        }
    }
}

#[test]
fn unit_tests_live_with_their_implementation() {
    let files = output(
        "git",
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            ":(glob)src/**/*.rs",
            ":(glob)crates/*/src/**/*.rs",
            ":(glob)tooling/xtask/src/**/*.rs",
        ],
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for path in files.split_terminator('\0') {
        if !root.join(path).is_file() {
            continue; // Tracked file removed in the working tree.
        }
        let name = path.rsplit('/').next().expect("source filename");
        assert_ne!(
            name, "mod.rs",
            "{path} - use name.rs instead of name/mod.rs"
        );
        assert!(
            !path.contains("/tests/") && name != "tests.rs" && !name.ends_with("_tests.rs"),
            "{path} - keep unit tests in the implementation file"
        );
    }
}
