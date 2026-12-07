//! Discord remote control for OpenAuto.
//!
//! An allowed Discord user types `/openauto` and gets a private panel of buttons and dropdowns:
//! link an account from this computer's database (username and password in a pop-up form,
//! the password kept only in the macOS Keychain), then start or stop that account's attack bot.
//! How it fits together: `docs/architecture/system/discord.md`. Setup: `docs/operations/discord.md`.
//!
//! | File | Owns |
//! | --- | --- |
//! | `control.rs` | The trait the daemon implements: the whole surface Discord can reach |
//! | `config.rs` | `discord.json` and `OPENAUTO_DISCORD_TOKEN` |
//! | `access.rs` | The allowlist (users, roles, administrators, servers); fails closed |
//! | `secrets.rs` | Linked accounts' passwords in the Keychain |
//! | `recency.rs` | Linked accounts and most-recently-used order, in `discord_state.json` |
//! | `ids.rs` | The `custom_id` of every button, dropdown and form |
//! | `views.rs` | Each screen as pure data |
//! | `flow.rs` | What each press does |
//! | `gateway.rs` | Twilight: connection, command registration, responses |

pub mod access;
pub mod config;
pub mod control;
pub mod flow;
pub mod gateway;
pub mod ids;
pub mod recency;
pub mod secrets;
pub mod views;

use std::path::Path;

pub use config::{DiscordConfig, NotStarted};
pub use control::{AccountInfo, AccountStatus, BotInfo, Connection, Control, ControlError, ControlResult, Secret};

/// Start the Discord bot in the background if `<data_dir>/discord.json` or
/// `OPENAUTO_DISCORD_TOKEN` configures it. Returns why it did not start otherwise; the
/// service runs the same either way.
pub fn spawn<C: Control>(data_dir: &Path, control: C) -> Result<tokio::task::JoinHandle<()>, NotStarted> {
    let config = config::load(data_dir)?;
    if access::allows_nobody(&config.access) {
        tracing::warn!(
            "discord: no user_ids, role_ids or guild_administrators in {}: the bot will refuse everyone",
            config::CONFIG_FILE
        );
    }
    let flow = flow::Flow::new(
        control,
        secrets::Keychain,
        config.access.clone(),
        recency::RecencyFile::new(&config.state_path),
    )
    .with_linking(config.account_linking);
    Ok(tokio::spawn(gateway::run(config, flow)))
}
