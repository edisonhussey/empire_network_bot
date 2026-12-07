//! The `custom_id` carried by every button, dropdown and modal.
//!
//! Everything a press needs (which account, which bot) is in the id itself, so the menus are
//! stateless: a panel posted before a service restart still works after it. The one exception
//! is the password between the modal and Confirm, which lives in memory (`flow.rs`).

/// Prefix of every id we create; anything else is not ours.
const PREFIX: &str = "oa";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// "Set up account" / "Add account": opens the link modal.
    Setup,
    /// The link modal's submit (username, password).
    LinkSubmit,
    /// Confirm the account found for the username just given.
    Confirm,
    /// Drop a pending link and go back.
    Cancel,
    /// The account dropdown; the account is the selected value.
    PickAccount,
    /// The attack bot dropdown on one account's panel; the bot is the selected value.
    PickBot { account_id: String },
    Start { account_id: String, bot_id: i64 },
    Stop { account_id: String },
    /// Central command: opens the password form for one account, its username filled in.
    SavePassword { account_id: String },
}

pub const USERNAME_FIELD: &str = "username";
pub const PASSWORD_FIELD: &str = "password";

impl Action {
    pub fn encode(&self) -> String {
        match self {
            Self::Setup => format!("{PREFIX}:setup"),
            Self::LinkSubmit => format!("{PREFIX}:link"),
            Self::Confirm => format!("{PREFIX}:confirm"),
            Self::Cancel => format!("{PREFIX}:cancel"),
            Self::PickAccount => format!("{PREFIX}:acct"),
            Self::PickBot { account_id } => format!("{PREFIX}:bot:{account_id}"),
            Self::Start { account_id, bot_id } => format!("{PREFIX}:start:{account_id}:{bot_id}"),
            Self::Stop { account_id } => format!("{PREFIX}:stop:{account_id}"),
            Self::SavePassword { account_id } => format!("{PREFIX}:pw:{account_id}"),
        }
    }

    pub fn decode(id: &str) -> Option<Self> {
        let rest = id.strip_prefix(PREFIX)?.strip_prefix(':')?;
        let (verb, argument) = rest.split_once(':').unwrap_or((rest, ""));
        let account = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        Some(match verb {
            "setup" => Self::Setup,
            "link" => Self::LinkSubmit,
            "confirm" => Self::Confirm,
            "cancel" => Self::Cancel,
            "acct" => Self::PickAccount,
            "bot" => Self::PickBot { account_id: account(argument)? },
            "stop" => Self::Stop { account_id: account(argument)? },
            "pw" => Self::SavePassword { account_id: account(argument)? },
            "start" => {
                let (account_id, bot) = argument.rsplit_once(':')?;
                Self::Start { account_id: account(account_id)?, bot_id: bot.parse().ok()? }
            }
            _ => return None,
        })
    }

    /// Presses that may take longer than Discord's three seconds: answered with a deferred
    /// update first, then edited.
    pub fn is_slow(&self) -> bool {
        matches!(self, Self::Start { .. } | Self::Stop { .. } | Self::Confirm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_round_trips() {
        let actions = [
            Action::Setup,
            Action::LinkSubmit,
            Action::Confirm,
            Action::Cancel,
            Action::PickAccount,
            Action::PickBot { account_id: "ventrilo".into() },
            Action::Start { account_id: "furox_2022".into(), bot_id: 12 },
            Action::Stop { account_id: "ventrilo".into() },
            Action::SavePassword { account_id: "ventrilo".into() },
        ];
        for action in actions {
            assert_eq!(Action::decode(&action.encode()), Some(action.clone()), "{action:?}");
            assert!(action.encode().len() <= 100, "Discord caps custom ids at 100 characters");
        }
    }

    #[test]
    fn foreign_or_broken_ids_are_ignored() {
        for id in ["", "oa", "xx:setup", "oa:nope", "oa:stop:", "oa:start:ventrilo", "oa:start:ventrilo:x", "oa:start::3"] {
            assert_eq!(Action::decode(id), None, "{id}");
        }
    }

    #[test]
    fn only_work_that_touches_the_game_or_keychain_is_deferred() {
        assert!(Action::Start { account_id: "a".into(), bot_id: 1 }.is_slow());
        assert!(Action::Confirm.is_slow());
        assert!(!Action::PickAccount.is_slow());
        assert!(!Action::Setup.is_slow());
    }
}
