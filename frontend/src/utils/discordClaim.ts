// Claimed Discord messages (#2465): a member who claimed their Discord account is shown on the
// messages forwarded for it, still with the Discord badge. Pure. mobile/lib/discordClaim.ts is a
// byte copy (mobile/tests/discord-claim.test.ts fails on drift).

/** The origin fields a claim is matched on. */
export interface ClaimableOrigin {
  source: string;
  author_id: string;
  author_is_bot?: boolean;
  /** The member the core attributes the author to (a claim or an admin's assignment, #1180). */
  claimed_user_id?: string | null;
}

/** The claim fields the rules read; both clients' claim types have them. */
export interface ClaimLike {
  claimId: string;
  discordUserId: string;
  userId: string;
  accepted: boolean;
}

/** The member fields the rules read. */
export interface MemberLike {
  user_id: string;
}

/** Only Discord messages are claimed, and never a Discord bot's (no one signs in as a bot). */
function claimable(origin: ClaimableOrigin | null | undefined): origin is ClaimableOrigin {
  return !!origin && origin.source === "discord" && origin.author_is_bot !== true;
}

/** The accepted claim of a forwarded message's Discord author, or null. */
export function acceptedClaim<C extends ClaimLike>(
  origin: ClaimableOrigin | null | undefined,
  claims: readonly C[] | null | undefined,
): C | null {
  if (!claimable(origin) || !claims) {
    return null;
  }
  return claims.find((c) => c.accepted && c.discordUserId === origin.author_id) ?? null;
}

/**
 * Who holds a forwarded message's author: the member the core attributed it to (a moved group's
 * claim or an admin's assignment, #1180), else the accepted claim's member. Null: unclaimed.
 */
export function claimantId(
  origin: ClaimableOrigin | null | undefined,
  claims: readonly ClaimLike[] | null | undefined,
): string | null {
  if (!claimable(origin)) {
    return null;
  }
  return origin.claimed_user_id ?? acceptedClaim(origin, claims)?.userId ?? null;
}

/**
 * The member a forwarded message is shown as: its claimant (`claimantId`), if they are in the
 * member list. Null keeps the Discord author (unclaimed).
 */
export function claimedMember<M extends MemberLike>(
  origin: ClaimableOrigin | null | undefined,
  claims: readonly ClaimLike[] | null | undefined,
  members: readonly M[] | null | undefined,
): M | null {
  const id = claimantId(origin, claims);
  if (!id || !members) {
    return null;
  }
  return members.find((m) => m.user_id === id) ?? null;
}

/**
 * Whether "Claim your messages" is offered on a forwarded message: a Discord author who is not a
 * bot, and not already claimed by the viewer.
 */
export function canClaim(
  origin: ClaimableOrigin | null | undefined,
  claims: readonly ClaimLike[] | null | undefined,
  selfId: string | null | undefined,
): boolean {
  if (!claimable(origin) || !selfId) {
    return false;
  }
  return claimantId(origin, claims) !== selfId;
}

/** The claims a viewer may withdraw: their own, or every claim for an admin. */
export function withdrawable<C extends ClaimLike>(
  claims: readonly C[] | null | undefined,
  selfId: string | null | undefined,
  isAdmin: boolean,
): C[] {
  if (!claims || !selfId) {
    return [];
  }
  return claims.filter((c) => isAdmin || c.userId === selfId);
}
