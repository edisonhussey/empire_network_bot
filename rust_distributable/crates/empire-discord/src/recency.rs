//! Linked accounts and what was used last, kept in `<data dir>/discord_state.json`.
//!
//! Dropdowns list the most recently used account or bot first, so in a hurry (a rift raid going
//! wrong) the right choice is already on top. The file holds ids and times only, never a
//! password, and is rewritten whole through a temporary file so a crash cannot leave half of it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecencyData {
    /// Linked account id → when it was last used (or linked).
    pub accounts: BTreeMap<String, i64>,
    /// Attack bot id → when it was last started from Discord.
    pub bots: BTreeMap<i64, i64>,
}

impl RecencyData {
    pub fn link(&mut self, account_id: &str, now_ms: i64) {
        self.accounts.insert(account_id.to_owned(), now_ms);
    }

    pub fn unlink(&mut self, account_id: &str) {
        self.accounts.remove(account_id);
    }

    pub fn is_linked(&self, account_id: &str) -> bool {
        self.accounts.contains_key(account_id)
    }

    /// Mark a linked account used; an unlinked one stays unlinked.
    pub fn touch_account(&mut self, account_id: &str, now_ms: i64) {
        if let Some(at) = self.accounts.get_mut(account_id) {
            *at = now_ms;
        }
    }

    pub fn touch_bot(&mut self, bot_id: i64, now_ms: i64) {
        self.bots.insert(bot_id, now_ms);
    }

    /// Linked accounts, most recently used first (ties by name).
    pub fn accounts_by_recency(&self) -> Vec<String> {
        let mut accounts: Vec<(&String, i64)> = self.accounts.iter().map(|(id, at)| (id, *at)).collect();
        accounts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        accounts.into_iter().map(|(id, _)| id.clone()).collect()
    }

    /// Order any list of accounts the same way as bots: used ones newest first, then the rest
    /// in their given order (central command lists every account of the database).
    pub fn order_accounts<T>(&self, accounts: &mut [T], id: impl Fn(&T) -> &str) {
        accounts.sort_by_key(|account| std::cmp::Reverse(self.accounts.get(id(account)).copied().unwrap_or(i64::MIN)));
    }

    /// Order any list of bots: used ones newest first, then the never-used in their given order.
    pub fn order_bots<T>(&self, bots: &mut [T], id: impl Fn(&T) -> i64) {
        // A stable sort keeps the library's own (alphabetical) order among equals.
        bots.sort_by_key(|bot| std::cmp::Reverse(self.bots.get(&id(bot)).copied().unwrap_or(i64::MIN)));
    }
}

/// The file behind [`RecencyData`].
#[derive(Debug, Clone)]
pub struct RecencyFile {
    path: PathBuf,
}

impl RecencyFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A missing or unreadable file is an empty history, never an error: the bot must work.
    pub fn read(&self) -> RecencyData {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn write(&self, data: &RecencyData) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(data)?)?;
        std::fs::rename(temporary, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_come_most_recent_first() {
        let mut data = RecencyData::default();
        data.link("ventrilo", 10);
        data.link("alpha", 20);
        data.link("beta", 20);
        data.touch_account("ventrilo", 30);
        assert_eq!(data.accounts_by_recency(), ["ventrilo", "alpha", "beta"]);
    }

    #[test]
    fn touching_an_unlinked_account_does_not_link_it() {
        let mut data = RecencyData::default();
        data.touch_account("ghost", 5);
        assert!(!data.is_linked("ghost"));
    }

    #[test]
    fn used_bots_lead_and_unused_keep_library_order() {
        let mut data = RecencyData::default();
        data.touch_bot(3, 100);
        data.touch_bot(1, 200);
        let mut bots = vec![1, 2, 3, 4];
        data.order_bots(&mut bots, |id| *id);
        assert_eq!(bots, [1, 3, 2, 4]);
    }

    #[test]
    fn every_account_can_be_ordered_by_last_use() {
        let mut data = RecencyData::default();
        data.link("ventrilo", 5);
        data.link("pingpoko", 9);
        let mut accounts = vec!["alpha", "ventrilo", "pingpoko", "beta"];
        data.order_accounts(&mut accounts, |id| id);
        assert_eq!(accounts, ["pingpoko", "ventrilo", "alpha", "beta"]);
    }

    #[test]
    fn the_file_round_trips_and_a_missing_one_is_empty() {
        let dir = std::env::temp_dir().join(format!("oa-discord-recency-{}", std::process::id()));
        let file = RecencyFile::new(dir.join("discord_state.json"));
        assert_eq!(file.read(), RecencyData::default());
        let mut data = RecencyData::default();
        data.link("ventrilo", 1);
        data.touch_bot(7, 2);
        file.write(&data).unwrap();
        assert_eq!(file.read(), data);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_file_is_an_empty_history() {
        let dir = std::env::temp_dir().join(format!("oa-discord-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("discord_state.json");
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(RecencyFile::new(&path).read(), RecencyData::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
