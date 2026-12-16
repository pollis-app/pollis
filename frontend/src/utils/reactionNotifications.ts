/* #2531: when a reaction to one of your messages notifies you, kept pure so it is unit-tested. */

/** Synced preference key (the preferences blob), shared with mobile and read by the DS. */
export const REACTION_NOTIFICATIONS_PREF = "reaction_notifications";

/** `off`: never; `dms`: reactions in DMs; `all`: DMs and group channels. */
export type ReactionNotifications = "off" | "dms" | "all";

/** Absent or unknown means the default, `dms`, exactly as the DS reads it. */
export const REACTION_NOTIFICATIONS_DEFAULT: ReactionNotifications = "dms";

export function normalizeReactionNotifications(v: unknown): ReactionNotifications {
  return v === "off" || v === "all" || v === "dms" ? v : REACTION_NOTIFICATIONS_DEFAULT;
}

/** Whether the setting lets a reaction in a DM (`isDm`) or a group channel through. */
export function reactionNotificationsAllow(pref: ReactionNotifications, isDm: boolean): boolean {
  if (pref === "off") {
    return false;
  }
  if (pref === "dms") {
    return isDm;
  }
  return true;
}

export interface ReactionEvent {
  conversation_id: string;
  message_id: string;
  emoji: string;
  sender_id: string;
  sender_username?: string | null;
  is_dm: boolean;
  /** A two-member DM: the only place an unheld message may still be "your message". */
  one_to_one?: boolean;
}

/** Longest emoji a notification shows, in UTF-8 bytes (the DS's `NOTIFIABLE_EMOJI_MAX_BYTES`). */
const EMOJI_MAX_BYTES = 64;
const CUSTOM_EMOJI = /^<:([a-z0-9_]{2,32}):[0-9a-f]{64}>$/;

type Range = readonly [number, number];
const inRanges = (c: number, ranges: readonly Range[]) => ranges.some(([a, b]) => c >= a && c <= b);
const r = (a: number, b: number = a): Range => [a, b];

/** pollis-api `is_pictograph`: Extended_Pictographic by block, the Enclosed Alphanumeric Supplement's emoji only. */
const PICTOGRAPH: readonly Range[] = [
  r(0xa9), r(0xae), r(0x203c), r(0x2049), r(0x2122), r(0x2139), r(0x2194, 0x2199), r(0x21a9, 0x21aa),
  r(0x231a, 0x231b), r(0x2328), r(0x23cf), r(0x23e9, 0x23f3), r(0x23f8, 0x23fa), r(0x24c2),
  r(0x25aa, 0x25ab), r(0x25b6), r(0x25c0), r(0x25fb, 0x25fe), r(0x2600, 0x27bf),
  r(0x2934, 0x2935), r(0x2b05, 0x2b07), r(0x2b1b, 0x2b1c), r(0x2b50), r(0x2b55), r(0x3030), r(0x303d),
  r(0x3297), r(0x3299), r(0x1f000, 0x1f0ff),
  r(0x1f170, 0x1f171), r(0x1f17e, 0x1f17f), r(0x1f18e), r(0x1f191, 0x1f19a),
  r(0x1f200, 0x1f3fa), r(0x1f400, 0x1faff),
];

/** pollis-api `is_zwj_tail`: what may follow a ZWJ in an RGI sequence. */
const ZWJ_TAIL: readonly Range[] = [
  r(0x2194, 0x2195), r(0x2620), r(0x2640), r(0x2642), r(0x2695, 0x2696), r(0x26a7), r(0x2708), r(0x2744),
  r(0x2764), r(0x27a1), r(0x2b1b), r(0x1f308), r(0x1f32b), r(0x1f33e), r(0x1f373), r(0x1f37c), r(0x1f384),
  r(0x1f393), r(0x1f3a4), r(0x1f3a8), r(0x1f3eb), r(0x1f3ed), r(0x1f466, 0x1f469), r(0x1f48b),
  r(0x1f4a5), r(0x1f4a8), r(0x1f4ab), r(0x1f4bb, 0x1f4bc), r(0x1f525), r(0x1f527), r(0x1f52c),
  r(0x1f5e8), r(0x1f680), r(0x1f692), r(0x1f7e9), r(0x1f7eb), r(0x1f91d), r(0x1f9af, 0x1f9b3),
  r(0x1f9ba), r(0x1f9bc, 0x1f9bd), r(0x1f9d1, 0x1f9d2), r(0x1fa79), r(0x1faf2),
];

/** pollis-api `is_modifier_base`: what an RGI emoji puts a skin tone on. */
const MODIFIER_BASE: readonly Range[] = [
  r(0x261d), r(0x26f9), r(0x270a, 0x270d), r(0x1f385), r(0x1f3c2, 0x1f3c4), r(0x1f3c7),
  r(0x1f3ca, 0x1f3cc), r(0x1f442, 0x1f443), r(0x1f446, 0x1f450), r(0x1f466, 0x1f469),
  r(0x1f46b, 0x1f46e), r(0x1f470, 0x1f478), r(0x1f47c), r(0x1f481, 0x1f483),
  r(0x1f485, 0x1f487), r(0x1f48f), r(0x1f491), r(0x1f4aa), r(0x1f574, 0x1f575), r(0x1f57a),
  r(0x1f590), r(0x1f595, 0x1f596), r(0x1f645, 0x1f647), r(0x1f64b, 0x1f64f), r(0x1f6a3),
  r(0x1f6b4, 0x1f6b6), r(0x1f6c0), r(0x1f6cc), r(0x1f90c), r(0x1f90f), r(0x1f918, 0x1f91f),
  r(0x1f926), r(0x1f930, 0x1f939), r(0x1f93d, 0x1f93e), r(0x1f977), r(0x1f9b5, 0x1f9b6),
  r(0x1f9b8, 0x1f9b9), r(0x1f9bb), r(0x1f9cd, 0x1f9cf), r(0x1f9d1, 0x1f9dd),
  r(0x1fac3, 0x1fac5), r(0x1faf0, 0x1faf8),
];

const VS16 = 0xfe0f;
const ZWJ = 0x200d;
const KEYCAP = 0x20e3;
const BLACK_FLAG = 0x1f3f4;
const TAG_END = 0xe007f;
const isRegionalIndicator = (c: number) => c >= 0x1f1e6 && c <= 0x1f1ff;
const isSkinTone = (c: number) => c >= 0x1f3fb && c <= 0x1f3ff;
const isKeycapBase = (c: number) => (c >= 0x30 && c <= 0x39) || c === 0x23 || c === 0x2a;

/** pollis-api `is_single_emoji`, code point for code point. */
function isSingleEmoji(emoji: string): boolean {
  if (emoji.length === 0 || new TextEncoder().encode(emoji).length > EMOJI_MAX_BYTES) {
    return false;
  }
  const cps = Array.from(emoji, (ch) => ch.codePointAt(0) ?? 0);
  if (cps.length === 2 && cps.every(isRegionalIndicator)) {
    return true;
  }
  if (isKeycapBase(cps[0])) {
    const rest = cps.slice(1);
    return (rest.length === 1 && rest[0] === KEYCAP) || (rest.length === 2 && rest[0] === VS16 && rest[1] === KEYCAP);
  }
  if (cps[0] === BLACK_FLAG && cps.length > 2 && cps[cps.length - 1] === TAG_END) {
    return cps.slice(1, -1).every((c) => c >= 0xe0020 && c <= 0xe007e);
  }
  const elements: number[][] = [[]];
  for (const c of cps) {
    if (c === ZWJ) {
      elements.push([]);
    } else {
      elements[elements.length - 1].push(c);
    }
  }
  return elements.every((element, i) => {
    const [base, ...modifiers] = element;
    if (base === undefined || !inRanges(base, PICTOGRAPH) || (i > 0 && !inRanges(base, ZWJ_TAIL))) {
      return false;
    }
    if (modifiers.length === 0) {
      return true;
    }
    if (modifiers.length !== 1) {
      return false;
    }
    return modifiers[0] === VS16 || (isSkinTone(modifiers[0]) && inRanges(base, MODIFIER_BASE));
  });
}

/**
 * What a notification shows for a reaction's emoji: the emoji when it is ONE emoji, `:name:` for
 * a custom emoji token, else null (then nothing notifies). The same grammar as
 * `reaction_emoji_display` in pollis-api, which the DS enforces; both test suites read
 * `pollis-api/src/reaction_emoji_vectors.json` and every line of `scripts/emoji-test.txt`.
 */
export function reactionEmojiDisplay(emoji: string): string | null {
  const custom = CUSTOM_EMOJI.exec(emoji);
  if (custom) {
    return `:${custom[1]}:`;
  }
  return isSingleEmoji(emoji) ? emoji : null;
}

export interface ReactionNoticeInput {
  event: ReactionEvent;
  selfId: string | null | undefined;
  pref: ReactionNotifications;
  /** The conversation is on screen and being actively read (#2056). */
  activelyReading: boolean;
  /** The local copy says someone else wrote the message (or files it elsewhere). */
  notMine: boolean;
  /** This device holds the message; without it, only a one-to-one DM can vouch for the author. */
  held: boolean;
}

/** Whether a `reaction` ping should notify at all. Mutes and OS prefs are `notify()`'s. */
export function shouldNotifyReaction(input: ReactionNoticeInput): boolean {
  const { event, selfId, pref, activelyReading, notMine } = input;
  if (!selfId || event.sender_id === selfId) {
    return false;
  }
  if (!reactionNotificationsAllow(pref, event.is_dm)) {
    return false;
  }
  if (activelyReading || notMine) {
    return false;
  }
  if (!input.held && !event.one_to_one) {
    return false;
  }
  return reactionEmojiDisplay(event.emoji) !== null;
}

/** Which copy a reaction notification uses: with the quoted text, or "your message". */
export type ReactionCopy =
  | { title: "name"; name: string }
  | { title: "nameInChannel"; name: string; channel: string };

export function reactionTitle(name: string, isDm: boolean, channel: string | null | undefined): ReactionCopy {
  if (isDm || !channel) {
    return { title: "name", name };
  }
  return { title: "nameInChannel", name, channel };
}
