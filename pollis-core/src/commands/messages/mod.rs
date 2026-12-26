//! Message send / receive / edit / delete / reactions commands.

mod delete_capability;
mod edit_delete;
mod edit_outbox;
pub(crate) mod framing;
#[cfg(feature = "fuzzing")]
pub mod fuzz_surface;
mod ingest;
pub(crate) mod ingest_guard;
pub mod news;
pub(crate) mod loss;
pub(crate) mod owed_cursor;
mod origin;
mod outbox;
pub(crate) mod pending_change;
pub mod persisted;
pub(crate) mod reactions;
mod read;
mod read_state;
mod receipts;
mod retention;
mod seal;
mod search;
mod send;
mod types;
// `pub` so the out-of-workspace `fuzz/` crate can fuzz `next_watermark` (#481).
pub mod watermark;
pub mod vault_queue;

// Account deletion (#1866) withdraws the account's undelivered envelopes.
pub(crate) use delete_capability::withdrawable_envelopes;
// Claim records (#2465) are control frames sent like a redaction.
pub(crate) use edit_delete::send_control_frame;

/// The `sent_at` stamp for a `message_envelope` row this device writes — the ONE
/// place the client's envelope timestamp format is decided.
/// `sent_at` is compared lexically, so this must never truncate a real fraction.
pub(crate) fn envelope_sent_at() -> String {
    stamp_envelope_sent_at(chrono::Utc::now())
}

/// Run `f` on the local DB; `Not signed in` when there is none.
pub(super) async fn with_local_conn<T>(
    state: &std::sync::Arc<crate::state::AppState>,
    f: impl FnOnce(&rusqlite::Connection) -> crate::error::Result<T>,
) -> crate::error::Result<T> {
    let guard = state.local_db.lock().await;
    let Some(db) = guard.as_ref() else {
        return Err(crate::error::Error::User(crate::error::UserError::NotSignedIn));
    };
    f(db.conn())
}

/// The first column of every row `sql` (no parameters) returns, as strings.
pub(super) fn strings_on(conn: &rusqlite::Connection, sql: &str) -> crate::error::Result<Vec<String>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// [`envelope_sent_at`] with the clock lifted out, so tests can pick the instant.
pub(super) fn stamp_envelope_sent_at(at: chrono::DateTime<chrono::Utc>) -> String {
    at.to_rfc3339()
}

#[cfg(test)]
mod sent_at_format_tests {
    use super::{envelope_sent_at, stamp_envelope_sent_at};

    /// The shipped formatter, at a chosen instant.
    fn stamp(nanos: u32) -> String {
        stamp_envelope_sent_at(
            chrono::DateTime::from_timestamp(1_800_000_000, nanos).expect("valid instant"),
        )
    }

    /// A real sub-second fraction is never thrown away.
    #[test]
    fn sent_at_never_truncates_a_real_fraction() {
        for nanos in [1u32, 1_000, 1_000_000, 123_456_789, 999_999_999] {
            let s = stamp(nanos);
            assert!(
                s.contains('.'),
                "a nonzero fraction ({nanos}ns) must survive into the stamp, got {s}"
            );
        }
        // ...and a genuinely-zero fraction is omitted, not padded.
        assert!(!stamp(0).contains('.'), "got {}", stamp(0));
    }

    /// Lexical order must match chronological order across every AutoSi width.
    #[test]
    fn lexical_order_matches_chronological_order() {
        let stamps = [
            stamp(0),
            stamp(1),
            stamp(1_000),
            stamp(1_000_000),
            stamp(123_456_789),
            stamp(999_999_999),
        ];
        for pair in stamps.windows(2) {
            assert!(pair[0] < pair[1], "{} must sort below {}", pair[0], pair[1]);
        }
    }

    /// A fraction-less client stamp must outsort a DS `Nanos` stamp from the previous second.
    #[test]
    fn a_fraction_less_stamp_outsorts_the_previous_seconds_ds_stamp() {
        let ds = chrono::DateTime::from_timestamp(1_800_000_000, 999_999_999)
            .expect("valid instant")
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, false);
        let client = stamp(0);
        assert!(!client.contains('.'), "premise: no fraction, got {client}");
        assert!(
            stamp_envelope_sent_at(
                chrono::DateTime::from_timestamp(1_800_000_001, 0).expect("valid instant")
            ) > ds,
            "a fraction-less stamp one second later must sort above {ds}"
        );
        assert!(client < ds, "{client} is earlier and must sort below {ds}");
    }

    /// `envelope_sent_at` really is [`stamp_envelope_sent_at`] at `now`.
    #[test]
    fn envelope_sent_at_delegates_to_the_tested_formatter() {
        let live = envelope_sent_at();
        let parsed = chrono::DateTime::parse_from_rfc3339(&live)
            .expect("RFC3339")
            .to_utc();
        assert_eq!(stamp_envelope_sent_at(parsed), live);
        assert!(live.ends_with("+00:00"), "must be UTC-offset form, got {live}");
    }
}

pub use types::{
    ChannelMessage, ChannelPreview, Message, MessageCursor, MessagePage, MessageWithContext,
    SearchCorpus, SearchCursor, SearchPage, SearchResult, SearchSnippet, SearchSort, ThreadSummary,
};

pub use send::{
    resend_rejected_forward, resend_rejected_forwards, send_forward_with_files, send_imported_message, send_message,
    send_message_with_id, send_message_with_origin, send_message_with_preview,
};
pub use origin::{
    DisplayOrigin, edit_forwarded_message, file_line, find_forwarded_message, forwarded_edit_content, forwarded_message_id, KeptFile,
    MessageOrigin,
    OriginError, OriginReaction,
};
#[cfg(feature = "import")]
pub(crate) use origin::derived_message_id;
pub use send::test_hooks;
pub(crate) use send::{direct_mentions, Mentions};
pub(crate) use send::{enqueue_message, EnqueueOutcome};

pub use outbox::{
    discard_unsent_message, flush_outbox, new_message_id, retry_message, OutboxReport,
};
pub(crate) use outbox::{
    deliver as deliver_queued_message, drain_while_locked, has_unsent, mark_suspended_sends_on, send_state_of, spawn_outbox_flush,
    sweep_orphan_attachments_on,
};
pub(crate) use outbox::claim::{
    purge_stale_on as purge_stale_outbox_claims_on, release_all_on as release_outbox_claims_on,
    set_role as set_outbox_claim_role,
};
/// This process's outbox claim role. The flows harness runs the app and the share extension in
/// one process, and the extension's role is set once per process, so a test that plays a dead
/// predecessor's claim has to use the role this process actually has.
#[cfg(feature = "test-harness")]
pub use outbox::claim::role as outbox_claim_role;
/// Claim an outbox key for this process (#2100); see `outbox::claim`.
pub(crate) async fn claim_outbox_key(
    state: &std::sync::Arc<crate::state::AppState>,
    key: &str,
) -> Option<outbox::claim::Claim> {
    outbox::claim::Claim::take(state, key).await
}
pub use outbox::{OutgoingAttachment, MAX_OUTBOX_BYTES_PER_MESSAGE};
pub use outbox::{Enqueuing, Retrying};

pub use read::{
    get_channel_messages, get_dm_messages, list_messages, list_thread_summaries,
    read_channel_messages, read_dm_messages, read_last_messages, read_messages_after,
    read_messages_around, read_thread_messages,
};

pub use search::{
    cache_conversations, rebuild_search_index, search_messages,
    CachedConversation,
};

pub use ingest::{
    catch_up_mls_group_before_seal, catch_up_mls_group_interleaved, ConversationMeta,
    ingest_channel_envelopes, ingest_channel_envelopes_inner, ingest_missed_channel_envelopes,
    ingest_dm_envelopes, ingest_dm_envelopes_inner,
};
pub use news::MissedNews;
pub(crate) use news::RoleRoster;
// The channel → MLS group memo (#1610), shared with the voice join so it skips the resolve POST,
// and with v1 attachment downloads so they skip the group lookup (#2166).
pub(crate) use ingest::{cached_channel_group, forget_channel_group, remember_channel_group};

/// The realtime room of `channel_id`'s MLS group: the group's for a public channel, the channel's
/// own for a secret one (#2555). From the memo, else the DS, else `group_id` (a public
/// channel's room, the safe guess only when the DS cannot be asked).
pub(crate) async fn channel_room(
    state: &std::sync::Arc<crate::state::AppState>,
    channel_id: &str,
    group_id: &str,
) -> String {
    if let Some(cached) = cached_channel_group(channel_id) {
        return cached;
    }
    match crate::commands::mls::ds_reads::resolve_mls_group(state, channel_id).await {
        Ok(resolved) => {
            remember_channel_group(channel_id, &resolved);
            resolved
        }
        Err(e) => {
            crate::diag!("[messages] channel room: resolve failed: {e}");
            group_id.to_string()
        }
    }
}
// History transfer (#1735) runs the same convergence and receipt gate after an import.
pub(crate) use read_state::converge_read_cursors;

/// Test-only: every conversation's unread count, as `(conversation, count)`.
#[cfg(test)]
pub(crate) fn test_unread_counts(conn: &rusqlite::Connection, user_id: &str) -> Vec<(String, i64)> {
    read_state::unread_counts(conn, user_id)
        .unwrap()
        .into_iter()
        .map(|c| (c.conversation_id, c.count))
        .collect()
}
// The account-key sealed blob, shared with verification sync (#2482).
pub(crate) use read_state::{account_seed, open_account_blob, seal_account_blob};
pub(crate) use receipts::record_transferred_receipt;
// What ingest tried to open, and what it reported (#1629).
#[cfg(feature = "test-harness")]
pub use ingest::logged_decrypt_failures;
#[cfg(feature = "test-harness")]
pub use ingest_guard::{decrypt_attempts, forget_decrypt_attempts};
// The committer's pre-merge sweep (#1041), for the MLS publish path only.
pub(crate) use ingest::{sweep_current_epoch, SweptEnvelopes};

pub use edit_delete::{delete_message, edit_message, edit_message_with_preview};
// Shared with the vault (#107): one attachment-ref parser.
pub(crate) use edit_delete::{parse_attachment_refs, spawn_attachment_ref_backfill, AttachmentRef};
#[cfg(feature = "test-harness")]
pub use edit_delete::{delete_message_body, edit_message_as, send_redaction_as};
#[cfg(feature = "test-harness")]
pub use ingest::test_channel_group;

pub use read_state::{
    get_unread_counts, mark_conversation_read, pull_read_cursors, refresh_read_cursors, ReadCursor,
    UnreadCount,
};
pub use receipts::{get_conversation_receipts, mark_messages_read, MessageReceipts, ReceiptDrains};
pub(crate) use receipts::{ensure_receipt_owed, owed_table_exists};

pub use reactions::{
    add_reaction, get_reacted_message, get_reactions, get_reactions_for_messages, remove_reaction,
    ReactedMessage, Reaction,
};

pub use retention::{get_message_retention, run_message_eviction, set_message_retention};

#[cfg(test)]
mod tests;
