//! Контейнерный сервис без зависимостей от оконной системы.
use std::{env, path::PathBuf};

fn main() -> Result<(), String> {
    let profile = PathBuf::from(env::var_os("ETCH_PROFILE").ok_or("set ETCH_PROFILE")?);
    let database = env::var("ETCH_DATABASE_URL").map_err(|_| "set ETCH_DATABASE_URL")?;
    let registration = env::var("ETCH_REGISTRATION")
        .unwrap_or_else(|_| "true".into())
        .parse()
        .map_err(|_| "ETCH_REGISTRATION must be true or false")?;
    etch_server::serve_web(&profile, &database, registration)
}
