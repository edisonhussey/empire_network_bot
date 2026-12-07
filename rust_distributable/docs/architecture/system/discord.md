# Discord remote control

An allowed Discord user types `/openauto` and gets a private panel (only they see it) of buttons and dropdowns that
start or stop an account's attack bot on this computer. Setup and the config file: [`../../operations/discord.md`](../../operations/discord.md).
Why it was built: [problem 54](../../problems/54.md).

## Pieces

```text
Discord ──gateway (one shard, no intents)──► crates/empire-discord ──Control trait──► empire-daemon/src/discord.rs ──► store, sessions
                                              │ gateway.rs   Twilight only here                (same calls as the window)
                                              │ flow.rs      what each press does
                                              │ views.rs     each screen as pure data
                                              │ access.rs    allowlist, checked on every press
                                              │ secrets.rs   passwords in the macOS Keychain
                                              │ recency.rs   linked accounts + most recently used, discord_state.json
                                              │ ids.rs       custom_id of every button
                                              └ config.rs    discord.json / OPENAUTO_DISCORD_TOKEN
```

* **`crates/empire-discord`** knows nothing about the daemon, the database or HTTP. Everything Discord can reach is the
  `Control` trait in `control.rs`: list accounts, list attack bots, read one account's status, start one attack bot,
  stop it. Creating or editing bots, other bot kinds and everything else are deliberately not on it.
* **`crates/empire-daemon/src/discord.rs`** implements `Control` with the functions the window's buttons use, so no rule
  is duplicated: sign-in is `initialize_account` with `keep_stored_map` (the database is the map: no window is read again except the one `gaa` the login needs, and no tower is pruned) and the 50-field radius in every kingdom ([problem 55](../../problems/55.md)), Start runs
  `plans::require_plans`, `plans::require_ready_account` and `plans::reset_safety_for_manual_start` (shared with the
  Control Panel's Start) and then `subscribe_account_mode(.., running = true)`; Stop is `stop_account_mode` followed by `direct_disconnect` (the window's Log out). Both write
  an event (`discord.start`, `discord.stop`) to the account's log.
* The daemon starts the bot from `serve()` only when it is configured; otherwise nothing changes.

## Library: Twilight

Twilight 0.18 (`twilight-gateway`, `twilight-http`, `twilight-model`), with `native-tls` so no second TLS stack is
compiled. Chosen over serenity/poise because the bot only needs interactions: no cache, no command framework, no
message reading. Twilight is split into small crates, runs one shard with **no intents** (interactions arrive regardless,
so no privileged intent has to be switched on in the developer portal) and holds almost no memory. poise would add a
framework whose prefix commands, cache and context types this bot never uses.

## Two modes: central command (now) and account linking (asleep)

**Central command** is the default (`"account_linking": false` or absent). This computer is the command centre and the
bot serves its owner only (the allowlist is the owner's Discord user id): every initialised account in the database is
listed, most recently used first, with no setup step. A Start that needs a sign-in uses the password saved in the
Keychain; when none is saved, the panel offers **Save password** (the form with the username filled in), which saves
it without a Confirm step. A connected account starts without any password.

**Account linking** (`"account_linking": true`) is kept, tested and asleep, for when other people verify through
Discord: only accounts linked with username + password and **Confirm** are listed, and the welcome screen and
**Add account** come back. A later access-token check for those people would sit in `access.rs` next to the allowlist.

## The flow (account linking; central command skips the first three screens)

| Screen | Shown when | Offers |
| --- | --- | --- |
| Welcome | no account linked yet | **Set up account** |
| Link form (modal) | Set up / Add account | Username, Password |
| Found account | the username matches an initialised account (account id or in-game name, any case) | **Confirm**, Cancel |
| Account, bot off | a linked account whose attack bot is off | account dropdown (2+ accounts), bot dropdown (2+ bots), **Start &lt;bot&gt;**, Add account |
| Account, bot on | the attack bot is running and the account has a session (after a service restart a bot left "running" shows as off) | account dropdown (2+ accounts), **Stop and log out** only |
| Refused | the presser is not allowed | nothing |

* **Setup** uses a modal, not chat messages, so the password is never posted in a channel and there is no message to
  delete. Confirm saves the password in the Keychain and marks the account linked; it **does not connect**.
* **Start** is state aware: a ready account starts at once (the Keychain is not read); a connecting one is waited for;
  a signed-out or failed one is signed in with the stored password first, then waited for (up to 3 minutes, only a
  `Failed` phase ends the wait early because the supervisor retries a dropped socket). The panel shows "Starting…"
  meanwhile (deferred response, then edits: Discord allows 15 minutes).
* **Standalone attack bots only.** The bot dropdown lists attack bots with no support object; one that carries a
  resource or recruit side is a combination with its own options and is not offered (Start refuses its id too).
  Start also switches the account's recruit and resource bots off, so only the attack bot runs. Every combination
  stays a window choice; offering them in Discord would mean hundreds of entries.
* **Stop** switches the attack bot off **and logs the account out**, exactly as the window's Log out: the session ends and is not reconnected, and the account's other bots go off with it. The next Start signs in again from the Keychain.
* A double press is ignored while a start or stop for the same account is under way.
* Ids are stateless (`oa:start:<account>:<bot>`), so a panel posted before a restart still works. The only state in
  memory is the password between the modal and Confirm, per Discord user, forgotten after 10 minutes.

## Recency

`<data dir>/discord_state.json` holds linked account ids and bot ids with the time each was last used (ids and times
only). Dropdowns put the most recently used first, so in an emergency (a rift raid going wrong) the right account and
bot are already on top; never-used bots follow in the library's alphabetical order. The bot preselected for Start is
the one picked, else the account's assigned bot, else the most recent. A missing or corrupt file is an empty history;
writes go through a temporary file.

## Security

* **Allowlist, fail closed.** `access` in `discord.json`: user ids, role ids, the server's Administrator permission
  (`guild_administrators`, off by default) and an optional server allowlist. Nothing configured allows nobody. It is
  checked on every press, not only on `/openauto`, and the panel is ephemeral.
* **Passwords** live only in the login Keychain (service `OpenAuto Discord`, account = account id). They are written and
  read through `/usr/bin/security`, so the item's access list names that Apple-signed tool and a rebuilt service reads it
  without a prompt; the password goes in on stdin as hex, never on a command line. They are never logged
  (`Secret` prints `***`, interaction inputs are not logged), never stored in the database or a file, and only sent to
  the game's own login. The token is never printed either (`DiscordConfig`'s `Debug` hides it).
* Account names that would need quoting are refused before they reach the Keychain.

## Tests

`cargo test -p empire-discord` (48, plus an ignored real Keychain round trip: `-- --ignored keychain`) and
`cargo test -p empire-daemon discord::`. The whole flow (setup, expiry, another user, refusals, start with and without
sign-in, stop, recency order and its persistence) runs against a fake `Control` in `flow/tests.rs`; every screen's
buttons are checked in `views.rs`; Discord's own JSON for a member, a modal with labels and the slash command is parsed
in `gateway.rs`. Not tested here: a live Discord connection (needs the token).
