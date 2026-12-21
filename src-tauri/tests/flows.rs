//! End-to-end integration harness for Pollis.
//! Run with:
//! ```
//! cargo test --features test-harness --test flows
//! ```

#[path = "flows/fake_expo.rs"]
mod fake_expo;
#[path = "flows/fake_r2.rs"]
mod fake_r2;
#[path = "flows/harness.rs"]
mod harness;

#[path = "flows/adversarial.rs"]
mod adversarial;
#[path = "flows/attachment_dedup.rs"]
mod attachment_dedup;
#[path = "flows/auth.rs"]
mod auth;
#[path = "flows/batched_ingest.rs"]
mod batched_ingest;
#[path = "flows/bots.rs"]
mod bots;
#[path = "flows/bot_apps.rs"]
mod bot_apps;
#[path = "flows/bot_runtime.rs"]
mod bot_runtime;
#[path = "flows/bot_commands.rs"]
mod bot_commands;
#[path = "flows/channel_mute.rs"]
mod channel_mute;
#[path = "flows/chat_latency.rs"]
mod chat_latency;
#[path = "flows/cross_channel_ingest.rs"]
mod cross_channel_ingest;
#[path = "flows/cross_signing.rs"]
mod cross_signing;
#[path = "flows/device_link.rs"]
mod device_link;
#[path = "flows/device_outside_tree.rs"]
mod device_outside_tree;
#[path = "flows/device_unlock.rs"]
mod device_unlock;
#[path = "flows/discord_claim.rs"]
mod discord_claim;
#[path = "flows/discord_move.rs"]
mod discord_move;
#[path = "flows/display_names.rs"]
mod display_names;
#[path = "flows/dms.rs"]
mod dms;
#[path = "flows/ds_surface.rs"]
mod ds_surface;
#[path = "flows/groups.rs"]
mod groups;
#[path = "flows/heavy_churn.rs"]
mod heavy_churn;
#[path = "flows/key_package_exhaustion.rs"]
mod key_package_exhaustion;
#[path = "flows/history_transfer.rs"]
mod history_transfer;
// Tests the harness's own sqlite3, not the product.
#[path = "flows/linked_sqlite.rs"]
mod linked_sqlite;
#[path = "flows/forwarded_messages.rs"]
mod forwarded_messages;
#[path = "flows/link_preview.rs"]
mod link_preview;
#[path = "flows/lost_messages.rs"]
mod lost_messages;
#[path = "flows/messages.rs"]
mod messages;
#[path = "flows/message_retention.rs"]
mod message_retention;
#[path = "flows/model.rs"]
mod model;
#[path = "flows/offline_reading.rs"]
mod offline_reading;
#[path = "flows/outbox.rs"]
mod outbox;
#[path = "flows/own_envelopes.rs"]
mod own_envelopes;
#[path = "flows/file_keys.rs"]
mod file_keys;
#[path = "flows/profile_change.rs"]
mod profile_change;
#[path = "flows/pinning.rs"]
mod pinning;
#[path = "flows/pq_enrollment.rs"]
mod pq_enrollment;
#[path = "flows/pq_key_packages.rs"]
mod pq_key_packages;
#[path = "flows/pq_migration.rs"]
mod pq_migration;
#[path = "flows/push_dismiss.rs"]
mod push_dismiss;
#[path = "flows/push_hold.rs"]
mod push_hold;
#[path = "flows/push_token_switch.rs"]
mod push_token_switch;
#[path = "flows/push_token_release.rs"]
mod push_token_release;
#[path = "flows/read_sync.rs"]
mod read_sync;
#[path = "flows/verification_sync.rs"]
mod verification_sync;
#[path = "flows/rejoin.rs"]
mod rejoin;
#[path = "flows/round_trips.rs"]
mod round_trips;
#[path = "flows/rich_push.rs"]
mod rich_push;
#[path = "flows/share.rs"]
mod share;
#[path = "flows/group_aliases.rs"]
mod group_aliases;
#[path = "flows/group_roles.rs"]
mod group_roles;
#[path = "flows/reports.rs"]
mod reports;
#[path = "flows/sealed_sender.rs"]
mod sealed_sender;
#[path = "flows/secret_channels.rs"]
mod secret_channels;
#[path = "flows/screen_lock.rs"]
mod screen_lock;
#[path = "flows/security.rs"]
mod security;
#[path = "flows/stored_group.rs"]
mod stored_group;
#[path = "flows/slack_import.rs"]
mod slack_import;
#[path = "flows/telegram_import.rs"]
mod telegram_import;
#[path = "flows/matrix_import.rs"]
mod matrix_import;
#[path = "flows/unlock_heal.rs"]
mod unlock_heal;
#[path = "flows/vault.rs"]
mod vault;
#[path = "flows/sweep_bench.rs"]
mod sweep_bench;
#[path = "flows/concurrent_sweep.rs"]
mod concurrent_sweep;
#[path = "flows/zero_loss.rs"]
mod zero_loss;
// Needs the media command surface.
#[cfg(feature = "media")]
#[path = "flows/voice.rs"]
mod voice;
