# Discord remote control: setup

How the bot works: [`../architecture/system/discord.md`](../architecture/system/discord.md).

## 1. The bot token

In the [Discord developer portal](https://discord.com/developers/applications), application **open_auto**
(Application ID `1579339585576640652`) → **Bot** → **Reset Token**, copy it. Never paste it into a chat or commit it.
Put it in **one** of:

* `~/Library/Application Support/com.openauto.desktop/discord.json` (the service's data folder, see
  [`running.md`](running.md); outside git), as `"token"`, then `chmod 600` the file; or
* the environment variable `OPENAUTO_DISCORD_TOKEN` of the process that starts the service (wins over the file).

No privileged gateway intent is needed. Invite the bot with the `applications.commands` and `bot` scopes (OAuth2 → URL
Generator); it needs no channel permissions because it only answers its own command.

## 2. `discord.json`

```json
{
  "enabled": true,
  "token": "PASTE-THE-BOT-TOKEN-HERE",
  "access": {
    "user_ids": [123456789012345678],
    "role_ids": [],
    "guild_administrators": false,
    "guild_ids": []
  },
  "command_guild_id": 987654321098765432
}
```

| Field | Meaning |
| --- | --- |
| `enabled` | `false` keeps the bot off without deleting the file (default `true`) |
| `token` | The bot token (or use `OPENAUTO_DISCORD_TOKEN`) |
| `access.user_ids` | Discord user ids allowed everywhere, DMs included (Discord: Settings → Advanced → Developer Mode, then right-click yourself → Copy User ID) |
| `access.role_ids` | A server member with any of these roles is allowed |
| `access.guild_administrators` | Members with the server's Administrator permission are allowed |
| `access.guild_ids` | When not empty, every other server is refused |
| `account_linking` | Leave out (false): central command, every account of this computer listed. `true`: only accounts linked through Discord (for other users later) |
| `command_guild_id` | Register `/openauto` in this server only: it appears at once (global registration can take a while) |

Nothing in `access` allows **nobody**; the service log says so at start. An unknown field is refused, so a typo cannot
silently open or close access.

## 3. Start and use

Restart the service (the process_monitor card or `oa web`). The log shows `discord: ready`. In Discord type
`/openauto` → pick the account (every account of this computer is listed) → **Start** / **Stop and log out**. If the
account is signed out and no password is saved yet, press **Save password** once. (With `"account_linking": true`
the first time is **Set up account** → username and password → **Confirm** instead.)

## Files it keeps

| File | Holds |
| --- | --- |
| `<data dir>/discord.json` | token and allowlist (you write it) |
| `<data dir>/discord_state.json` | linked account ids, last-used times of accounts and bots |
| Keychain item `OpenAuto Discord` / `<account id>` | the linked account's password |

To unlink an account: delete its line from `discord_state.json` and its Keychain item
(`security delete-generic-password -s "OpenAuto Discord" -a <account id>`).
