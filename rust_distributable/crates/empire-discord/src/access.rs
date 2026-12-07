//! Who may press the buttons. Checked on every interaction, not only on `/openauto`.

use crate::config::AccessConfig;

/// The facts about the person pressing, taken from the interaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caller {
    pub user_id: u64,
    /// `None` in a DM.
    pub guild_id: Option<u64>,
    pub role_ids: Vec<u64>,
    /// The member has the Administrator permission in this server.
    pub administrator: bool,
}

/// Allowed when the server is acceptable and any of user id, role or administrator matches.
/// An empty configuration allows nobody.
pub fn allowed(config: &AccessConfig, caller: &Caller) -> bool {
    if let Some(guild) = caller.guild_id
        && !config.guild_ids.is_empty()
        && !config.guild_ids.contains(&guild)
    {
        return false;
    }
    if config.user_ids.contains(&caller.user_id) {
        return true;
    }
    // Roles and the Administrator permission only mean something inside a server.
    caller.guild_id.is_some()
        && (caller.role_ids.iter().any(|role| config.role_ids.contains(role))
            || (config.guild_administrators && caller.administrator))
}

/// Nobody could ever be allowed: worth a warning at start.
pub fn allows_nobody(config: &AccessConfig) -> bool {
    config.user_ids.is_empty() && config.role_ids.is_empty() && !config.guild_administrators
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(user_id: u64, guild_id: Option<u64>) -> Caller {
        Caller { user_id, guild_id, ..Caller::default() }
    }

    #[test]
    fn an_empty_allowlist_refuses_everyone_even_administrators() {
        let config = AccessConfig::default();
        assert!(allows_nobody(&config));
        assert!(!allowed(&config, &Caller { administrator: true, ..caller(1, Some(9)) }));
    }

    #[test]
    fn a_listed_user_is_allowed_in_a_server_and_in_dms() {
        let config = AccessConfig { user_ids: vec![7], ..AccessConfig::default() };
        assert!(allowed(&config, &caller(7, Some(9))));
        assert!(allowed(&config, &caller(7, None)));
        assert!(!allowed(&config, &caller(8, Some(9))));
    }

    #[test]
    fn a_role_counts_only_in_a_server() {
        let config = AccessConfig { role_ids: vec![55], ..AccessConfig::default() };
        let mut member = caller(8, Some(9));
        member.role_ids = vec![1, 55];
        assert!(allowed(&config, &member));
        member.guild_id = None;
        assert!(!allowed(&config, &member));
    }

    #[test]
    fn administrators_only_when_switched_on() {
        let admin = Caller { administrator: true, ..caller(8, Some(9)) };
        assert!(!allowed(&AccessConfig { user_ids: vec![1], ..AccessConfig::default() }, &admin));
        assert!(allowed(&AccessConfig { guild_administrators: true, ..AccessConfig::default() }, &admin));
    }

    #[test]
    fn another_server_is_refused_even_for_a_listed_user() {
        let config = AccessConfig { user_ids: vec![7], guild_ids: vec![9], ..AccessConfig::default() };
        assert!(allowed(&config, &caller(7, Some(9))));
        assert!(!allowed(&config, &caller(7, Some(10))));
    }
}
