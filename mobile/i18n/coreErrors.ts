// Screens show a failed command's message as-is, so this puts the core's failures in the user's
// language at the bridge. Three shapes: a coded failure, `core_error:<code>: <English>` (`UserError`
// in pollis-core/src/error.rs, #2340), mapped by code; the PIN and lock failures older cores word
// in English (pollis-core/src/commands/pin.rs, device_unlock.rs; #1724), mapped by pattern; and a
// refusal from the Delivery Service, which the core reports as `<label> <path> <status>: <body>`
// (`DsRefused` in pollis-core/src/commands/mls/ds_client.rs), mapped by the body's `code` (#2331),
// else by status. Anything it does not recognise is returned unchanged. Applied once, at
// the bridge (frontend/src/bridge/invoke.ts, mobile/lib/native/bridge.ts), after the
// device_revoked / upgrade_required checks have seen the raw text.
// mobile/i18n/coreErrors.ts is a copy; mobile/tests/core-errors.test.ts keeps the two identical
// and pins the Rust strings, so a reworded core message fails a test instead of going English.
import i18n from "i18next";

/** The localized text for a core error message, or the message itself when it is not one we map. */
export function localizeCoreError(message: string): string {
  const coded = CORE_CODED.exec(message);
  if (coded) {
    return coreCodeText(coded[1], coded[2]) ?? coded[2];
  }
  const incorrect = /^pin incorrect; (\d+) attempts remaining$/.exec(message);
  if (incorrect) {
    const count = Number(incorrect[1]);
    // The last wrong attempt has already reset the PIN: say what to do next, not "0 left".
    if (count === 0) {
      return i18n.t("errors:core.pinLockedOut");
    }
    return i18n.t("errors:core.pinIncorrect", { count });
  }
  if (message.startsWith("pin locked out")) {
    return i18n.t("errors:core.pinLockedOut");
  }
  if (message.startsWith("PIN not set for user")) {
    return i18n.t("errors:core.pinNotSet");
  }
  if (message.startsWith("no active user")) {
    return i18n.t("errors:core.noActiveUser");
  }
  if (message === "unlock Pollis first") {
    return i18n.t("errors:core.unlockFirst");
  }
  const refused = SERVER_REFUSAL.exec(message);
  if (refused) {
    return localizeServerRefusal(Number(refused[1]), refused[2]);
  }
  return message;
}

// `core_error:<code>: <English>` — a coded core failure (`UserError` in pollis-core/src/error.rs, #2340).
const CORE_CODED = /^core_error:([a-z_]+): ([\s\S]*)$/;

// `channel_name_taken_english` (pollis-core/src/error.rs): the existing channel's name, as typed.
const CHANNEL_NAME_TAKEN = /^There's already a channel called ([\s\S]+)\.$/;

// `secret_channel_needs_update_english` (pollis-core/src/error.rs): who has no device that can show
// a secret channel yet, their names as the core joined them.
const SECRET_CHANNEL_NEEDS_UPDATE = /^([\s\S]+) needs to update Pollis first\.$/;

// One literal key per code (scripts/i18n-check.mjs resolves literal call sites only); a code
// this build does not know shows the English the core sent with it. `english` is that text, for
// the codes that carry a value in it.
function coreCodeText(code: string, english: string): string | null {
  switch (code) {
    case "otp_invalid":
      return i18n.t("errors:server.invalidCode");
    case "otp_too_many_attempts":
      return i18n.t("errors:server.tooManyAttempts");
    case "email_required":
      return i18n.t("errors:core.emailRequired");
    case "email_current_code_mismatch":
      return i18n.t("errors:server.invalidCurrentCode");
    case "email_change_not_requested":
      return i18n.t("errors:core.emailChangeNotRequested");
    case "email_taken":
      return i18n.t("errors:server.emailTaken");
    case "link_code_not_pollis":
      return i18n.t("errors:core.linkCodeNotPollis");
    case "link_code_incomplete":
      return i18n.t("errors:core.linkCodeIncomplete");
    case "link_code_damaged":
      return i18n.t("errors:core.linkCodeDamaged");
    case "link_code_is_offer":
      return i18n.t("errors:core.linkCodeIsOffer");
    case "link_code_is_link":
      return i18n.t("errors:core.linkCodeIsLink");
    case "link_offer_expired":
      return i18n.t("errors:core.linkOfferExpired");
    case "link_code_expired":
      return i18n.t("errors:core.linkCodeExpired");
    case "link_offer_limit":
      return i18n.t("errors:server.linkBusy");
    case "link_too_many_attempts":
      return i18n.t("errors:core.linkTooManyAttempts");
    case "history_self_copy":
      return i18n.t("errors:core.historySelfCopy");
    case "history_device_unverified":
      return i18n.t("errors:core.historyDeviceUnverified");
    case "history_already_copying":
      return i18n.t("errors:core.historyAlreadyCopying");
    case "history_device_gone":
      return i18n.t("errors:core.historyDeviceGone");
    case "history_refused":
      return i18n.t("errors:core.historyRefused");
    case "history_not_waiting":
      return i18n.t("errors:core.historyNotWaiting");
    case "history_pin_required":
      return i18n.t("errors:core.historyPinRequired");
    case "history_expired":
      return i18n.t("errors:core.historyExpired");
    case "history_too_many":
      return i18n.t("errors:server.historyTransferLimit");
    case "history_not_found":
      return i18n.t("errors:core.historyNotFound");
    case "not_group_member":
      return i18n.t("errors:core.notGroupMember");
    case "target_not_group_member":
      return i18n.t("errors:core.targetNotGroupMember");
    case "group_admin_only":
      return i18n.t("errors:core.groupAdminOnly");
    case "sender_only_delete":
      return i18n.t("errors:core.senderOnlyDelete");
    case "message_unavailable":
      return i18n.t("errors:core.messageUnavailable");
    case "dm_with_self":
      return i18n.t("errors:core.dmWithSelf");
    case "channel_gone":
      return i18n.t("errors:core.channelGone");
    case "channel_name_taken": {
      // #2525: `channel_name_taken_english` in pollis-core/src/error.rs names the channel already there.
      const taken = CHANNEL_NAME_TAKEN.exec(english);
      return taken ? i18n.t("errors:core.channelNameTaken", { name: taken[1] }) : null;
    }
    case "secret_channel_needs_update": {
      // #2555: `secret_channel_needs_update_english` in pollis-core/src/error.rs names them.
      const behind = SECRET_CHANNEL_NEEDS_UPDATE.exec(english);
      return behind ? i18n.t("errors:core.secretChannelNeedsUpdate", { names: behind[1] }) : null;
    }
    case "secret_channel_through_role":
      return i18n.t("errors:core.secretChannelThroughRole");
    case "role_name_invalid":
      return i18n.t("errors:core.roleNameInvalid");
    case "role_name_taken":
      return i18n.t("errors:core.roleNameTaken");
    case "role_name_reserved":
      return i18n.t("errors:core.roleNameReserved");
    case "role_built_in":
      return i18n.t("errors:core.roleBuiltIn");
    case "last_admin":
      return i18n.t("errors:core.lastAdmin");
    case "group_gone":
      return i18n.t("errors:core.groupGone");
    case "nothing_to_change":
      return i18n.t("errors:core.nothingToChange");
    case "message_not_sent_yet":
      return i18n.t("errors:core.messageNotSentYet");
    case "pin_unavailable":
      return i18n.t("errors:core.pinUnavailable");
    case "vault_entry_empty":
      return i18n.t("errors:core.vaultEntryEmpty");
    case "vault_entry_gone":
      return i18n.t("errors:core.vaultEntryGone");
    case "bot_gone":
      return i18n.t("errors:core.botGone");
    case "bot_host_gone":
      return i18n.t("errors:core.botHostGone");
    case "bot_inactive":
      return i18n.t("errors:core.botInactive");
    case "image_empty":
      return i18n.t("errors:core.imageEmpty");
    case "image_too_large":
      return i18n.t("errors:core.imageTooLarge");
    case "image_unreadable":
      return i18n.t("errors:core.imageUnreadable");
    case "not_signed_in":
      return i18n.t("errors:core.noActiveUser");
    case "discord_relay_unreachable":
      return i18n.t("errors:core.discordRelayUnreachable");
    case "discord_claim_cancelled":
      return i18n.t("errors:core.discordClaimCancelled");
    case "discord_claim_failed":
      return i18n.t("errors:core.discordClaimFailed");
    case "discord_claim_taken":
      return i18n.t("errors:core.discordClaimTaken");
    case "discord_move_in_progress":
      return i18n.t("errors:core.discordMoveInProgress");
    case "discord_move_not_started":
      return i18n.t("errors:core.discordMoveNotStarted");
    case "discord_move_cancelled":
      return i18n.t("errors:core.discordMoveCancelled");
    case "discord_move_not_allowed":
      return i18n.t("errors:core.discordMoveNotAllowed");
    case "discord_move_server_taken":
      return i18n.t("errors:core.discordMoveServerTaken");
    case "discord_move_failed":
      return i18n.t("errors:core.discordMoveFailed");
    case "discord_move_remind_too_soon":
      return i18n.t("errors:core.discordMoveRemindTooSoon");
    case "discord_proof_required":
      return i18n.t("errors:core.discordProofRequired");
    case "server_address_invalid":
      return i18n.t("errors:core.serverAddressInvalid");
    case "server_unreachable":
      return i18n.t("errors:core.serverUnreachable");
    case "server_not_pollis":
      return i18n.t("errors:core.serverNotPollis");
    case "server_switch_signed_in":
      return i18n.t("errors:core.serverSwitchSignedIn");
    case "server_certificate_fingerprint_invalid":
      return i18n.t("errors:core.serverCertificateFingerprintInvalid");
    case "server_certificate_untrusted":
      return i18n.t("errors:core.serverCertificateUntrusted");
    case "server_identity_changed":
      return i18n.t("errors:core.serverIdentityChanged");
    case "join_link_invalid":
      return i18n.t("errors:core.joinLinkInvalid");
    case "join_link_server_mismatch":
      return i18n.t("errors:core.joinLinkServerMismatch");
    default:
      return null;
  }
}

// `ds_post /v1/groups/create 401 Unauthorized: {"error":"unauthorized"}`, possibly after a prefix.
const SERVER_REFUSAL = /(?:^|: )ds(?:_[a-z_]+)? \/v1\/\S+ (\d{3})[^:]*: ?([\s\S]*)$/;

function localizeServerRefusal(status: number, body: string): string {
  const refusal = parseRefusal(body);
  // A DS with refusal codes (#2331) says what went wrong; the status alone says only how.
  const coded = refusal.code ? serverCodeText(refusal.code) : null;
  if (coded) {
    return coded;
  }
  // Signed requests are refused when the device's clock is far off, the usual cause on a desktop.
  if (status === 401 || status === 403) {
    return i18n.t("errors:core.serverUnverified");
  }
  if (status === 429) {
    return i18n.t("errors:core.serverRateLimited");
  }
  if (status >= 500) {
    return i18n.t("errors:core.serverUnavailable");
  }
  // A coded refusal with no sentence of its own (a malformed request, a conflict) never shows
  // the DS's English; only a DS from before codes gets its sentence passed through.
  if (refusal.code) {
    return i18n.t("errors:core.serverRefused");
  }
  return serverSentence(refusal.error) ?? i18n.t("errors:core.serverRefused");
}

// `{"error": "<English>", "code": "<stable code>"}`; `code` is absent from a DS before #2331.
function parseRefusal(body: string): { error: unknown; code: string | null } {
  try {
    const parsed = JSON.parse(body) as { error?: unknown; code?: unknown } | null;
    if (parsed && typeof parsed === "object") {
      return { error: parsed.error, code: typeof parsed.code === "string" ? parsed.code : null };
    }
  } catch {
    // Not JSON: an HTML error page from a proxy, an empty body.
  }
  return { error: undefined, code: null };
}

// One literal key per code, so scripts/i18n-check.mjs sees each. A code that is not here
// (`invalid_request`, `not_found`, `conflict`, …) has no sentence of its own and falls to the
// status. The codes are `Refusal::code` in pollis-delivery/src/error.rs; mobile/tests/core-errors.test.ts
// keeps this list and that one in step.
function serverCodeText(code: string): string | null {
  switch (code) {
    case "invalid_code":
      return i18n.t("errors:server.invalidCode");
    case "invalid_current_code":
      return i18n.t("errors:server.invalidCurrentCode");
    case "too_many_attempts":
      return i18n.t("errors:server.tooManyAttempts");
    case "email_taken":
      return i18n.t("errors:server.emailTaken");
    case "link_limit":
      return i18n.t("errors:server.linkLimit");
    case "link_busy":
      return i18n.t("errors:server.linkBusy");
    case "link_invalid":
      return i18n.t("errors:server.linkInvalid");
    case "pairing_invalid":
      return i18n.t("errors:server.pairingInvalid");
    case "pairing_busy":
      return i18n.t("errors:server.pairingBusy");
    case "emoji_quota":
      return i18n.t("errors:server.emojiQuota");
    case "emoji_shortcode_taken":
      return i18n.t("errors:server.emojiShortcodeTaken");
    case "history_transfer_limit":
      return i18n.t("errors:server.historyTransferLimit");
    case "invite_invalid":
      return i18n.t("errors:server.inviteInvalid");
    case "rate_limited":
    case "too_many_claims":
      return i18n.t("errors:core.serverRateLimited");
    case "unauthorized":
    case "forbidden":
      return i18n.t("errors:core.serverUnverified");
    case "unavailable":
    case "internal":
      return i18n.t("errors:core.serverUnavailable");
    default:
      return null;
  }
}

// The DS's own `{"error": "…"}` when it is a sentence ("email already in use"), not a code.
function serverSentence(text: unknown): string | null {
  if (typeof text !== "string" || !text.trim().includes(" ")) {
    return null;
  }
  const sentence = text.trim();
  const capitalised = sentence.charAt(0).toUpperCase() + sentence.slice(1);
  return /[.!?]$/.test(capitalised) ? capitalised : `${capitalised}.`;
}

/**
 * A rejected command with a mapped message swapped for its localized text: a string for a
 * string, a new Error for an Error. Anything unmapped is returned as the same value.
 */
export function localizeCoreFailure(error: unknown): unknown {
  if (typeof error === "string") {
    return localizeCoreError(error);
  }
  if (error instanceof Error) {
    const text = localizeCoreError(error.message);
    return text === error.message ? error : new Error(text);
  }
  return error;
}

/** True when the core refused because the PIN is locked out (the message, before or after mapping). */
export function isPinLockedOut(message: string): boolean {
  return (
    message.startsWith("pin locked out") ||
    message === "pin incorrect; 0 attempts remaining" ||
    message === i18n.t("errors:core.pinLockedOut")
  );
}
