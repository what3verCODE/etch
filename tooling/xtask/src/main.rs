use std::{env, error::Error, fs, path::Path, process::Command};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "mutants" => mutants(),
        _ => Err("expected: mutants".into()),
    }
}

fn mutants() -> Result<(), Box<dyn Error>> {
    let package = env::var("MUTANTS_PACKAGE")?;
    let file = env::var("MUTANTS_FILE").unwrap_or_default();
    let list = env::var("MUTANTS_LIST")
        .unwrap_or_else(|_| "false".into())
        .parse::<bool>()?;
    let valid_name = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    };
    let prefix = match package.as_str() {
        "etch" => "src/",
        "etch-client" => "crates/client/src/",
        "etch-editor" => "crates/editor/src/",
        "etch-mcp" => "crates/mcp/src/",
        "etch-ui" => "crates/ui/src/",
        "etch-web" => "crates/web/src/",
        "etch-core" => "crates/core/src/",
        "etch-desktop" => "crates/desktop/src/",
        "etch-exchange" => "crates/exchange/src/",
        "etch-server" => "crates/server/src/",
        _ => return Err("PACKAGE must name an Etch package".into()),
    };
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args([
        "mutants",
        "--gitignore",
        "true",
        "--no-shuffle",
        "-o",
        "target/mutations",
        "-p",
        &package,
    ]);
    if !file.is_empty() {
        // cargo-mutants accepts globs. Select exactly the requested source file.
        let source = file
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(".rs"));
        if !source.is_some_and(|s| s.split('/').all(valid_name)) || !Path::new(&file).is_file() {
            return Err(format!("FILE must name an existing .rs file under {prefix}").into());
        }
        cargo.args(["--file", &file]);
    }
    if list {
        cargo.arg("--list");
    }
    let status = cargo.args(["--", "--locked"]).status()?;
    if !status.success() {
        return Err(format!("cargo mutants failed with {status}").into());
    }
    if !list {
        // cargo-mutants can succeed even when every selected mutation fails to build.
        let report = fs::read("target/mutations/mutants.out/outcomes.json")?;
        let results: serde_json::Value = serde_json::from_slice(&report)?;
        let total = results["total_mutants"]
            .as_u64()
            .ok_or("missing total_mutants")?;
        if total <= results["unviable"].as_u64().ok_or("missing unviable")? {
            return Err(
                "No selected mutation could be tested. Check target/mutations/mutants.out.".into(),
            );
        }
    }
    Ok(())
}
