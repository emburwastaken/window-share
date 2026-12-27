// Tiny JSON config the background agent reads at startup. Written by the friend's
// installer (built on the inviter's PC), so the agent needs no interaction.
use std::path::PathBuf;

pub struct Config {
    pub token: String,
    pub target_title: String,
    pub port: u16,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            token: String::new(),
            target_title: String::new(),
            port: 47900,
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("WindowShare")
}

fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

/// Minimal hand-rolled reader (no serde needed for three string/number fields).
fn field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\"");
    let i = json.find(&pat)? + pat.len();
    let rest = &json[i..];
    let colon = rest.find(':')? + 1;
    let rest = rest[colon..].trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(&stripped[..end])
    } else {
        // number: read until , or }
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        Some(rest[..end].trim())
    }
}

pub fn load() -> Option<Config> {
    let text = std::fs::read_to_string(config_path()).ok()?;
    let token = field(&text, "token")?.to_string();
    let target_title = field(&text, "target")?.to_string();
    let port = field(&text, "port")
        .and_then(|p| p.parse().ok())
        .unwrap_or(47900);
    if token.is_empty() {
        return None;
    }
    Some(Config {
        token,
        target_title,
        port,
    })
}
