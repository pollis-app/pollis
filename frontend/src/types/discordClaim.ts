// Claiming forwarded Discord messages (#2465). Mirrors `pollis_core::commands::discord_claim`.

/** One unrevoked claim of a Discord account in a group. */
export interface DiscordClaim {
  /** The claim record's envelope id; unclaim and revoke name it. */
  claimId: string;
  discordUserId: string;
  /** The Pollis member who claimed it. */
  userId: string;
  /** Unix ms, as the relay signed it. */
  claimedAt: number;
  /** The earliest unrevoked claim of this Discord account: the one that attributes its messages. */
  accepted: boolean;
}

/** A started claim: the relay page to open, and the nonce that names it. */
export interface DiscordClaimStart {
  nonce: string;
  url: string;
}
