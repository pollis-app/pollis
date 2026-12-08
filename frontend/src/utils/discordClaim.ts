// Claimed Discord messages (#2465): a member who claimed their Discord account is shown on the
// messages forwarded for it, still with the Discord badge. Pure. mobile/lib/discordClaim.ts is a
// byte copy (mobile/tests/discord-claim.test.ts fails on drift).

/** The origin fields a claim is matched on. */
export interface ClaimableOrigin {
  source: string;
  author_id: string;
  author_is_bot?: boolean;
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
 * The member a forwarded message is shown as: the one holding the accepted claim of its Discord
 * author, if they are in the member list. Null keeps the Discord author (unclaimed).
 */
export function claimedMember<M extends MemberLike>(
  origin: ClaimableOrigin | null | undefined,
  claims: readonly ClaimLike[] | null | undefined,
  members: readonly M[] | null | undefined,
): M | null {
  const claim = acceptedClaim(origin, claims);
  if (!claim || !members) {
    return null;
  }
  return members.find((m) => m.user_id === claim.userId) ?? null;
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
  return acceptedClaim(origin, claims)?.userId !== selfId;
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
