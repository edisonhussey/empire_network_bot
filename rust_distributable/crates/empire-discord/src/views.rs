//! What each screen looks like: pure functions from facts to Discord components.
//!
//! No I/O here, so every screen is covered by a test that reads the buttons it offers.
//! The rules the screens follow (`docs/architecture/system/discord.md`):
//! * a running attack bot offers exactly one button, Stop;
//! * a stopped one offers Start (and a dropdown when there is more than one bot);
//! * a dropdown appears only when there is a choice, most recently used first.

use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, Component, Label, SelectMenu, SelectMenuOption, SelectMenuType, TextInput,
    TextInputStyle,
};

use crate::control::{AccountInfo, AccountStatus, BotInfo, Connection};
use crate::ids::{Action, PASSWORD_FIELD, USERNAME_FIELD};

/// Discord shows at most 25 options in a dropdown.
pub const MAX_OPTIONS: usize = 25;

/// A message: text and its rows of buttons and dropdowns.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub content: String,
    pub components: Vec<Component>,
}

/// A pop-up form.
#[derive(Debug, Clone, PartialEq)]
pub struct Modal {
    pub custom_id: String,
    pub title: String,
    pub components: Vec<Component>,
}

/// One linked account as the account dropdown shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountChoice {
    pub account_id: String,
    pub label: String,
    pub description: Option<String>,
}

/// Everything one account's panel shows.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountView<'a> {
    pub account_id: &'a str,
    /// `None` when the account is linked but no longer in the database.
    pub info: Option<&'a AccountInfo>,
    pub status: &'a AccountStatus,
    /// Linked accounts, most recent first (the dropdown shows when there are two or more).
    pub accounts: &'a [AccountChoice],
    /// Attack bots, most recent first.
    pub bots: &'a [BotInfo],
    /// The bot preselected for Start.
    pub chosen_bot: Option<i64>,
    /// One line on top: the result of the last press.
    pub notice: Option<&'a str>,
    /// Offer "Add account" (account linking only).
    pub add_account: bool,
    /// Offer "Save password" (central command, signed out, no password in the Keychain yet).
    pub save_password: bool,
}

fn button(action: &Action, label: &str, style: ButtonStyle) -> Component {
    Component::Button(Button {
        custom_id: Some(action.encode()),
        disabled: false,
        emoji: None,
        id: None,
        label: Some(label.to_owned()),
        sku_id: None,
        style,
        url: None,
    })
}

fn row(components: Vec<Component>) -> Component {
    Component::ActionRow(ActionRow { components, id: None })
}

fn select(action: &Action, placeholder: &str, options: Vec<SelectMenuOption>) -> Component {
    Component::SelectMenu(SelectMenu {
        channel_types: None,
        custom_id: action.encode(),
        default_values: None,
        disabled: false,
        id: None,
        kind: SelectMenuType::Text,
        max_values: Some(1),
        min_values: Some(1),
        options: Some(options.into_iter().take(MAX_OPTIONS).collect()),
        placeholder: Some(placeholder.to_owned()),
        required: None,
    })
}

fn option(label: &str, value: String, description: Option<String>, default: bool) -> SelectMenuOption {
    SelectMenuOption {
        default,
        description: description.map(|text| clip(&text, 100)),
        emoji: None,
        label: clip(label, 100),
        value,
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max - 1).collect();
        out.push('…');
        out
    }
}

/// Shown to anyone not on the allowlist.
pub fn refused() -> Panel {
    Panel {
        content: "You are not allowed to control the bots on this computer.".to_owned(),
        components: Vec::new(),
    }
}

/// No account linked yet: the first-time setup.
pub fn welcome(notice: Option<&str>) -> Panel {
    let mut content = String::new();
    if let Some(notice) = notice {
        content.push_str(notice);
        content.push_str("\n\n");
    }
    content.push_str(
        "**OpenAuto remote control**\nNo account is linked yet. Link one account from this computer's database to start.",
    );
    Panel { content, components: vec![row(vec![button(&Action::Setup, "Set up account", ButtonStyle::Primary)])] }
}

/// No account in this computer's database (central command).
pub fn no_accounts(notice: Option<&str>) -> Panel {
    let mut content = notice.map(|notice| format!("{notice}\n\n")).unwrap_or_default();
    content.push_str("**OpenAuto remote control**\nThere are no initialised accounts on this computer. Initialise one in OpenAuto first.");
    Panel { content, components: Vec::new() }
}

/// The username and password form. The password never appears in the channel. `username`
/// fills the first field (Save password for a known account).
pub fn link_modal(username: Option<&str>) -> Modal {
    #[allow(deprecated)] // `TextInput::label` is replaced by the `Label` wrapper used here.
    let input = |custom_id: &str, placeholder: &str, max: u16| TextInput {
        custom_id: custom_id.to_owned(),
        id: None,
        label: None,
        max_length: Some(max),
        min_length: Some(1),
        placeholder: Some(placeholder.to_owned()),
        required: Some(true),
        style: TextInputStyle::Short,
        value: (custom_id == USERNAME_FIELD).then(|| username.map(str::to_owned)).flatten(),
    };
    let labelled = |label: &str, description: &str, input: TextInput| {
        Component::Label(Label {
            component: Box::new(Component::TextInput(input)),
            description: Some(description.to_owned()),
            id: None,
            label: label.to_owned(),
        })
    };
    Modal {
        custom_id: Action::LinkSubmit.encode(),
        title: if username.is_some() { "Save the account's password" } else { "Link an OpenAuto account" }.to_owned(),
        components: vec![
            labelled(
                "Username",
                "As in OpenAuto's account list",
                input(USERNAME_FIELD, "ventrilo", 64),
            ),
            labelled(
                "Password",
                "Kept only in this Mac's Keychain, for signing in",
                input(PASSWORD_FIELD, "game password", 128),
            ),
        ],
    }
}

/// The account found for the username: Confirm links it (it does not connect).
pub fn confirm_link(account: &AccountInfo) -> Panel {
    Panel {
        content: format!(
            "Found this account on this computer:\n**{}** (user `{}`) · {} · {} castles · {} commanders\n\nConfirm links it to Discord. Nothing is connected yet.",
            account.player_name, account.account_id, account.world, account.castle_count, account.commander_count
        ),
        components: vec![row(vec![
            button(&Action::Confirm, "Confirm", ButtonStyle::Success),
            button(&Action::Cancel, "Cancel", ButtonStyle::Secondary),
        ])],
    }
}

/// The username matched nothing (or the form was refused): try again.
pub fn link_failed(message: &str) -> Panel {
    Panel {
        content: message.to_owned(),
        components: vec![row(vec![
            button(&Action::Setup, "Try again", ButtonStyle::Primary),
            button(&Action::Cancel, "Back", ButtonStyle::Secondary),
        ])],
    }
}

/// Shown while a start or stop is under way.
pub fn working(message: &str) -> Panel {
    Panel { content: format!("⏳ {message}"), components: Vec::new() }
}

fn connection_text(connection: &Connection) -> String {
    match connection {
        Connection::Offline => "signed out (Start signs in)".to_owned(),
        Connection::Connecting => "signing in…".to_owned(),
        Connection::Ready => "connected".to_owned(),
        Connection::Failed(error) => format!("disconnected: {}", clip(error, 150)),
    }
}

/// One account: its connection, its attack bot, and the one thing to do next.
pub fn account_panel(view: &AccountView<'_>) -> Panel {
    let mut lines = Vec::new();
    if let Some(notice) = view.notice {
        lines.push(notice.to_owned());
        lines.push(String::new());
    }
    let name = view.info.map_or(view.account_id, |info| info.player_name.as_str());
    let world = view.info.map_or("?", |info| info.world.as_str());
    lines.push(format!("**{name}** ({world}) · {}", connection_text(&view.status.connection)));
    if view.info.is_none() {
        lines.push("This account is no longer in OpenAuto's database.".to_owned());
    }

    let mut components = Vec::new();
    if view.accounts.len() > 1 {
        let options = view
            .accounts
            .iter()
            .map(|choice| {
                option(&choice.label, choice.account_id.clone(), choice.description.clone(), choice.account_id == view.account_id)
            })
            .collect();
        components.push(row(vec![select(&Action::PickAccount, "Choose an account", options)]));
    }

    let bot_name = |id: i64| {
        view.bots.iter().find(|bot| bot.bot_id == id).map_or_else(|| format!("#{id}"), |bot| bot.name.clone())
    };

    if let Some(running) = view.status.running_bot() {
        lines.push(format!("Attack bot **{}** is running.", bot_name(running)));
        components.push(row(vec![button(
            &Action::Stop { account_id: view.account_id.to_owned() },
            "Stop and log out",
            ButtonStyle::Danger,
        )]));
        return Panel { content: lines.join("\n"), components };
    }

    lines.push("Attack bot is off.".to_owned());
    let chosen = view
        .chosen_bot
        .filter(|id| view.bots.iter().any(|bot| bot.bot_id == *id))
        .or_else(|| view.bots.first().map(|bot| bot.bot_id));
    match chosen {
        None => lines.push("There are no attack bots on this computer. Create one in OpenAuto first.".to_owned()),
        Some(chosen) => {
            if view.bots.len() > 1 {
                let options = view
                    .bots
                    .iter()
                    .map(|bot| {
                        option(
                            &bot.name,
                            bot.bot_id.to_string(),
                            Some(format!("{} commanders", bot.commander_count)),
                            bot.bot_id == chosen,
                        )
                    })
                    .collect();
                components.push(row(vec![select(
                    &Action::PickBot { account_id: view.account_id.to_owned() },
                    "Choose an attack bot",
                    options,
                )]));
            }
            let mut buttons = vec![button(
                &Action::Start { account_id: view.account_id.to_owned(), bot_id: chosen },
                &clip(&format!("Start {}", bot_name(chosen)), 80),
                ButtonStyle::Success,
            )];
            buttons.extend(extra_buttons(view));
            components.push(row(buttons));
        }
    }
    if chosen.is_none() {
        let buttons = extra_buttons(view);
        if !buttons.is_empty() {
            components.push(row(buttons));
        }
    }
    if view.save_password {
        lines.push("No password is saved for this account: save it once so Start can sign in.".to_owned());
    }
    Panel { content: lines.join("\n"), components }
}

fn extra_buttons(view: &AccountView<'_>) -> Vec<Component> {
    let mut buttons = Vec::new();
    if view.save_password {
        buttons.push(button(
            &Action::SavePassword { account_id: view.account_id.to_owned() },
            "Save password",
            ButtonStyle::Primary,
        ));
    }
    if view.add_account {
        buttons.push(button(&Action::Setup, "Add account", ButtonStyle::Secondary));
    }
    buttons
}

/// Every interactive id on a panel, in order; what the tests read.
pub fn actions(panel: &Panel) -> Vec<Action> {
    fn walk(component: &Component, out: &mut Vec<Action>) {
        match component {
            Component::ActionRow(row) => row.components.iter().for_each(|child| walk(child, out)),
            Component::Button(button) => out.extend(button.custom_id.as_deref().and_then(Action::decode)),
            Component::SelectMenu(menu) => out.extend(Action::decode(&menu.custom_id)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    panel.components.iter().for_each(|component| walk(component, &mut out));
    out
}

/// The option values of the first dropdown with this action, in order.
pub fn dropdown_values(panel: &Panel, action: &Action) -> Vec<String> {
    let id = action.encode();
    panel
        .components
        .iter()
        .filter_map(|component| match component {
            Component::ActionRow(row) => Some(row.components.iter()),
            _ => None,
        })
        .flatten()
        .find_map(|component| match component {
            Component::SelectMenu(menu) if menu.custom_id == id => {
                Some(menu.options.iter().flatten().map(|option| option.value.clone()).collect())
            }
            _ => None,
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> AccountInfo {
        AccountInfo {
            account_id: "ventrilo".into(),
            player_name: "Ventrilo".into(),
            world: "US1".into(),
            castle_count: 3,
            commander_count: 12,
        }
    }

    fn bots() -> Vec<BotInfo> {
        vec![
            BotInfo { bot_id: 2, name: "Rift".into(), commander_count: 6 },
            BotInfo { bot_id: 1, name: "Barons".into(), commander_count: 4 },
        ]
    }

    fn status(running: bool) -> AccountStatus {
        AccountStatus { connection: Connection::Ready, assigned_bot: Some(1), running }
    }

    fn view<'a>(info: &'a AccountInfo, status: &'a AccountStatus, bots: &'a [BotInfo]) -> AccountView<'a> {
        AccountView {
            account_id: "ventrilo",
            info: Some(info),
            status,
            accounts: &[],
            bots,
            chosen_bot: None,
            notice: None,
            add_account: true,
            save_password: false,
        }
    }

    #[test]
    fn a_running_bot_offers_only_stop() {
        let (info, status, bots) = (info(), status(true), bots());
        let panel = account_panel(&view(&info, &status, &bots));
        assert_eq!(actions(&panel), [Action::Stop { account_id: "ventrilo".into() }]);
        assert!(panel.content.contains("**Barons** is running"));
    }

    #[test]
    fn a_stopped_bot_offers_a_dropdown_most_recent_first_and_start() {
        let (info, status, bots) = (info(), status(false), bots());
        let panel = account_panel(&view(&info, &status, &bots));
        let pick = Action::PickBot { account_id: "ventrilo".into() };
        assert_eq!(
            actions(&panel),
            [pick.clone(), Action::Start { account_id: "ventrilo".into(), bot_id: 2 }, Action::Setup]
        );
        assert_eq!(dropdown_values(&panel, &pick), ["2", "1"]);
    }

    #[test]
    fn a_single_bot_needs_no_dropdown() {
        let (info, status) = (info(), status(false));
        let bots = vec![BotInfo { bot_id: 9, name: "Only".into(), commander_count: 1 }];
        let panel = account_panel(&view(&info, &status, &bots));
        assert_eq!(actions(&panel), [Action::Start { account_id: "ventrilo".into(), bot_id: 9 }, Action::Setup]);
    }

    #[test]
    fn the_chosen_bot_is_what_start_starts() {
        let (info, status, bots) = (info(), status(false), bots());
        let mut view = view(&info, &status, &bots);
        view.chosen_bot = Some(1);
        assert!(actions(&account_panel(&view)).contains(&Action::Start { account_id: "ventrilo".into(), bot_id: 1 }));
        view.chosen_bot = Some(404); // deleted since: fall back to the first
        assert!(actions(&account_panel(&view)).contains(&Action::Start { account_id: "ventrilo".into(), bot_id: 2 }));
    }

    #[test]
    fn no_bots_says_so_and_still_offers_add_account() {
        let (info, status) = (info(), status(false));
        let panel = account_panel(&view(&info, &status, &[]));
        assert_eq!(actions(&panel), [Action::Setup]);
        assert!(panel.content.contains("no attack bots"));
    }

    #[test]
    fn the_account_dropdown_appears_with_two_accounts_and_keeps_their_order() {
        let (info, status, bots) = (info(), status(true), bots());
        let accounts = vec![
            AccountChoice { account_id: "ventrilo".into(), label: "Ventrilo".into(), description: None },
            AccountChoice { account_id: "furox2022".into(), label: "Furox2022".into(), description: None },
        ];
        let mut view = view(&info, &status, &bots);
        view.accounts = &accounts;
        let panel = account_panel(&view);
        assert_eq!(actions(&panel)[0], Action::PickAccount);
        assert_eq!(dropdown_values(&panel, &Action::PickAccount), ["ventrilo", "furox2022"]);
    }

    #[test]
    fn dropdowns_stop_at_discords_limit() {
        let (info, status) = (info(), status(false));
        let many: Vec<BotInfo> =
            (0..40).map(|id| BotInfo { bot_id: id, name: format!("bot {id}"), commander_count: 1 }).collect();
        let panel = account_panel(&view(&info, &status, &many));
        assert_eq!(dropdown_values(&panel, &Action::PickBot { account_id: "ventrilo".into() }).len(), MAX_OPTIONS);
    }

    #[test]
    fn the_modal_asks_for_username_and_password() {
        let modal = link_modal(None);
        assert_eq!(Action::decode(&modal.custom_id), Some(Action::LinkSubmit));
        assert_eq!(modal.components.len(), 2);
    }

    #[test]
    fn central_command_offers_save_password_and_no_add_account() {
        let (info, status, bots) = (info(), status(false), bots());
        let mut view = view(&info, &status, &bots);
        view.add_account = false;
        view.save_password = true;
        let panel = account_panel(&view);
        assert!(actions(&panel).contains(&Action::SavePassword { account_id: "ventrilo".into() }));
        assert!(!actions(&panel).contains(&Action::Setup));
    }

    #[test]
    fn the_password_form_can_come_with_the_username_filled_in() {
        let modal = link_modal(Some("ventrilo"));
        let Component::Label(label) = &modal.components[0] else { panic!("label") };
        let Component::TextInput(input) = label.component.as_ref() else { panic!("input") };
        assert_eq!(input.value.as_deref(), Some("ventrilo"));
    }

    #[test]
    fn confirm_names_the_account_and_says_nothing_connects() {
        let panel = confirm_link(&info());
        assert!(panel.content.contains("**Ventrilo**") && panel.content.contains("Nothing is connected"));
        assert_eq!(actions(&panel), [Action::Confirm, Action::Cancel]);
    }
}
