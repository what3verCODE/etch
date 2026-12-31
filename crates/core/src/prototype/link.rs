use std::net::{Ipv4Addr, Ipv6Addr};

fn valid_port(port: &str) -> bool {
    port.bytes().all(|c| c.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

fn authority(value: &str) -> bool {
    if let Some(ip) = value.strip_prefix('[') {
        return ip.split_once(']').is_some_and(|(address, rest)| {
            address.parse::<Ipv6Addr>().is_ok()
                && (rest.is_empty() || rest.strip_prefix(':').is_some_and(valid_port))
        });
    }
    let host = if let Some((host, port)) = value.split_once(':') {
        if !valid_port(port) {
            return false;
        }
        host
    } else {
        value
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return host.parse::<Ipv4Addr>().is_ok();
    }
    host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
}

const fn forbidden(c: char) -> bool {
    c.is_control()
        || c.is_whitespace()
        || matches!(c,
        '\\' | '<' | '>' | '"' | '^' | '{' | '}' | '|' | '\u{0060}'
        | '\u{00ad}' | '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// A deliberately restricted address format for plain text preview and copying.
/// This check does not authorize network requests or external navigation.
#[must_use]
pub fn valid_url(url: &str) -> bool {
    if url.len() > 4096 || url.chars().any(forbidden) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && rest.split(['/', '?', '#']).next().is_some_and(authority)
        && rest.split('%').skip(1).all(|s| {
            s.get(..2)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                .is_some_and(|byte| !byte.is_ascii_control() && byte != b'\\')
        })
}

#[cfg(test)]
mod tests {
    use crate::{
        document::Document,
        edit::{Applied, Operation},
    };
    use serde_json::json;

    fn set(url: &str) -> Result<Applied, String> {
        let action = json!({"action":"open_url","url":url});
        let operations: Vec<Operation> =
            serde_json::from_value(json!([{"op":"set","id":"a","fields":{
                "click":action,"interactions":[{"event":"mouse_enter","action":action}]
            }}]))
            .map_err(|error| error.to_string())?;
        Document::starter().apply(&operations)
    }

    #[test]
    fn web_addresses_remain_text_through_round_trips_and_undo() {
        let limit = format!("https://example.org/{}", "a".repeat(4096 - 20));
        for url in [
            "https://example.org/maps?q=North%20gate&name=Афиша#where",
            "HTTP://localhost:3000/",
            "https://пример.рф:443/адрес",
            "https://[::1]:8080/test",
            "http://127.0.0.1",
            &limit,
        ] {
            let change = set(url).expect("web address");
            let layer = change.document.layer("a").expect("linked shape");
            let stored = serde_json::to_value(layer).expect("store");
            let expected = json!({"action":"open_url","url":url});
            assert_eq!(stored["click"], expected);
            assert_eq!(stored["interactions"][0]["action"], expected);
            assert!(layer.click.target().is_none());
            let saved = serde_json::to_vec(&change.document).expect("serialize");
            assert_eq!(
                serde_json::from_slice::<Document>(&saved).expect("reopen"),
                change.document
            );
            let undo = change.document.revert(&change.inverse).expect("undo");
            assert_eq!(undo.document, Document::starter());
            assert_eq!(
                undo.document.revert(&undo.inverse).expect("redo").document,
                change.document
            );
        }
    }

    #[test]
    fn malformed_addresses_credentials_controls_and_other_protocols_are_rejected() {
        let long = format!("https://example.org/{}", "a".repeat(4097 - 20));
        for url in [
            "file:///C:/test",
            "data:text/html,test",
            "javascript:void(0)",
            "mailto:test@example.org",
            "ftp://example.org",
            "//example.org",
            "http:example.org",
            "https:///hello",
            "https://:443",
            "https://",
            "http://user:password@example.org/",
            "http://example.org@bad.test",
            "http://example.org\\@bad.test",
            "https://ex ample.org",
            "https://example.org/has spaces",
            "https://example.org/\n",
            " https://example.org",
            "https://example.org/\u{00AD}",
            "https://example.org/\u{202e}test",
            "http://.host",
            "http://test..org",
            "https://-test.org",
            "http://test-.org",
            "https://999.0.0.1",
            "https://[::1",
            "https://[not-ipv6]",
            "https://host:",
            "https://host:+12",
            "https://host:99999",
            "https://host:80:90",
            "https://host:port",
            "https://host/%",
            "https://host/%QQ",
            "https://host/%0a",
            "https://host/%7F",
            &long,
        ] {
            assert!(set(url).is_err(), "unexpectedly accepted {url:?}");
        }
    }
}
