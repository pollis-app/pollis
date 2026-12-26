// Rich push notifications decrypted on the device (#1599). Plain C ABI exported by pollis-core:
// iOS links it from the xcframework's libpollis_core.a (the app AND the Notification Service
// Extension each link it); Android gets it inside libpollis-native.so, where a JNI wrapper in
// cpp-adapter.cpp must reference pollis_notify_fetch so the linker keeps it.
//
// All strings UTF-8, NUL-terminated. Returned strings are owned by Rust; free them with
// pollis_string_free. No function returns NULL; errors are JSON. Safe to call from any thread,
// before or without init_pollis. (Release builds use panic=abort: a Rust panic ends the process.)

#ifndef POLLIS_NOTIFY_H
#define POLLIS_NOTIFY_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Fetch, decrypt and persist pending envelopes for the push handle `handle` (the `h` of the
// push payload; NULL = no fetch, only what was stored in the last two minutes), exactly as the
// app would, and return previews. `data_dir` is the core's data dir: on iOS the App Group
// container + "/pollis"; on Android the same path the app passes to init_pollis as data_dir.
// `budget_ms` bounds the whole call (0 = 20000); at most 40% of it is spent waiting for the app
// to release state.lock.
//
//   {"ok":true,"mode":"full|name|none","dismissed":false,"covered":false,"items":[{"conversation_id":"...",
//     "message_id":"...","sender_name":"...","conversation_title":"..."|null,
//     "is_dm":true,"body":"...",
//     "body_key":"attachment|image|video|voice|sensitive"|null,
//     "muted":false,"mention":false,"read":false,"kind":"message|dm_request"}]}
//   {"ok":false,"reason":"not_logged_in|lock_busy|timeout|network|decrypt|internal"}
//
// items are the messages THIS call stored, oldest first, so a message is returned by at most
// one call. If the call stored nothing for the handle's conversation (the app already had it),
// the newest message there from the last 10 minutes is returned once instead; hosts may also
// dedupe by message_id. With mode "name" every body is "" and body_key null; mode "none"
// never fetches or decrypts anything and returns no items. "muted" means the channel is muted
// and the message does not @mention this user (hosts must not show it); "mention" is true when
// it does. "read" (#2056; absent from older cores = false) is true when the message was already
// read on another of the account's devices; such an item is also "muted", so hosts post nothing
// for it. "dismissed" (absent from older cores = false) is true when the DS says this push's
// handle was already dismissed (the conversation was read on one of the account's devices since)
// and no item is left to show (none, or all "muted"): hosts post nothing on Android and use the
// least intrusive form on iOS, which cannot drop a push. It comes only from the DS; a fetch that
// could not ask it (an older DS) says false. "covered" (absent = false) is true when there are
// no items, this push's own message (named by the DS's handle row) is stored on the device, and
// an earlier fetch on this device already offered it: a burst whose first banner showed this
// message too. Hosts treat it like "dismissed" (Android posts silently or not at all, iOS uses
// the passive form). It is never set for a reaction, for a message never offered, from an
// older DS that names no message, or on a failure. mode "none" with no items means the user chose Nothing, or has not unlocked the app
// since installing this build: show the generic text.
// "kind" (#1734; absent from older cores = "message"): "dm_request" is a pending DM request
// the user has not accepted. Nothing in it is fetched or decrypted; the one item has the
// requester's display name as sender_name, an empty body and message_id, and is never muted.
// Hosts show "Message request" with the name, no preview, and route a tap to the request list.
char *pollis_notify_fetch(const char *data_dir, const char *handle, uint32_t budget_ms);

// Add `line` to the diagnostics log under "[notify]" (e.g. the OS's network restrictions when a
// fetch failed). Never message content. NULL or "" is ignored.
void pollis_notify_note(const char *line);

// #1804: wait up to `timeout_ms` for the follow-up work earlier fetches left running (the
// watermark advance and the delivered receipt, which a notification does not wait for). Call it
// after posting the notification and before letting the process go (Android: before stopping
// the push foreground service). True when nothing is left. An iOS extension's fetch leaves
// nothing behind, so it never needs this.
bool pollis_notify_settle(uint32_t timeout_ms);

// Whether a send is in flight in this process. Quick; safe on the main thread.
bool pollis_sends_in_flight(void);

// Whether the app in this process still has a message to send; false when it is locked or not
// running. Reads the database: off the main thread.
bool pollis_outbox_has_unsent(void);

// Block up to `timeout_ms` for the sends in flight. True when none is left.
bool pollis_sends_wait(uint32_t timeout_ms);

// Send what is still unsent, with or without the app running (Android's SendJobService). Blocks
// for about `budget_ms`. True when something is left and the host should try again later.
bool pollis_outbox_flush(const char *data_dir, uint32_t budget_ms);

// Free a string returned above. NULL is a no-op.
void pollis_string_free(char *s);

// App only, before init_pollis (e.g. +load): relocate the data dir to `dir` (iOS: the App Group
// container + "/pollis") without changing the keystore namespace. init_pollis then moves the
// old Library/Application Support/pollis there once. NULL or "" is ignored.
void pollis_set_data_dir_override(const char *dir);

// iOS, app AND extension, before anything touches the keystore: the keychain access group
// shared by both, e.g. "<TEAMID>.com.pollis.shared". Without it the core reads the Info.plist
// key PollisKeychainAccessGroup. The app migrates its keystore key into this group; the
// extension never creates one. No-op on other platforms.
void pollis_set_keychain_access_group(const char *group);

// App only (iOS 0xdead10cc). In applicationDidEnterBackground take a ticket SYNCHRONOUSLY,
// then, inside a background-task assertion and off the main thread (it blocks up to
// timeout_ms), call pollis_app_will_suspend(ticket, ...): the sends in flight finish first (most
// of timeout_ms), then no new state.lock hold starts, the
// open ones are drained, and the database connection is checkpointed and closed. Returns true
// when nothing is held. A ticket older than the last pollis_app_did_resume does nothing.
uint64_t pollis_app_suspend_ticket(void);
bool pollis_app_will_suspend(uint64_t ticket, uint32_t timeout_ms);

// App only: the background task's expiration handler. Releases state.lock and closes the
// database now (bounded, about a second) even if the drain is still running; end the task after.
void pollis_app_suspend_expired(uint64_t ticket);

// App only: back in the foreground. Never blocks (main thread): the gate opens at once and the
// database reopens off-thread, or on the next command, whichever comes first.
void pollis_app_did_resume(void);

#ifdef __cplusplus
}
#endif

#endif
