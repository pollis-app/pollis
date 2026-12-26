// The Pollis ids of imported records (#1180): a ULID whose time is the Discord message's and
// whose 80 random bits are SHA-256 over a tag and the length-prefixed parts, as
// `pollis-core`'s `derived_message_id` builds them. The same Discord message always gets the
// same id in a group, so a message copied twice (backfill and live) is stored once, and an edit
// or delete names its target without the relay keeping any id map.

import { DISCORD_EPOCH } from "./discord.ts";

const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

export async function derivedId(tag: string, parts: string[], ms: number): Promise<string> {
  const enc = new TextEncoder();
  const chunks: Uint8Array[] = [enc.encode(tag)];
  for (const p of parts) {
    const b = enc.encode(p);
    const len = new Uint8Array(8);
    new DataView(len.buffer).setBigUint64(0, BigInt(b.length));
    chunks.push(len, b);
  }
  const all = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of chunks) {
    all.set(c, at);
    at += c.length;
  }
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", all));
  let value = BigInt(Math.max(0, Math.min(Math.floor(ms), 2 ** 48 - 1))) << 80n;
  for (let i = 0; i < 10; i++) {
    value |= BigInt(digest[i]) << BigInt(8 * (9 - i));
  }
  let out = "";
  for (let i = 0; i < 26; i++) {
    out = CROCKFORD[Number(value & 31n)] + out;
    value >>= 5n;
  }
  return out;
}

/** The time a snowflake was made, unix ms. */
export function snowflakeMs(id: string): number {
  return Number((BigInt(id) >> 22n) + DISCORD_EPOCH);
}

/** The Pollis message id of Discord message `messageId` in `channelId`, imported into `groupId`. */
export function messageId(groupId: string, channelId: string, messageId: string): Promise<string> {
  return derivedId("pollis-discord-move-v1", [groupId, channelId, messageId], snowflakeMs(messageId));
}

export function editId(groupId: string, channelId: string, messageId: string, editedMs: number): Promise<string> {
  return derivedId("pollis-discord-move-edit-v1", [groupId, channelId, messageId, String(editedMs)], editedMs);
}

/** A pin (`pinned`) or unpin of a Discord message, seen at `ms`. */
export function pinId(groupId: string, channelId: string, messageId: string, pinned: boolean, ms: number): Promise<string> {
  return derivedId("pollis-discord-move-pin-v1", [groupId, channelId, messageId, pinned ? "1" : "0", String(ms)], ms);
}

/** A snapshot of a Discord message's reaction counts, read at `ms`. */
export function reactionsId(groupId: string, channelId: string, messageId: string, ms: number): Promise<string> {
  return derivedId("pollis-discord-move-reactions-v1", [groupId, channelId, messageId, String(ms)], ms);
}

export function deleteId(groupId: string, channelId: string, messageId: string, ms: number): Promise<string> {
  return derivedId("pollis-discord-move-delete-v1", [groupId, channelId, messageId], ms);
}
