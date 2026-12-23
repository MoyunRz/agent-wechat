//! Read-only access to the shipped desktop app's config and keyring entries.
//!
//! Desktop frontends never mutate the official configuration or stored
//! credentials through this module.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

const SERVICE: &str = "io.github.thisnick.agent-wechat";
/// Environment override that points at a temporary desktop config file.
pub const CONFIG_OVERRIDE: &str = "AGENT_WECHAT_DESKTOP_CONFIG";

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: String,
    pub endpoint: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub installation_id: String,
    pub active: Option<String>,
    pub connections: Vec<Connection>,
}

pub fn default_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(CONFIG_OVERRIDE) {
        return Some(PathBuf::from(path));
    }
    let base = dirs::config_dir()?;
    let app = if cfg!(target_os = "linux") {
        "AgentWechat"
    } else {
        SERVICE
    };
    Some(base.join(app).join("settings").join("desktop.json"))
}

pub fn load(path: &Path) -> Result<Config> {
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let config: Config = serde_json::from_slice(&bytes).context("invalid desktop settings")?;
    validate_endpoint(&config)?;
    Ok(config)
}

pub fn active_connection(config: &Config) -> Option<&Connection> {
    let id = config.active.as_deref()?;
    config.connections.iter().find(|item| item.id == id)
}

pub fn validate_endpoint(config: &Config) -> Result<()> {
    for connection in &config.connections {
        let url = reqwest::Url::parse(&connection.endpoint)
            .with_context(|| format!("invalid endpoint for {}", connection.id))?;
        validate_endpoint_url(&url)
            .with_context(|| format!("unsupported endpoint for {}", connection.id))?;
    }
    Ok(())
}

pub fn validate_endpoint_url(url: &reqwest::Url) -> Result<()> {
    let loopback = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|addr| addr.is_loopback())
    });
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
    {
        bail!("unsupported hub endpoint");
    }
    Ok(())
}

pub fn validate_token(value: &str) -> Result<()> {
    if !(32..=1024).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_graphic()) {
        bail!("invalid hub access key");
    }
    Ok(())
}

pub fn read_key(installation: &str, connection: &str) -> Result<Option<String>> {
    let entry = keyring::Entry::new(SERVICE, &format!("{installation}:{connection}"))
        .context("system keyring is unavailable")?;
    match entry.get_password() {
        Ok(value) => {
            validate_token(&value)?;
            Ok(Some(value))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => bail!("unlock the system keyring to read the hub access key"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_validation_bounds_length_and_ascii() {
        assert!(validate_token(&"k".repeat(31)).is_err());
        assert!(validate_token(&"k".repeat(32)).is_ok());
        assert!(validate_token(&"k".repeat(1024)).is_ok());
        assert!(validate_token(&"k".repeat(1025)).is_err());
        assert!(validate_token(&format!("{} ", "k".repeat(32))).is_err());
    }

    #[test]
    fn endpoint_validation_allows_https_and_loopback_http() {
        for endpoint in [
            "https://hub.example/",
            "http://127.0.0.1:18765/",
            "http://localhost:18765/",
            "http://[::1]:18765/",
        ] {
            let url = reqwest::Url::parse(endpoint).expect("url");
            assert!(
                validate_endpoint_url(&url).is_ok(),
                "{endpoint} should be accepted"
            );
        }
        for endpoint in [
            "http://hub.example/",
            "https://hub.example/v1",
            "https://user@hub.example/",
            "https://hub.example/?x=1",
        ] {
            let url = reqwest::Url::parse(endpoint).expect("url");
            assert!(
                validate_endpoint_url(&url).is_err(),
                "{endpoint} should be rejected"
            );
        }
    }
}
