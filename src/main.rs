mod files;
mod open;
mod team;

use etch_core::protocol::{Actor, ThreadLink};
use std::{env, ffi::OsString, path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Etch: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut profile = env::var_os("ETCH_PROFILE").map(PathBuf::from);
    let mut role = None;
    let mut mode = "";
    let mut open = open::Open::default();
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--version" | "-V") => {
                println!("Etch {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--help" | "-h") => {
                println!("{}\n{}", files::HELP, team::HELP);
                return Ok(());
            }
            Some("--profile") => {
                profile = Some(PathBuf::from(
                    args.next().ok_or("missing profile directory")?,
                ));
            }
            Some("--role") => role = Some(parse_role(args.next().as_deref())?),
            Some("--benchmark") => open.benchmark = true,
            Some("--document") if open.document.is_none() => open.document = Some(id(args.next())?),
            Some("--page") if open.page.is_none() => open.page = Some(id(args.next())?),
            Some("--layer") if open.layer.is_none() => open.layer = Some(id(args.next())?),
            Some("--thread") if open.link.is_none() => {
                let address = args.next().ok_or("expected an Etch discussion link")?;
                open.link = Some(open::Link::Thread(
                    address
                        .to_str()
                        .ok_or("invalid link")?
                        .parse::<ThreadLink>()?,
                ));
            }
            Some(link) if link.trim_start().starts_with("etch://") => {
                if open.link.is_some() {
                    return Err("select one link".into());
                }
                open.link = Some(link.trim().parse()?);
            }
            _ if is_design_file(&arg) => {
                if open.file.replace(PathBuf::from(arg)).is_some() {
                    return Err("select one file to open".into());
                }
            }
            Some("mcp") if mode.is_empty() && open.is_empty() => mode = "mcp",
            Some("serve") if mode.is_empty() && open.is_empty() => mode = "serve",
            Some(cmd @ ("host" | "join" | "team" | "backup" | "restore"))
                if mode.is_empty() && open.is_empty() && role.is_none() =>
            {
                return team::run(cmd, args, profile_dir(profile)?);
            }
            Some(cmd @ ("import" | "export")) if mode.is_empty() && open.is_empty() => {
                let dir = profile_dir(profile)?;
                etch_exchange::fonts::load_profile(&dir)?;
                return files::run(cmd, args, dir, role.unwrap_or(Actor::Designer));
            }
            _ => return Err("unknown option, see --help".into()),
        }
    }
    let profile = profile_dir(profile)?;
    if mode.is_empty()
        && let Ok(url) = env::var("ETCH_URL")
    {
        if role.is_some() {
            return Err("роль задаёт удалённый сервис".into());
        }
        let Some(service) = etch_desktop::login(&url)? else {
            return Ok(());
        };
        let result = etch_client::Client::remote(service.clone()).and_then(|client| {
            client.load_fonts()?;
            open.launch(profile, client)
        });
        if let Err(why) = service.logout() {
            eprintln!("Etch: {why}");
        }
        return result;
    }
    etch_exchange::fonts::load_profile(&profile)?;
    if !mode.is_empty() && !open.is_empty() {
        return Err("window options cannot be used with mcp or serve".into());
    }
    match mode {
        "serve" => etch_server::serve(&profile, database()?.as_deref()),
        "mcp" => etch_mcp::run(etch_server::connect(profile, role.unwrap_or(Actor::Agent))?),
        _ => open.launch(
            profile.clone(),
            etch_server::connect(profile, role.unwrap_or(Actor::Designer))?,
        ),
    }
}

fn is_design_file(value: &std::ffi::OsStr) -> bool {
    !value.as_encoded_bytes().starts_with(b"-")
        && std::path::Path::new(value).extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("etch") || ext.eq_ignore_ascii_case("penpot")
        })
}

fn database() -> Result<Option<String>, String> {
    env::var_os("ETCH_DATABASE_URL")
        .map(OsString::into_string)
        .transpose()
        .map_err(|_| "invalid ETCH_DATABASE_URL encoding".into())
}

fn profile_dir(profile: Option<PathBuf>) -> Result<PathBuf, String> {
    profile
        .or_else(|| dirs::data_local_dir().map(|dir| dir.join("Etch")))
        .ok_or_else(|| "specify --profile DIR".into())
}

fn id(value: Option<OsString>) -> Result<String, String> {
    value
        .ok_or("expected an ID")?
        .into_string()
        .map_err(|_| "invalid ID".into())
}

fn parse_role(value: Option<&std::ffi::OsStr>) -> Result<Actor, String> {
    match value.and_then(std::ffi::OsStr::to_str) {
        Some("designer") => Ok(Actor::Designer),
        Some("agent") => Ok(Actor::Agent),
        Some("commenter") => Ok(Actor::Commenter),
        Some("viewer") => Ok(Actor::Viewer),
        Some("spectator") => Ok(Actor::Spectator),
        _ => Err("expected designer, agent, commenter, viewer or spectator".into()),
    }
}
