# Chat bots

Admins can create, rotate or remove chat bots in [Administration → Chat bots](/admin/bots). Each change requires confirmation and is recorded in the admin log. You can also manage bots from the same machine as Shrine:

```sh
shrine bot add Helper --owner YourName  # --owner is optional
shrine bot list
shrine bot token Helper                # replaces the old token
shrine bot remove Helper                # revokes access and retires the name
```

Creation and rotation show the token once. Keep it in a secret store; anyone with it can act as that bot. Owner is for attribution; the bot token does not give access to the owner's account. Bots appear online in stable and lazer, but cannot play or sign into a game or website account, and do not count toward player totals or rankings. Retired names stay reserved so old chat cannot be attributed to another account. The built-in `Shrine` bot is not managed this way.

## API

Use `https://osu.<domain>` and send `Authorization: Bearer <token>` on every request. Tokens only work on this API. Never put them in a URL. The limit per bot is two requests per second sustained, with a burst of 12. On `429`, wait for `Retry-After` before retrying.

| Method and path | Request and result |
|---|---|
| `PUT /api/bot/v1/channels/%23osu` | Join the public channel `#osu` (`204`). URL-encode `#` as `%23`. Join again after a server restart. |
| `DELETE /api/bot/v1/channels/%23osu` | Leave the channel (`204`). Bots cannot join private match or spectator channels. |
| `POST /api/bot/v1/messages` | JSON `{"channel":"#osu","text":"Hello!"}` for a joined channel, or `{"target_id":42,"text":"Hello!"}` for a PM. Returns `201` with `{"message_id":123}`. Normal PM blocks and friends-only settings apply. |
| `GET /api/bot/v1/events` | Long-poll for PMs and messages in joined channels, excluding the bot's own channel messages. Optional `wait` is seconds (default and maximum 25; `0` returns immediately). Optional `prefix`, e.g. `?prefix=%21helper`, discards queued messages that don't start with that text. |

Long polling only needs an HTTP client. Keep one poll open at a time; a second returns `409`. An empty poll returns `{"messages":[]}`. A response with a channel message might look like this (`channel` is `null` for PMs, which have a `target_id`):

```json
{"messages":[{"message_id":123,"sender_id":42,"sender":"Player","channel":"#osu","target_id":null,"text":"!helper hello"}]}
```

Returning a batch consumes it; this is a live inbox, not chat history. The queue holds the latest 128 messages per bot and is cleared at restart. When it overflows, the next batch includes a `dropped` count. Missing or revoked tokens return `401`; sending to a channel you have not joined or to a user who does not accept the PM returns `403`.
