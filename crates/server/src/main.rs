//! Контейнерный сервис без зависимостей от оконной системы.
use std::{env, path::PathBuf};

fn main() -> Result<(), String> {
    let profile = PathBuf::from(env::var_os("ETCH_PROFILE").ok_or("set ETCH_PROFILE")?);
    etch_core::fonts::load_profile(&profile)?;
    let database = env::var("ETCH_DATABASE_URL").map_err(|_| "set ETCH_DATABASE_URL")?;
    let token = env::var("ETCH_TOKEN").map_err(|_| "set ETCH_TOKEN")?;
    let agent = env::var("ETCH_MCP_TOKEN").map_err(|_| "set ETCH_MCP_TOKEN")?;
    etch_server::serve_web(&profile, &database, &token, &agent)
}
