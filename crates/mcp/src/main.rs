//! Отдельный stdio-процесс без доступа к профилю и базе.
use etch_client::{Client, Remote};
use std::env;

fn main() -> Result<(), String> {
    let url = env::var("ETCH_URL").map_err(|_| "set ETCH_URL")?;
    let token = env::var("ETCH_MCP_TOKEN").map_err(|_| "set ETCH_MCP_TOKEN")?;
    let mut client = Client::remote(Remote::new(&url, token)?)?;
    if client.identity()?.role != etch_core::protocol::Actor::Agent {
        return Err("expected agent access".into());
    }
    client.load_fonts()?;
    etch_mcp::run(client)
}
