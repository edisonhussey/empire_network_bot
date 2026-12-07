//! What the Discord bot may ask of OpenAuto, as one trait.
//!
//! The crate never touches the database, the sessions or HTTP: the daemon implements
//! [`Control`] (`crates/empire-daemon/src/discord.rs`) over the same functions its API uses,
//! and the tests implement it with a fake. Everything the menus can do is listed here, so the
//! surface a Discord user can reach is reviewable in one screen.

use std::fmt;
use std::future::Future;

/// An initialised account found in this computer's database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountInfo {
    /// Canonical id (trimmed, lower case), the key every table uses.
    pub account_id: String,
    /// The name as the game shows it.
    pub player_name: String,
    /// `US1`, `WORLD2`, or `?` for an endpoint the service does not recognise.
    pub world: String,
    pub castle_count: i64,
    pub commander_count: i64,
}

/// An attack bot (an automation mode) from the shared library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInfo {
    pub bot_id: i64,
    pub name: String,
    pub commander_count: i64,
}

/// Where an account's game connection stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    /// No session: starting a bot signs in first.
    Offline,
    /// Signing in or loading; starting waits for it.
    Connecting,
    /// Signed in and loaded: bots can start at once.
    Ready,
    /// The last session ended with this error; starting signs in again.
    Failed(String),
}

/// One account's live state, read fresh for every panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountStatus {
    pub connection: Connection,
    /// The attack bot assigned to the account, running or not.
    pub assigned_bot: Option<i64>,
    /// Whether that attack bot is switched on.
    pub running: bool,
}

impl AccountStatus {
    /// The bot that is on, if any.
    pub fn running_bot(&self) -> Option<i64> {
        self.running.then_some(self.assigned_bot).flatten()
    }
}

/// A refusal or failure, already worded for the person reading Discord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlError(pub String);

impl fmt::Display for ControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ControlError {}

impl ControlError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// A password held only as long as it is needed. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret(***)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // Best effort: overwrite the bytes before the allocation is freed.
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

pub type ControlResult<T> = Result<T, ControlError>;

/// The whole surface the Discord menus can reach. Creating bots, editing them or touching
/// anything else is deliberately not here.
pub trait Control: Send + Sync + 'static {
    /// Every initialised account in this computer's database (one read per panel).
    fn accounts(&self) -> impl Future<Output = ControlResult<Vec<AccountInfo>>> + Send;

    /// Every attack bot on this computer (resource, recruit and station bots are left out).
    fn attack_bots(&self) -> impl Future<Output = ControlResult<Vec<BotInfo>>> + Send;

    /// The account's connection and attack bot.
    fn status(&self, account_id: &str) -> impl Future<Output = ControlResult<AccountStatus>> + Send;

    /// Switch `bot_id` on for the account, signing in first with `password` when the account
    /// has no ready session. Returns once the bot is on or with the reason it could not be.
    fn start_attack_bot(
        &self,
        account_id: &str,
        bot_id: i64,
        password: Option<Secret>,
    ) -> impl Future<Output = ControlResult<()>> + Send;

    /// Switch the account's attack bot off and log the account out (its session ends).
    fn stop_attack_bot(&self, account_id: &str) -> impl Future<Output = ControlResult<()>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_never_prints() {
        let secret = Secret::new("hunter2");
        assert_eq!(format!("{secret:?}"), "Secret(***)");
        assert_eq!(secret.expose(), "hunter2");
    }

    #[test]
    fn only_a_switched_on_bot_counts_as_running() {
        let off = AccountStatus { connection: Connection::Ready, assigned_bot: Some(3), running: false };
        let on = AccountStatus { running: true, ..off.clone() };
        assert_eq!(off.running_bot(), None);
        assert_eq!(on.running_bot(), Some(3));
    }
}
