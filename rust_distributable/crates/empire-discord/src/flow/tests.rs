//! The whole menu flow against a fake OpenAuto: setup, confirm, start, stop, recency, refusals.

use std::sync::Mutex;
use std::cell::Cell;

use super::*;
use crate::control::{AccountStatus, BotInfo, ControlResult};
use crate::secrets::MemorySecrets;
use crate::views::{actions, dropdown_values};

#[derive(Default)]
struct FakeState {
    /// account id → (connection, assigned bot, running)
    accounts: HashMap<String, (Connection, Option<i64>, bool)>,
    /// What start was called with: (account, bot, password given).
    starts: Vec<(String, i64, Option<String>)>,
    stops: Vec<String>,
    refuse_start: Option<String>,
}

#[derive(Default)]
struct Fake(Mutex<FakeState>);

fn account(id: &str) -> AccountInfo {
    let mut name = id.to_owned();
    name[..1].make_ascii_uppercase();
    AccountInfo { account_id: id.into(), player_name: name, world: "US1".into(), castle_count: 3, commander_count: 12 }
}

impl Control for Fake {
    async fn accounts(&self) -> ControlResult<Vec<AccountInfo>> {
        let mut ids: Vec<String> = self.0.lock().unwrap().accounts.keys().cloned().collect();
        ids.sort();
        Ok(ids.iter().map(|id| account(id)).collect())
    }

    async fn attack_bots(&self) -> ControlResult<Vec<BotInfo>> {
        Ok(vec![
            BotInfo { bot_id: 1, name: "Barons".into(), commander_count: 4 },
            BotInfo { bot_id: 2, name: "Rift".into(), commander_count: 6 },
        ])
    }

    async fn status(&self, account_id: &str) -> ControlResult<AccountStatus> {
        let state = self.0.lock().unwrap();
        let (connection, assigned_bot, running) =
            state.accounts.get(account_id).cloned().unwrap_or((Connection::Offline, None, false));
        Ok(AccountStatus { connection, assigned_bot, running })
    }

    async fn start_attack_bot(&self, account_id: &str, bot_id: i64, password: Option<Secret>) -> ControlResult<()> {
        let mut state = self.0.lock().unwrap();
        state.starts.push((account_id.into(), bot_id, password.as_ref().map(|p| p.expose().to_owned())));
        if let Some(reason) = state.refuse_start.clone() {
            return Err(ControlError::new(reason));
        }
        let entry = state.accounts.get_mut(account_id).unwrap();
        *entry = (Connection::Ready, Some(bot_id), true);
        Ok(())
    }

    async fn stop_attack_bot(&self, account_id: &str) -> ControlResult<()> {
        let mut state = self.0.lock().unwrap();
        state.stops.push(account_id.into());
        // Stop logs out: the session ends with the bot.
        let entry = state.accounts.get_mut(account_id).unwrap();
        entry.0 = Connection::Offline;
        entry.2 = false;
        Ok(())
    }
}

thread_local! {
    /// Per test thread (each `#[tokio::test]` runs on its own), so tests moving time never race.
    static NOW: Cell<i64> = const { Cell::new(1_000) };
}

fn now() -> i64 {
    NOW.with(Cell::get)
}

fn advance(ms: i64) {
    NOW.with(|now| now.set(now.get() + ms));
}

struct Harness {
    flow: Flow<Fake, MemorySecrets>,
    dir: std::path::PathBuf,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Account linking switched on: the flow the first tests were written for.
fn harness(name: &str, accounts: &[(&str, Connection)]) -> Harness {
    harness_mode(name, accounts, true)
}

/// Central command: every account of the database, no linking (the default).
fn central(name: &str, accounts: &[(&str, Connection)]) -> Harness {
    harness_mode(name, accounts, false)
}

fn harness_mode(name: &str, accounts: &[(&str, Connection)], linking: bool) -> Harness {
    let fake = Fake::default();
    for (id, connection) in accounts {
        fake.0.lock().unwrap().accounts.insert((*id).into(), (connection.clone(), None, false));
    }
    let dir = std::env::temp_dir().join(format!("oa-discord-flow-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let access = AccessConfig { user_ids: vec![OWNER], ..AccessConfig::default() };
    let flow = Flow::new(fake, MemorySecrets::default(), access, RecencyFile::new(dir.join("discord_state.json")))
        .with_clock(now)
        .with_linking(linking);
    Harness { flow, dir }
}

const OWNER: u64 = 42;

fn owner() -> Caller {
    Caller { user_id: OWNER, guild_id: Some(1), ..Caller::default() }
}

fn press(action: Action) -> Input {
    Input::Component { custom_id: action.encode(), values: Vec::new() }
}

fn pick(action: Action, value: &str) -> Input {
    Input::Component { custom_id: action.encode(), values: vec![value.into()] }
}

fn submit(username: &str, password: &str) -> Input {
    Input::ModalSubmit {
        custom_id: Action::LinkSubmit.encode(),
        fields: vec![(USERNAME_FIELD.into(), username.into()), (PASSWORD_FIELD.into(), password.into())],
    }
}

fn panel(reply: Reply) -> Panel {
    match reply {
        Reply::Message(panel) | Reply::Update(panel) => panel,
        other => panic!("expected a panel, got {other:?}"),
    }
}

async fn link(h: &Harness, username: &str, password: &str) -> Panel {
    panel(h.flow.handle(&owner(), submit(username, password)).await);
    panel(h.flow.handle(&owner(), press(Action::Confirm)).await)
}

#[tokio::test]
async fn first_time_setup_finds_the_account_and_confirm_links_without_connecting() {
    let h = harness("setup", &[("ventrilo", Connection::Offline)]);
    let home = panel(h.flow.handle(&owner(), Input::Command).await);
    assert_eq!(actions(&home), [Action::Setup]);
    assert!(matches!(h.flow.handle(&owner(), press(Action::Setup)).await, Reply::Modal(_)));

    let found = panel(h.flow.handle(&owner(), submit(" Ventrilo ", "pw")).await);
    assert!(found.content.contains("**Ventrilo**"), "{}", found.content);
    assert_eq!(actions(&found), [Action::Confirm, Action::Cancel]);
    // Nothing stored before Confirm.
    assert_eq!(h.flow.secrets.load("ventrilo").await.unwrap(), None);

    let linked = panel(h.flow.handle(&owner(), press(Action::Confirm)).await);
    assert!(linked.content.contains("Nothing was connected"));
    assert_eq!(h.flow.secrets.load("ventrilo").await.unwrap(), Some(Secret::new("pw")));
    assert!(h.flow.control.0.lock().unwrap().starts.is_empty(), "confirm must not connect");
    assert!(h.flow.recency_file.read().is_linked("ventrilo"), "linking survives a restart");
}

#[tokio::test]
async fn an_unknown_username_is_refused_and_nothing_is_kept() {
    let h = harness("unknown", &[("ventrilo", Connection::Offline)]);
    let refused = panel(h.flow.handle(&owner(), submit("nobody", "pw")).await);
    assert!(refused.content.contains("No initialised account named `nobody`"));
    let confirm = panel(h.flow.handle(&owner(), press(Action::Confirm)).await);
    assert!(confirm.content.contains("expired"));
}

#[tokio::test]
async fn a_pending_password_expires() {
    let h = harness("expiry", &[("ventrilo", Connection::Offline)]);
    panel(h.flow.handle(&owner(), submit("ventrilo", "pw")).await);
    advance(PENDING_TTL_MS + 1);
    let confirm = panel(h.flow.handle(&owner(), press(Action::Confirm)).await);
    assert!(confirm.content.contains("expired"));
    assert_eq!(h.flow.secrets.load("ventrilo").await.unwrap(), None);
}

#[tokio::test]
async fn another_user_cannot_confirm_someone_elses_setup() {
    let h = harness("other-user", &[("ventrilo", Connection::Offline)]);
    panel(h.flow.handle(&owner(), submit("ventrilo", "pw")).await);
    let stranger = Caller { user_id: 7, guild_id: Some(1), ..Caller::default() };
    let reply = panel(h.flow.handle(&stranger, press(Action::Confirm)).await);
    assert_eq!(reply, views::refused());
    assert_eq!(h.flow.secrets.load("ventrilo").await.unwrap(), None);
}

#[tokio::test]
async fn a_stranger_is_refused_everywhere_and_foreign_ids_are_ignored() {
    let h = harness("stranger", &[("ventrilo", Connection::Offline)]);
    let stranger = Caller { user_id: 7, guild_id: Some(1), administrator: true, ..Caller::default() };
    assert_eq!(h.flow.handle(&stranger, Input::Command).await, Reply::Message(views::refused()));
    let start = press(Action::Start { account_id: "ventrilo".into(), bot_id: 1 });
    assert_eq!(h.flow.handle(&stranger, start).await, Reply::Update(views::refused()));
    assert!(h.flow.control.0.lock().unwrap().starts.is_empty());
    let foreign = Input::Component { custom_id: "other-bot:thing".into(), values: vec![] };
    assert_eq!(h.flow.handle(&owner(), foreign).await, Reply::Ignore);
}

#[tokio::test]
async fn start_signs_in_with_the_stored_password_then_only_stop_is_offered() {
    let h = harness("start", &[("ventrilo", Connection::Offline)]);
    link(&h, "ventrilo", "pw").await;
    let started = panel(h.flow.handle(&owner(), press(Action::Start { account_id: "ventrilo".into(), bot_id: 2 })).await);
    assert!(started.content.contains("Attack bot started"), "{}", started.content);
    assert_eq!(actions(&started), [Action::Stop { account_id: "ventrilo".into() }]);
    assert_eq!(h.flow.control.0.lock().unwrap().starts, [("ventrilo".into(), 2, Some("pw".into()))]);

    let stopped = panel(h.flow.handle(&owner(), press(Action::Stop { account_id: "ventrilo".into() })).await);
    assert!(stopped.content.contains("stopped and the account logged out"), "{}", stopped.content);
    assert!(stopped.content.contains("signed out"), "the panel shows the account signed out: {}", stopped.content);
    assert!(actions(&stopped).contains(&Action::Start { account_id: "ventrilo".into(), bot_id: 2 }));
}

#[tokio::test]
async fn a_connected_account_starts_without_reading_the_keychain() {
    let h = harness("ready", &[("ventrilo", Connection::Ready)]);
    link(&h, "ventrilo", "pw").await;
    h.flow.handle(&owner(), press(Action::Start { account_id: "ventrilo".into(), bot_id: 1 })).await;
    assert_eq!(h.flow.control.0.lock().unwrap().starts, [("ventrilo".into(), 1, None)]);
}

#[tokio::test]
async fn a_refused_start_says_why_and_still_offers_start() {
    let h = harness("refused", &[("ventrilo", Connection::Ready)]);
    link(&h, "ventrilo", "pw").await;
    h.flow.control.0.lock().unwrap().refuse_start = Some("licence has no automation".into());
    let reply = panel(h.flow.handle(&owner(), press(Action::Start { account_id: "ventrilo".into(), bot_id: 1 })).await);
    assert!(reply.content.contains("Could not start: licence has no automation"));
    assert!(actions(&reply).contains(&Action::Start { account_id: "ventrilo".into(), bot_id: 1 }));
}

#[tokio::test]
async fn an_unlinked_account_cannot_be_started() {
    let h = harness("unlinked", &[("ventrilo", Connection::Ready), ("other", Connection::Ready)]);
    link(&h, "ventrilo", "pw").await;
    h.flow.handle(&owner(), press(Action::Start { account_id: "other".into(), bot_id: 1 })).await;
    assert!(h.flow.control.0.lock().unwrap().starts.is_empty());
}

#[tokio::test]
async fn dropdowns_put_the_most_recently_used_account_and_bot_first() {
    let h = harness("recency", &[("ventrilo", Connection::Ready), ("furox2022", Connection::Ready)]);
    link(&h, "ventrilo", "a").await;
    advance(10);
    link(&h, "furox2022", "b").await;

    let home = panel(h.flow.handle(&owner(), Input::Command).await);
    assert_eq!(dropdown_values(&home, &Action::PickAccount), ["furox2022", "ventrilo"]);

    advance(10);
    h.flow.handle(&owner(), press(Action::Start { account_id: "ventrilo".into(), bot_id: 2 })).await;
    h.flow.handle(&owner(), press(Action::Stop { account_id: "ventrilo".into() })).await;

    let home = panel(h.flow.handle(&owner(), Input::Command).await);
    assert_eq!(dropdown_values(&home, &Action::PickAccount), ["ventrilo", "furox2022"]);
    assert_eq!(dropdown_values(&home, &Action::PickBot { account_id: "ventrilo".into() }), ["2", "1"]);
    // And it is all still there after a restart.
    let reread = h.flow.recency_file.read();
    assert_eq!(reread.accounts_by_recency(), ["ventrilo", "furox2022"]);
}

#[tokio::test]
async fn picking_a_bot_changes_what_start_starts() {
    let h = harness("pick-bot", &[("ventrilo", Connection::Ready)]);
    link(&h, "ventrilo", "pw").await;
    let picked = panel(h.flow.handle(&owner(), pick(Action::PickBot { account_id: "ventrilo".into() }, "2")).await);
    assert!(actions(&picked).contains(&Action::Start { account_id: "ventrilo".into(), bot_id: 2 }));
}

#[tokio::test]
async fn slow_presses_are_deferred() {
    assert!(Flow::<Fake, MemorySecrets>::is_slow(&press(Action::Start { account_id: "a".into(), bot_id: 1 })));
    assert!(!Flow::<Fake, MemorySecrets>::is_slow(&press(Action::Setup)));
    assert!(!Flow::<Fake, MemorySecrets>::is_slow(&Input::Command));
}

// ---------------------------------------------------------------------------
// central command (account linking asleep, the default)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn central_command_lists_every_account_with_no_setup_most_recent_first() {
    let h = central("central-home", &[("ventrilo", Connection::Ready), ("pingpoko", Connection::Ready)]);
    let home = panel(h.flow.handle(&owner(), Input::Command).await);
    assert!(!actions(&home).contains(&Action::Setup), "no setup or Add account");
    assert_eq!(dropdown_values(&home, &Action::PickAccount), ["pingpoko", "ventrilo"], "never used: database order");
    h.flow.handle(&owner(), press(Action::Start { account_id: "ventrilo".into(), bot_id: 1 })).await;
    let home = panel(h.flow.handle(&owner(), Input::Command).await);
    assert_eq!(dropdown_values(&home, &Action::PickAccount), ["ventrilo", "pingpoko"]);
    assert_eq!(h.flow.control.0.lock().unwrap().starts, [("ventrilo".into(), 1, None)], "connected: no password needed");
}

#[tokio::test]
async fn central_command_asks_for_a_password_once_when_a_sign_in_needs_one() {
    let h = central("central-password", &[("ventrilo", Connection::Offline)]);
    let home = panel(h.flow.handle(&owner(), Input::Command).await);
    let save = Action::SavePassword { account_id: "ventrilo".into() };
    assert!(actions(&home).contains(&save), "{:?}", actions(&home));

    let refused = panel(h.flow.handle(&owner(), press(Action::Start { account_id: "ventrilo".into(), bot_id: 2 })).await);
    assert!(refused.content.contains("press Save password"), "{}", refused.content);
    assert!(h.flow.control.0.lock().unwrap().starts.is_empty());

    assert!(matches!(h.flow.handle(&owner(), press(save.clone())).await, Reply::Modal(_)));
    let saved = panel(h.flow.handle(&owner(), submit("ventrilo", "pw")).await);
    assert!(saved.content.contains("Password saved"), "no Confirm step: {}", saved.content);
    assert!(!actions(&saved).contains(&save), "offered only while no password is kept");

    h.flow.handle(&owner(), press(Action::Start { account_id: "ventrilo".into(), bot_id: 2 })).await;
    assert_eq!(h.flow.control.0.lock().unwrap().starts, [("ventrilo".into(), 2, Some("pw".into()))]);
}

#[tokio::test]
async fn central_command_refuses_an_account_not_in_the_database() {
    let h = central("central-unknown", &[("ventrilo", Connection::Ready)]);
    h.flow.handle(&owner(), press(Action::Start { account_id: "ghost".into(), bot_id: 1 })).await;
    assert!(h.flow.control.0.lock().unwrap().starts.is_empty());
}

#[tokio::test]
async fn central_command_with_an_empty_database_says_so() {
    let h = central("central-empty", &[]);
    let home = panel(h.flow.handle(&owner(), Input::Command).await);
    assert!(home.content.contains("no initialised accounts"), "{}", home.content);
    assert!(actions(&home).is_empty());
}
