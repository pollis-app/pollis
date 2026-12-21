// Imported authors' server profiles (#1180): the name and picture a message's author has in
// the moving server, as Discord shows them there. The name is the server nickname, else the
// global display name, else the username; the picture is the server picture, else the user's
// own. Each record carries its author's profile (`author.profile_at`, `author.avatar`), and
// the apps show every message of that author with the newest one they hold.
//
// The REST message list carries no member, so the backfill reads each author once (Get Guild
// Member, which needs no privileged intent) and keeps it for a day; the Gateway's
// MESSAGE_CREATE carries the member, so a live message refreshes its author's profile. The
// picture is fetched from Discord's CDN once, sealed as a shared object (as a file is) and
// stored through the DS, so no app ever loads it from Discord.

import { type ServerProfile } from "./discord.ts";

/** A kept profile: the name, the picture's CDN path (or null) and when it was read. */
export interface AuthorProfile {
  name: string;
  path: string | null;
  at: number;
}

/** The storage key of an author's kept profile. */
export const AUTHOR_PREFIX = "author:";
/** The storage key of a stored picture, by its CDN path: its file reference and sealed size. */
export const AVATAR_PREFIX = "avatar:";
/** How long a profile read for the backfill is used before it is read again. */
export const PROFILE_TTL_MS = 24 * 60 * 60 * 1000;
/** The largest picture brought over; a bigger one is left out. */
export const AVATAR_MAX_BYTES = 1024 * 1024;
/** The size asked of Discord's CDN, in pixels: enough for a 40pt avatar at 3x. */
export const AVATAR_PX = 128;

/** Discord's picture hashes: hex, `a_` first when animated. Anything else is not a path part. */
const HASH_RE = /^[A-Za-z0-9_]{1,64}$/;
const ID_RE = /^[0-9]{1,20}$/;

/** The name Discord shows for this author in the server. */
export function serverName(nick: string | null, globalName: string | null, username: string): string {
  return (nick ?? globalName ?? username) || "Unknown";
}

/**
 * The CDN path of the picture Discord shows for `userId` in `guildId`: the server picture,
 * else the user's own, else none (Discord's default picture is not brought).
 */
export function avatarPath(guildId: string, userId: string, member: ServerProfile | null, userAvatar: string | null): string | null {
  if (!ID_RE.test(guildId) || !ID_RE.test(userId)) {
    return null;
  }
  if (member?.avatar && HASH_RE.test(member.avatar)) {
    return `guilds/${guildId}/users/${userId}/avatars/${member.avatar}`;
  }
  if (userAvatar && HASH_RE.test(userAvatar)) {
    return `avatars/${userId}/${userAvatar}`;
  }
  return null;
}

/** The CDN link of a picture path: a still PNG (an animated one's first frame). */
export function avatarUrl(path: string): string {
  return `https://cdn.discordapp.com/${path}.png?size=${AVATAR_PX}`;
}
