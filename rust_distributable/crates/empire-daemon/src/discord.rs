//! The Discord bot's door into the service: `empire_discord::Control` over [`AppState`].
//!
//! Every action goes through the same functions as the window's buttons: signing in is
//! `initialize_account` (as the header's Log in), starting is the Control Panel's checks
//! (`plans::require_plans`, `require_ready_account`, the manual-start safety reset) followed by
//! `subscribe_account_mode`, stopping is `stop_account_mode`. No rule lives here.
//! Design: `docs/architecture/system/discord.md`.

use std::time::Duration;

use axum::{Json, extract::{Query, State}};
use empire_core::session::SessionPhase;
use empire_core::store::canonical_account_id;
use empire_discord::{AccountInfo, AccountStatus, BotInfo, Connection, Control, ControlError, ControlResult, Secret};

use crate::direct::{DirectStatus, GameServer, InitializeAccountRequest, trusted_server_name};
use crate::{AccountQuery, ApiError, AppState, now_ms, plans};

/// How long Start waits for a sign-in to reach "ready" (a normal login takes 10 to 40 s).
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(180);
const SIGN_IN_POLL: Duration = Duration::from_secs(1);

/// Start the Discord bot if it is configured; log why not otherwise.
pub(crate) fn spawn(data_dir: &std::path::Path, state: &AppState) {
    match empire_discord::spawn(data_dir, DaemonControl { state: state.clone() }) {
        Ok(_) => tracing::info!("discord: remote control enabled"),
        Err(empire_discord::NotStarted::NotConfigured) => {}
        Err(reason) => tracing::warn!(%reason, "discord: remote control not started"),
    }
}

#[derive(Clone)]
pub(crate) struct DaemonControl {
    state: AppState,
}

fn refused(error: ApiError) -> ControlError {
    ControlError::new(error.message)
}

fn storage(error: impl std::fmt::Display) -> ControlError {
    ControlError::new(format!("database: {error}"))
}

/// How a session's status reads on a Discord panel.
pub(crate) fn connection(status: Option<&DirectStatus>) -> Connection {
    let Some(status) = status else { return Connection::Offline };
    match status.phase {
        SessionPhase::SandsReady if status.connected => Connection::Ready,
        SessionPhase::Failed => Connection::Failed(status.error.clone().unwrap_or_else(|| "sign-in failed".to_owned())),
        SessionPhase::Disconnected if !status.connected => match &status.error {
            Some(error) => Connection::Failed(error.clone()),
            None => Connection::Offline,
        },
        _ => Connection::Connecting,
    }
}

/// The sign-in the header's Log in sends: the stored map reused, and the normal farming radius in
/// every kingdom. The radius matters: on login the session deletes every stored tower outside it
/// (`prune_rbc_targets_outside_radius`), so a radius of 0 wipes the account's towers
/// ([problem 55](../../../docs/problems/55.md)).
pub(crate) fn sign_in_request(
    summary: &empire_core::store::AccountSummary,
    password: &Secret,
) -> ControlResult<InitializeAccountRequest> {
    let world = trusted_server_name(&summary.endpoint, &summary.server_header)
        .ok_or_else(|| ControlError::new("this account's world is not one OpenAuto can sign in to"))?;
    let server: GameServer =
        serde_json::from_value(serde_json::Value::from(world)).map_err(|error| ControlError::new(error.to_string()))?;
    Ok(InitializeAccountRequest {
        server,
        username: summary.player_name.clone(),
        password: password.expose().to_owned(),
        portal_account_id: None,
        // Empty `kingdom_scans` applies this radius to every kingdom, as the window does by default.
        scan_radius: crate::direct::default_scan_radius(),
        kingdom_scans: Vec::new(),
        reuse_existing_map: true,
        // The database is the truth: no map rescan and no tower pruned at login.
        keep_stored_map: true,
    })
}

/// A bot counts as running only while the account has a session to run it in.
pub(crate) fn shown_running(connection: &Connection, stored_running: bool) -> bool {
    stored_running && matches!(connection, Connection::Ready | Connection::Connecting)
}

impl DaemonControl {
    async fn connection(&self, account_id: &str) -> Connection {
        connection(self.state.sessions.status(account_id).await.as_ref())
    }

    /// Sign in the way the header's Log in does: stored map, no new scan.
    async fn sign_in(&self, account_id: &str, password: Secret) -> ControlResult<()> {
        let summary = self
            .state
            .store
            .account_summaries()
            .await
            .map_err(storage)?
            .into_iter()
            .find(|account| account.account_id == account_id)
            .ok_or_else(|| ControlError::new("this account is not initialised on this computer"))?;
        let request = sign_in_request(&summary, &password)?;
        let _accepted = crate::initialize_account(State(self.state.clone()), Json(request)).await.map_err(refused)?;
        Ok(())
    }

    async fn wait_until_ready(&self, account_id: &str) -> ControlResult<()> {
        let deadline = tokio::time::Instant::now() + SIGN_IN_TIMEOUT;
        loop {
            // Only a `Failed` phase ends the wait: a dropped socket with an error is retried by
            // the session's supervisor, so it may still come up before the deadline.
            let status = self.state.sessions.status(account_id).await;
            match (connection(status.as_ref()), status.map(|status| status.phase)) {
                (Connection::Ready, _) => return Ok(()),
                (Connection::Failed(error), Some(SessionPhase::Failed)) => {
                    return Err(ControlError::new(format!("sign-in failed: {error}")));
                }
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(ControlError::new("the account did not finish signing in within 3 minutes"));
            }
            tokio::time::sleep(SIGN_IN_POLL).await;
        }
    }
}

impl Control for DaemonControl {
    async fn accounts(&self) -> ControlResult<Vec<AccountInfo>> {
        let accounts = self.state.store.account_summaries().await.map_err(storage)?;
        Ok(accounts
            .into_iter()
            .map(|account| AccountInfo {
                world: trusted_server_name(&account.endpoint, &account.server_header).unwrap_or("?").to_owned(),
                account_id: account.account_id,
                player_name: account.player_name,
                castle_count: account.castle_count,
                commander_count: account.commander_count,
            })
            .collect())
    }

    async fn attack_bots(&self) -> ControlResult<Vec<BotInfo>> {
        let modes = self.state.store.modes().await.map_err(storage)?;
        // Standalone attack bots only: one that carries a support object (a resource or
        // recruit side) is a combination with its own options, which Discord does not offer.
        Ok(modes
            .into_iter()
            .filter(|mode| mode.support_bot_id.is_none())
            .map(|mode| BotInfo { bot_id: mode.mode_id, name: mode.name, commander_count: mode.commander_count })
            .collect())
    }

    async fn status(&self, account_id: &str) -> ControlResult<AccountStatus> {
        let account_id = canonical_account_id(account_id);
        let assignment = self
            .state
            .store
            .account_modes()
            .await
            .map_err(storage)?
            .into_iter()
            .find(|mode| canonical_account_id(&mode.account_id) == account_id);
        let connection = self.connection(&account_id).await;
        // `running` stays 1 in the database across a service restart, but nothing attacks
        // without a session: an offline account's bot is shown as off, so Start is offered.
        Ok(AccountStatus {
            assigned_bot: assignment.as_ref().map(|mode| mode.mode_id),
            running: shown_running(&connection, assignment.is_some_and(|mode| mode.running)),
            connection,
        })
    }

    async fn start_attack_bot(&self, account_id: &str, bot_id: i64, password: Option<Secret>) -> ControlResult<()> {
        let account_id = canonical_account_id(account_id);
        if !self.attack_bots().await?.iter().any(|bot| bot.bot_id == bot_id) {
            return Err(ControlError::new("Discord starts standalone attack bots only"));
        }
        plans::require_plans(&self.state).await.map_err(refused)?;
        match self.connection(&account_id).await {
            Connection::Ready => {}
            Connection::Connecting => self.wait_until_ready(&account_id).await?,
            Connection::Offline | Connection::Failed(_) => {
                let password = password
                    .ok_or_else(|| ControlError::new("the account is signed out and no password was given"))?;
                self.sign_in(&account_id, password).await?;
                self.wait_until_ready(&account_id).await?;
            }
        }
        plans::require_ready_account(&self.state, &account_id, "the account is not ready yet; try again in a moment")
            .await
            .map_err(refused)?;
        plans::reset_safety_for_manual_start(&self.state, &account_id).await.map_err(refused)?;
        // Standalone: a recruit or resource bot left on from the window does not ride along.
        let now = now_ms();
        self.state.store.stop_account_recruit_bot(&account_id, now).await.map_err(storage)?;
        self.state.store.stop_account_resource_bot(&account_id, now).await.map_err(storage)?;
        self.state
            .store
            .subscribe_account_mode(&account_id, bot_id, true, now_ms())
            .await
            .map_err(|error| ControlError::new(error.to_string()))?;
        let _ = self
            .state
            .store
            .record_event(&account_id, "discord.start", &format!("attack bot {bot_id} started from Discord"), now_ms())
            .await;
        Ok(())
    }

    /// Stop means stop and log out: the account's session ends exactly as the window's Log out
    /// ends it (`direct_disconnect`: every bot of the account off, the session removed, never
    /// reconnected). The next Start signs in again from the Keychain.
    async fn stop_attack_bot(&self, account_id: &str) -> ControlResult<()> {
        let account_id = canonical_account_id(account_id);
        self.state.store.stop_account_mode(&account_id, now_ms()).await.map_err(storage)?;
        let _ = self
            .state
            .store
            .record_event(&account_id, "discord.stop", "attack bot stopped and logged out from Discord", now_ms())
            .await;
        crate::direct_disconnect(State(self.state.clone()), Query(AccountQuery { account_id: Some(account_id) }))
            .await
            .map_err(refused)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(phase: SessionPhase, connected: bool, error: Option<&str>) -> DirectStatus {
        DirectStatus { phase, connected, error: error.map(str::to_owned), ..DirectStatus::default() }
    }

    #[test]
    fn session_states_map_to_what_the_panel_says() {
        assert_eq!(connection(None), Connection::Offline);
        assert_eq!(connection(Some(&status(SessionPhase::SandsReady, true, None))), Connection::Ready);
        assert_eq!(connection(Some(&status(SessionPhase::Authenticating, true, None))), Connection::Connecting);
        assert_eq!(connection(Some(&status(SessionPhase::SocketHandshake, false, None))), Connection::Connecting);
        assert_eq!(connection(Some(&status(SessionPhase::Disconnected, false, None))), Connection::Offline);
        assert_eq!(
            connection(Some(&status(SessionPhase::Failed, false, Some("wrong password")))),
            Connection::Failed("wrong password".into())
        );
        assert_eq!(
            connection(Some(&status(SessionPhase::Disconnected, false, Some("socket closed")))),
            Connection::Failed("socket closed".into())
        );
    }

    #[test]
    fn a_discord_sign_in_keeps_the_farming_radius_so_no_tower_is_pruned() {
        let summary = empire_core::store::AccountSummary {
            account_id: "ventrilo".into(),
            player_name: "Ventrilo".into(),
            endpoint: "wss://ep-live-us1-game.goodgamestudios.com/".into(),
            server_header: "EmpireEx_21".into(),
            initialized_at_ms: Some(1),
            castle_count: 5,
            commander_count: 12,
            rbc_count: 900,
            kingdom_health: Vec::new(),
        };
        let request = sign_in_request(&summary, &Secret::new("pw")).unwrap();
        assert_eq!(request.scan_radius, 50);
        assert!(request.kingdom_scans.is_empty(), "empty plan = the radius in every kingdom");
        assert!(request.reuse_existing_map);
        assert!(request.keep_stored_map, "a Discord sign-in never rescans the map or prunes towers");
        let settings = empire_core::session::SessionSettings { map_scan_radius: request.scan_radius, ..Default::default() };
        for kingdom in [0, 1, 2, 3, 4] {
            assert_eq!(settings.kingdom_radius(kingdom), 50, "kingdom {kingdom}");
        }
    }

    async fn control() -> DaemonControl {
        let store = empire_core::store::Store::open("sqlite::memory:").await.unwrap();
        DaemonControl {
            state: AppState {
                licence: crate::licence::LicenceGate::new(store.clone()).unwrap(),
                store,
                sessions: crate::sessions::Sessions::default(),
                relay_transport: std::sync::Arc::new(tokio::sync::RwLock::new(None)),
            },
        }
    }

    #[tokio::test]
    async fn an_unknown_account_is_offline_with_no_bot() {
        let control = control().await;
        assert_eq!(
            control.status("Nobody").await.unwrap(),
            AccountStatus { connection: Connection::Offline, assigned_bot: None, running: false }
        );
        assert!(control.accounts().await.unwrap().is_empty());
        assert!(control.attack_bots().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_standalone_attack_bots_are_offered_or_started() {
        let control = control().await;
        let store = &control.state.store;
        let alone = store.create_mode_with_support("alone", &[], None, 1).await.unwrap();
        let combo = store.create_mode_with_support("with resource", &[], Some(1), 1).await.unwrap();
        let ids: Vec<i64> = control.attack_bots().await.unwrap().iter().map(|bot| bot.bot_id).collect();
        assert_eq!(ids, vec![alone]);
        let error = control.start_attack_bot("ventrilo", combo, None).await.unwrap_err();
        assert!(error.to_string().contains("standalone"), "{error}");
    }

    #[tokio::test]
    async fn start_without_a_licence_is_refused_before_any_sign_in() {
        let control = control().await;
        let error = control.start_attack_bot("ventrilo", 1, Some(Secret::new("pw"))).await.unwrap_err();
        assert!(control.state.sessions.status("ventrilo").await.is_none(), "no session was opened: {error}");
    }

    #[test]
    fn a_bot_left_running_without_a_session_reads_as_off() {
        assert!(!shown_running(&Connection::Offline, true), "after a service restart: offer Start, not Stop");
        assert!(!shown_running(&Connection::Failed("x".into()), true));
        assert!(shown_running(&Connection::Ready, true));
        assert!(shown_running(&Connection::Connecting, true));
        assert!(!shown_running(&Connection::Ready, false));
    }

    #[tokio::test]
    async fn stop_is_harmless_when_nothing_runs() {
        let control = control().await;
        control.stop_attack_bot("ventrilo").await.unwrap();
        assert!(!control.status("ventrilo").await.unwrap().running);
    }
}
