//! What each press does: the menu logic, independent of the Discord library.
//!
//! [`Flow::handle`] takes who pressed and what, and returns what to show. It calls OpenAuto
//! only through [`Control`] and keeps passwords only in [`SecretStore`], so the whole flow is
//! tested with fakes (`tests` below).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::access::{self, Caller};
use crate::config::AccessConfig;
use crate::control::{AccountInfo, Connection, Control, ControlError, Secret};
use crate::ids::{Action, PASSWORD_FIELD, USERNAME_FIELD};
use crate::recency::{RecencyData, RecencyFile};
use crate::secrets::SecretStore;
use crate::views::{self, AccountChoice, AccountView, Modal, Panel};

/// A password typed in the modal is forgotten if Confirm is not pressed within this time.
pub const PENDING_TTL_MS: i64 = 10 * 60 * 1_000;

/// What happened, independent of the library that delivered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// `/openauto`.
    Command,
    /// A button or dropdown; `values` holds the dropdown's selection.
    Component { custom_id: String, values: Vec<String> },
    /// A modal's submit: (field id, value) pairs.
    ModalSubmit { custom_id: String, fields: Vec<(String, String)> },
}

/// What to show.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// A new message only the caller sees (answers `/openauto`).
    Message(Panel),
    /// Replace the message the press came from.
    Update(Panel),
    /// Open a pop-up form.
    Modal(Modal),
    /// Not ours (another bot's id): no answer.
    Ignore,
}

struct Pending {
    account: AccountInfo,
    password: Secret,
    at_ms: i64,
}

pub struct Flow<C, S> {
    control: C,
    secrets: S,
    access: AccessConfig,
    recency_file: RecencyFile,
    recency: Mutex<RecencyData>,
    /// Discord user id → the account found for their username, waiting for Confirm.
    pending: Mutex<HashMap<u64, Pending>>,
    /// Accounts with a start or stop under way, so a double press does not run twice.
    busy: Mutex<HashSet<String>>,
    clock: fn() -> i64,
    /// Per-account linking (username + password, Confirm). Asleep by default: this computer is
    /// central command and every account in its database is listed (`config::FileConfig::account_linking`).
    linking: bool,
}

fn system_now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64)
}

impl<C: Control, S: SecretStore> Flow<C, S> {
    pub fn new(control: C, secrets: S, access: AccessConfig, recency_file: RecencyFile) -> Self {
        let recency = Mutex::new(recency_file.read());
        Self {
            control,
            secrets,
            access,
            recency_file,
            recency,
            pending: Mutex::new(HashMap::new()),
            busy: Mutex::new(HashSet::new()),
            clock: system_now_ms,
            linking: false,
        }
    }

    /// Switch per-account linking on (for when other people verify through Discord).
    pub fn with_linking(mut self, linking: bool) -> Self {
        self.linking = linking;
        self
    }

    #[cfg(test)]
    fn with_clock(mut self, clock: fn() -> i64) -> Self {
        self.clock = clock;
        self
    }

    /// Whether this input should be acknowledged at once and answered by an edit.
    pub fn is_slow(input: &Input) -> bool {
        match input {
            Input::Component { custom_id, .. } => Action::decode(custom_id).is_some_and(|action| action.is_slow()),
            _ => false,
        }
    }

    /// The interim text shown while a slow press runs.
    pub fn working_text(input: &Input) -> Option<&'static str> {
        let Input::Component { custom_id, .. } = input else { return None };
        match Action::decode(custom_id)? {
            Action::Start { .. } => Some("Starting the attack bot (signing in first if needed, this can take a minute)…"),
            Action::Stop { .. } => Some("Stopping the attack bot and logging out…"),
            Action::Confirm => Some("Saving…"),
            _ => None,
        }
    }

    pub async fn handle(&self, caller: &Caller, input: Input) -> Reply {
        if !access::allowed(&self.access, caller) {
            return match input {
                Input::Component { ref custom_id, .. } | Input::ModalSubmit { ref custom_id, .. }
                    if Action::decode(custom_id).is_none() =>
                {
                    Reply::Ignore
                }
                Input::Command => Reply::Message(views::refused()),
                _ => Reply::Update(views::refused()),
            };
        }
        match input {
            Input::Command => Reply::Message(self.home(None).await),
            Input::Component { custom_id, values } => match Action::decode(&custom_id) {
                Some(action) => self.press(caller, action, values.into_iter().next()).await,
                None => Reply::Ignore,
            },
            Input::ModalSubmit { custom_id, fields } => match Action::decode(&custom_id) {
                Some(Action::LinkSubmit) => Reply::Update(self.link_submit(caller, &fields).await),
                _ => Reply::Ignore,
            },
        }
    }

    async fn press(&self, caller: &Caller, action: Action, value: Option<String>) -> Reply {
        let panel = match action {
            Action::Setup => return Reply::Modal(views::link_modal(None)),
            Action::SavePassword { account_id } => return Reply::Modal(views::link_modal(Some(&account_id))),
            Action::LinkSubmit => return Reply::Ignore,
            Action::Confirm => self.confirm(caller).await,
            Action::Cancel => {
                self.pending.lock().unwrap().remove(&caller.user_id);
                self.home(None).await
            }
            Action::PickAccount => {
                let usable = match value {
                    Some(id) if self.usable(&id).await => Some(id),
                    _ => None,
                };
                match usable {
                    Some(account_id) => {
                        self.touch_account(&account_id);
                        self.account_panel(&account_id, None, None).await
                    }
                    None => self.home(Some("That account cannot be used here.")).await,
                }
            }
            Action::PickBot { account_id } => {
                let bot = value.and_then(|value| value.parse().ok());
                self.account_panel(&account_id, bot, None).await
            }
            Action::Start { account_id, bot_id } => self.start(&account_id, bot_id).await,
            Action::Stop { account_id } => self.stop(&account_id).await,
        };
        Reply::Update(panel)
    }

    /// The first screen: the most recently used account, or (linking) the first-time setup.
    async fn home(&self, notice: Option<&str>) -> Panel {
        let known = self.control.accounts().await.unwrap_or_default();
        match self.account_order(&known).into_iter().next() {
            Some(account_id) => self.account_panel(&account_id, None, notice).await,
            None if self.linking => views::welcome(notice),
            None => views::no_accounts(notice),
        }
    }

    /// The accounts the menus offer, most recently used first: the linked ones, or (central
    /// command) every initialised account in the database.
    fn account_order(&self, known: &[AccountInfo]) -> Vec<String> {
        let recency = self.recency.lock().unwrap();
        if self.linking {
            return recency.accounts_by_recency();
        }
        let mut ids: Vec<String> = known.iter().map(|account| account.account_id.clone()).collect();
        recency.order_accounts(&mut ids, String::as_str);
        ids
    }

    /// Whether Discord may act on this account.
    async fn usable(&self, account_id: &str) -> bool {
        if self.linking {
            return self.recency.lock().unwrap().is_linked(account_id);
        }
        self.control.accounts().await.is_ok_and(|known| known.iter().any(|account| account.account_id == account_id))
    }

    /// Record a use (central command records any account; linking only linked ones).
    fn touch_account(&self, account_id: &str) {
        let linking = self.linking;
        self.remember(|data, now| if linking { data.touch_account(account_id, now) } else { data.link(account_id, now) });
    }

    /// The account a typed username names: its canonical id or its in-game name, any case.
    async fn find_account(&self, username: &str) -> Result<Option<AccountInfo>, ControlError> {
        let wanted = username.trim();
        Ok(self.control.accounts().await?.into_iter().find(|account| {
            account.account_id.eq_ignore_ascii_case(wanted) || account.player_name.eq_ignore_ascii_case(wanted)
        }))
    }

    async fn link_submit(&self, caller: &Caller, fields: &[(String, String)]) -> Panel {
        let field = |name: &str| fields.iter().find(|(id, _)| id == name).map(|(_, value)| value.as_str());
        let username = field(USERNAME_FIELD).unwrap_or_default().trim().to_owned();
        let password = Secret::new(field(PASSWORD_FIELD).unwrap_or_default());
        if username.is_empty() || password.expose().is_empty() {
            return views::link_failed("Both the username and the password are needed.");
        }
        match self.find_account(&username).await {
            // Central command: the account is already this computer's; save the password, no Confirm.
            Ok(Some(account)) if !self.linking => {
                let account_id = account.account_id.clone();
                if let Err(error) = self.secrets.save(&account_id, &password).await {
                    return views::link_failed(&format!("Could not save the password: {error}"));
                }
                self.touch_account(&account_id);
                let notice = format!("Password saved for **{}**. Nothing was connected.", account.player_name);
                self.account_panel(&account_id, None, Some(&notice)).await
            }
            Ok(Some(account)) => {
                let panel = views::confirm_link(&account);
                let at_ms = (self.clock)();
                self.pending.lock().unwrap().insert(caller.user_id, Pending { account, password, at_ms });
                panel
            }
            Ok(None) => views::link_failed(&format!(
                "No initialised account named `{}` on this computer. Initialise it in OpenAuto first, then try again.",
                clip_name(&username)
            )),
            Err(error) => views::link_failed(&format!("Could not read the accounts: {error}")),
        }
    }

    async fn confirm(&self, caller: &Caller) -> Panel {
        let pending = self.pending.lock().unwrap().remove(&caller.user_id);
        let Some(pending) = pending.filter(|pending| (self.clock)() - pending.at_ms <= PENDING_TTL_MS) else {
            return views::link_failed("That setup expired. Enter the username and password again.");
        };
        let account_id = pending.account.account_id.clone();
        if let Err(error) = self.secrets.save(&account_id, &pending.password).await {
            return views::link_failed(&format!("Could not save the password: {error}"));
        }
        self.remember(|data, now| data.link(&account_id, now));
        let notice = format!("Linked **{}**. Nothing was connected.", pending.account.player_name);
        self.account_panel(&account_id, None, Some(&notice)).await
    }

    async fn start(&self, account_id: &str, bot_id: i64) -> Panel {
        if !self.usable(account_id).await {
            return self.home(Some("That account cannot be used here.")).await;
        }
        let Some(_guard) = BusyGuard::take(&self.busy, account_id) else {
            return self.account_panel(account_id, Some(bot_id), Some("A start or stop is already under way.")).await;
        };
        let notice = match self.try_start(account_id, bot_id).await {
            Ok(None) => {
                self.touch_account(account_id);
                self.remember(|data, now| data.touch_bot(bot_id, now));
                "✅ Attack bot started.".to_owned()
            }
            Ok(Some(already)) => already,
            Err(error) => format!("❌ Could not start: {error}"),
        };
        self.account_panel(account_id, Some(bot_id), Some(&notice)).await
    }

    /// `Ok(Some(text))` when nothing needed doing.
    async fn try_start(&self, account_id: &str, bot_id: i64) -> Result<Option<String>, ControlError> {
        let status = self.control.status(account_id).await?;
        if status.running_bot().is_some() {
            return Ok(Some("The attack bot was already running.".to_owned()));
        }
        // Read the Keychain only when a sign-in is needed.
        let password = match status.connection {
            Connection::Ready | Connection::Connecting => None,
            Connection::Offline | Connection::Failed(_) => Some(self.secrets.load(account_id).await?.ok_or_else(|| {
                ControlError::new("the account is signed out and no password is saved; press Save password once")
            })?),
        };
        self.control.start_attack_bot(account_id, bot_id, password).await.map(|()| None)
    }

    async fn stop(&self, account_id: &str) -> Panel {
        let Some(_guard) = BusyGuard::take(&self.busy, account_id) else {
            return self.account_panel(account_id, None, Some("A start or stop is already under way.")).await;
        };
        let notice = match self.control.stop_attack_bot(account_id).await {
            Ok(()) => "🛑 Attack bot stopped and the account logged out.".to_owned(),
            Err(error) => format!("❌ Could not stop: {error}"),
        };
        self.account_panel(account_id, None, Some(&notice)).await
    }

    async fn account_panel(&self, account_id: &str, chosen_bot: Option<i64>, notice: Option<&str>) -> Panel {
        let known = self.control.accounts().await.unwrap_or_default();
        let linked = self.account_order(&known);
        let mut choices = Vec::with_capacity(linked.len());
        let mut info = None;
        for id in &linked {
            let found = known.iter().find(|account| &account.account_id == id).cloned();
            choices.push(AccountChoice {
                account_id: id.clone(),
                label: found.as_ref().map_or_else(|| id.clone(), |account| account.player_name.clone()),
                description: found.as_ref().map(|account| format!("{} · {} castles", account.world, account.castle_count)),
            });
            if id == account_id {
                info = found;
            }
        }
        let status = match self.control.status(account_id).await {
            Ok(status) => status,
            Err(error) => return views::link_failed(&format!("Could not read the account: {error}")),
        };
        let mut bots = self.control.attack_bots().await.unwrap_or_default();
        self.recency.lock().unwrap().order_bots(&mut bots, |bot| bot.bot_id);
        // A bot already assigned to the account is the natural default when none was picked.
        let chosen_bot = chosen_bot.or(status.assigned_bot);
        // Central command: offer Save password only when a sign-in would need one and none is kept.
        let save_password = !self.linking
            && matches!(status.connection, Connection::Offline | Connection::Failed(_))
            && matches!(self.secrets.load(account_id).await, Ok(None));
        views::account_panel(&AccountView {
            account_id,
            info: info.as_ref(),
            status: &status,
            accounts: &choices,
            bots: &bots,
            chosen_bot,
            notice,
            add_account: self.linking,
            save_password,
        })
    }

    /// Change the recency data and write it. A failed write is logged, not shown: the
    /// menus still work, only the order is not kept.
    fn remember(&self, change: impl FnOnce(&mut RecencyData, i64)) {
        let mut data = self.recency.lock().unwrap();
        change(&mut data, (self.clock)());
        if let Err(error) = self.recency_file.write(&data) {
            tracing::warn!(%error, path = %self.recency_file.path().display(), "discord: could not save recency");
        }
    }
}

fn clip_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control() && *c != '`').take(64).collect()
}

/// Marks an account busy for the life of the guard.
struct BusyGuard<'a> {
    set: &'a Mutex<HashSet<String>>,
    account_id: String,
}

impl<'a> BusyGuard<'a> {
    fn take(set: &'a Mutex<HashSet<String>>, account_id: &str) -> Option<Self> {
        set.lock().unwrap().insert(account_id.to_owned()).then(|| Self { set, account_id: account_id.to_owned() })
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.set.lock().unwrap().remove(&self.account_id);
    }
}

#[cfg(test)]
mod tests;
