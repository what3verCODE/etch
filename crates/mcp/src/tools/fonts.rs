use crate::Session;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Add {
    url: Option<String>,
    base64: Option<String>,
    /// Google Fonts specimen only. Defaults to 400.
    weight: Option<u16>,
    /// Google Fonts specimen only. Defaults to upright.
    italic: Option<bool>,
}

impl crate::TeamFonts for etch_client::Remote {
    fn catalog(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.post("fonts/catalog", &[])?).map_err(|e| e.to_string())
    }

    fn upload(&self, data: Vec<u8>) -> Result<String, String> {
        let id = String::from_utf8(self.post("fonts/upload", &data)?).map_err(|e| e.to_string())?;
        etch_core::fonts::register(data);
        Ok(id)
    }
}

fn team(session: &Session) -> Result<&dyn crate::TeamFonts, String> {
    session
        .fonts
        .as_deref()
        .ok_or_else(|| "Team fonts require a remote connection".into())
}

pub(super) fn list(session: &Session) -> Result<Value, String> {
    team(session)?.catalog()
}

pub(super) fn add(session: &mut Session, input: Add) -> Result<Value, String> {
    let service = team(session)?;
    let data = match (input.url, input.base64) {
        (Some(url), None) => download(&url, input.weight, input.italic)?,
        (None, Some(encoded)) if input.weight.is_none() && input.italic.is_none() => {
            STANDARD.decode(encoded).map_err(|e| e.to_string())?
        }
        _ => {
            return Err(
                "Supply either url or base64. Only Google Fonts supports weight and italic.".into(),
            );
        }
    };
    let faces = etch_core::fonts::validate(&data)?;
    let id = service.upload(data)?;
    session.cached = None;
    session.current = None;
    Ok(json!({"id":id,"faces":faces,"scope":"team"}))
}

// Запросы к внешним источникам никогда не используют клиент с ключом Etch.
fn fetch(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut reply = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .new_agent()
        .get(url)
        .call()
        .map_err(|e| e.to_string())?;
    if !reply.status().is_success() {
        return Err(format!("Font download failed: {}", reply.status()));
    }
    reply
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

fn stylesheet(family: &str, weight: u16, italic: bool) -> Result<String, String> {
    let family = family
        .split(['?', '#', '/'])
        .next()
        .unwrap_or_default()
        .replace("%20", "+");
    if family.is_empty()
        || !family
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'+')
        || !(1..=1000).contains(&weight)
    {
        return Err("Invalid Google Fonts family or weight".into());
    }
    let axes = if italic {
        format!("ital,wght@1,{weight}")
    } else {
        format!("wght@{weight}")
    };
    Ok(format!(
        "https://fonts.googleapis.com/css2?family={family}:{axes}"
    ))
}

fn direct(url: &str) -> Result<&str, String> {
    if url.starts_with("https://fonts.gstatic.com/")
        || url.starts_with("https://raw.githubusercontent.com/")
    {
        Ok(url)
    } else {
        Err(
            "Use a Google Fonts specimen, fonts.gstatic.com, raw.githubusercontent.com or base64"
                .into(),
        )
    }
}

fn download(url: &str, weight: Option<u16>, italic: Option<bool>) -> Result<Vec<u8>, String> {
    const LIMIT: u64 = 32 * 1024 * 1024;
    if let Some(family) = url.strip_prefix("https://fonts.google.com/specimen/") {
        let css = fetch(
            &stylesheet(family, weight.unwrap_or(400), italic.unwrap_or(false))?,
            65536,
        )?;
        let css = std::str::from_utf8(&css).map_err(|e| e.to_string())?;
        let source = css
            .split("url(")
            .skip(1)
            .filter_map(|s| s.split_once(')'))
            .map(|(src, _)| src)
            .find(|src| {
                std::path::Path::new(src).extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("ttf") || ext.eq_ignore_ascii_case("otf")
                })
            })
            .ok_or("Google Fonts returned no TTF or OTF for this face")?;
        fetch(direct(source)?, LIMIT)
    } else if weight.is_some() || italic.is_some() {
        Err("Only Google Fonts specimens support weight and italic".into())
    } else {
        fetch(direct(url)?, LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specimen_uses_only_family_and_explicit_style() {
        assert_eq!(
            stylesheet("Open%20Sans?query=foo", 700, true).expect("url"),
            "https://fonts.googleapis.com/css2?family=Open+Sans:ital,wght@1,700"
        );
        assert!(stylesheet("Inter&family=Hack", 400, false).is_err());
    }

    #[test]
    fn rejects_other_hosts_before_fetching() {
        for url in [
            "https://fonts.gstatic.com@localhost/file",
            "https://fonts.gstatic.com.example.org/file",
            "http://127.0.0.1/font.ttf",
            "file:///font.ttf",
        ] {
            assert!(download(url, None, None).is_err());
        }
    }
}
