// Soundboard service for discord-clip (issue #76).
//
// Holds the group's bot token (secret DISCORD_BOT_TOKEN) and uploads clips to
// soundboards for the app. An optional secret UPLOAD_KEY must then be sent by
// the app as `Authorization: Key <key>`.
//
// Endpoints (see README.md for the shapes):
//   GET  /                         checks the token works
//   GET  /servers                  the bot's servers (one Discord call)
//   GET  /servers/<id>?user=<id>   one server's soundboard, if the user is in it
//   POST /invites                  invite links -> servers missing the bot
//   POST /upload                   adds a sound
//   PATCH  /sounds/<server>/<sound>?user=<id>   changes one of the bot's sounds
//   DELETE /sounds/<server>/<sound>?user=<id>   deletes one of the bot's sounds
//   GET  /servers/<id>/channels?user=<id>       text channels the bot can post in
//   GET  /settings                 the shared settings (#94)
//   PUT  /settings                 changes them
//   POST /events                   Discord's webhook events (signed by Discord,
//                                  so no upload key): posts an invite link when
//                                  the bot is added to a server (#94)
//
// The free plan allows 50 Discord calls per request, so every request makes
// only a few.

const API = "https://discord.com/api/v10";

// Permission bits (BigInt: they don't fit in 32 bits).
const CREATE_INSTANT_INVITE = 1n << 0n;
const ADMINISTRATOR = 1n << 3n;
const VIEW_CHANNEL = 1n << 10n;
const SEND_MESSAGES = 1n << 11n;
const CREATE_GUILD_EXPRESSIONS = 1n << 43n;
const ALL_PERMISSIONS = (1n << 64n) - 1n;
// Create Invite lets the bot post an invite link to a server it's added to.
const PERMISSIONS = String(CREATE_GUILD_EXPRESSIONS | CREATE_INSTANT_INVITE);

// Channel types the bot can post in: text and announcement channels.
const TEXT_CHANNELS = [0, 5];

// KV keys (binding SETTINGS).
const ANNOUNCE_CHANNEL = "announce_channel";
const ANNOUNCED = "announced:";

// Soundboard slots per boost tier. Discord doesn't report the limit.
const SLOTS = [8, 24, 36, 48];

const MAX_SOUND_BYTES = 512 * 1024;
const SNOWFLAKE = /^\d{15,21}$/;
const INVITE = /(?:discord\.gg|discord(?:app)?\.com\/invite)\/([A-Za-z0-9-]{2,32})/g;
const MAX_INVITES = 25;

export default {
  async fetch(request, env, ctx) {
    try {
      if (!env.DISCORD_BOT_TOKEN) {
        return json({ error: "DISCORD_BOT_TOKEN is not set on this Worker." }, 500);
      }
      const url = new URL(request.url);
      const path = url.pathname.replace(/\/+$/, "") || "/";
      // Discord signs these instead of sending the upload key.
      if (request.method === "POST" && path === "/events") {
        return await events(request, env, ctx);
      }
      if (!keyOk(request, env)) {
        return json({ error: "Wrong or missing upload key." }, 401);
      }

      const one = path.match(/^\/servers\/(\d{15,21})$/);
      const channels = path.match(/^\/servers\/(\d{15,21})\/channels$/);
      if (request.method === "GET" && channels) {
        return await serverChannels(env, channels[1], userParam(url));
      }
      if (request.method === "GET" && path === "/settings") return await getSettings(env);
      if (request.method === "PUT" && path === "/settings") {
        return await putSettings(env, await body(request));
      }
      if (request.method === "GET" && path === "/") return await status(env);
      if (request.method === "GET" && path === "/servers") {
        return await servers(env);
      }
      if (request.method === "GET" && one) {
        return await server(env, one[1], userParam(url));
      }
      if (request.method === "POST" && path === "/invites") {
        return await invites(env, await body(request));
      }
      if (request.method === "POST" && path === "/upload") {
        return await upload(env, await body(request));
      }
      const sound = path.match(/^\/sounds\/(\d{15,21})\/(\d{15,21})$/);
      if (request.method === "PATCH" && sound) {
        return await editSound(env, sound[1], sound[2], userParam(url), await body(request));
      }
      if (request.method === "DELETE" && sound) {
        return await deleteSound(env, sound[1], sound[2], userParam(url));
      }
      return json({ error: "Not found." }, 404);
    } catch (e) {
      if (e instanceof BadRequest) return json({ error: e.message, ...e.extra }, e.status);
      if (e instanceof DiscordError) {
        return json({ error: e.message, discord: e.body }, e.status);
      }
      return json({ error: String(e) }, 500);
    }
  },
};

async function status(env) {
  const me = await discord(env, "GET", "/users/@me");
  return json({ ok: true, bot: { id: me.id, name: me.username } });
}

// The bot's servers, in one Discord call. Whether the user is in one is
// checked per server by /servers/<id> (which the app asks for anyway, for the
// slots) and again on upload, so no single request nears the free plan's 50
// Discord calls.
async function servers(env) {
  const guilds = await botGuilds(env);
  return json({
    servers: guilds.map((g) => ({
      id: g.id,
      name: g.name,
      icon: iconUrl(g),
      can_upload: canUpload(g.permissions),
    })),
  });
}

// One server's soundboard.
async function server(env, guildId, user) {
  await requireMember(env, guildId, user);
  const g = await discord(env, "GET", `/guilds/${guildId}`);
  const list = await discord(env, "GET", `/guilds/${guildId}/soundboard-sounds`);
  const sounds = list.items || [];
  const tier = g.premium_tier || 0;
  // Servers with this feature get extra slots by an amount Discord doesn't say.
  const total = (g.features || []).includes("MORE_SOUNDBOARD") ? null : SLOTS[tier] ?? null;
  const bot = botId(env);
  return json({
    id: g.id,
    name: g.name,
    icon: iconUrl(g),
    tier,
    used: sounds.length,
    total,
    sounds: sounds.map((s) => ({
      id: s.sound_id,
      name: s.name,
      emoji: s.emoji_name || s.emoji_id || null,
      volume: s.volume ?? 1,
      available: s.available !== false,
      // Only these can be changed or deleted: the bot has Create
      // Expressions, not Manage Expressions.
      by_bot: !!bot && s.user?.id === bot,
    })),
  });
}

// Pasted text with invite links -> the servers they lead to, and an install
// link for each one the bot isn't in yet.
async function invites(env, input) {
  const text = Array.isArray(input.links) ? input.links.join("\n") : String(input.links ?? "");
  const codes = [...new Set([...text.matchAll(INVITE)].map((m) => m[1]))];
  if (codes.length === 0) throw new BadRequest("No invite links found.");
  if (codes.length > MAX_INVITES) {
    throw new BadRequest(`At most ${MAX_INVITES} invite links at once.`);
  }
  const app = await discord(env, "GET", "/oauth2/applications/@me");
  const have = new Set((await botGuilds(env)).map((g) => g.id));
  const found = new Map();
  const invalid = [];
  for (const code of codes) {
    let inv;
    try {
      inv = await discord(env, "GET", `/invites/${encodeURIComponent(code)}`);
    } catch (e) {
      if (e instanceof DiscordError && e.status === 404) {
        invalid.push(code);
        continue;
      }
      throw e;
    }
    const g = inv.guild;
    if (!g || found.has(g.id)) continue;
    found.set(g.id, {
      id: g.id,
      name: g.name,
      icon: iconUrl(g),
      has_bot: have.has(g.id),
      install_url: have.has(g.id) ? null : installUrl(app.id, g.id),
    });
  }
  return json({ servers: [...found.values()], invalid });
}

// Adds a sound. Body: { user, guild, name, sound: "data:audio/mpeg;base64,...",
// emoji?, volume? }
async function upload(env, input) {
  const user = String(input.user ?? "");
  const guild = String(input.guild ?? "");
  if (!SNOWFLAKE.test(user)) throw new BadRequest("Missing or invalid user id.");
  if (!SNOWFLAKE.test(guild)) throw new BadRequest("Missing or invalid server id.");

  const name = checkName(input.name);

  const sound = String(input.sound ?? "");
  const m = sound.match(/^data:audio\/(mpeg|mp3|ogg);base64,([A-Za-z0-9+/]+=*)$/);
  if (!m) throw new BadRequest("The sound must be an MP3 or Ogg data URI.");
  const bytes = Math.floor((m[2].length * 3) / 4) - (m[2].match(/=*$/)[0].length);
  if (bytes > MAX_SOUND_BYTES) {
    throw new BadRequest("The sound is larger than Discord's 512 KB limit.");
  }

  const payload = { name, sound: `data:audio/${m[1] === "ogg" ? "ogg" : "mpeg"};base64,${m[2]}` };
  if (input.volume !== undefined && input.volume !== null) payload.volume = checkVolume(input.volume);
  const emoji = String(input.emoji ?? "").trim();
  if (emoji) {
    if (SNOWFLAKE.test(emoji)) payload.emoji_id = emoji;
    else payload.emoji_name = emoji;
  }

  await requireMember(env, guild, user);
  const s = await discord(
    env,
    "POST",
    `/guilds/${guild}/soundboard-sounds`,
    payload,
    `Uploaded by user ${user} with discord-clip`,
  );
  return json({ id: s.sound_id, name: s.name }, 201);
}

// Changes one of the bot's sounds. Body: { name?, emoji?, volume? }; an empty
// emoji removes it. Discord refuses sounds the bot didn't add.
async function editSound(env, guild, soundId, user, input) {
  const payload = {};
  if (input.name !== undefined) payload.name = checkName(input.name);
  if (input.volume !== undefined && input.volume !== null) payload.volume = checkVolume(input.volume);
  if (input.emoji !== undefined) {
    const emoji = String(input.emoji ?? "").trim();
    Object.assign(payload, emoji ? emojiFields(emoji) : { emoji_id: null, emoji_name: null });
  }
  if (Object.keys(payload).length === 0) throw new BadRequest("Nothing to change.");
  await requireMember(env, guild, user);
  const s = await discord(
    env,
    "PATCH",
    `/guilds/${guild}/soundboard-sounds/${soundId}`,
    payload,
    `Changed by user ${user} with discord-clip`,
  );
  return json({
    id: s.sound_id,
    name: s.name,
    emoji: s.emoji_name || s.emoji_id || null,
    volume: s.volume ?? 1,
  });
}

// Deletes one of the bot's sounds.
async function deleteSound(env, guild, soundId, user) {
  await requireMember(env, guild, user);
  await discord(
    env,
    "DELETE",
    `/guilds/${guild}/soundboard-sounds/${soundId}`,
    undefined,
    `Deleted by user ${user} with discord-clip`,
  );
  return new Response(null, { status: 204 });
}

function checkName(value) {
  const name = String(value ?? "").trim();
  if ([...name].length < 2 || [...name].length > 32) {
    throw new BadRequest("The name must be 2 to 32 characters.");
  }
  return name;
}

function checkVolume(value) {
  const v = Number(value);
  if (!(v >= 0 && v <= 1)) throw new BadRequest("Volume must be between 0 and 1.");
  return v;
}

// A Unicode emoji or a custom emoji's id.
function emojiFields(emoji) {
  return SNOWFLAKE.test(emoji) ? { emoji_id: emoji, emoji_name: null } : { emoji_id: null, emoji_name: emoji };
}

// --- Invite links channel (#94) -------------------------------------------

// Discord's webhook events. Answers at once (Discord waits 3 s at most) and
// does the Discord calls afterwards.
async function events(request, env, ctx) {
  if (!env.DISCORD_PUBLIC_KEY) {
    return json({ error: "DISCORD_PUBLIC_KEY is not set on this Worker." }, 500);
  }
  const raw = await request.text();
  if (!(await signedByDiscord(request, raw, env.DISCORD_PUBLIC_KEY))) {
    return json({ error: "Bad signature." }, 401);
  }
  let payload;
  try {
    payload = JSON.parse(raw);
  } catch {
    throw new BadRequest("The request body must be JSON.");
  }
  // type 0 is Discord's PING when the URL is saved; type 1 is an event.
  const ev = payload?.event;
  const data = ev?.data;
  // integration_type 0: added to a server (1 would be a user install).
  if (payload?.type === 1 && ev?.type === "APPLICATION_AUTHORIZED" && data?.integration_type === 0 && data.guild?.id) {
    ctx.waitUntil(
      announce(env, data.guild).catch((e) => console.error(`announcing server ${data.guild.id} failed:`, String(e))),
    );
  }
  return new Response(null, { status: 204 });
}

// Discord signs each event with Ed25519 over timestamp + body.
async function signedByDiscord(request, raw, publicKey) {
  const sig = request.headers.get("X-Signature-Ed25519") || "";
  const ts = request.headers.get("X-Signature-Timestamp") || "";
  if (!/^[0-9a-f]{128}$/i.test(sig) || !ts) return false;
  try {
    const key = await crypto.subtle.importKey("raw", hexBytes(publicKey.trim()), { name: "Ed25519" }, false, ["verify"]);
    return await crypto.subtle.verify({ name: "Ed25519" }, key, hexBytes(sig), new TextEncoder().encode(ts + raw));
  } catch (e) {
    console.error("checking the event signature failed:", String(e));
    return false;
  }
}

function hexBytes(hex) {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}

// The bot was added to a server: post an invite link to it in the chosen
// channel. Once per server, so authorizing it again doesn't post again.
async function announce(env, guild) {
  if (!env.SETTINGS) return;
  const channel = await env.SETTINGS.get(ANNOUNCE_CHANNEL);
  if (!channel) return;
  if (await env.SETTINGS.get(ANNOUNCED + guild.id)) return;
  await env.SETTINGS.put(ANNOUNCED + guild.id, new Date().toISOString());

  let name = guild.name;
  let link = null;
  try {
    const info = await botView(env, guild.id);
    name = info.guild.name || name;
    link = await makeInvite(env, info);
  } catch (e) {
    console.error(`making an invite for server ${guild.id} failed:`, String(e));
  }
  const server = `**${escapeMarkdown(name || guild.id)}**`;
  const content = link
    ? `Added to ${server}: ${link}`
    : `Added to ${server}, but I couldn't make an invite link there (I need the Create Invite permission).`;
  await discord(env, "POST", `/channels/${channel}/messages`, { content, allowed_mentions: { parse: [] } });
}

// A never-expiring invite: on the system channel, or else the first channel
// the bot may make invites on. Gives up after a few refusals.
async function makeInvite(env, info) {
  const usable = info.channels
    .filter((c) => TEXT_CHANNELS.includes(c.type) && has(channelPermissions(info, c), VIEW_CHANNEL | CREATE_INSTANT_INVITE))
    .sort(byPosition(info.channels));
  const system = usable.find((c) => c.id === info.guild.system_channel_id);
  const tries = (system ? [system, ...usable.filter((c) => c !== system)] : usable).slice(0, 3);
  for (const c of tries) {
    try {
      const inv = await discord(env, "POST", `/channels/${c.id}/invites`, { max_age: 0, max_uses: 0, unique: false });
      return `https://discord.gg/${inv.code}`;
    } catch (e) {
      if (!(e instanceof DiscordError && e.status === 403)) throw e;
    }
  }
  return null;
}

// Text channels of a server the bot can post in, for picking one in the app.
async function serverChannels(env, guildId, user) {
  await requireMember(env, guildId, user);
  const info = await botView(env, guildId);
  return json({
    channels: postable(info).map((c) => ({ id: c.id, name: c.name })),
  });
}

function postable(info) {
  return info.channels
    .filter((c) => TEXT_CHANNELS.includes(c.type) && has(channelPermissions(info, c), VIEW_CHANNEL | SEND_MESSAGES))
    .sort(byPosition(info.channels));
}

async function getSettings(env) {
  if (!env.SETTINGS) return json({ available: false, announce_channel: null });
  const id = await env.SETTINGS.get(ANNOUNCE_CHANNEL);
  return json({ available: true, events: !!env.DISCORD_PUBLIC_KEY, announce_channel: id ? await describeChannel(env, id) : null });
}

// Body: { user, announce_channel: "<channel id>" | null }.
async function putSettings(env, input) {
  if (!env.SETTINGS) {
    throw new BadRequest("This Worker has no SETTINGS storage yet; see the setup guide.", 501);
  }
  if (!("announce_channel" in input)) throw new BadRequest("Nothing to change.");
  const id = input.announce_channel;
  if (id === null || id === "") {
    await env.SETTINGS.delete(ANNOUNCE_CHANNEL);
    return await getSettings(env);
  }
  const user = String(input.user ?? "");
  if (!SNOWFLAKE.test(user)) throw new BadRequest("Missing or invalid user id.");
  if (!SNOWFLAKE.test(String(id))) throw new BadRequest("Invalid channel id.");
  let channel;
  try {
    channel = await discord(env, "GET", `/channels/${id}`);
  } catch (e) {
    if (e instanceof DiscordError && (e.status === 404 || e.status === 403)) {
      throw new BadRequest("The bot can't see that channel.", 400);
    }
    throw e;
  }
  if (!channel.guild_id || !TEXT_CHANNELS.includes(channel.type)) {
    throw new BadRequest("That isn't a text channel in a server.");
  }
  await requireMember(env, channel.guild_id, user);
  const info = await botView(env, channel.guild_id);
  const c = info.channels.find((x) => x.id === channel.id) || channel;
  if (!has(channelPermissions(info, c), VIEW_CHANNEL | SEND_MESSAGES)) {
    throw new BadRequest("The bot isn't allowed to send messages in that channel.");
  }
  await env.SETTINGS.put(ANNOUNCE_CHANNEL, channel.id);
  return json({
    available: true,
    events: !!env.DISCORD_PUBLIC_KEY,
    announce_channel: { id: channel.id, name: channel.name, guild_id: info.guild.id, guild_name: info.guild.name },
  });
}

// The saved channel with its and its server's names; `missing` when the bot
// can't see it any more (deleted, or the bot was removed).
async function describeChannel(env, id) {
  try {
    const c = await discord(env, "GET", `/channels/${id}`);
    const g = c.guild_id ? await discord(env, "GET", `/guilds/${c.guild_id}`) : null;
    return { id, name: c.name, guild_id: c.guild_id ?? null, guild_name: g?.name ?? null };
  } catch (e) {
    if (e instanceof DiscordError && (e.status === 404 || e.status === 403)) {
      return { id, name: null, guild_id: null, guild_name: null, missing: true };
    }
    throw e;
  }
}

// A server as the bot sees it: the server (with its roles), the bot's member
// and the channels. Three Discord calls.
async function botView(env, guildId) {
  const me = botId(env) || (await discord(env, "GET", "/users/@me")).id;
  const [guild, member, channels] = await Promise.all([
    discord(env, "GET", `/guilds/${guildId}`),
    discord(env, "GET", `/guilds/${guildId}/members/${me}`),
    discord(env, "GET", `/guilds/${guildId}/channels`),
  ]);
  return { guild, member, channels, me };
}

// The bot's permissions in a channel, as Discord computes them: the
// @everyone role and its roles, then the channel's overwrites.
function channelPermissions(info, channel) {
  const { guild, member, me } = info;
  if (guild.owner_id === me) return ALL_PERMISSIONS;
  const roles = new Map((guild.roles || []).map((r) => [r.id, BigInt(r.permissions ?? "0")]));
  let p = roles.get(guild.id) ?? 0n;
  for (const id of member.roles || []) p |= roles.get(id) ?? 0n;
  if (p & ADMINISTRATOR) return ALL_PERMISSIONS;
  const over = channel.permission_overwrites || [];
  const apply = (o) => {
    if (o) p = (p & ~BigInt(o.deny ?? "0")) | BigInt(o.allow ?? "0");
  };
  apply(over.find((o) => o.id === guild.id));
  let allow = 0n;
  let deny = 0n;
  for (const o of over) {
    if (o.type === 0 && o.id !== guild.id && (member.roles || []).includes(o.id)) {
      allow |= BigInt(o.allow ?? "0");
      deny |= BigInt(o.deny ?? "0");
    }
  }
  p = (p & ~deny) | allow;
  apply(over.find((o) => o.type === 1 && o.id === me));
  return p;
}

function has(p, bits) {
  return (p & bits) === bits;
}

// Sorts channels like Discord lists them: by category, then position.
function byPosition(all) {
  const pos = new Map(all.map((c) => [c.id, c.position ?? 0]));
  const key = (c) => [c.parent_id ? pos.get(c.parent_id) ?? 0 : -1, c.position ?? 0];
  return (a, b) => {
    const [x, y] = [key(a), key(b)];
    return x[0] - y[0] || x[1] - y[1] || a.name.localeCompare(b.name);
  };
}

function escapeMarkdown(s) {
  return String(s).replace(/[\\*_~`|>]/g, "\\$&");
}

// --- Discord lookups -------------------------------------------------------

async function botGuilds(env) {
  const all = [];
  let after = "0";
  for (;;) {
    const page = await discord(env, "GET", `/users/@me/guilds?limit=200&after=${after}`);
    all.push(...page);
    if (page.length < 200) return all;
    after = page[page.length - 1].id;
  }
}

async function isMember(env, guildId, user) {
  try {
    await discord(env, "GET", `/guilds/${guildId}/members/${user}`);
    return true;
  } catch (e) {
    // 10007 Unknown Member, 10013 Unknown User.
    if (e instanceof DiscordError && e.status === 404) return false;
    throw e;
  }
}

async function requireMember(env, guildId, user) {
  if (!(await isMember(env, guildId, user))) {
    throw new BadRequest("You're not in that server, or the bot isn't.", 403, { not_member: true });
  }
}

// The bot's user id, read from its token (the token's first part is the id in
// base64), so it costs no Discord call.
function botId(env) {
  try {
    const part = env.DISCORD_BOT_TOKEN.split(".")[0].replace(/-/g, "+").replace(/_/g, "/");
    const id = atob(part + "=".repeat((4 - (part.length % 4)) % 4));
    return SNOWFLAKE.test(id) ? id : null;
  } catch {
    return null;
  }
}

function canUpload(permissions) {
  try {
    const p = BigInt(permissions ?? "0");
    return (p & (ADMINISTRATOR | CREATE_GUILD_EXPRESSIONS)) !== 0n;
  } catch {
    return false;
  }
}

function iconUrl(g) {
  if (!g.icon) return null;
  const ext = g.icon.startsWith("a_") ? "gif" : "png";
  return `https://cdn.discordapp.com/icons/${g.id}/${g.icon}.${ext}?size=64`;
}

function installUrl(appId, guildId) {
  const q = new URLSearchParams({
    client_id: appId,
    scope: "bot",
    permissions: PERMISSIONS,
    guild_id: guildId,
    disable_guild_select: "true",
    integration_type: "0",
  });
  return `https://discord.com/oauth2/authorize?${q}`;
}

// --- helpers ---------------------------------------------------------------

class BadRequest extends Error {
  constructor(message, status = 400, extra = {}) {
    super(message);
    this.status = status;
    this.extra = extra;
  }
}

function userParam(url) {
  const user = url.searchParams.get("user") || "";
  if (!SNOWFLAKE.test(user)) throw new BadRequest("Missing or invalid user id.");
  return user;
}

async function body(request) {
  try {
    const v = await request.json();
    if (v && typeof v === "object") return v;
  } catch {}
  throw new BadRequest("The request body must be a JSON object.");
}

function keyOk(request, env) {
  if (!env.UPLOAD_KEY) return true;
  const got = request.headers.get("Authorization") || "";
  return timingSafeEqual(got, `Key ${env.UPLOAD_KEY}`);
}

function timingSafeEqual(a, b) {
  const enc = new TextEncoder();
  const x = enc.encode(a);
  const y = enc.encode(b);
  let diff = x.length ^ y.length;
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    diff |= (x[i] ?? 0) ^ (y[i] ?? 0);
  }
  return diff === 0;
}

class DiscordError extends Error {
  constructor(status, body) {
    super((body && body.message) || `Discord answered ${status}.`);
    this.status = status;
    this.body = body;
  }
}

// Calls the Discord API as the bot. Waits once on a 429 if Discord asks for a
// short pause; otherwise passes the error on.
async function discord(env, method, path, body, reason) {
  for (let attempt = 0; ; attempt++) {
    const headers = { Authorization: `Bot ${env.DISCORD_BOT_TOKEN}` };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    if (reason) headers["X-Audit-Log-Reason"] = encodeURIComponent(reason);
    const res = await fetch(API + path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (res.status === 204) return null;
    const data = await res.json().catch(() => null);
    if (res.ok) return data;
    const wait = Number(data?.retry_after ?? res.headers.get("Retry-After"));
    if (res.status === 429 && attempt === 0 && wait > 0 && wait <= 5) {
      await new Promise((r) => setTimeout(r, wait * 1000));
      continue;
    }
    throw new DiscordError(res.status, data);
  }
}

function json(value, status = 200) {
  return new Response(JSON.stringify(value), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}
