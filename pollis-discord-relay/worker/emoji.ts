// A moving server's custom emoji in the moved text (#1180, docs/discord-move.md → "Custom
// emoji"). At configure the admin's device brings the server's emoji into the group and gives
// the relay the map, Discord emoji id → the group's shortcode and the picture's content hash.
// The relay writes each `<:name:id>` / `<a:name:id>` as the group's `<:shortcode:hash>` token,
// which every app draws, and one that is not in the map as plain `:name:`. The map names only
// public pictures (group custom emoji are stored unencrypted by design, #848), never a message.

import { isSnowflake } from "./discord.ts";

/** The storage key of the move's emoji map. */
export const EMOJI_KEY = "emoji";
/** Discord allows 250 static and 250 animated emoji a server; a few more for slack. */
export const MAX_EMOJI = 600;

/** Discord emoji id → [shortcode, content hash]. */
export type EmojiMap = Record<string, [string, string]>;

const SHORTCODE_RE = /^[a-z0-9_]{2,32}$/;
const HASH_RE = /^[0-9a-f]{64}$/;
/** Discord's custom emoji in text: `<:name:id>`, animated `<a:name:id>`. */
const DISCORD_EMOJI_RE = /<(a?):([A-Za-z0-9_]{1,32}):([0-9]{1,20})>/g;

/**
 * The map an admin's configure sent, kept to the server's own emoji (`serverIds`, from
 * `GET /guilds/{id}` → `emojis`): `null` when it is malformed. Absent (an older app) is an
 * empty map.
 */
export function parseEmojiMap(raw: unknown, serverIds: Set<string>): EmojiMap | null {
  if (raw === undefined || raw === null) {
    return {};
  }
  if (!Array.isArray(raw) || raw.length > MAX_EMOJI) {
    return null;
  }
  const out: EmojiMap = {};
  for (const e of raw as Record<string, unknown>[]) {
    const id = e?.id;
    const shortcode = e?.shortcode;
    const hash = e?.hash;
    if (!isSnowflake(id) || typeof shortcode !== "string" || !SHORTCODE_RE.test(shortcode) || typeof hash !== "string" || !HASH_RE.test(hash)) {
      return null;
    }
    if (serverIds.has(id)) {
      out[id] = [shortcode, hash];
    }
  }
  return out;
}

/** The ids of a guild's own custom emoji (`GET /guilds/{id}` → `emojis`). */
export function serverEmojiIds(guild: unknown): Set<string> {
  const list = (guild as { emojis?: unknown } | null)?.emojis;
  const ids = new Set<string>();
  for (const e of Array.isArray(list) ? (list as Record<string, unknown>[]) : []) {
    if (isSnowflake(e?.id)) {
      ids.add(e.id);
    }
  }
  return ids;
}

/** `text` with every Discord custom emoji as the group's token, or plain `:name:`. */
export function rewriteEmoji(text: string, map: EmojiMap): string {
  if (!text.includes("<")) {
    return text;
  }
  return text.replace(DISCORD_EMOJI_RE, (_all, _animated: string, name: string, id: string) => {
    const hit = map[id];
    return hit ? `<:${hit[0]}:${hit[1]}>` : `:${name}:`;
  });
}

/**
 * A message's reactions as the snapshot a device stores (#1180): each emoji as the app draws it
 * (Unicode as it is, a custom emoji in the map as the group's `<:shortcode:hash>` token, any
 * other custom emoji as plain `:name:`), counts summed when two come to the same, in Discord's
 * order.
 */
export function reactionCounts(reactions: { id: string | null; name: string; count: number }[], map: EmojiMap): { emoji: string; count: number }[] {
  const out: { emoji: string; count: number }[] = [];
  for (const r of reactions) {
    let emoji: string;
    if (r.id) {
      const hit = map[r.id];
      emoji = hit ? `<:${hit[0]}:${hit[1]}>` : r.name ? `:${r.name}:` : "";
    } else {
      emoji = r.name;
    }
    if (!emoji || r.count <= 0) {
      continue;
    }
    const same = out.find((x) => x.emoji === emoji);
    if (same) {
      same.count += r.count;
    } else {
      out.push({ emoji, count: r.count });
    }
  }
  return out;
}

/** A record body with its `content` rewritten (`rewriteEmoji`); any other body as it is. */
export function withEmoji(body: unknown, map: EmojiMap): unknown {
  if (typeof body !== "object" || body === null || typeof (body as { content?: unknown }).content !== "string") {
    return body;
  }
  const b = body as { content: string };
  const content = rewriteEmoji(b.content, map);
  return content === b.content ? body : { ...b, content };
}
