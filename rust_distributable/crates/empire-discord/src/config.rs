//! Where the bot token and the allowlist come from.
//!
//! `<data dir>/discord.json` (the service's data folder, never in git), with the token
//! overridable by `OPENAUTO_DISCORD_TOKEN`. No file and no variable means the Discord bot
//! stays off and the service runs exactly as before. Format and setup:
//! `docs/operations/discord.md`.

use std::path::{Path, PathBuf};

use serde::Deserialize;

pub const CONFIG_FILE: &str = "discord.json";
pub const STATE_FILE: &str = "discord_state.json";
pub const TOKEN_ENV: &str = "OPENAUTO_DISCORD_TOKEN";

/// Who may use the bot. Empty lists allow nobody: the bot fails closed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccessConfig {
    /// Discord user ids (the long number from "Copy User ID").
    pub user_ids: Vec<u64>,
    /// Role ids; a server member holding any of them is allowed.
    pub role_ids: Vec<u64>,
    /// Members with the server's Administrator permission are allowed.
    pub guild_administrators: bool,
    /// When not empty, interactions from any other server are refused (DMs still need `user_ids`).
    pub guild_ids: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default = "enabled_by_default")]
    enabled: bool,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    access: AccessConfig,
    /// Register `/openauto` in this server only (shows up at once); otherwise globally.
    #[serde(default)]
    command_guild_id: Option<u64>,
    /// Asleep for now (false): this computer is central command, every account in its database is
    /// listed. True brings back per-account linking (username + password, Confirm) for when other
    /// people verify through Discord.
    #[serde(default)]
    account_linking: bool,
}

const fn enabled_by_default() -> bool {
    true
}

/// A complete, usable configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct DiscordConfig {
    pub token: String,
    pub access: AccessConfig,
    pub command_guild_id: Option<u64>,
    /// See `FileConfig::account_linking`; false = central command.
    pub account_linking: bool,
    /// Recently used accounts and bots, and which accounts are linked.
    pub state_path: PathBuf,
}

impl std::fmt::Debug for DiscordConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DiscordConfig")
            .field("token", &"***")
            .field("access", &self.access)
            .field("command_guild_id", &self.command_guild_id)
            .field("account_linking", &self.account_linking)
            .field("state_path", &self.state_path)
            .finish()
    }
}

/// Why the bot is not starting; logged once at service start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotStarted {
    /// No config file and no token variable: the feature is simply unused.
    NotConfigured,
    Disabled,
    NoToken,
    Invalid(String),
}

impl std::fmt::Display for NotStarted {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConfigured => write!(formatter, "no {CONFIG_FILE} and no {TOKEN_ENV}"),
            Self::Disabled => write!(formatter, "{CONFIG_FILE} has \"enabled\": false"),
            Self::NoToken => write!(formatter, "no token in {CONFIG_FILE} or {TOKEN_ENV}"),
            Self::Invalid(reason) => write!(formatter, "{CONFIG_FILE} is invalid: {reason}"),
        }
    }
}

/// Read the configuration from the data directory and the environment.
pub fn load(data_dir: &Path) -> Result<DiscordConfig, NotStarted> {
    let path = data_dir.join(CONFIG_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(NotStarted::Invalid(error.to_string())),
    };
    let env_token = std::env::var(TOKEN_ENV).ok();
    resolve(text.as_deref(), env_token.as_deref(), data_dir.join(STATE_FILE))
}

/// The pure part of [`load`]: file text and environment token in, configuration out.
pub fn resolve(file: Option<&str>, env_token: Option<&str>, state_path: PathBuf) -> Result<DiscordConfig, NotStarted> {
    let env_token = env_token.map(str::trim).filter(|token| !token.is_empty());
    let parsed = match file {
        Some(text) => serde_json::from_str::<FileConfig>(text).map_err(|error| NotStarted::Invalid(error.to_string()))?,
        None if env_token.is_some() => FileConfig {
            enabled: true,
            token: None,
            access: AccessConfig::default(),
            command_guild_id: None,
            account_linking: false,
        },
        None => return Err(NotStarted::NotConfigured),
    };
    if !parsed.enabled {
        return Err(NotStarted::Disabled);
    }
    let token = env_token
        .map(str::to_owned)
        .or_else(|| parsed.token.map(|token| token.trim().to_owned()).filter(|token| !token.is_empty()))
        .ok_or(NotStarted::NoToken)?;
    Ok(DiscordConfig {
        token,
        access: parsed.access,
        command_guild_id: parsed.command_guild_id,
        account_linking: parsed.account_linking,
        state_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> PathBuf {
        PathBuf::from("/tmp/state.json")
    }

    #[test]
    fn nothing_configured_means_off() {
        assert_eq!(resolve(None, None, state()), Err(NotStarted::NotConfigured));
    }

    #[test]
    fn the_environment_token_wins_over_the_file() {
        let config = resolve(Some(r#"{"token":"file","access":{"user_ids":[42]}}"#), Some(" env "), state()).unwrap();
        assert_eq!(config.token, "env");
        assert_eq!(config.access.user_ids, vec![42]);
    }

    #[test]
    fn account_linking_sleeps_unless_switched_on() {
        assert!(!resolve(Some(r#"{"token":"t"}"#), None, state()).unwrap().account_linking);
        assert!(resolve(Some(r#"{"token":"t","account_linking":true}"#), None, state()).unwrap().account_linking);
    }

    #[test]
    fn a_disabled_file_stays_off_even_with_a_token() {
        assert_eq!(resolve(Some(r#"{"enabled":false,"token":"t"}"#), None, state()), Err(NotStarted::Disabled));
    }

    #[test]
    fn a_file_without_a_token_is_reported() {
        assert_eq!(resolve(Some(r#"{"access":{"user_ids":[1]}}"#), None, state()), Err(NotStarted::NoToken));
    }

    #[test]
    fn a_typo_is_refused_rather_than_ignored() {
        assert!(matches!(resolve(Some(r#"{"token":"t","acess":{}}"#), None, state()), Err(NotStarted::Invalid(_))));
    }

    #[test]
    fn debug_never_prints_the_token() {
        let config = resolve(Some(r#"{"token":"secret-token"}"#), None, state()).unwrap();
        assert!(!format!("{config:?}").contains("secret-token"));
    }
}
