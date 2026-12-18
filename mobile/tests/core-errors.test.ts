/* pollis-core's PIN and lock errors reach the screen in the user's language (#1724). */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import i18n from "i18next";

import { isPinLockedOut, localizeCoreError, localizeCoreFailure } from "../i18n/coreErrors.ts";

const here = import.meta.dirname;
const catalogue = (lng: string) =>
  JSON.parse(readFileSync(join(here, `../../frontend/src/i18n/locales/${lng}/errors.json`), "utf8"));

await i18n.init({
  lng: "en",
  fallbackLng: "en",
  ns: ["errors"],
  resources: { en: { errors: catalogue("en") }, ru: { errors: catalogue("ru") } },
});

test("the mobile copy is the desktop module, byte for byte", () => {
  assert.equal(
    readFileSync(join(here, "../i18n/coreErrors.ts"), "utf8"),
    readFileSync(join(here, "../../frontend/src/i18n/coreErrors.ts"), "utf8"),
  );
});

test("the Rust messages it maps still exist, worded as it expects", () => {
  const pin = readFileSync(join(here, "../../pollis-core/src/commands/pin.rs"), "utf8");
  const unlock = readFileSync(join(here, "../../pollis-core/src/commands/device_unlock.rs"), "utf8");
  assert.ok(pin.includes('"pin incorrect; {attempts_remaining} attempts remaining"'));
  assert.ok(pin.includes('"pin locked out; use Secret Key recovery"'));
  assert.ok(pin.includes('"PIN not set for user {user_id}"'));
  assert.ok(pin.includes('"no active user; call verify_otp first"'));
  assert.ok(unlock.includes('"no active user"'));
  assert.ok(unlock.includes('"unlock Pollis first"'));
});

test("wrong PIN, with a plural count, in English and Russian", async () => {
  await i18n.changeLanguage("en");
  assert.equal(localizeCoreError("pin incorrect; 9 attempts remaining"), "Wrong PIN. 9 attempts remaining.");
  assert.equal(localizeCoreError("pin incorrect; 1 attempts remaining"), "Wrong PIN. 1 attempt remaining.");
  await i18n.changeLanguage("ru");
  assert.equal(localizeCoreError("pin incorrect; 3 attempts remaining"), "Неверный PIN-код. Осталось 3 попытки.");
  assert.equal(localizeCoreError("pin incorrect; 5 attempts remaining"), "Неверный PIN-код. Осталось 5 попыток.");
  await i18n.changeLanguage("en");
});

test("the last wrong PIN and a lockout both say what to do next", () => {
  const locked = "Too many wrong PINs. Recover your account with your Secret Key.";
  assert.equal(localizeCoreError("pin incorrect; 0 attempts remaining"), locked);
  assert.equal(localizeCoreError("pin locked out; use Secret Key recovery"), locked);
  assert.ok(isPinLockedOut("pin locked out; use Secret Key recovery"));
  assert.ok(isPinLockedOut(locked));
  assert.ok(!isPinLockedOut("pin incorrect; 4 attempts remaining"));
});

test("anything else passes through untouched", () => {
  assert.equal(localizeCoreError("device_revoked"), "device_revoked");
  assert.equal(localizeCoreError("Network error: timed out"), "Network error: timed out");
  const err = new Error("boom");
  assert.equal(localizeCoreFailure(err), err);
  assert.equal(localizeCoreFailure("upgrade_required"), "upgrade_required");
  const mapped = localizeCoreFailure(new Error("unlock Pollis first"));
  assert.ok(mapped instanceof Error);
  assert.equal((mapped as Error).message, "Unlock Pollis first.");
  assert.equal(localizeCoreFailure("no active user"), "You're not signed in on this device. Sign in again.");
});

test("the DS refusal format it parses is still the one the core writes", () => {
  const ds = readFileSync(join(here, "../../pollis-core/src/commands/mls/ds_client.rs"), "utf8");
  assert.ok(ds.includes('write!(f, "{} {} {}: {}", self.label, self.path, self.status, self.body)'));
});

test("a raw DS refusal becomes a sentence, by status", async () => {
  await i18n.changeLanguage("en");
  assert.equal(
    localizeCoreError('ds_post /v1/groups/create 401 Unauthorized: {"error":"unauthorized"}'),
    "The server couldn't verify this device. Make sure your date and time are set automatically, then try again.",
  );
  assert.equal(
    localizeCoreError('ds /v1/read/groups 403 Forbidden: {"error":"forbidden"}'),
    localizeCoreError('ds_post /v1/groups/create 401 Unauthorized: {"error":"unauthorized"}'),
  );
  assert.equal(
    localizeCoreError('ds_post /v1/otp/request 429 Too Many Requests: {"error":"too many requests"}'),
    "Too many requests. Wait a moment, then try again.",
  );
  assert.equal(
    localizeCoreError('ds_post_session /v1/auth/establish-identity 500 Internal Server Error: {"error":"internal error"}'),
    "The Pollis server isn't available right now. Try again in a moment.",
  );
  assert.equal(localizeCoreError("ds_post /v1/messages/send 503 Service Unavailable: "), "The Pollis server isn't available right now. Try again in a moment.");
  // A prefix the core added in front is dropped with the rest.
  assert.equal(
    localizeCoreError('create group: ds_post /v1/groups/create 502 Bad Gateway: <html>'),
    "The Pollis server isn't available right now. Try again in a moment.",
  );
  await i18n.changeLanguage("ru");
  assert.equal(
    localizeCoreError('ds_post /v1/groups/create 401 Unauthorized: {"error":"unauthorized"}'),
    "Сервер не смог проверить это устройство. Убедитесь, что дата и время устанавливаются автоматически, и повторите попытку.",
  );
  await i18n.changeLanguage("en");
});

test("another refusal keeps the DS's own sentence, and never shows a bare code or the path", () => {
  assert.equal(
    localizeCoreError('ds_post /v1/account/email 409 Conflict: {"error": "email already in use"}'),
    "Email already in use.",
  );
  const generic = "The server didn't accept that request. Try again.";
  assert.equal(localizeCoreError('ds_post /v1/groups/join 400 Bad Request: {"error":"invite_invalid"}'), generic);
  assert.equal(localizeCoreError("ds_post /v1/groups/join 404 Not Found: not json"), generic);
  assert.equal(localizeCoreError("ds_post /v1/groups/join 404 Not Found: null"), generic);
});

test("a coded DS refusal says what went wrong, whatever its status (#2331)", async () => {
  await i18n.changeLanguage("en");
  // A wrong emailed code is a 401, which by status alone read as "check your clock".
  assert.equal(
    localizeCoreError('ds_post /v1/auth/verify-otp 401 Unauthorized: {"error":"invalid code","code":"invalid_code"}'),
    "That code isn't right. Check it and try again.",
  );
  assert.equal(
    localizeCoreError('ds_post /v1/emoji/upload 409 Conflict: {"error":"emoji quota exceeded","code":"emoji_quota","limit":50}'),
    "You've reached your custom emoji limit.",
  );
  assert.equal(
    localizeCoreError('ds_post /v1/groups/join 403 Forbidden: {"error":"invite_invalid","code":"invite_invalid"}'),
    "This invite is no longer valid. Ask for a new one.",
  );
  await i18n.changeLanguage("ru");
  assert.equal(
    localizeCoreError('ds_post /v1/account/email 409 Conflict: {"error":"email already in use","code":"email_taken"}'),
    "Этот адрес эл. почты уже используется другим аккаунтом.",
  );
  await i18n.changeLanguage("en");
});

test("a coded refusal with no sentence of its own never shows the DS's English", () => {
  const generic = "The server didn't accept that request. Try again.";
  assert.equal(localizeCoreError('ds_post /v1/history/ack 409 Conflict: {"error":"not transferring","code":"conflict"}'), generic);
  assert.equal(localizeCoreError('ds_post /v1/vault/save 400 Bad Request: {"error":"description is too long","code":"invalid_request"}'), generic);
  // Unknown to this build: the status still decides.
  assert.equal(
    localizeCoreError('ds_post /v1/x 503 Service Unavailable: {"error":"later","code":"some_future_code"}'),
    "The Pollis server isn't available right now. Try again in a moment.",
  );
});

test("every code the DS can send is mapped here or deliberately left to the status", () => {
  const rust = readFileSync(join(here, "../../pollis-delivery/src/error.rs"), "utf8");
  const codeFn = rust.slice(rust.indexOf("pub fn code(&self)"), rust.indexOf("pub fn status(&self)"));
  const codes = new Set([...codeFn.matchAll(/=> "([a-z_]+)"/g)].map((m) => m[1]));
  assert.ok(codes.size > 20, `parsed ${codes.size} codes`);
  const mapped = readFileSync(join(here, "../i18n/coreErrors.ts"), "utf8");
  // No sentence of their own: the status mapping says it (or, for these two, the core acts first).
  const byStatus = new Set(["invalid_request", "not_found", "conflict", "window_full", "no_key_package", "device_revoked", "attachment_removed"]);
  for (const code of codes) {
    assert.ok(byStatus.has(code) || mapped.includes(`case "${code}":`), `DS code ${code} has no mapping`);
  }
});

test("a coded core failure is worded by its code (#2340)", async () => {
  await i18n.changeLanguage("en");
  assert.equal(
    localizeCoreError("core_error:otp_invalid: Invalid code. Please check and try again."),
    "That code isn't right. Check it and try again.",
  );
  assert.equal(
    localizeCoreError("core_error:link_code_damaged: That sign-in code is damaged."),
    "That sign-in code is damaged.",
  );
  await i18n.changeLanguage("ru");
  assert.equal(
    localizeCoreError("core_error:link_code_not_pollis: That isn't a Pollis sign-in code."),
    "Это не код для входа в Pollis.",
  );
  assert.equal(
    localizeCoreError("core_error:not_signed_in: Not signed in"),
    i18n.t("errors:core.noActiveUser"),
  );
  await i18n.changeLanguage("en");
  // A code from a newer core than this bundle knows: its English, never the prefix.
  assert.equal(localizeCoreError("core_error:some_future_code: Something new happened."), "Something new happened.");
  const mapped = localizeCoreFailure(new Error("core_error:email_taken: That email was just claimed by another account."));
  assert.ok(mapped instanceof Error);
  assert.equal((mapped as Error).message, "That email address is already used by another account.");
});

test("a coded failure whose English names the case is worded by its code alone (#2353)", async () => {
  await i18n.changeLanguage("en");
  assert.equal(
    localizeCoreError("core_error:group_admin_only: only group admins can delete channels"),
    "Only group admins can do that.",
  );
  assert.equal(
    localizeCoreError("core_error:history_too_many: Too many requests — try again."),
    "Too many requests to copy message history. Try again later.",
  );
  await i18n.changeLanguage("ru");
  assert.equal(
    localizeCoreError("core_error:image_too_large: profile picture is over the size limit"),
    "Изображение слишком большое.",
  );
  await i18n.changeLanguage("en");
});

test("a taken channel name is refused in the catalogue's words, naming the channel (#2525)", async () => {
  const rust = readFileSync(join(here, "../../pollis-core/src/error.rs"), "utf8");
  // The shape coreErrors.ts reads the name back out of.
  assert.ok(rust.includes(`format!("There's already a channel called {name}.")`));
  await i18n.changeLanguage("en");
  assert.equal(
    localizeCoreError("core_error:channel_name_taken: There's already a channel called Café Talk."),
    "There's already a channel called Café Talk.",
  );
  // A name with a full stop of its own keeps it.
  assert.equal(
    localizeCoreError("core_error:channel_name_taken: There's already a channel called v1.2."),
    "There's already a channel called v1.2.",
  );
  // An English the pattern does not know falls back to the English as sent.
  assert.equal(
    localizeCoreError("core_error:channel_name_taken: There's already a channel with that name."),
    "There's already a channel with that name.",
  );
  const mapped = localizeCoreFailure(new Error("core_error:channel_name_taken: There's already a channel called general."));
  assert.ok(mapped instanceof Error);
  assert.equal((mapped as Error).message, "There's already a channel called general.");
});

test("a secret channel refused for someone's old build names them in the catalogue's words (#2555)", async () => {
  const rust = readFileSync(join(here, "../../pollis-core/src/error.rs"), "utf8");
  // The shape coreErrors.ts reads the names back out of.
  assert.ok(rust.includes(`format!("{names} needs to update Pollis first.")`));
  await i18n.changeLanguage("en");
  assert.equal(
    localizeCoreError("core_error:secret_channel_needs_update: @ana and @bo needs to update Pollis first."),
    "@ana and @bo needs to update Pollis first.",
  );
  // An English the pattern does not know falls back to the English as sent.
  assert.equal(
    localizeCoreError("core_error:secret_channel_needs_update: Someone must update."),
    "Someone must update.",
  );
});

test("every core code is mapped here", () => {
  const rust = readFileSync(join(here, "../../pollis-core/src/error.rs"), "utf8");
  const codeFn = rust.slice(rust.indexOf("impl UserError"), rust.indexOf("pub fn english(self)"));
  const codes = [...codeFn.matchAll(/=> "([a-z_]+)"/g)].map((m) => m[1]);
  assert.ok(codes.length >= 45, `parsed ${codes.length} codes`);
  assert.ok(rust.includes('pub const USER_ERROR_PREFIX: &str = "core_error:";'));
  const mapped = readFileSync(join(here, "../i18n/coreErrors.ts"), "utf8");
  for (const code of codes) {
    assert.ok(mapped.includes(`case "${code}":`), `core code ${code} has no mapping`);
  }
});

test("a DS failure that is not a refusal passes through", () => {
  const sendFailed = "ds_post /v1/vault/save: error sending request for url (https://api.pollis.test/v1/vault/save): connection closed";
  assert.equal(localizeCoreError(sendFailed), sendFailed);
  assert.equal(localizeCoreError("upgrade_required"), "upgrade_required");
});
