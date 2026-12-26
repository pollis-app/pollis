// `Move`: one per Pollis group moving from Discord (#1180, docs/discord-move.md). The relay is
// the group's ingest writer: it reads the server's history with the bot, seals each message to
// the group's newest ingest public key and posts it through the DS. It never holds a Pollis key
// and can open nothing it wrote.
//
// What it stores, and only while the move runs: the group ↔ server binding, the channel map,
// one cursor per channel, the newest ingest public key and its id, job state and counters, the
// writer secret, the invite URL, the server's emoji map (Discord id → the group's shortcode
// and picture hash), each copied author's server name and picture (`authors.ts`), and the ids
// of messages whose reactions changed and are still to be read again (never who reacted, nor
// with what). No message content, no attachment, no member list, no client address. Everything
// is deleted at once on Undo, and 7 days after Finish.
//
// Flow: `begin` (an admin's ticket) → Discord's Add to server → `oauth` binds the server →
// `preview` / `configure` (channel map, invite) → the alarm backfills, oldest first, as fast as
// Discord's rate limits allow → `live`: the Gateway's creates, edits and deletes are forwarded,
// and a message whose reactions changed is read again for its counts →
// `finish` locks the channels (optional), the bot leaves.

import { randomId } from "./crypto.ts";
import { base64, fromBase64, type RecordFields, sealRecord } from "./seal.ts";
import {
  canManageGuild,
  DELETED_USER_ID,
  isSnowflake,
  normalizeMessage,
  previewChannels,
  previewGuild,
  READABLE_CHANNEL_TYPES,
  type RelayAttachment,
  type RelayMessage,
  SEND_MESSAGES,
  serverProfile,
  snowflakeGt,
  importableRoles,
} from "./discord.ts";
import { AUTHOR_PREFIX, type AuthorProfile, AVATAR_MAX_BYTES, AVATAR_PREFIX, avatarPath, avatarUrl, PROFILE_TTL_MS, serverName } from "./authors.ts";
import { discord, type DiscordResult } from "./discord-api.ts";
import { dsPost } from "./ds.ts";
import { type DoState, type Env, now, SINGLETON } from "./env.ts";
import { download, type FileOutcome, type FileOutcomes, type FileRef, sealFile, storeFile } from "./files.ts";
import { badRequest, callDo, callDoJson, HttpError, json, opOf, toResponse } from "./http.ts";
import { deleteId, editId, messageId, pinId, reactionsId } from "./ids.ts";
import { checkTicket, checkKeyTicket, signState } from "./ticket.ts";
import { signRecord } from "./claim.ts";
import { redirectUri } from "./urls.ts";
import { resultPage } from "./page.ts";
import { announceChannel, escapeMarkdown, everyonePermissions, visibleToEveryone } from "./guild-channels.ts";
import { newTestGuildId, TEST_SERVER_NAME, testSigninOn } from "./testsignin.ts";
import { EMOJI_KEY, type EmojiMap, parseEmojiMap, reactionCounts, serverEmojiIds, withEmoji } from "./emoji.ts";

export const OAUTH_TTL_MS = 15 * 60 * 1000;
export const REVIEW_TTL_MS = 7 * 24 * 60 * 60 * 1000;
export const FINISHED_TTL_MS = 7 * 24 * 60 * 60 * 1000;
export const REMIND_EVERY_MS = 60 * 60 * 1000;
/** A move copying or live this long without Finish stops by itself: the bot leaves. */
export const RUNNING_TTL_MS = 180 * 24 * 60 * 60 * 1000;
export const PUBLIC_KEY_LEN = 32 + 1184;
/** The storage key of the pinned ingest key (see `Move.pinned`). */
export const KEY_KEY = "key";
/** Every pinned entry's signing key, by id: a rotation must be signed by one of them. */
export const SIGNERS_KEY = "signers";
/** The most signatures one key report may carry. */
export const SIG_CAP = 16;

/** How many of the most recently pinned entries may sign a rotation. */
export const PINNED_SIGNERS = 4;

/**
 * The entries that may sign a rotation: the newest [`PINNED_SIGNERS`] the relay pinned, newest
 * first. Every member holds every entry's seed, so an old entry would let a former member
 * (working with the DS) choose the key; a recent one at least has to be one honest admins
 * rotated past only lately.
 */
function pinnedIds(signers: Record<string, string>): number[] {
  return Object.keys(signers)
    .map(Number)
    .filter(Number.isInteger)
    .sort((a, b) => b - a)
    .slice(0, PINNED_SIGNERS);
}
export const MAX_CHANNELS = 500;
export const PAGE = 100;
export const POST_BATCH = 50;
/** The message types copied: default, reply, slash command, context menu command. */
export const COPIED_TYPES = new Set([0, 19, 20, 23]);
/**
 * View Channels, Send Messages, Manage Messages, Embed Links, Read Message History, Manage
 * Channels, Manage Roles (permission overwrites, for locking) and Pin Messages.
 */
export const BOT_PERMISSIONS = (
  (1n << 4n) | (1n << 10n) | (1n << 11n) | (1n << 13n) | (1n << 14n) | (1n << 16n) | (1n << 28n) | (1n << 51n)
).toString();
export const MOVE_STATE_PREFIX = "move.";
const GROUP_RE = /^[A-Za-z0-9_-]{1,64}$/;

export type MoveState = "linking" | "review" | "copying" | "live" | "finished";

export interface MoveMeta {
  group_id: string;
  state: MoveState;
  writer: string | null;
  created_at: number;
  oauth: { nonce: string; expires_at: number } | null;
  guild_id: string | null;
  guild_name: string | null;
  linked_at: number | null;
  invite_url: string | null;
  group_name: string | null;
  invite_pinned: boolean;
  last_remind_at: number | null;
  messages_done: number;
  files_done: number;
  /** The group's Undo counter when this run began (from the DS); signed into every record. */
  reset: number;
  /** Changes with every begin: a step that started under another run writes nothing back. */
  run_id: string;
  finished_at: number | null;
  copy_started_at: number | null;
  /**
   * The app started this run with `return: "page"` (#2545): Discord's step ends on the
   * relay's result page, not a redirect into the app. Absent for older apps.
   */
  return_page?: boolean;
  /** What became of this move's files (#2545): counts only, never a name or an id. */
  file_outcomes?: FileOutcomes;
  /**
   * Since when this move notes the files it missed (`missed:` keys, #2545): 0 for a move begun
   * with #2545; for an older one, when the relay first saw it again. Messages before it had
   * every file missed and are re-fetched whole, once (`legacy_refetched`).
   */
  files_tracked_since?: number;
  legacy_refetched?: boolean;
  /**
   * A legacy re-fetch's channel cursors (#2545): kept until every channel is read, across
   * give-ups and days, so a long walk resumes where it stopped.
   */
  refetch?: Record<string, string> | null;
  /** The day's pass was given up: the cursors stay for the next day's (#2545). */
  refetch_paused?: boolean;
  /** The noted misses are being re-fetched (#2545), walked in key order from this key. */
  refetch_missed?: boolean;
  refetch_cursor?: string;
  /** When the last re-fetch began (at most one a day), how many there were, failed steps. */
  last_refetch_at?: number;
  refetch_round?: number;
  refetch_failures?: number;
}

/** Outcomes worth trying again later; too large and no link stay as they are. */
export const RETRYABLE = new Set<FileOutcome>(["download_3xx", "download_4xx", "download_5xx", "download_network", "upload_failed"]);
export const MISSED_PREFIX = "missed:";
const missedKey = (channelId: string, messageId_: string) => `${MISSED_PREFIX}${channelId}:${messageId_}`;
/** At most one re-fetch a day per move. */
export const REFETCH_EVERY_MS = 24 * 60 * 60 * 1000;
export const REFETCH_MESSAGES_PER_STEP = 25;
export const REFETCH_RETRY_MS = 30_000;
/** The longest a re-fetch waits for Discord's rate limit before trying again. */
export const REFETCH_MAX_WAIT_MS = 60 * 60 * 1000;

/** A re-fetch is running: a legacy walk not given up for the day, or the walk over the notes. */
function refetchRunning(meta: MoveMeta): boolean {
  return (!!meta.refetch && !meta.refetch_paused) || meta.refetch_missed === true;
}

/** Discord's rate-limit wait, bounded: at most an hour; not a finite, positive number: the default. */
export function rateLimitWait(ms: number): number {
  if (!Number.isFinite(ms) || ms < 0) {
    return REFETCH_RETRY_MS;
  }
  return Math.min(Math.max(ms, 250), REFETCH_MAX_WAIT_MS);
}
export const REFETCH_MAX_FAILURES = 6;

export interface PinnedKey {
  key_id: number;
  public_key: string;
  /** Ed25519 (base64): signs the next key, so a rotation the DS invents is refused. */
  signing_public: string;
}

/** A device's `{key_id, public_key, signing_public}`, checked for shape. */
export function parseKey(raw: unknown): PinnedKey | null {
  const k = (raw ?? {}) as Record<string, unknown>;
  if (typeof k.key_id !== "number" || !Number.isInteger(k.key_id) || k.key_id < 1) {
    return null;
  }
  if (typeof k.public_key !== "string" || typeof k.signing_public !== "string") {
    return null;
  }
  try {
    if (fromBase64(k.public_key).length !== PUBLIC_KEY_LEN || fromBase64(k.signing_public).length !== 32) {
      return null;
    }
  } catch {
    return null;
  }
  return { key_id: k.key_id, public_key: k.public_key, signing_public: k.signing_public };
}

/** What a rotation's previous key signs (pinned in `pollis-core`'s `keys::rotation_message`). */
export function rotationMessage(groupId: string, k: PinnedKey): Uint8Array {
  const enc = new TextEncoder();
  const parts = ["pollis-ingest-rotate-v1", groupId, String(k.key_id), k.public_key, k.signing_public];
  return enc.encode(parts.join("\0"));
}

export interface MoveChannel {
  discord_id: string;
  pollis_channel_id: string;
  name: string;
  cursor: string;
  done: boolean;
  /**
   * Private on Discord (`@everyone` cannot view it), as read at configure (#2555). A claim lists
   * each such channel the person could view, so the DS adds them to its secret channel. Absent
   * on a channel configured before secret channels.
   */
  secret?: boolean;
  /**
   * Its secret channel's own ingest key (#2555), as the admin gave it at configure: the
   * channel's records are sealed to it, never to the group's key every member holds.
   */
  key?: { key_id: number; public_key: string };
}

/** An imported record before sealing. */
interface Pending {
  id: string;
  conversation_id: string;
  kind: "message" | "edit" | "delete" | "pin" | "reactions";
  target_id: string | null;
  quiet: boolean;
  sent_at_ms: number;
  body: unknown;
  attachments: string[];
  /** What its files leave to note and count once it is stored (#2545). */
  settle?: Settle;
}

/** What one message's files leave to note and count, once its record is stored (#2545). */
interface Settle {
  key: string;
  /** Attachment ids worth trying again. */
  retry: string[];
  /** A re-fetch: the attachment ids it tried (null: a first copy). */
  only: string[] | null;
  counts: FileOutcomes;
  /** The record that carries the files brought, if any. */
  record?: string;
}

/** A noted miss: attachment ids, and the re-fetch round that noted it (0: the first copy). */
interface Note {
  a: string[];
  r: number;
}

type StepOutcome = { kind: "progress" | "failed" | "stopped" } | { kind: "rate_limited"; retry_after_ms: number };

const chanKey = (id: string) => `chan:${id}`;

/** The most files one record may reference (the DS's cap; Discord allows 10 a message). */
const MAX_RECORD_FILES = 10;

/** One page's profiles and pictures, by author id and CDN path (null: none to be had). */
interface PageProfiles {
  profiles: Map<string, AuthorProfile | null>;
  avatars: Map<string, FileRef | null>;
}

function newPageProfiles(): PageProfiles {
  return { profiles: new Map(), avatars: new Map() };
}

/** A Discord message the move last saw pinned: a pin record went for it, and no unpin since. */
export const PIN_PREFIX = "pin:";
const pinKey = (channelId: string, messageId: string) => `${PIN_PREFIX}${channelId}:${messageId}`;

/**
 * A Discord message whose reactions changed while the move runs (#1180): read again for its
 * counts once `due` (a burst of reactions is one read), `n` changes seen since it was noted,
 * `tries` reads Discord did not answer. Ids only: never who reacted, nor with what.
 */
export const REACT_PREFIX = "react:";
const reactKey = (channelId: string, messageId: string) => `${REACT_PREFIX}${channelId}:${messageId}`;
interface ReactNote {
  due: number;
  n: number;
  tries: number;
}
/** How long after a reaction change its message is read again (more changes meanwhile join it). */
export const REACT_DELAY_MS = 2_000;
/** At most this many messages are read again per step. */
export const REACT_PER_STEP = 25;
/** A message Discord does not answer for this many reads is given up. */
export const REACT_MAX_TRIES = 5;

function rateLimited(ms: number): HttpError {
  return new HttpError(429, "rate_limited", "Discord is rate limiting the relay; try again shortly.", { retry_after_ms: ms });
}

function discordFailure(r: DiscordResult): HttpError {
  if (r.kind === "rate_limited") {
    return rateLimited(r.retry_after_ms);
  }
  return new HttpError(502, "discord_error", "Discord did not answer as expected.");
}

/** Discord's step's outcome, as the result page words it (#2545). */
export const LINK_PAGES: Record<string, { status: number; title: string; text: string }> = {
  ok: { status: 200, title: "Linked to Discord", text: "Go back to Pollis to choose which channels to bring in. You can close this page." },
  access_denied: { status: 200, title: "Cancelled", text: "Nothing was added to your Discord server. Go back to Pollis to try again." },
  not_allowed: {
    status: 403,
    title: "You can't move this server",
    text: "Only the server's owner, or someone with Administrator or Manage Server there, can move it to Pollis.",
  },
  server_taken: { status: 409, title: "This server is already moving", text: "That Discord server is moving, or has moved, into another Pollis group." },
  expired: { status: 410, title: "This link has expired", text: "Go back to Pollis and open Discord again." },
  busy: { status: 503, title: "Discord is busy", text: "Discord asked Pollis to slow down. Go back to Pollis and try again in a minute." },
  failed: { status: 502, title: "Something went wrong", text: "Go back to Pollis and try again." },
};

/**
 * The end of Discord's Add to server: the result page for an app that asked for it (it reads
 * the outcome from the move's status), else the redirect into the app older builds expect.
 */
export function linkResult(page_: boolean, groupId: string, params: Record<string, string>, serverName?: string | null): Response {
  if (!page_) {
    return backToApp(groupId, params);
  }
  const code = params.error ?? "ok";
  const p = LINK_PAGES[code] ?? LINK_PAGES.failed;
  const title = code === "ok" && serverName ? `Linked to ${serverName}` : p.title;
  const qs = new URLSearchParams({ group: groupId, ...params });
  return resultPage(p.status, title, p.text, `pollis://discord-move?${qs}`);
}

/** Where the browser goes back to after Discord's Add to server: the app, on every platform. */
export function backToApp(groupId: string, params: Record<string, string>): Response {
  const qs = new URLSearchParams({ group: groupId, ...params });
  return new Response(null, {
    status: 302,
    headers: { location: `pollis://discord-move?${qs}`, "cache-control": "no-store", "referrer-policy": "no-referrer" },
  });
}

/** The group's name in bold (markdown escaped), or Pollis itself when it has none. */
function groupLabel(groupName: string | null): string {
  return groupName ? `**${escapeMarkdown(groupName)}** on Pollis` : "Pollis";
}

/**
 * The post that starts a move (and the body of each reminder), #2545:
 *
 *     This community is moving to **<group>** on Pollis, with its history.
 *
 *     Join here: <invite link>
 *
 *     1. Sign in
 *     2. Choose **Connect Discord** to bring your messages with you.
 */
export function inviteText(groupName: string | null, inviteUrl: string): string {
  return [
    `This community is moving to ${groupLabel(groupName)}, with its history.`,
    "",
    `Join here: ${inviteUrl}`,
    "",
    "1. Sign in",
    "2. Choose **Connect Discord** to bring your messages with you.",
  ].join("\n");
}

/** The last post, once, when a finished move locks the channels. */
export function movedText(groupName: string | null, inviteUrl: string): string {
  return `This community has moved to ${groupLabel(groupName)}: ${inviteUrl}`;
}

/** `state` is the signed `move.<group>.<nonce>` (#2545, `ticket.ts` `signState`). */
export function authorizeUrl(env: Env, state: string): string {
  return (
    "https://discord.com/oauth2/authorize" +
    `?client_id=${encodeURIComponent(env.DISCORD_CLIENT_ID)}` +
    "&scope=bot%20identify" +
    `&permissions=${BOT_PERMISSIONS}` +
    "&response_type=code" +
    `&redirect_uri=${encodeURIComponent(redirectUri(env))}` +
    `&state=${encodeURIComponent(state)}`
  );
}

function newWriterSecret(): string {
  const b = new Uint8Array(32);
  crypto.getRandomValues(b);
  return "pmw_" + base64(b).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

async function sha256hex(s: string | Uint8Array): Promise<string> {
  const bytes = typeof s === "string" ? new TextEncoder().encode(s) : s;
  const d = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes as Uint8Array<ArrayBuffer>));
  return [...d].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export class Move {
  state: DoState;
  env: Env;
  pumping = false;
  flushing = false;

  constructor(state: DoState, env: Env) {
    this.state = state;
    this.env = env;
  }

  async fetch(request: Request): Promise<Response> {
    const { op, body } = await opOf(request);
    try {
      switch (op) {
        case "begin":
          return json(await this.begin(body));
        case "oauth":
          return await this.oauth(body);
        case "test_bind":
          return await this.testBind(body);
        case "preview":
          return json(await this.preview(body));
        case "configure":
          return json(await this.configure(body));
        case "remind":
          return json(await this.remind(body));
        case "refetch":
          return json(await this.refetch(body));
        case "undo":
          return json(await this.undo(body));
        case "finish":
          return json(await this.finish(body));
        case "event":
          return json(await this.event(body));
        case "key":
          return json(await this.rotateKey(body));
        case "member_roles":
          return json(await this.memberRoles(body));
        case "guild_removed":
          return json(await this.guildRemoved());
        case "status":
          return json({ meta: await this.meta(), channels: await this.channels() });
        case "secret_channels":
          // For a claim (#2555): the channels private on Discord, and where each one went.
          return json({
            channels: (await this.channels())
              .filter((c) => c.secret === true)
              .map((c) => ({ discord_id: c.discord_id, pollis_channel_id: c.pollis_channel_id })),
          });
        case "claim_avatar":
          // For a claim: the claimer's picture, stored as an author's is, for their alias.
          return json({ ref: await this.claimAvatar(body) });
        default:
          return json({ error: "not_found", message: "Unknown operation." }, 404);
      }
    } catch (e) {
      return toResponse(e);
    }
  }

  private async meta(): Promise<MoveMeta | undefined> {
    return this.state.storage.get<MoveMeta>("meta");
  }

  /**
   * The ingest key records are sealed to, under its own storage key: written only by begin and
   * by an accepted rotation, so a copy of the move read before an await can never put an older
   * key back.
   */
  private async pinned(): Promise<PinnedKey | undefined> {
    return this.state.storage.get<PinnedKey>(KEY_KEY);
  }

  private async save(meta: MoveMeta): Promise<void> {
    await this.state.storage.put("meta", meta);
  }

  /** Whether `meta`'s run is still the stored one (not undone, stopped or begun again). */
  private async current(meta: MoveMeta): Promise<boolean> {
    const stored = await this.meta();
    return stored !== undefined && stored.run_id === meta.run_id && stored.state !== "finished";
  }

  /** The DS no longer knows this writer (Undo, or the move is gone): stop for good. */
  private async stop(meta: MoveMeta): Promise<void> {
    if (meta.guild_id) {
      await callDo(this.env.GUILD, meta.guild_id, "unbind_and_leave", { guild_id: meta.guild_id, group_id: meta.group_id });
    }
    await this.state.storage.deleteAlarm();
    await this.state.storage.deleteAll();
  }

  private async channels(): Promise<MoveChannel[]> {
    return [...(await this.state.storage.list<MoveChannel>({ prefix: "chan:" })).values()];
  }

  private async admin(body: Record<string, unknown>): Promise<{ meta: MoveMeta; user: string }> {
    const groupId = String(body.group_id ?? "");
    const user = await checkTicket(this.env, body.ticket, groupId);
    if (!user) {
      throw new HttpError(401, "unauthorized", "The move ticket is not valid.");
    }
    const meta = await this.meta();
    if (!meta || meta.group_id !== groupId) {
      throw new HttpError(404, "not_started", "This group is not moving a Discord server.");
    }
    return { meta, user };
  }

  // ---- begin and Discord's Add to server ----

  private async begin(body: Record<string, unknown>) {
    const groupId = String(body.group_id ?? "");
    if (!GROUP_RE.test(groupId)) {
      throw badRequest("group_id is not a Pollis id.");
    }
    if (!(await checkTicket(this.env, body.ticket, groupId))) {
      throw new HttpError(401, "unauthorized", "The move ticket is not valid.");
    }
    let meta = await this.meta();
    if (meta && meta.state !== "linking") {
      throw new HttpError(409, "in_progress", "This group's move already has a Discord server.");
    }
    // The key comes from the admin's device, with the Discord step its browser completes: the
    // DS never chooses it.
    const key = parseKey(body.key);
    if (!key) {
      throw badRequest("key must be the group's newest ingest key: { key_id, public_key, signing_public }.");
    }
    const writer = newWriterSecret();
    const reg = await dsPost(this.env, "/v1/relay/writer", {
      group_id: groupId,
      ticket: body.ticket,
      writer_hash: await sha256hex(writer),
      // A group made for this move takes the server's name when it is bound (#2545).
      name_from_server: body.name_from_server === true,
    });
    if (reg.status !== 200) {
      throw new HttpError(reg.status === 409 ? 409 : 502, reg.code ?? "ds_error", "The delivery server refused the move.");
    }
    const reset = typeof reg.body.reset === "number" ? reg.body.reset : 0;
    // The Undo counter only grows: a lower one than this run holds is a rollback, refused.
    if (meta && reset < (meta.reset ?? 0)) {
      throw new HttpError(502, "reset_rollback", "The delivery server's move state went backwards.");
    }
    const t = now(this.env);
    meta = meta ?? {
      group_id: groupId,
      state: "linking",
      writer: null,
      created_at: t,
      oauth: null,
      guild_id: null,
      guild_name: null,
      linked_at: null,
      invite_url: null,
      group_name: null,
      invite_pinned: false,
      last_remind_at: null,
      messages_done: 0,
      files_done: 0,
      reset,
      finished_at: null,
      copy_started_at: null,
      run_id: randomId(),
      // Misses noted from the start (#2545): no legacy re-fetch for this move.
      files_tracked_since: 0,
    };
    meta.writer = writer;
    meta.reset = reset;
    meta.run_id = randomId();
    meta.return_page = body.return === "page";
    await this.state.storage.put({ [KEY_KEY]: key, [SIGNERS_KEY]: { [String(key.key_id)]: key.signing_public } });
    meta.oauth = { nonce: randomId(), expires_at: t + OAUTH_TTL_MS };
    await this.save(meta);
    await this.state.storage.setAlarm(meta.oauth.expires_at);
    const signed = await signState(this.env, `${MOVE_STATE_PREFIX}${groupId}.${meta.oauth.nonce}`);
    if (!signed) {
      throw new HttpError(503, "not_configured", "The relay has no move key.");
    }
    const real = authorizeUrl(this.env, signed);
    if (testSigninOn(this.env)) {
      // The dev relay: a test server, or the real screen.
      const origin = this.env.PUBLIC_ORIGIN.replace(/\/+$/, "");
      const state = new URL(real).searchParams.get("state") as string;
      return { authorize_url: `${origin}/test-signin/add?${new URLSearchParams({ state, real })}` };
    }
    return { authorize_url: real };
  }

  /** The dev relay's Add Test Server: binds a fresh test server, as Discord's step would. */
  private async testBind(body: Record<string, unknown>): Promise<Response> {
    const groupId = String(body.group_id ?? "");
    const meta = await this.meta();
    const t = now(this.env);
    if (!testSigninOn(this.env)) {
      throw new HttpError(404, "not_found", "No such endpoint.");
    }
    if (!meta || meta.state !== "linking" || !meta.oauth || meta.oauth.nonce !== body.nonce || meta.oauth.expires_at <= t) {
      return this.linkFailed(meta, groupId, body.nonce, "expired");
    }
    const guildId = newTestGuildId();
    const bind = await callDoJson<{ ok: boolean }>(this.env.GUILD, guildId, "bind", { guild_id: guildId, group_id: groupId });
    if (!bind.body.ok) {
      return this.linkFailed(meta, groupId, body.nonce, "server_taken");
    }
    const ds = await dsPost(this.env, "/v1/relay/bind", { group_id: groupId, guild_id: guildId, server_name: TEST_SERVER_NAME }, meta.writer ?? "");
    if (ds.status !== 200) {
      await callDo(this.env.GUILD, guildId, "unbind_and_leave", { guild_id: guildId, group_id: groupId });
      return this.linkFailed(meta, groupId, body.nonce, ds.code === "server_taken" ? "server_taken" : "failed");
    }
    meta.state = "review";
    meta.oauth = null;
    meta.guild_id = guildId;
    meta.guild_name = TEST_SERVER_NAME;
    meta.linked_at = t;
    await this.save(meta);
    await this.state.storage.setAlarm(t + REVIEW_TTL_MS);
    return linkResult(meta.return_page === true, groupId, { result: "ok" }, TEST_SERVER_NAME);
  }

  /**
   * Discord's step failed: the DS records why (#2545), so the app learns it from the move's
   * status without a redirect, and the browser gets the result page (or the old redirect).
   * Only the run whose link this was reports: a stale link must not fail a newer attempt.
   */
  private async linkFailed(meta: MoveMeta | undefined, groupId: string, nonce: unknown, code: string): Promise<Response> {
    const ours = !!meta && meta.state === "linking" && !!meta.oauth && meta.oauth.nonce === nonce;
    if (ours && meta?.writer) {
      await dsPost(this.env, "/v1/relay/link-error", { group_id: groupId, error: code }, meta.writer);
    }
    // No move here any more (it expired): an app that asked for the page is the likelier one.
    return linkResult(meta ? meta.return_page === true : true, groupId, { error: code });
  }

  private async oauth(body: Record<string, unknown>): Promise<Response> {
    const groupId = String(body.group_id ?? "");
    const meta = await this.meta();
    const t = now(this.env);
    const fail = (code: string) => this.linkFailed(meta, groupId, body.nonce, code);
    if (!meta || meta.state !== "linking" || !meta.oauth || meta.oauth.nonce !== body.nonce || meta.oauth.expires_at <= t) {
      return fail("expired");
    }
    if (typeof body.error === "string" && body.error) {
      return fail(body.error === "access_denied" ? "access_denied" : "failed");
    }
    if (typeof body.code !== "string" || !body.code) {
      return fail("failed");
    }
    const token = await discord(this.env, {
      method: "POST",
      path: "/oauth2/token",
      auth: "client",
      form: { grant_type: "authorization_code", code: body.code, redirect_uri: redirectUri(this.env) },
    });
    if (token.kind === "rate_limited") {
      return fail("busy");
    }
    const tok = (token.body ?? {}) as { access_token?: unknown; guild?: { id?: unknown } };
    if (token.kind !== "ok" || typeof tok.access_token !== "string") {
      return fail("failed");
    }
    const guildId = tok.guild && isSnowflake(tok.guild.id) ? tok.guild.id : null;
    if (!guildId) {
      return fail("failed");
    }
    const leave = async () => callDo(this.env.GUILD, guildId, "leave_if_unbound", { guild_id: guildId });
    if (typeof body.guild_id === "string" && body.guild_id && body.guild_id !== guildId) {
      await leave();
      return fail("failed");
    }
    // The authorizing user, read with their token, which is then dropped.
    const me = await discord(this.env, { method: "GET", path: "/users/@me", auth: "bearer", bearer: tok.access_token });
    const userId = me.kind === "ok" ? (me.body as { id?: unknown }).id : undefined;
    if (me.kind === "rate_limited") {
      await leave();
      return fail("busy");
    }
    if (!isSnowflake(userId)) {
      await leave();
      return fail("failed");
    }
    // Owner, Administrator or Manage Server, checked with the bot's view.
    const guild = await discord(this.env, { method: "GET", path: `/guilds/${guildId}`, auth: "bot" });
    const member = await discord(this.env, { method: "GET", path: `/guilds/${guildId}/members/${userId}`, auth: "bot" });
    if (guild.kind === "rate_limited" || member.kind === "rate_limited") {
      await leave();
      return fail("busy");
    }
    const g = guild.kind === "ok" ? (guild.body as Record<string, unknown>) : null;
    const m = member.kind === "ok" ? (member.body as { roles?: string[] }) : null;
    if (!g || !canManageGuild(g as { id: string; owner_id?: string }, m, userId)) {
      await leave();
      return fail("not_allowed");
    }
    // One server per group, both ways: the Guild object, then the DS's own record.
    const bind = await callDoJson<{ ok: boolean }>(this.env.GUILD, guildId, "bind", { guild_id: guildId, group_id: groupId });
    if (!bind.body.ok) {
      return fail("server_taken");
    }
    const name = typeof g.name === "string" ? g.name : "";
    const ds = await dsPost(this.env, "/v1/relay/bind", { group_id: groupId, guild_id: guildId, server_name: name }, meta.writer ?? "");
    if (ds.status !== 200) {
      await callDo(this.env.GUILD, guildId, "unbind_and_leave", { guild_id: guildId, group_id: groupId });
      return fail(ds.code === "server_taken" ? "server_taken" : "failed");
    }
    meta.state = "review";
    meta.oauth = null;
    meta.guild_id = guildId;
    meta.guild_name = name;
    meta.linked_at = t;
    await this.save(meta);
    await this.state.storage.setAlarm(t + REVIEW_TTL_MS);
    return linkResult(meta.return_page === true, groupId, { result: "ok" }, name);
  }

  // ---- review and configure ----

  private async preview(body: Record<string, unknown>) {
    const { meta } = await this.admin(body);
    if (!meta.guild_id) {
      throw new HttpError(409, "not_linked", "Discord's step has not finished.");
    }
    const guild = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}`, auth: "bot" });
    if (guild.kind !== "ok") {
      throw discordFailure(guild);
    }
    const chans = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}/channels`, auth: "bot" });
    if (chans.kind !== "ok" || !Array.isArray(chans.body)) {
      throw discordFailure(chans);
    }
    return { guild: previewGuild(guild.body as Record<string, unknown>), channels: previewChannels(chans.body) };
  }

  private async configure(body: Record<string, unknown>) {
    const { meta } = await this.admin(body);
    if (meta.state !== "review" || !meta.guild_id || !meta.writer) {
      throw new HttpError(409, "in_progress", "This move is not in review.");
    }
    if (!Array.isArray(body.channels) || body.channels.length === 0 || body.channels.length > MAX_CHANNELS) {
      throw badRequest(`channels must list 1 to ${MAX_CHANNELS} channels.`);
    }
    if (typeof body.invite_url !== "string" || !/^https:\/\/pollis\.com\/invite\/[A-Za-z0-9._~-]+$/.test(body.invite_url)) {
      throw badRequest("invite_url must be a Pollis invite link.");
    }
    const chans = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}/channels`, auth: "bot" });
    if (chans.kind !== "ok" || !Array.isArray(chans.body)) {
      throw discordFailure(chans);
    }
    const byId = new Map((chans.body as Record<string, unknown>[]).map((c) => [String(c.id), c]));
    // Which channels are private on Discord (#2555); when `@everyone` cannot be read, every
    // channel counts as private, so a claim vouches only for those its holder could view.
    const guild = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}`, auth: "bot" });
    if (guild.kind !== "ok") {
      throw discordFailure(guild);
    }
    const everyone = everyonePermissions(guild.body, meta.guild_id);
    // The server's custom emoji as the group now has them: the moved text names them so.
    const emoji = parseEmojiMap(body.emoji, serverEmojiIds(guild.body));
    if (!emoji) {
      throw badRequest("emoji must list the server's emoji, each with a shortcode and a content hash.");
    }
    const picked: MoveChannel[] = [];
    const seen = new Set<string>();
    for (const raw of body.channels as Record<string, unknown>[]) {
      const id = raw?.discord_id;
      const target = raw?.pollis_channel_id;
      if (!isSnowflake(id) || typeof target !== "string" || !GROUP_RE.test(target) || seen.has(id)) {
        throw badRequest("Each channel needs a Discord id and a Pollis channel id, once.");
      }
      const d = byId.get(id);
      if (!d || typeof d.type !== "number" || !READABLE_CHANNEL_TYPES.has(d.type)) {
        throw badRequest(`Channel ${id} is not a text channel of this server.`);
      }
      seen.add(id);
      const secret = everyone === null || !visibleToEveryone(d, meta.guild_id, everyone);
      // A channel private on Discord goes only to a secret channel with its own key (#2555).
      const k = raw?.key as { key_id?: unknown; public_key?: unknown } | undefined;
      const key =
        k && typeof k.key_id === "number" && Number.isSafeInteger(k.key_id) && k.key_id >= 1 && typeof k.public_key === "string"
          ? { key_id: k.key_id, public_key: k.public_key }
          : undefined;
      if (key) {
        let len = 0;
        try {
          len = fromBase64(key.public_key).length;
        } catch {
          len = 0;
        }
        if (len !== PUBLIC_KEY_LEN) {
          throw badRequest(`Channel ${id}'s key is not an ingest public key.`);
        }
      }
      if (secret && !key) {
        throw badRequest(`Channel ${id} is private on Discord: it goes to a secret channel, with its key.`);
      }
      // A channel the app made secret (it gave a key) is vouched for by claims, whatever this
      // read of its overwrites says: the app and the relay may read Discord a moment apart.
      picked.push({
        discord_id: id,
        pollis_channel_id: target,
        name: typeof d.name === "string" ? d.name : "",
        cursor: "0",
        done: false,
        secret: secret || key !== undefined,
        ...(key ? { key } : {}),
      });
    }
    if (!(await this.pinned())) {
      throw new HttpError(409, "no_key", "The group has no ingest key.");
    }
    const set = await callDoJson<{ ok: boolean }>(this.env.GUILD, meta.guild_id, "set_channels", {
      guild_id: meta.guild_id,
      group_id: meta.group_id,
      channels: picked.map((c) => c.discord_id),
    });
    if (!set.body.ok) {
      throw new HttpError(409, "not_linked", "This Discord server is no longer bound to this group.");
    }
    for (const c of picked) {
      await this.state.storage.put(chanKey(c.discord_id), c);
    }
    await this.state.storage.put(EMOJI_KEY, emoji);
    meta.invite_url = body.invite_url;
    meta.group_name = typeof body.group_name === "string" ? body.group_name.slice(0, 100) : null;
    meta.state = "copying";
    meta.copy_started_at = now(this.env);
    await this.save(meta);
    // The invite, pinned in the one channel the bot posts in (#2545).
    const target = await this.postChannel(meta);
    meta.invite_pinned = target ? await this.pinInvite(meta, target) : false;
    await this.save(meta);
    await this.report(meta, { state: "copying" });
    await this.state.storage.setAlarm(now(this.env));
    await ensureGateway(this.env);
    return { ok: true, channels: picked.length };
  }

  /** The post that starts a move, and each reminder's body (#2545). */
  private inviteText(meta: MoveMeta): string {
    return inviteText(meta.group_name, meta.invite_url ?? "");
  }

  /**
   * The one channel the bot posts in, read fresh (#2545): null (post nothing) when none is
   * verifiably public, or when Discord does not answer.
   */
  private async postChannel(meta: MoveMeta): Promise<string | null> {
    if (!meta.guild_id) {
      return null;
    }
    const guild = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}`, auth: "bot" });
    const chans = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}/channels`, auth: "bot" });
    if (guild.kind !== "ok" || chans.kind !== "ok" || !Array.isArray(chans.body)) {
      return null;
    }
    return announceChannel(meta.guild_id, chans.body, everyonePermissions(guild.body, meta.guild_id));
  }

  private async pinInvite(meta: MoveMeta, channelId: string): Promise<boolean> {
    const posted = await discord(this.env, {
      method: "POST",
      path: `/channels/${channelId}/messages`,
      auth: "bot",
      json: { content: this.inviteText(meta), allowed_mentions: { parse: [] } },
    });
    const id = posted.kind === "ok" ? (posted.body as { id?: unknown }).id : null;
    if (!isSnowflake(id)) {
      return false;
    }
    const pin = await discord(this.env, { method: "PUT", path: `/channels/${channelId}/messages/pins/${id}`, auth: "bot" });
    return pin.kind === "ok";
  }

  // ---- the copy ----

  /**
   * A member's device reports the group's newest ingest key. The relay moves to it only when
   * - it is newer than the key held, and the DS's newest registered key, with both halves
   *   equal to what the member device that wrote it registered (a removed member registers
   *   none), and
   * - one of its signatures (`sigs: [{ key_id, sig }]`) verifies under the signing key of an
   *   entry the relay pinned before (the DS holds no entry key).
   * Entries may be skipped, so a newer honest key always replaces one nobody can use.
   */
  private async rotateKey(body: Record<string, unknown>) {
    const groupId = String(body.group_id ?? "");
    const user = await checkKeyTicket(this.env, body.ticket, groupId);
    if (!user) {
      throw new HttpError(401, "unauthorized", "The move ticket is not valid.");
    }
    const meta = await this.meta();
    const held = await this.pinned();
    if (!meta || meta.group_id !== groupId || !held || !meta.writer || meta.state === "finished") {
      throw new HttpError(404, "not_started", "This group is not moving a Discord server.");
    }
    const next = parseKey(body);
    const sigs = Array.isArray(body.sigs) ? (body.sigs as { key_id?: unknown; sig?: unknown }[]).slice(0, SIG_CAP) : null;
    if (!next || !sigs) {
      throw badRequest("a rotation is { key_id, public_key, signing_public, sigs: [{ key_id, sig }] }.");
    }
    const signers = (await this.state.storage.get<Record<string, string>>(SIGNERS_KEY)) ?? { [String(held.key_id)]: held.signing_public };
    // Every answer names the id the relay holds and the entries it pinned (newest first), so a
    // device signs with those.
    const answer = { key_id: held.key_id, pinned: pinnedIds(signers) };
    if (next.key_id === held.key_id) {
      if (next.public_key === held.public_key && next.signing_public === held.signing_public) {
        return { ok: true, ...answer };
      }
      throw new HttpError(409, "key_mismatch", "The relay holds another key under this id.", answer);
    }
    if (next.key_id < held.key_id) {
      throw new HttpError(409, "key_behind", "The relay already holds a newer key.", answer);
    }
    const reg = await dsPost(this.env, "/v1/relay/key", { group_id: groupId, key_id: next.key_id }, meta.writer);
    if (reg.status === 401) {
      if (await this.current(meta)) {
        await this.stop(meta);
      }
      throw new HttpError(404, "not_started", "This group is not moving a Discord server.");
    }
    if (reg.status !== 200) {
      throw new HttpError(502, "ds_error", "The delivery server did not answer.");
    }
    const registered = reg.body.key as Record<string, unknown> | null | undefined;
    if (
      !registered ||
      reg.body.newest_key_id !== next.key_id ||
      registered.public_key !== next.public_key ||
      registered.signing_public !== next.signing_public
    ) {
      throw new HttpError(409, "key_unregistered", "This key is not the group's newest registered key.", answer);
    }
    const message = rotationMessage(groupId, next);
    let signed = false;
    for (const s of sigs) {
      const signer = typeof s.key_id === "number" && answer.pinned.includes(s.key_id) ? signers[String(s.key_id)] : undefined;
      if (!signer || typeof s.sig !== "string") {
        continue;
      }
      try {
        const k = await crypto.subtle.importKey("raw", fromBase64(signer), { name: "Ed25519" }, false, ["verify"]);
        if (await crypto.subtle.verify({ name: "Ed25519" }, k, fromBase64(s.sig.replace(/-/g, "+").replace(/_/g, "/")), message)) {
          signed = true;
          break;
        }
      } catch {
        continue;
      }
    }
    if (!signed) {
      throw new HttpError(403, "bad_signature", "The rotation is not signed by a key the relay holds.", answer);
    }
    // Taken only over the key it was checked against (another report may have landed).
    const still = await this.pinned();
    if (!still || still.key_id !== held.key_id || !(await this.current(meta))) {
      throw new HttpError(409, "key_behind", "Another report landed first.", { key_id: still?.key_id ?? 0 });
    }
    const pinned = { ...signers, [String(next.key_id)]: next.signing_public };
    // The key and its signer together, in one write.
    await this.state.storage.put({ [KEY_KEY]: next, [SIGNERS_KEY]: pinned });
    // Anything held back for the newer key goes out now.
    if (meta.state === "copying") {
      await this.state.storage.setAlarm(now(this.env));
    }
    return { ok: true, key_id: next.key_id, pinned: pinnedIds(pinned) };
  }

  /**
   * Seal, sign and post records to the pinned key. `false`: not stored (try again later).
   * Else the ids of edits the DS set aside because a newer one of their message stood (#2545).
   */
  private async post(meta: MoveMeta, pending: Pending[]): Promise<Set<string> | false> {
    const superseded = new Set<string>();
    const key = await this.pinned();
    if (!key || !meta.writer) {
      return false;
    }
    const pk = fromBase64(key.public_key);
    const keySha = await sha256hex(pk);
    const emoji = (await this.state.storage.get<EmojiMap>(EMOJI_KEY)) ?? {};
    // A secret channel's records go to its own key (#2555).
    const channelKeys = new Map<string, { key_id: number; pk: Uint8Array; sha: string }>();
    for (const c of await this.channels()) {
      if (c.key) {
        const cpk = fromBase64(c.key.public_key);
        channelKeys.set(c.pollis_channel_id, { key_id: c.key.key_id, pk: cpk, sha: await sha256hex(cpk) });
      }
    }
    for (let i = 0; i < pending.length; i += POST_BATCH) {
      const records = [];
      for (const p of pending.slice(i, i + POST_BATCH)) {
        const fields: RecordFields = {
          group_id: meta.group_id,
          record_id: p.id,
          conversation_id: p.conversation_id,
          kind: p.kind,
          target_id: p.target_id,
          quiet: p.quiet,
          sent_at_ms: p.sent_at_ms,
        };
        const channelKey = channelKeys.get(p.conversation_id);
        const keyId = channelKey ? channelKey.key_id : key.key_id;
        const plain = new TextEncoder().encode(JSON.stringify(withEmoji(p.body, emoji)));
        const sealed = await sealRecord(channelKey ? channelKey.pk : pk, keyId, fields, plain);
        const signed = await signRecord(this.env, fields, keyId, meta.reset ?? 0, sealed);
        if (!signed) {
          return false;
        }
        records.push({
          id: p.id,
          conversation_id: p.conversation_id,
          kind: p.kind,
          target_id: p.target_id,
          key_id: keyId,
          ...(channelKey ? { key_sha256: channelKey.sha } : {}),
          ciphertext: base64(sealed),
          quiet: p.quiet,
          sent_at_ms: p.sent_at_ms,
          sig: signed.sig,
          sig_kid: signed.kid,
          attachments: p.attachments,
        });
      }
      const r = await dsPost(this.env, "/v1/relay/records", { group_id: meta.group_id, key_sha256: keySha, records }, meta.writer);
      if (r.status === 401) {
        // The DS forgot this writer: Undo, or the move is gone. Stop here for good, unless a
        // new run began meanwhile (its writer is another).
        if (await this.current(meta)) {
          await this.stop(meta);
        }
        return false;
      }
      if (r.status !== 200) {
        // `stale_key`: a member rotated and has not told the relay yet; it will.
        return false;
      }
      for (const id of Array.isArray(r.body.superseded) ? r.body.superseded : []) {
        superseded.add(String(id));
      }
    }
    return superseded;
  }

  /**
   * Files of one message: stored as shared objects, or named as missing. `only`: retry just
   * these attachment ids (a re-fetch). Nothing is written here: what to note and count comes
   * back as `settle`, applied by [`settle`] once the record that carries the files is stored,
   * so a refused post loses no note and counts nothing twice.
   */
  private async files(meta: MoveMeta, channelId: string, discordMessageId: string, attachments: RelayAttachment[], only?: Set<string>) {
    const refs: FileRef[] = [];
    const missing: { name: string; size: number }[] = [];
    const retry: string[] = [];
    const counts: FileOutcomes = {};
    if (meta.files_tracked_since === undefined) {
      // A move from before #2545: its misses are noted from now on; older ones are re-fetched
      // whole (`refetch`).
      meta.files_tracked_since = now(this.env);
    }
    const count = (k: FileOutcome, a: RelayAttachment) => {
      counts[k] = (counts[k] ?? 0) + 1;
      if (k !== "brought") {
        missing.push({ name: a.filename, size: a.size });
      }
      if (RETRYABLE.has(k) && a.id) {
        retry.push(a.id);
      }
    };
    for (const a of attachments) {
      if (only && !(a.id && only.has(a.id))) {
        continue;
      }
      if (!a.url || !meta.writer) {
        count("no_link", a);
        continue;
      }
      const got = await download(this.env, a.url, a.size);
      if (got.kind !== "ok") {
        count(got.kind, a);
        continue;
      }
      const bytes = got.bytes;
      const sealed = await sealFile(bytes);
      const stored = await storeFile(this.env, meta.group_id, meta.writer, sealed);
      if (stored.kind !== "stored") {
        count("upload_failed", a);
        continue;
      }
      count("brought", a);
      refs.push({
        id: sealed.id,
        sha256: sealed.sha256,
        name: a.filename,
        size: bytes.length,
        content_type: a.content_type,
        ...(a.width !== undefined && a.height !== undefined ? { width: a.width, height: a.height } : {}),
      });
    }
    const settle: Settle = { key: missedKey(channelId, discordMessageId), retry, only: only ? [...only] : null, counts };
    return { refs, missing, settle };
  }

  /**
   * What `files` found, once its record is stored: the note of files to try again (written,
   * or removed when a re-fetch brought them all), the counts, and `files_done`. A re-fetch's
   * edit the DS set aside for a newer one brought nothing that stays, so its note stands as
   * it was, for the next day's run.
   */
  private async settle(meta: MoveMeta, settles: Settle[], superseded: Set<string>): Promise<void> {
    const total: FileOutcomes = {};
    for (const s of settles) {
      const round = s.only ? (meta.refetch_round ?? 0) : 0;
      if (s.record && superseded.has(s.record)) {
        await this.state.storage.put(s.key, { a: s.only ?? s.retry, r: round } satisfies Note);
        continue;
      }
      if (s.retry.length > 0) {
        await this.state.storage.put(s.key, { a: s.retry, r: round } satisfies Note);
      } else if (s.only) {
        await this.state.storage.delete(s.key);
      }
      for (const [k, v] of Object.entries(s.counts) as [FileOutcome, number][]) {
        total[k] = (total[k] ?? 0) + v;
      }
    }
    if (Object.keys(total).length === 0) {
      return;
    }
    const mine = meta.file_outcomes ?? {};
    for (const [k, v] of Object.entries(total) as [FileOutcome, number][]) {
      mine[k] = (mine[k] ?? 0) + v;
    }
    meta.file_outcomes = mine;
    meta.files_done += total.brought ?? 0;
    try {
      await callDoJson(this.env.DISCORD_API_DO, SINGLETON, "file_outcomes_add", total);
    } catch {
      // Counts are diagnostics: a lost one changes nothing else.
    }
  }

  /**
   * The record for a Discord message, or null for a kind the move does not copy. `seen` holds
   * the profiles and pictures already worked out for this page, so each is read once.
   */
  private async messageRecord(meta: MoveMeta, ch: MoveChannel, m: RelayMessage, quiet: boolean, seen: PageProfiles = newPageProfiles()): Promise<Pending | null> {
    if (!COPIED_TYPES.has(m.type) || m.author.id === this.env.DISCORD_CLIENT_ID) {
      return null;
    }
    const id = await messageId(meta.group_id, ch.discord_id, m.id);
    const { refs, missing, settle } = await this.files(meta, ch.discord_id, m.id, m.attachments);
    const deleted = m.author.id === DELETED_USER_ID || /^deleted_user_[0-9a-f]+$/.test(m.author.username);
    const profile = deleted ? null : await this.authorProfile(meta, m, seen);
    // The author's picture rides as one more file reference; a message with Discord's full 10
    // files has no room for it, and carries no profile (its name is still the server's).
    const room = refs.length < MAX_RECORD_FILES;
    const avatar = profile?.path && room ? await this.avatarRef(meta, profile.path, seen) : null;
    const complete = profile !== null && room && (profile.path === null || avatar !== null);
    const files = refs.map((r) => r.id);
    if (complete && avatar && !files.includes(avatar.id)) {
      files.push(avatar.id);
    }
    return {
      id,
      conversation_id: ch.pollis_channel_id,
      kind: "message",
      target_id: null,
      quiet,
      sent_at_ms: m.timestamp,
      attachments: files,
      settle,
      body: {
        v: 1,
        discord_channel_id: ch.discord_id,
        discord_message_id: m.id,
        author: {
          id: m.author.id,
          // The name Discord shows in the server: an older app shows it as it is.
          name: profile?.name ?? ((m.author.global_name ?? m.author.username) || "Unknown"),
          username: m.author.username || null,
          bot: m.author.bot,
          deleted,
          // When the profile was read, and its picture: the apps keep the newest per author.
          ...(complete && profile ? { profile_at: profile.at, avatar } : {}),
        },
        sent_at: m.timestamp,
        edited_at: m.edited_timestamp,
        content: m.content,
        reply_to: m.reply_to,
        reply_to_id: m.reply_to ? await messageId(meta.group_id, ch.discord_id, m.reply_to) : null,
        attachments: refs,
        missing,
        stickers: m.sticker_names,
      },
    };
  }

  /**
   * The server profile of `m`'s author: the one the message carries (live), else the one kept,
   * read again from Discord when missing or a day old. Null when Discord does not answer and
   * none is kept: the record then carries none, and the apps keep what they hold.
   */
  private async authorProfile(meta: MoveMeta, m: RelayMessage, seen: PageProfiles): Promise<AuthorProfile | null> {
    const guildId = meta.guild_id;
    if (!guildId) {
      return null;
    }
    const key = AUTHOR_PREFIX + m.author.id;
    if (m.member) {
      const fresh: AuthorProfile = {
        name: serverName(m.member.nick, m.author.global_name, m.author.username),
        path: avatarPath(guildId, m.author.id, m.member, m.author.avatar),
        at: now(this.env),
      };
      await this.state.storage.put(key, fresh);
      seen.profiles.set(m.author.id, fresh);
      return fresh;
    }
    if (seen.profiles.has(m.author.id)) {
      return seen.profiles.get(m.author.id) ?? null;
    }
    const kept = (await this.state.storage.get<AuthorProfile>(key)) ?? null;
    let profile = kept;
    if (!kept || now(this.env) - kept.at > PROFILE_TTL_MS) {
      const r = await discord(this.env, { method: "GET", path: `/guilds/${guildId}/members/${m.author.id}`, auth: "bot" });
      if (r.kind === "ok" && r.body && typeof r.body === "object") {
        const body = r.body as Record<string, unknown>;
        const user = (body.user ?? {}) as Record<string, unknown>;
        const globalName = typeof user.global_name === "string" ? user.global_name : m.author.global_name;
        const username = typeof user.username === "string" && user.username !== "" ? user.username : m.author.username;
        const userAvatar = typeof user.avatar === "string" ? user.avatar : m.author.avatar;
        const member = serverProfile(body);
        profile = {
          name: serverName(member?.nick ?? null, globalName, username),
          path: avatarPath(guildId, m.author.id, member, userAvatar),
          at: now(this.env),
        };
      } else if (r.kind === "error" && r.status === 404) {
        // No longer in the server (or a webhook): Discord shows their own name and picture.
        profile = {
          name: serverName(null, m.author.global_name, m.author.username),
          path: avatarPath(guildId, m.author.id, null, m.author.avatar),
          at: now(this.env),
        };
      }
      if (profile && profile !== kept) {
        await this.state.storage.put(key, profile);
      }
    }
    seen.profiles.set(m.author.id, profile);
    return profile;
  }

  /**
   * The stored picture at CDN `path`: fetched from Discord once, sealed as a shared object and
   * stored through the DS (claimed again for each page, so the object is held until the page's
   * records reference it). Null when it cannot be brought; the move goes on without it.
   */
  private async avatarRef(meta: MoveMeta, path: string, seen: PageProfiles): Promise<FileRef | null> {
    if (seen.avatars.has(path)) {
      return seen.avatars.get(path) ?? null;
    }
    const got = await this.storeAvatar(meta, path);
    seen.avatars.set(path, got);
    return got;
  }

  /**
   * The picture at CDN `path` for a claim's proof (the claimer's alias in Pollis): stored as an
   * imported author's is, and held by the DS's lease until the claimer's device copies it into
   * their own avatar. Null before the move has a writer, or when it cannot be brought.
   */
  private async claimAvatar(body: Record<string, unknown>): Promise<{ id: string; sha256: string } | null> {
    const meta = await this.meta();
    const path = typeof body.path === "string" ? body.path : "";
    if (!meta || path === "") {
      return null;
    }
    const ref = await this.storeAvatar(meta, path);
    return ref ? { id: ref.id, sha256: ref.sha256 } : null;
  }

  private async storeAvatar(meta: MoveMeta, path: string): Promise<FileRef | null> {
    const writer = meta.writer;
    if (!writer) {
      return null;
    }
    const key = AVATAR_PREFIX + path;
    const kept = await this.state.storage.get<{ ref: FileRef; sealed: number }>(key);
    if (kept) {
      const claim = await dsPost(this.env, "/v1/relay/attachments/claim", { group_id: meta.group_id, content_hash: kept.ref.id, size: kept.sealed }, writer);
      if (claim.status === 200 && claim.body.status === "stored") {
        return kept.ref;
      }
      // Gone from the store meanwhile (its last reference went): brought again below.
    }
    const got = await download(this.env, avatarUrl(path), 0);
    if (got.kind !== "ok" || got.bytes.length === 0 || got.bytes.length > AVATAR_MAX_BYTES) {
      return null;
    }
    const sealed = await sealFile(got.bytes);
    const stored = await storeFile(this.env, meta.group_id, writer, sealed);
    if (stored.kind !== "stored") {
      return null;
    }
    const ref: FileRef = { id: sealed.id, sha256: sealed.sha256, name: "avatar.png", size: got.bytes.length, content_type: "image/png" };
    await this.state.storage.put(key, { ref, sealed: sealed.ciphertext.length });
    return ref;
  }

  /**
   * The record of a pin (`pinned`) or unpin of Discord message `discordId`, when it changes
   * what the move last saw (null otherwise). A member's device makes it a Pollis pin. Its time
   * orders it against the message's other pins on the DS.
   */
  private async pinRecord(meta: MoveMeta, ch: MoveChannel, discordId: string, pinned: boolean): Promise<Pending | null> {
    const seen = (await this.state.storage.get<boolean>(pinKey(ch.discord_id, discordId))) === true;
    if (seen === pinned) {
      return null;
    }
    const t = now(this.env);
    return {
      id: await pinId(meta.group_id, ch.discord_id, discordId, pinned, t),
      conversation_id: ch.pollis_channel_id,
      kind: "pin",
      target_id: await messageId(meta.group_id, ch.discord_id, discordId),
      quiet: true,
      sent_at_ms: t,
      attachments: [],
      body: { v: 1, discord_message_id: discordId, pinned },
    };
  }

  /**
   * The snapshot of Discord message `m`'s reactions (#1180): every emoji as the group draws it,
   * with its count (empty: none left). Read at `now`, which orders it against the message's
   * other snapshots on the DS.
   */
  private async reactionsRecord(meta: MoveMeta, ch: MoveChannel, m: RelayMessage): Promise<Pending> {
    const t = now(this.env);
    const emoji = (await this.state.storage.get<EmojiMap>(EMOJI_KEY)) ?? {};
    return {
      id: await reactionsId(meta.group_id, ch.discord_id, m.id, t),
      conversation_id: ch.pollis_channel_id,
      kind: "reactions",
      target_id: await messageId(meta.group_id, ch.discord_id, m.id),
      quiet: true,
      sent_at_ms: t,
      attachments: [],
      body: { v: 1, discord_message_id: m.id, reactions: reactionCounts(m.reactions, emoji) },
    };
  }

  /** Note the pins and unpins of `pending` once they are stored. */
  private async notePins(ch: MoveChannel, pending: Pending[]): Promise<void> {
    for (const p of pending) {
      if (p.kind !== "pin") {
        continue;
      }
      const b = p.body as { discord_message_id: string; pinned: boolean };
      if (b.pinned) {
        await this.state.storage.put(pinKey(ch.discord_id, b.discord_message_id), true);
      } else {
        await this.state.storage.delete(pinKey(ch.discord_id, b.discord_message_id));
      }
    }
  }

  /** One step of the backfill: the next page of the first channel not done. */
  private async pump(): Promise<void> {
    const meta = await this.meta();
    if (!meta || meta.state !== "copying") {
      return;
    }
    const chans = await this.channels();
    const ch = chans.find((c) => !c.done);
    if (!ch) {
      if (!(await this.current(meta))) {
        return;
      }
      meta.state = "live";
      await this.save(meta);
      await this.report(meta, { state: "live" });
      if (await this.current(meta)) {
        // A re-fetch asked for while copying runs now.
        await this.state.storage.setAlarm(
          refetchRunning(meta) ? now(this.env) : (meta.copy_started_at ?? now(this.env)) + RUNNING_TTL_MS,
        );
      }
      return;
    }
    const r = await discord(this.env, {
      method: "GET",
      path: `/channels/${ch.discord_id}/messages`,
      query: { after: ch.cursor, limit: String(PAGE) },
      auth: "bot",
    });
    if (r.kind === "rate_limited") {
      await this.state.storage.setAlarm(now(this.env) + rateLimitWait(r.retry_after_ms));
      return;
    }
    if (!(await this.current(meta))) {
      return;
    }
    if (r.kind !== "ok" || !Array.isArray(r.body)) {
      // A channel the bot cannot read any more: count it done, the rest go on.
      ch.done = true;
      await this.state.storage.put(chanKey(ch.discord_id), ch);
      await this.state.storage.setAlarm(now(this.env));
      return;
    }
    const batch = (r.body as Record<string, unknown>[])
      .filter((m) => isSnowflake(m.id) && snowflakeGt(m.id as string, ch.cursor))
      .sort((a, b) => (BigInt(a.id as string) < BigInt(b.id as string) ? -1 : 1))
      .map((m) => normalizeMessage(m, ch.discord_id));
    const pending: Pending[] = [];
    const seen = newPageProfiles();
    for (const m of batch) {
      const rec = await this.messageRecord(meta, ch, m, true, seen);
      if (rec) {
        pending.push(rec);
        // Pinned on Discord: pinned in Pollis too, once its message is stored (the same post).
        const pin = m.pinned ? await this.pinRecord(meta, ch, m.id, true) : null;
        if (pin) {
          pending.push(pin);
        }
        // Its reaction counts, the same way (#1180).
        if (m.reactions.length > 0) {
          pending.push(await this.reactionsRecord(meta, ch, m));
        }
      }
    }
    if (pending.length > 0 && (await this.post(meta, pending)) === false) {
      // The DS refused (a rotation not reported yet, a restart): try again shortly, unless
      // the move stopped meanwhile.
      if (await this.current(meta)) {
        await this.save(meta);
        await this.state.storage.setAlarm(now(this.env) + 5_000);
      }
      return;
    }
    // Undone (or begun again) while this page was being copied: write nothing back.
    if (!(await this.current(meta))) {
      return;
    }
    await this.settle(meta, pending.flatMap((p) => (p.settle ? [p.settle] : [])), new Set());
    await this.notePins(ch, pending);
    meta.messages_done += pending.filter((p) => p.kind === "message").length;
    if (batch.length > 0) {
      ch.cursor = batch[batch.length - 1].id;
    }
    if (batch.length < PAGE) {
      ch.done = true;
    }
    await this.state.storage.put(chanKey(ch.discord_id), ch);
    await this.save(meta);
    const all = await this.channels();
    const done = all.filter((c) => c.done).length;
    await this.report(meta, {
      channels_done: done,
      channels_total: all.length,
      eta_seconds: this.eta(meta, done, all.length),
    });
    if (await this.current(meta)) {
      await this.state.storage.setAlarm(now(this.env));
    }
  }

  private eta(meta: MoveMeta, done: number, total: number): number | null {
    if (!meta.copy_started_at || done === 0 || done >= total) {
      return null;
    }
    const spent = now(this.env) - meta.copy_started_at;
    return Math.round(((spent / done) * (total - done)) / 1000);
  }

  private async report(meta: MoveMeta, extra: Record<string, unknown>): Promise<void> {
    if (!meta.writer) {
      return;
    }
    const r = await dsPost(
      this.env,
      "/v1/relay/progress",
      { group_id: meta.group_id, messages_done: meta.messages_done, files_done: meta.files_done, invite_pinned: meta.invite_pinned, ...extra },
      meta.writer,
    );
    if (r.status === 401 && (await this.current(meta))) {
      await this.stop(meta);
    }
  }

  // ---- roles (#294) ----

  /**
   * `/v1/moves/member-roles` (admins): the roles `discord_user_id` holds on the server, the
   * ones the group has roles for (`importableRoles`), so an admin assigning that Discord author to a
   * member can put the member in those roles. Empty when they are no longer in the server.
   */
  private async memberRoles(body: Record<string, unknown>) {
    const { meta } = await this.admin(body);
    if (!meta.guild_id || meta.state === "finished" || meta.state === "linking") {
      throw new HttpError(409, "not_linked", "The bot is not in the server.");
    }
    if (!isSnowflake(body.discord_user_id)) {
      throw badRequest("discord_user_id is not a Discord id.");
    }
    const guild = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}`, auth: "bot" });
    if (guild.kind !== "ok") {
      throw discordFailure(guild);
    }
    const member = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}/members/${body.discord_user_id}`, auth: "bot" });
    if (member.kind === "error" && member.status === 404) {
      return { roles: [] };
    }
    if (member.kind !== "ok") {
      throw discordFailure(member);
    }
    return { roles: importableRoles(guild.body as { id: string; roles?: [] }, member.body as { roles?: unknown }) };
  }

  /**
   * A member's roles changed on Discord while the move copies or is live (`GUILD_MEMBER_UPDATE`,
   * only with the Server Members intent, `DISCORD_MEMBER_INTENT`): the DS sets the roles of the
   * member who claimed that account, if anyone did, to match. The relay never learns who.
   */
  private async memberUpdate(meta: MoveMeta, body: Record<string, unknown>) {
    if (!meta.writer || !meta.guild_id || !isSnowflake(body.user_id) || !Array.isArray(body.roles)) {
      return { forwarded: false };
    }
    // The server's roles, to leave out `@everyone` and the managed ones, as a claim does.
    const guild = await discord(this.env, { method: "GET", path: `/guilds/${meta.guild_id}`, auth: "bot" });
    if (guild.kind !== "ok") {
      return { forwarded: false };
    }
    const roles = importableRoles(guild.body as { id: string; roles?: [] }, { roles: body.roles });
    const r = await dsPost(this.env, "/v1/relay/member-roles", { group_id: meta.group_id, discord_user_id: body.user_id, roles }, meta.writer);
    if (r.status === 401 && (await this.current(meta))) {
      await this.stop(meta);
    }
    return { forwarded: r.status === 200 };
  }

  // ---- live forwarding ----

  private async event(body: Record<string, unknown>) {
    const meta = await this.meta();
    if (!meta || (meta.state !== "copying" && meta.state !== "live")) {
      return { forwarded: false };
    }
    if (body.kind === "member_roles") {
      return await this.memberUpdate(meta, body);
    }
    const ch = await this.state.storage.get<MoveChannel>(chanKey(String(body.channel_id)));
    if (!ch) {
      return { forwarded: false };
    }
    const t = now(this.env);
    if (body.kind === "reaction") {
      // Reactions changed (#1180): the message is read again for its counts shortly, once for
      // a burst. A message not copied yet gets them with its copy, and a later read changes
      // nothing a device shows; one the move does not copy is left out when it is read.
      if (!isSnowflake(body.id)) {
        return { forwarded: false };
      }
      const key = reactKey(ch.discord_id, body.id);
      const held = await this.state.storage.get<ReactNote>(key);
      const note: ReactNote = held ? { ...held, n: held.n + 1 } : { due: t + REACT_DELAY_MS, n: 0, tries: 0 };
      await this.state.storage.put(key, note);
      await this.alarmBy(note.due);
      return { forwarded: true };
    }
    let rec: Pending | null = null;
    // A pin or unpin comes as an update (Discord's `pinned`), with or without an edit.
    let pin: Pending | null = null;
    // Only of a message the move copies (the bot's own invite is pinned too).
    const copied = typeof body.type === "number" && COPIED_TYPES.has(body.type) && body.author_id !== this.env.DISCORD_CLIENT_ID;
    if (body.kind === "edit" && isSnowflake(body.id) && typeof body.pinned === "boolean" && copied) {
      pin = await this.pinRecord(meta, ch, body.id, body.pinned);
    }
    if (body.kind === "create" && body.message && typeof body.message === "object") {
      rec = await this.messageRecord(meta, ch, normalizeMessage(body.message as Record<string, unknown>, ch.discord_id), false);
    } else if (body.kind === "edit" && isSnowflake(body.id) && typeof body.content === "string" && typeof body.edited_timestamp === "number") {
      // Only Discord's own edit time orders edits; an update without one (a pin, a flag) is
      // not a content edit.
      const edited = body.edited_timestamp;
      rec = {
        id: await editId(meta.group_id, ch.discord_id, body.id, edited),
        conversation_id: ch.pollis_channel_id,
        kind: "edit",
        target_id: await messageId(meta.group_id, ch.discord_id, body.id),
        quiet: true,
        sent_at_ms: edited,
        attachments: [],
        body: {
          v: 1,
          discord_message_id: body.id,
          edited_at: edited,
          content: body.content,
          keep: Array.isArray(body.attachments)
            ? (body.attachments as { filename: string; size: number }[]).map((a) => ({ name: a.filename, size: a.size }))
            : null,
        },
      };
    } else if (body.kind === "delete" && isSnowflake(body.id)) {
      rec = {
        id: await deleteId(meta.group_id, ch.discord_id, body.id, t),
        conversation_id: ch.pollis_channel_id,
        kind: "delete",
        target_id: await messageId(meta.group_id, ch.discord_id, body.id),
        quiet: true,
        sent_at_ms: t,
        attachments: [],
        body: { v: 1, discord_message_id: body.id },
      };
    }
    if (!rec && !pin) {
      return { forwarded: false };
    }
    const records = [rec, pin].filter((r): r is Pending => r !== null);
    const ok = (await this.post(meta, records)) !== false;
    // Undone (or stopped) while forwarding: write nothing back.
    if (!(await this.current(meta))) {
      return { forwarded: ok };
    }
    if (ok) {
      await this.notePins(ch, records);
    }
    if (!rec) {
      return { forwarded: ok };
    }
    if (ok && rec.settle) {
      await this.settle(meta, [rec.settle], new Set());
    }
    if (rec.kind === "message" && isSnowflake(body.id)) {
      if (ok) {
        meta.messages_done += 1;
        if (ch.done && snowflakeGt(body.id, ch.cursor)) {
          ch.cursor = body.id;
        }
      } else {
        // Not stored: the copy reads the channel again from just before it (the DS skips what
        // it already has), so a failed forward is not a lost message. Nothing is kept of it here.
        const before = (BigInt(body.id) - 1n).toString();
        if (snowflakeGt(ch.cursor, before)) {
          ch.cursor = before;
        }
        ch.done = false;
        if (meta.state === "live") {
          meta.state = "copying";
        }
        await this.state.storage.setAlarm(now(this.env) + 5_000);
      }
      await this.state.storage.put(chanKey(ch.discord_id), ch);
    }
    await this.save(meta);
    return { forwarded: ok };
  }

  // ---- re-fetching missing files (#2545) ----

  /** Whether a re-fetch has anything to do: a legacy pass still owed, or a noted miss. */
  private async refetchOwed(meta: MoveMeta): Promise<{ legacy: boolean; missed: boolean }> {
    const legacy = (meta.files_tracked_since ?? now(this.env)) > 0 && meta.legacy_refetched !== true;
    const missed = (await this.state.storage.list({ prefix: MISSED_PREFIX, limit: 1 })).size > 0;
    return { legacy, missed };
  }

  /**
   * Bring in the files a move missed, at most once a day: for a move from before #2545 (every
   * file of its older messages was missed), every copied channel read again; then each message
   * with a noted miss, read alone, retrying only the files noted. One pass a day, each message
   * once in it. Each posts an edit that adds the files brought. Runs once the copy is live.
   */
  private async refetch(body: Record<string, unknown>) {
    const { meta } = await this.admin(body);
    if (meta.state !== "copying" && meta.state !== "live") {
      throw new HttpError(409, "not_started", "This move is not copying.");
    }
    // Counts only (#2545): the admin's device writes them to its diagnostics.
    const file_outcomes = meta.file_outcomes ?? {};
    if (refetchRunning(meta)) {
      return { started: false, running: true, file_outcomes };
    }
    if (meta.files_tracked_since === undefined) {
      meta.files_tracked_since = now(this.env);
    }
    const owed = await this.refetchOwed(meta);
    const t = now(this.env);
    if ((!owed.legacy && !owed.missed) || (meta.last_refetch_at !== undefined && t - meta.last_refetch_at < REFETCH_EVERY_MS)) {
      await this.save(meta);
      return { started: false, running: false, file_outcomes };
    }
    meta.last_refetch_at = t;
    meta.refetch_round = (meta.refetch_round ?? 0) + 1;
    meta.refetch_failures = 0;
    meta.refetch_cursor = "";
    meta.refetch_paused = false;
    // A legacy walk resumes from its cursors; only a first one starts every channel at 0.
    meta.refetch = owed.legacy ? (meta.refetch ?? Object.fromEntries((await this.channels()).map((c) => [c.discord_id, "0"]))) : null;
    meta.refetch_missed = owed.missed || owed.legacy;
    await this.save(meta);
    if (meta.state === "live") {
      await this.state.storage.setAlarm(t);
    }
    return { started: true, running: true, file_outcomes };
  }

  /** One step of the re-fetch; a step that fails is retried with a backoff, given up after six. */
  private async refetchStep(): Promise<void> {
    let outcome: StepOutcome;
    try {
      outcome = await this.refetchStepInner();
    } catch {
      outcome = { kind: "failed" };
    }
    const meta = await this.meta();
    if (!meta || !(await this.current(meta)) || outcome.kind === "stopped") {
      return;
    }
    const t = now(this.env);
    const expiry = (meta.copy_started_at ?? t) + RUNNING_TTL_MS;
    let next: number;
    if (outcome.kind === "failed") {
      // Steps in a row that got nowhere; one that moves on starts the count again.
      meta.refetch_failures = (meta.refetch_failures ?? 0) + 1;
      if (meta.refetch_failures >= REFETCH_MAX_FAILURES) {
        // Given up for today. The legacy cursors and the notes stay: the next day's run goes
        // on from them.
        meta.refetch_paused = true;
        meta.refetch_missed = false;
      }
      next = t + REFETCH_RETRY_MS * 2 ** (meta.refetch_failures - 1);
    } else if (outcome.kind === "rate_limited") {
      meta.refetch_failures = 0;
      next = t + rateLimitWait(outcome.retry_after_ms);
    } else {
      meta.refetch_failures = 0;
      next = t;
    }
    await this.save(meta);
    // Never past the move's own end: the alarm that stops a move left running too long.
    await this.state.storage.setAlarm(refetchRunning(meta) ? Math.min(next, expiry) : expiry);
  }

  private async refetchStepInner(): Promise<StepOutcome> {
    const meta = await this.meta();
    if (!meta || meta.state !== "live" || !refetchRunning(meta)) {
      return { kind: "stopped" };
    }
    const pending: Pending[] = [];
    const settles: Settle[] = [];
    const take = (got: { rec: Pending | null; settle: Settle } | null) => {
      if (got) {
        settles.push(got.settle);
        if (got.rec) {
          pending.push(got.rec);
        }
      }
    };
    let result: StepOutcome = { kind: "progress" };
    let advance: () => void;
    let notedWalk = false;
    if (meta.refetch && Object.keys(meta.refetch).length > 0 && !meta.refetch_paused) {
      // A move from before #2545: read the channels again, every file of the messages older
      // than when misses began to be noted.
      const ids = Object.keys(meta.refetch);
      const ch = await this.state.storage.get<MoveChannel>(chanKey(ids[0]));
      const cursor = meta.refetch[ids[0]];
      let batch: RelayMessage[] = [];
      if (ch) {
        const r = await discord(this.env, {
          method: "GET",
          path: `/channels/${ch.discord_id}/messages`,
          query: { after: cursor, limit: String(PAGE) },
          auth: "bot",
        });
        if (r.kind === "rate_limited") {
          return { kind: "rate_limited", retry_after_ms: r.retry_after_ms };
        }
        if (r.kind !== "ok" && r.status !== 403 && r.status !== 404) {
          // Discord did not answer this page (a 5xx): the same page, later. Nothing moves on.
          return { kind: "failed" };
        }
        batch =
          r.kind === "ok" && Array.isArray(r.body)
            ? (r.body as Record<string, unknown>[])
                .filter((m) => isSnowflake(m.id) && snowflakeGt(m.id as string, cursor))
                .sort((a, b) => (BigInt(a.id as string) < BigInt(b.id as string) ? -1 : 1))
                .map((m) => normalizeMessage(m, ch.discord_id))
            : [];
        const since = meta.files_tracked_since ?? 0;
        for (const m of batch) {
          if (m.timestamp < since) {
            take(await this.repairRecord(meta, ch, m));
          }
        }
      }
      const refetch = meta.refetch;
      advance = () => {
        const last = batch[batch.length - 1];
        if (ch && batch.length === PAGE && last && last.timestamp < (meta.files_tracked_since ?? 0)) {
          refetch[ids[0]] = last.id;
        } else {
          delete refetch[ids[0]];
        }
        if (Object.keys(refetch).length === 0) {
          meta.refetch = null;
          meta.legacy_refetched = true;
        }
      };
    } else {
      // Each message with a noted miss, read alone, walking the notes in key order from where
      // the last step stopped, once a pass; a note written in this pass (a file that failed
      // again, or the legacy pass's) waits for the next day's.
      const keys = [
        ...(
          await this.state.storage.list<Note | string[]>({
            prefix: MISSED_PREFIX,
            startAfter: meta.refetch_cursor || undefined,
            limit: REFETCH_MESSAGES_PER_STEP,
          })
        ).entries(),
      ];
      let walked = meta.refetch_cursor ?? "";
      let stopped = false;
      for (const [key, raw] of keys) {
        const note: Note = Array.isArray(raw) ? { a: raw, r: 0 } : raw;
        if (note.r === meta.refetch_round) {
          walked = key;
          continue;
        }
        const [channelId, discordMessageId] = key.slice(MISSED_PREFIX.length).split(":");
        const ch = await this.state.storage.get<MoveChannel>(chanKey(channelId));
        const r = ch
          ? await discord(this.env, { method: "GET", path: `/channels/${channelId}/messages/${discordMessageId}`, auth: "bot" })
          : null;
        if (r?.kind === "rate_limited") {
          result = { kind: "rate_limited", retry_after_ms: r.retry_after_ms };
          stopped = true;
          break;
        }
        if (!ch || !r || (r.kind === "error" && (r.status === 404 || r.status === 403))) {
          // The message or its channel is gone (or unreadable): nothing left to bring.
          await this.state.storage.delete(key);
          walked = key;
          continue;
        }
        if (r.kind !== "ok") {
          // Discord does not answer for this message: its note waits for tomorrow, the walk
          // goes on to the others.
          walked = key;
          continue;
        }
        const got = await this.repairRecord(meta, ch, normalizeMessage(r.body as Record<string, unknown>, channelId), new Set(note.a));
        if (!got) {
          // No file left to bring (the message lost them, or is not one the move copies).
          await this.state.storage.delete(key);
        }
        take(got);
        walked = key;
      }
      const ended = !stopped && keys.length < REFETCH_MESSAGES_PER_STEP;
      advance = () => {
        meta.refetch_cursor = walked;
        if (ended) {
          meta.refetch_missed = false;
        }
      };
      notedWalk = true;
    }
    const stored = pending.length > 0 ? await this.post(meta, pending) : new Set<string>();
    if (stored === false) {
      if (!(await this.current(meta))) {
        return { kind: "stopped" };
      }
      if (notedWalk) {
        // The DS refused this batch: its notes stay, untouched, for tomorrow, and the walk
        // moves past them so the later notes are still reached.
        advance();
        await this.save(meta);
      }
      // A legacy page has no notes to fall back on: the same page is read again later.
      return { kind: "failed" };
    }
    if (!(await this.current(meta))) {
      return { kind: "stopped" };
    }
    await this.settle(meta, settles, stored);
    advance();
    await this.save(meta);
    await this.report(meta, {});
    return result;
  }

  /**
   * The edit that adds a message's files brought this time (#2545), and what to note of it.
   * `only`: the attachment ids noted as missed (else every file is tried, a legacy pass).
   * `files` is what apps from #2545 on add to the message; `keep` lists every file it has, so
   * an older app, which takes this as a plain edit, still names them all. Its time is just
   * after the message's own last edit (one more each day's run), so a later Discord edit still
   * wins, and its id is derived from it, so a repeated post stores nothing twice.
   */
  private async repairRecord(meta: MoveMeta, ch: MoveChannel, m: RelayMessage, only?: Set<string>): Promise<{ rec: Pending | null; settle: Settle } | null> {
    if (!COPIED_TYPES.has(m.type) || m.author.id === this.env.DISCORD_CLIENT_ID || m.attachments.length === 0) {
      return null;
    }
    const { refs, settle } = await this.files(meta, ch.discord_id, m.id, m.attachments, only);
    // A legacy pass's message is noted (in this round) like any re-fetched one.
    settle.only = settle.only ?? m.attachments.flatMap((a) => (a.id ? [a.id] : []));
    if (refs.length === 0) {
      return { rec: null, settle };
    }
    const at = (m.edited_timestamp ?? m.timestamp) + (meta.refetch_round ?? 1);
    const id = await editId(meta.group_id, ch.discord_id, m.id, at);
    settle.record = id;
    return {
      settle,
      rec: {
        id,
        conversation_id: ch.pollis_channel_id,
        kind: "edit",
        target_id: await messageId(meta.group_id, ch.discord_id, m.id),
        quiet: true,
        sent_at_ms: at,
        attachments: refs.map((f) => f.id),
        body: {
          v: 1,
          discord_message_id: m.id,
          edited_at: m.edited_timestamp,
          content: m.content,
          keep: m.attachments.map((a) => ({ name: a.filename, size: a.size })),
          files: refs,
        },
      },
    };
  }

  // ---- remind, finish, undo ----

  private async remind(body: Record<string, unknown>) {
    const { meta } = await this.admin(body);
    if (meta.state !== "copying" && meta.state !== "live") {
      throw new HttpError(409, "not_started", "This move is not copying.");
    }
    const t = now(this.env);
    if (meta.last_remind_at !== null && t - meta.last_remind_at < REMIND_EVERY_MS) {
      throw new HttpError(429, "remind_too_soon", "A reminder was posted less than an hour ago.", {
        retry_after_ms: meta.last_remind_at + REMIND_EVERY_MS - t,
      });
    }
    const moved = typeof body.moved === "number" ? Math.max(0, Math.floor(body.moved)) : null;
    const total = typeof body.total === "number" ? Math.max(0, Math.floor(body.total)) : null;
    const line = moved !== null && total !== null && total > 0 ? `${moved} of ${total} have moved so far.\n\n` : "";
    // Once, in one channel (#2545), never in every channel.
    let posted = 0;
    const target = await this.postChannel(meta);
    if (target) {
      const r = await discord(this.env, {
        method: "POST",
        path: `/channels/${target}/messages`,
        auth: "bot",
        json: { content: `${line}${this.inviteText(meta)}`, allowed_mentions: { parse: [] } },
      });
      if (r.kind === "ok") {
        posted = 1;
      }
    }
    meta.last_remind_at = t;
    await this.save(meta);
    return { posted };
  }

  private async finish(body: Record<string, unknown>) {
    const { meta } = await this.admin(body);
    if (meta.state !== "copying" && meta.state !== "live") {
      throw new HttpError(409, "not_started", "Only a move that is copying can finish.");
    }
    const lock = body.lock_channels === true;
    const chans = await this.channels();
    if (lock && meta.guild_id) {
      // Where everyone went, said once (#2545); then every copied channel is locked.
      const target = await this.postChannel(meta);
      if (target && meta.invite_url) {
        await discord(this.env, {
          method: "POST",
          path: `/channels/${target}/messages`,
          auth: "bot",
          json: { content: movedText(meta.group_name, meta.invite_url), allowed_mentions: { parse: [] } },
        });
      }
      for (const ch of chans) {
        await this.lockChannel(meta, ch.discord_id);
      }
    }
    const ds = await dsPost(this.env, "/v1/relay/finish", { group_id: meta.group_id, lock_channels: lock }, meta.writer ?? "");
    if (ds.status !== 200) {
      throw new HttpError(502, ds.code ?? "ds_error", "The delivery server did not record the finish.");
    }
    if (meta.guild_id) {
      await callDo(this.env.GUILD, meta.guild_id, "unbind_and_leave", { guild_id: meta.guild_id, group_id: meta.group_id });
    }
    await this.state.storage.delete(chans.map((c) => chanKey(c.discord_id)));
    await this.state.storage.delete([...(await this.state.storage.list({ prefix: MISSED_PREFIX })).keys()]);
    await this.deletePrefix(PIN_PREFIX);
    await this.deletePrefix(REACT_PREFIX);
    await this.deletePrefix(AUTHOR_PREFIX);
    await this.deletePrefix(AVATAR_PREFIX);
    const t = now(this.env);
    meta.state = "finished";
    meta.refetch = null;
    meta.refetch_missed = false;
    meta.writer = null;
    await this.state.storage.delete([KEY_KEY, SIGNERS_KEY, EMOJI_KEY]);
    meta.invite_url = null;
    meta.finished_at = t;
    await this.save(meta);
    await this.state.storage.setAlarm(t + FINISHED_TTL_MS);
    return { ok: true };
  }

  /** Every key under `prefix` (a delete takes at most 128 keys; a server may hold more). */
  private async deletePrefix(prefix: string): Promise<void> {
    const keys = [...(await this.state.storage.list({ prefix })).keys()];
    for (let i = 0; i < keys.length; i += 128) {
      await this.state.storage.delete(keys.slice(i, i + 128));
    }
  }

  /** `@everyone` may no longer send in `channelId`. */
  private async lockChannel(meta: MoveMeta, channelId: string): Promise<void> {
    const guildId = meta.guild_id as string;
    const ch = await discord(this.env, { method: "GET", path: `/channels/${channelId}`, auth: "bot" });
    const overwrites = ch.kind === "ok" ? ((ch.body as { permission_overwrites?: unknown }).permission_overwrites as Record<string, unknown>[] | undefined) : undefined;
    const current = (overwrites ?? []).find((o) => o.id === guildId);
    const allow = BigInt(typeof current?.allow === "string" ? current.allow : "0") & ~SEND_MESSAGES;
    const deny = BigInt(typeof current?.deny === "string" ? current.deny : "0") | SEND_MESSAGES;
    await discord(this.env, {
      method: "PUT",
      path: `/channels/${channelId}/permissions/${guildId}`,
      auth: "bot",
      json: { type: 0, allow: allow.toString(), deny: deny.toString() },
    });
  }

  private async undo(body: Record<string, unknown>) {
    const { meta } = await this.admin(body);
    if (meta.state === "finished") {
      throw new HttpError(409, "finished", "A finished move cannot be undone.");
    }
    if (meta.guild_id) {
      await callDo(this.env.GUILD, meta.guild_id, "unbind_and_leave", { guild_id: meta.guild_id, group_id: meta.group_id });
    }
    await this.state.storage.deleteAlarm();
    await this.state.storage.deleteAll();
    return { ok: true };
  }

  /** The bot was removed from the server: nothing more can be copied. */
  private async guildRemoved() {
    const meta = await this.meta();
    if (!meta || meta.state === "finished") {
      return { ok: true };
    }
    if (meta.state === "copying") {
      for (const ch of await this.channels()) {
        ch.done = true;
        await this.state.storage.put(chanKey(ch.discord_id), ch);
      }
    }
    return { ok: true };
  }

  // ---- reactions (#1180) ----

  /** The alarm runs by `t` at the latest (an earlier one stays). */
  private async alarmBy(t: number): Promise<void> {
    const at = await this.state.storage.getAlarm();
    if (at === null || at > t) {
      await this.state.storage.setAlarm(t);
    }
  }

  /**
   * Read again the messages whose reactions changed, once due, and post each one's snapshot.
   * A rate limit, or a post the DS refuses, waits and keeps the notes; a message gone from
   * Discord, or one Discord does not answer `REACT_MAX_TRIES` times, is given up. A note that
   * saw more changes while its message was read stays, for one more read.
   */
  private async flushReactions(): Promise<void> {
    const meta = await this.meta();
    if (!meta || (meta.state !== "copying" && meta.state !== "live")) {
      return;
    }
    const notes = await this.state.storage.list<ReactNote>({ prefix: REACT_PREFIX });
    if (notes.size === 0) {
      return;
    }
    const t = now(this.env);
    const due = [...notes].filter(([, n]) => n.due <= t).slice(0, REACT_PER_STEP);
    const chans = new Map((await this.channels()).map((c) => [c.discord_id, c]));
    const pending: Pending[] = [];
    const read: string[] = [];
    const retry: string[] = [];
    let wait: number | null = null;
    for (const [key] of due) {
      const [channelId, discordId] = key.slice(REACT_PREFIX.length).split(":");
      const ch = chans.get(channelId);
      if (!ch || !isSnowflake(discordId)) {
        read.push(key);
        continue;
      }
      const r = await discord(this.env, { method: "GET", path: `/channels/${channelId}/messages/${discordId}`, auth: "bot" });
      if (r.kind === "rate_limited") {
        wait = t + rateLimitWait(r.retry_after_ms);
        break;
      }
      if (r.kind !== "ok" || typeof r.body !== "object" || r.body === null) {
        // Gone (deleted, or a channel the bot cannot read now): its delete takes its counts.
        if (r.kind === "error" && (r.status === 404 || r.status === 403)) {
          read.push(key);
        } else {
          retry.push(key);
        }
        continue;
      }
      const m = normalizeMessage(r.body as Record<string, unknown>, channelId);
      if (COPIED_TYPES.has(m.type) && m.author.id !== this.env.DISCORD_CLIENT_ID) {
        pending.push(await this.reactionsRecord(meta, ch, m));
      }
      read.push(key);
    }
    if (!(await this.current(meta))) {
      return;
    }
    if (pending.length > 0 && (await this.post(meta, pending)) === false) {
      if (await this.current(meta)) {
        await this.alarmBy(now(this.env) + 5_000);
      }
      return;
    }
    // Undone (or begun again) meanwhile: write nothing back.
    if (!(await this.current(meta))) {
      return;
    }
    const later = now(this.env);
    for (const key of read) {
      const was = notes.get(key) as ReactNote;
      const held = await this.state.storage.get<ReactNote>(key);
      if (held && held.n !== was.n) {
        await this.state.storage.put(key, { due: later + REACT_DELAY_MS, n: 0, tries: 0 } satisfies ReactNote);
      } else {
        await this.state.storage.delete(key);
      }
    }
    for (const key of retry) {
      const held = await this.state.storage.get<ReactNote>(key);
      if (!held || held.tries + 1 >= REACT_MAX_TRIES) {
        await this.state.storage.delete(key);
      } else {
        await this.state.storage.put(key, { ...held, due: later + 30_000, tries: held.tries + 1 } satisfies ReactNote);
      }
    }
    const left = [...(await this.state.storage.list<ReactNote>({ prefix: REACT_PREFIX })).values()];
    if (wait !== null) {
      await this.alarmBy(wait);
    } else if (left.length > 0) {
      await this.alarmBy(Math.max(later, Math.min(...left.map((n) => n.due))));
    }
  }

  // ---- retention ----

  async alarm(): Promise<void> {
    await this.alarmStep();
    // Reactions to read again (#1180), whatever else the alarm was for.
    if (!this.flushing) {
      this.flushing = true;
      try {
        await this.flushReactions();
      } finally {
        this.flushing = false;
      }
    }
  }

  private async alarmStep(): Promise<void> {
    const meta = await this.meta();
    const t = now(this.env);
    if (!meta) {
      await this.state.storage.deleteAll();
      return;
    }
    if (meta.state === "finished") {
      if (meta.finished_at !== null && meta.finished_at + FINISHED_TTL_MS <= t) {
        await this.state.storage.deleteAll();
      } else {
        await this.state.storage.setAlarm((meta.finished_at ?? t) + FINISHED_TTL_MS);
      }
      return;
    }
    if (meta.state === "linking") {
      if (!meta.oauth || meta.oauth.expires_at <= t) {
        // Nobody finished Discord's step: forget the move here. The DS row stays in linking,
        // and the next begin replaces its writer.
        await this.state.storage.deleteAll();
      } else {
        await this.state.storage.setAlarm(meta.oauth.expires_at);
      }
      return;
    }
    if (meta.state === "review") {
      if (meta.linked_at !== null && meta.linked_at + REVIEW_TTL_MS <= t) {
        // Bound but never configured: the bot leaves, the relay forgets. The admin's Undo
        // clears the DS's record.
        if (meta.guild_id) {
          await callDo(this.env.GUILD, meta.guild_id, "unbind_and_leave", { guild_id: meta.guild_id, group_id: meta.group_id });
        }
        await this.state.storage.deleteAll();
      } else {
        await this.state.storage.setAlarm((meta.linked_at ?? t) + REVIEW_TTL_MS);
      }
      return;
    }
    if ((meta.state === "copying" || meta.state === "live") && (meta.copy_started_at ?? t) + RUNNING_TTL_MS <= t) {
      // Never finished: stop forwarding, the bot leaves, the relay forgets.
      await this.stop(meta);
      return;
    }
    if (meta.state === "live" && refetchRunning(meta) && !this.pumping) {
      this.pumping = true;
      try {
        await this.refetchStep();
      } finally {
        this.pumping = false;
      }
      return;
    }
    if (meta.state === "live") {
      await this.state.storage.setAlarm((meta.copy_started_at ?? t) + RUNNING_TTL_MS);
      return;
    }
    if (meta.state === "copying" && !this.pumping) {
      this.pumping = true;
      try {
        await this.pump();
      } finally {
        this.pumping = false;
      }
    }
  }
}

async function ensureGateway(env: Env): Promise<void> {
  try {
    await callDo(env.GATEWAY, SINGLETON, "ensure", {});
  } catch {
    // Best effort; its own alarm keeps it running once started.
  }
}
