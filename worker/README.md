# Soundboard service

A small Cloudflare Worker that lets discord-clip upload clips to Discord soundboards (#76). Each friend group hosts its own copy with its own bot, on Cloudflare's free plan.

The bot token lives only in the Worker. The app only knows the Worker's URL and, optionally, an upload key. Keep both private: anyone who has them can upload sounds to your servers.

## Setup

1. **Discord bot:** in the [Developer Portal](https://discord.com/developers/applications), create an application. On its **Bot** tab:
   - Click **Reset Token** and copy the token.
   - Turn **Public Bot** on only if other people should be able to add the bot to servers they manage.
   - No privileged intents are needed.
2. **Cloudflare:** create a free account. Under **Workers & Pages**, create a Worker from the **Hello World** template. Pick a hard-to-guess name, since it becomes part of the URL.
3. **Secrets:** in the Worker, open **Settings → Variables and Secrets** and add:
   - `DISCORD_BOT_TOKEN` (type Secret): the token from step 1.
   - `UPLOAD_KEY` (type Secret): optional, any random text.
4. **Deploy:** install [Node.js](https://nodejs.org), then in this folder:
   ```sh
   cp wrangler.example.jsonc wrangler.jsonc   # then set "name" to your Worker's name
   npx wrangler login
   npx wrangler deploy
   ```
   Without Node, paste `src/index.js` into the Worker's code editor in the dashboard and click **Deploy**.
5. **Check:** open the Worker's URL. It should answer `{"ok":true,"bot":{...}}`. If you set an upload key, it answers 401 instead, which also shows it's running.

### Optional: post invite links when the bot joins a server

The bot can post an invite link to every new server it's added to, in a channel you pick in the app (Settings → Soundboard → **Invite links channel**). The channel is stored in the Worker, so it's the same for everyone using it.

1. **Storage:** in this folder, run `npx wrangler kv namespace create SETTINGS`. In `wrangler.jsonc`, add the `kv_namespaces` line it prints (see `wrangler.example.jsonc`), then `npx wrangler deploy`. Or in the dashboard: **Storage & Databases → KV**, create a namespace, then in the Worker **Settings → Bindings → Add → KV namespace** with the name `SETTINGS`.
2. **Public key:** in the Developer Portal, copy the **Public Key** from the app's **General Information** tab. Add it to the Worker as `DISCORD_PUBLIC_KEY` (type Text or Secret).
3. **Events:** in the Developer Portal's **Webhooks** tab, set the **Endpoint URL** to `https://<your worker>/events`, turn **Events** on and tick **Application Authorized**. Discord checks the URL when you save; that only works after step 2 is deployed.
4. **Channel:** pick it in the app. The bot must be allowed to send messages there.

The bot makes a never-expiring invite on the server's system channel, or else the first channel it may make invites on. It's added with **Create Invite** for this; servers that added it before may not give it that (most do, through @everyone). Each server is posted about once: adding the bot to it again later doesn't post again.

Without an upload key, anyone with the Worker's URL can change the channel, just as they can upload.

## API

Every request sends `Authorization: Key <UPLOAD_KEY>` when a key is set.

`user` is the Discord user id of the person using the app. The Worker only shows and uploads to servers that both the bot and that user are in. The id isn't verified (there's no Discord sign-in), so the URL and the key are what actually keep strangers out.

| Request | Answer |
| --- | --- |
| `GET /` | `{ ok, bot: { id, name } }` |
| `GET /servers` | `{ servers: [{ id, name, icon, can_upload }] }`: all the bot's servers, in one Discord call. `can_upload` is false when the bot lacks **Create Expressions** there. The app hides servers the user isn't in by asking for each one's soundboard. |
| `GET /servers/<server id>?user=<id>` | `{ id, name, icon, tier, used, total, sounds: [{ id, name, emoji, volume, available, by_bot }] }`. `total` is `null` when Discord gave the server extra slots it doesn't report. `by_bot` is true for sounds the bot added, the only ones it can change or delete. A user who isn't in the server gets `403 { error, not_member: true }`. |
| `POST /invites` with `{ "links": "<pasted text>" }` | `{ servers: [{ id, name, icon, has_bot, install_url }], invalid: [codes] }`: at most 25 invite links at once. |
| `POST /upload` with `{ user, guild, name, sound, emoji?, volume? }` | `201 { id, name }`. `sound` is `data:audio/mpeg;base64,…` (or `audio/ogg`), at most 512 KB and 5.2 s; `name` is 2–32 characters; `emoji` is a Unicode emoji or a custom emoji id; `volume` is 0–1. |
| `PATCH /sounds/<server id>/<sound id>?user=<id>` with `{ name?, emoji?, volume? }` | `{ id, name, emoji, volume }`. Changes one of the bot's sounds; an empty `emoji` removes it. Same rules as `/upload`. |
| `DELETE /sounds/<server id>/<sound id>?user=<id>` | `204`. Deletes one of the bot's sounds. |
| `GET /servers/<server id>/channels?user=<id>` | `{ channels: [{ id, name }] }`: the server's text channels the bot may send messages in, in Discord's order. |
| `GET /settings` | `{ available, events, announce_channel }`. `available` is false without the `SETTINGS` storage; `events` is false without `DISCORD_PUBLIC_KEY`. `announce_channel` is `null` (off) or `{ id, name, guild_id, guild_name }`, with `missing: true` when the bot can't see the channel any more. |
| `PUT /settings` with `{ user, announce_channel: "<channel id>" \| null }` | Same as `GET /settings`. Checks the user is in that channel's server and the bot may send messages there. `null` turns it off. |
| `POST /events` | Discord's webhook events, checked by Discord's signature instead of the upload key. |

Errors come back as `{ error }` with a matching status code. When Discord refused, the answer also carries Discord's own reply as `discord`. The server's audit log names the user id of whoever uploaded, changed or deleted a sound. Sounds added by people (not the bot) can't be changed or deleted: Discord refuses with 403.

**Updating:** after pulling a newer version, deploy again (`npx wrangler deploy` in this folder). The secrets stay.

The bot is added with only the **Create Expressions** and **Create Invite** permissions, so it can add sounds and change or delete its own, but not anyone else's.
