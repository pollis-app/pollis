use std::sync::Arc;
use ulid::Ulid;

use crate::error::Result;
use crate::state::AppState;

use super::outbox::{OutgoingAttachment, Queued};
use super::types::Message;

/// Placeholder for the NOT NULL `message_envelope.sender_id` under sealed sender (#331).
pub use pollis_api::messages::SEALED_SENDER_SENTINEL;

/// Send a message under a fresh id. See [`send_message_with_id`].
pub async fn send_message(
    conversation_id: String,
    sender_id: String,
    content: String,
    reply_to_id: Option<String>,
    // Thread root ULID (#825); travels only inside the MLS ciphertext.
    thread_id: Option<String>,
    sender_username: Option<String>,
    state: &Arc<AppState>,
) -> Result<Message> {
    send_message_with_id(
        None,
        conversation_id,
        sender_id,
        content,
        Vec::new(),
        reply_to_id,
        thread_id,
        sender_username,
        state,
    )
    .await
}

/// Send a message, durably (#1335).
///
/// Written locally as `pending` before any network work; only a confirmed post clears it.
///
/// `message_id` makes a repeat call idempotent.
///
/// `attachments` are stored with the row and uploaded by delivery; `content` is then the caption.
#[allow(clippy::too_many_arguments)]
pub async fn send_message_with_id(
    message_id: Option<String>,
    conversation_id: String,
    sender_id: String,
    content: String,
    attachments: Vec<OutgoingAttachment>,
    reply_to_id: Option<String>,
    thread_id: Option<String>,
    sender_username: Option<String>,
    state: &Arc<AppState>,
) -> Result<Message> {
    send_message_with_preview(
        message_id,
        conversation_id,
        sender_id,
        content,
        attachments,
        None,
        reply_to_id,
        thread_id,
        sender_username,
        state,
    )
    .await
}

/// [`send_message_with_id`] carrying the composer's link preview (#1987).
///
/// The draft is checked against `content` (`link_preview::outgoing`): a
/// preview of a link that is not in the text is dropped, never sent. Its
/// thumbnail is stored and uploaded with the message like an attachment.
#[allow(clippy::too_many_arguments)]
pub async fn send_message_with_preview(
    message_id: Option<String>,
    conversation_id: String,
    sender_id: String,
    content: String,
    attachments: Vec<OutgoingAttachment>,
    link_preview: Option<crate::commands::link_preview::LinkPreviewDraft>,
    reply_to_id: Option<String>,
    thread_id: Option<String>,
    sender_username: Option<String>,
    state: &Arc<AppState>,
) -> Result<Message> {
    let queued = enqueue_message(
        message_id,
        conversation_id,
        sender_id,
        content,
        attachments,
        link_preview.as_ref(),
        reply_to_id,
        thread_id,
        None,
        state,
    )
    .await;
    // The outbox holds its own copy of the thumbnail now.
    if let Some(draft) = &link_preview {
        crate::commands::link_preview::release_draft(draft);
    }
    deliver_enqueued(queued?, sender_username, state).await
}

/// Deliver what [`enqueue_message`] stored, or answer the earlier delivery.
async fn deliver_enqueued(
    queued: EnqueueOutcome,
    sender_username: Option<String>,
    state: &Arc<AppState>,
) -> Result<Message> {
    let id = match queued {
        EnqueueOutcome::Unsent(id) => id,
        EnqueueOutcome::AlreadySent(message) => return Ok(message),
    };
    // Test-harness only: die right after the outbox row is written (#1335).
    if test_hooks::take(test_hooks::Crash::AfterEnqueue) {
        return Err(test_hooks::simulated_crash());
    }
    super::outbox::deliver(state, &id, sender_username).await
}

/// Send a message a bot forwards from outside Pollis (#1180), carrying its
/// [`MessageOrigin`](super::MessageOrigin): who wrote it there, and when.
///
/// The durable outbox path of every send (#1335): the origin is stored on the
/// outbox row, so a retry re-sends it, and travels as the `0xFA` trailer. A
/// client that predates origins shows the text as the sender's. Refused before
/// anything is stored when the origin is not valid.
pub async fn send_message_with_origin(
    message_id: Option<String>,
    conversation_id: String,
    sender_id: String,
    content: String,
    origin: super::MessageOrigin,
    state: &Arc<AppState>,
) -> Result<Message> {
    origin
        .validate()
        .map_err(|e| crate::error::Error::Other(anyhow::anyhow!("{e}")))?;
    let queued = enqueue_message(
        message_id,
        conversation_id,
        sender_id,
        content,
        Vec::new(),
        None,
        None,
        None,
        Some(&origin),
        state,
    )
    .await?;
    deliver_enqueued(queued, None, state).await
}

/// Post one message of an imported history (#1179, #2416, #2417), or a bot's
/// forward with files (#2462): [`send_message_with_origin`] with its files,
/// its reply link and its place in a thread. The files take a member's
/// upload path: stored in the outbox first, then encrypted and uploaded as
/// shared, deduplicated objects, so a failed upload is retried from the
/// outbox under the same id. `message_id` is derived from the source message,
/// so a repeat call answers the earlier delivery instead of posting again.
#[allow(clippy::too_many_arguments)]
pub async fn send_imported_message(
    message_id: String,
    conversation_id: String,
    sender_id: String,
    content: String,
    attachments: Vec<OutgoingAttachment>,
    reply_to_id: Option<String>,
    thread_id: Option<String>,
    origin: super::MessageOrigin,
    state: &Arc<AppState>,
) -> Result<Message> {
    origin
        .validate()
        .map_err(|e| crate::error::Error::Other(anyhow::anyhow!("{e}")))?;
    let queued = enqueue_message(
        Some(message_id),
        conversation_id,
        sender_id,
        content,
        attachments,
        None,
        reply_to_id,
        thread_id,
        Some(&origin),
        state,
    )
    .await?;
    deliver_enqueued(queued, None, state).await
}

/// A bot's forward with files (#2462): [`send_imported_message`] with no reply
/// link or thread. Messages must work: when the DS refuses a file for good (an
/// operator removed it, an upload refusal no retry fixes), the message is not
/// lost but goes out without its files, each named by a line in its text
/// ([`resend_rejected_forward`]).
pub async fn send_forward_with_files(
    message_id: String,
    conversation_id: String,
    sender_id: String,
    content: String,
    attachments: Vec<OutgoingAttachment>,
    origin: super::MessageOrigin,
    state: &Arc<AppState>,
) -> Result<Message> {
    let sent = send_imported_message(
        message_id.clone(),
        conversation_id,
        sender_id,
        content,
        attachments,
        None,
        None,
        origin,
        state,
    )
    .await;
    match sent {
        Ok(m) => Ok(m),
        Err(e) => match resend_rejected_forward(state, &message_id).await? {
            Some(m) => Ok(m),
            None => Err(e),
        },
    }
}

/// Every forward with files this device's outbox holds as `rejected`, sent
/// again without its files ([`resend_rejected_forward`]). The bot runtime runs
/// it when a job opens the store, after the outbox flush, so a forward whose
/// upload was refused at that flush is not lost either. Returns how many went out.
pub async fn resend_rejected_forwards(state: &Arc<AppState>) -> Result<usize> {
    let ids: Vec<String> = {
        let guard = state.local_db.lock().await;
        let db = guard.as_ref().ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        let mut stmt = db.conn().prepare(
            "SELECT m.id FROM message m
             WHERE m.send_state = ?1 AND m.forward_origin IS NOT NULL
               AND EXISTS (SELECT 1 FROM outbox_attachment a WHERE a.message_id = m.id AND a.link_preview = 0)
             ORDER BY m.sent_at, m.id",
        )?;
        let rows = stmt.query_map(rusqlite::params![super::outbox::REJECTED], |row| row.get(0))?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    let mut sent = 0;
    for id in ids {
        if resend_rejected_forward(state, &id).await?.is_some() {
            sent += 1;
        }
    }
    Ok(sent)
}

/// A forward with files whose delivery the DS refused for good (`rejected`),
/// sent again under the same id without its files: its caption, then
/// `Attachment: <name> (<size>)` per file (`origin::file_line`). `None` when
/// `message_id` is not such a message. A refusal of the text-only send is
/// returned as it is.
pub async fn resend_rejected_forward(state: &Arc<AppState>, message_id: &str) -> Result<Option<Message>> {
    let row = {
        let guard = state.local_db.lock().await;
        let db = guard.as_ref().ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        let row: Option<(String, String, Option<String>, Option<String>)> = rusqlite::OptionalExtension::optional(
            db.conn().query_row(
                "SELECT conversation_id, sender_id, content, forward_origin FROM message
                 WHERE id = ?1 AND send_state = ?2",
                rusqlite::params![message_id, super::outbox::REJECTED],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            ),
        )?;
        match row {
            Some(r) => Some((r, super::outbox::attachment_metas_on(db.conn(), message_id)?)),
            None => None,
        }
    };
    let Some(((conversation_id, sender_id, content, origin), files)) = row else {
        return Ok(None);
    };
    let origin = origin.and_then(|json| super::MessageOrigin::from_json(json.as_bytes()));
    let (Some(origin), false) = (origin, files.is_empty()) else {
        return Ok(None);
    };
    let caption = super::outbox::caption_of(content.as_deref().unwrap_or_default());
    let text = std::iter::once(caption)
        .chain(files.iter().map(|f| super::origin::file_line(&f.filename, f.size as u64)))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    crate::diag!("[outbox] forward {message_id}: a file was refused for good; sending it with a line per file");
    super::outbox::discard_unsent_message(message_id.to_string(), state).await?;
    send_message_with_origin(Some(message_id.to_string()), conversation_id, sender_id, text, origin, state)
        .await
        .map(Some)
}

/// What [`enqueue_message`] left in the outbox.
pub(crate) enum EnqueueOutcome {
    /// Stored and unsent (now, or by an earlier call with the same id): deliver it.
    Unsent(String),
    /// A message with this id was already delivered.
    AlreadySent(Message),
}

/// The first half of a send: write the outbox row (and its attachments' bytes) and stop, so a
/// caller sending one draft to several conversations (#2100) stores every row before it
/// delivers any. The link preview's staged thumbnail is copied, never released: the caller
/// releases the draft once every row holds its copy.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn enqueue_message(
    message_id: Option<String>,
    conversation_id: String,
    sender_id: String,
    content: String,
    attachments: Vec<OutgoingAttachment>,
    link_preview: Option<&crate::commands::link_preview::LinkPreviewDraft>,
    reply_to_id: Option<String>,
    thread_id: Option<String>,
    // A forwarded message's origin (#1180), already validated.
    origin: Option<&super::MessageOrigin>,
    state: &Arc<AppState>,
) -> Result<EnqueueOutcome> {
    let outgoing = link_preview.and_then(|draft| crate::commands::link_preview::outgoing(draft, &content));
    let id = match message_id {
        Some(id) => super::outbox::checked_message_id(id)?,
        None => Ulid::new().to_string(),
    };
    let queued = Queued {
        id,
        conversation_id,
        sender_id,
        content,
        reply_to_id,
        thread_id,
        sent_at: super::envelope_sent_at(),
        link_preview: outgoing
            .as_ref()
            .map(|o| crate::commands::link_preview::wire::to_stored(&o.preview)),
        origin: origin.map(super::MessageOrigin::to_json),
    };
    // Also before the first await: iOS gives the app background time to finish this send
    // before it is suspended (`notify::lock::suspend::enter`), so the user may leave the app
    // the moment they tap Send.
    let _sending = crate::notify::lock::suspend::send_started(Some(&queued.id));
    // Before the first await (#1636): the stamp above is this send's place in its
    // conversation, and no delivery may pass it until its row is written.
    let ticket = super::outbox::EnqueueTicket::begin(state, &queued);
    let enqueued = super::outbox::enqueue(
        state,
        &queued,
        attachments,
        outgoing.as_ref().and_then(|o| o.thumbnail.as_ref()),
    )
    .await;
    drop(ticket);
    Ok(match enqueued? {
        super::outbox::Enqueued::AlreadySent(message) => EnqueueOutcome::AlreadySent(message),
        super::outbox::Enqueued::Unsent => EnqueueOutcome::Unsent(queued.id),
    })
}

/// The plaintext a message is sealed as: text padded to a size bucket (#331)
/// with its thread (#825), link-preview (#1987) and origin (#1180) trailers.
/// An attachment envelope with no trailer stays unpadded, as it always has.
pub(super) fn frame_plaintext(
    content: &str,
    thread_id: Option<&str>,
    preview: Option<&crate::commands::link_preview::LinkPreview>,
    // The stored origin JSON; sent only when it is (still) a valid origin.
    origin: Option<&str>,
) -> Vec<u8> {
    let trailer = preview.map(crate::commands::link_preview::wire::encode);
    let origin = origin
        .and_then(|json| super::MessageOrigin::from_json(json.as_bytes()))
        .map(|o| o.to_json());
    if thread_id.is_none()
        && trailer.is_none()
        && origin.is_none()
        && super::edit_delete::is_attachment_content(content)
    {
        return content.as_bytes().to_vec();
    }
    super::framing::pad_with_trailers(
        content.as_bytes(),
        thread_id,
        trailer.as_deref(),
        origin.as_deref().map(str::as_bytes),
    )
}

/// Deliver one queued message (the outbox already holds the local row).
///
/// Runs under the message's outbox lock (`outbox::deliver`). Clears
/// `send_state` once the DS has the envelope; any error leaves it set, and the
/// caller marks it failed.
pub(super) async fn deliver_queued(
    queued: &Queued,
    sender_username: Option<String>,
    state: &Arc<AppState>,
) -> Result<Message> {
    let Queued {
        id,
        conversation_id,
        sender_id,
        content,
        reply_to_id,
        thread_id,
        sent_at,
        link_preview,
        origin,
    } = queued.clone();
    state.check_not_outdated()?;

    // Ingest-before-advance (#440): the interleaved catch-up, with the Welcome drain first when
    // one is pending, both before the seal; its one read also carries the membership version
    // the pre-seal check compares (#1874), the DM's members and their block state (#2160).
    // Not (or no longer) a member: no attempt will ever get further, so say so in a way the
    // outbox records as `rejected` rather than retrying (#1335).
    let sealing = catch_up_before_seal(state, &conversation_id, &sender_id, "send_message").await?;
    let SealContext { mls_group_id, meta } = sealing;
    let is_channel = meta.kind != pollis_api::directory::ConversationKind::Dm;
    let membership_version = meta.membership_version;

    // DM blocks silently drop the message: stored locally, never sent, so no signal reveals the
    // block. The one gate, before anything is sealed: the ratchet does not move and nothing posts.
    if !is_channel && dm_blocked(state, &sender_id, &meta).await? {
        // The outbox row stays as the local-only copy; settling it is the whole "delivery".
        let sent_at = super::outbox::settle(state, &id).await?;
        return Ok(Message {
            id,
            conversation_id,
            sender_id,
            content: Some(content),
            reply_to_id,
            thread_id,
            sent_at,
        });
    }

    // #1571: re-add a leafless device before sealing so it can read this. Best-effort.
    // Boxed: a reconcile is a large future, and inlining it into every send's
    // state machine overflowed a default (2 MiB) test-thread stack.
    // #1874: at once, whatever the interval, when an account or device has left
    // the roster since the last check.
    Box::pin(crate::commands::mls::backstop_before_seal(
        state,
        &mls_group_id,
        &sender_id,
        membership_version,
    ))
    .await;

    // The custom-emoji use rule (#848, #1808), before the first seal fixes the text.
    let content = apply_emoji_rule(state, &id, content).await?;

    // The link preview (#1987), re-checked against the text as it will be sent.
    let preview = link_preview
        .as_deref()
        .and_then(|json| crate::commands::link_preview::wire::from_stored(json, &content));
    let plaintext = frame_plaintext(&content, thread_id.as_deref(), preview.as_ref(), origin.as_deref());

    // #1079: serialize behind any committer on this device before sealing — see
    // `seal::seal_under_lock`; released before the post's own catch-up can want it.
    let (sealed, sent_at) = super::seal::with_sealing_lock(state, &mls_group_id, |conn, held| {
        let sealed =
            super::seal::seal_under_lock(conn, &mls_group_id, &conversation_id, &plaintext, held)?;

        // `sent_at` refreshes per attempt until the first seal, then stays fixed (the DS may hold it).
        // Never earlier than the stored stamp, and later rows stay behind it (#1636).
        let sent_at = if never_sealed_on(conn, &id)? {
            super::outbox::restamp_on(conn, &id, &conversation_id, &sent_at, chrono::Utc::now())?
        } else {
            sent_at
        };
        conn.execute(
            "UPDATE message SET ciphertext = ?1, sent_at = ?2 WHERE id = ?3",
            rusqlite::params![sealed.bytes, sent_at, id],
        )?;

        Ok((sealed, sent_at))
    })
    .await?;

    // Mentions (#843) resolve against this channel's roster only, before the post carries the push audience.
    // Parsed once (#2160): text that names nobody needs no roster, and the same parse decides
    // the audience and the direct mentions.
    let mentions = Mentions::parse(&content);
    // The owning group rides on the mention pings: a secret channel's MLS group is not it (#2555).
    let (owning_group, members, sender_is_admin): (String, Vec<(String, String)>, bool) =
        if is_channel && mentions.names_anyone() {
            channel_roster(state, &mls_group_id, &conversation_id, &sender_id).await?
        } else {
            (mls_group_id.clone(), Vec::new(), false)
        };
    // `@role` (#294): the role's members among the people who can see this channel. The group's
    // roles are read only when a token names no member.
    let tagged: Vec<String> = if is_channel && !mentions.tokens().is_empty() {
        let usernames: Vec<String> = members.iter().map(|(_, u)| u.to_lowercase()).collect();
        let tags = crate::commands::groups::roles_for_tokens(state, &sender_id, &owning_group, mentions.tokens(), &usernames).await;
        crate::commands::groups::role_mention_audience(mentions.tokens(), &tags, sender_is_admin, &members)
    } else {
        Vec::new()
    };
    let audience = if is_channel {
        with_tagged(mention_audience(is_channel, &mentions, &members), &tagged)
    } else {
        MentionAudience::Everyone
    };

    // Push fan-out is on the DS (#987, #1431); `direct` names who gets through a mute: the
    // members named by `@username` and those a `@role` reaches.
    let direct: Vec<String> = if is_channel {
        let mut direct = direct_mentions(&mentions, &members);
        for id in &tagged {
            if !direct.contains(id) {
                direct.push(id.clone());
            }
        }
        direct
    } else {
        Vec::new()
    };
    // #2429: a message from another platform (it carries an origin: imported history, or a
    // bridge's forward) never notifies. The DS cannot see the origin, so the send asks for no push;
    // receiving clients also skip it after decrypting, so an older sender cannot make it notify.
    let notifies = origin.is_none();
    let (push_to, push_mentions) = push_audience(is_channel, notifies, &direct);

    // Post via the DS; on an epoch-behind refusal (#1041) `post_resealing` re-seals and retries.
    // The deletion capability (#1086), computed once: re-seals keep the envelope id.
    // A send that outlived the app has no account key: it carries the hash stored with the row.
    let delete_token_hash = if super::delete_capability::has_delete_capability(state).await {
        super::delete_capability::envelope_delete_token_hash(state, &id).await
    } else {
        super::outbox::stored_delete_hash(state, &id).await
    };

    super::seal::post_resealing(
        state,
        super::seal::Target {
            mls_group_id: &mls_group_id,
            conversation_id: &conversation_id,
            user_id: &sender_id,
            plaintext: &plaintext,
            envelope_id: &id,
        },
        sealed,
        |sealed| pollis_api::messages::SendMessageBody {
            id: id.clone(),
            conversation_id: conversation_id.clone(),
            sender_id: Some(SEALED_SENDER_SENTINEL.to_string()),
            ciphertext: test_hooks::maybe_corrupt(sealed.wire()),
            reply_to_id: reply_to_id.clone(),
            // The send's own stamp, not the seal's (#1335): identical on every
            // attempt, so a replay and its retry agree.
            sent_at: sent_at.clone(),
            sealed: 1,
            generation: Some(sealed.generation),
            epoch: Some(sealed.epoch),
            push_to: push_to.clone(),
            push_mentions: push_mentions.clone(),
            delete_token_hash: delete_token_hash.clone(),
        },
        |conn, sealed| {
            conn.execute(
                "UPDATE message SET ciphertext = ?1 WHERE id = ?2",
                rusqlite::params![sealed.bytes, id],
            )?;
            Ok(())
        },
    )
    .await?;

    // Test-harness only: die after the DS took the envelope (#1335).
    if test_hooks::take(test_hooks::Crash::AfterPost) {
        return Err(test_hooks::simulated_crash());
    }
    // Delivered: the DS holds the envelope, so the outbox entry is done.
    // Everything below is best-effort signalling that never fails a send.
    super::outbox::settle(state, &id).await?;
    let now = sent_at;

    // Register attachment references (#690) so the DS refcounts objects. Best-effort.
    if super::edit_delete::is_attachment_content(&content) {
        let _ = super::edit_delete::register_attachment_refs(state, &id, &content).await;
    }
    // The preview's thumbnail is released with the message the same way (#1987).
    if let Some(image) = preview.as_ref().and_then(|p| p.image.as_ref()) {
        let _ = super::edit_delete::register_refs(state, &id, vec![super::edit_delete::preview_ref(image)]).await;
    }

    // The room wake-up and the inbox pings (#2141) never fail a send and nobody waits for them:
    // the UI gets its answer now, and they go on in the background, still finished before iOS
    // suspends the app (the guard is the one a send holds).
    let sending = crate::notify::lock::suspend::send_started(None);
    let signal_state = Arc::clone(state);
    // The one parse decides the `@all` ping too (#2160).
    let says_all = mentions.all;
    let signal = {
        let (mls_group_id, conversation_id, sender_id) =
            (mls_group_id.clone(), conversation_id.clone(), sender_id.clone());
        async move {
            let _sending = sending;
            let state = &signal_state;
            // Notify via LiveKit (non-fatal); the wake-up carries routing only, no sender.
            if is_channel {
                // One room per group; receivers filter by channel_id.
                if let Err(e) = crate::commands::livekit::publish_sent_message_to_room(
                    state,
                    &mls_group_id,
                    Some(&conversation_id),
                    None,
                ).await {
                    crate::diag!("[realtime] send_message: publish to group {mls_group_id}: {e}");
                }
            } else {
                // DM: publish to the shared DM room.
                if let Err(e) = crate::commands::livekit::publish_sent_message_to_room(
                    state,
                    &conversation_id,
                    None,
                    Some(&conversation_id),
                ).await {
                    crate::diag!("[realtime] send_message: publish to DM room {conversation_id}: {e}");
                }
            }

            // Inbox pings; fire-and-forget. None for a message from another platform (#2429).
            // A secret channel's mentions ping no inbox (#2555): an older build on it cannot show
            // the channel. They reach members through its room and the push.
            let secret = mls_group_id == conversation_id;
            if is_channel && notifies && !secret {
                // A member also named directly gets `user_mention`, which gets through a mute (#1431).
                if says_all {
                    let payload = serde_json::json!({
                        "type": "all_mention",
                        "group_id": owning_group,
                        "channel_id": conversation_id,
                        "sender_id": sender_id,
                        "sender_username": sender_username,
                    });
                    let named = serde_json::json!({
                        "type": "user_mention",
                        "group_id": owning_group,
                        "channel_id": conversation_id,
                        "sender_id": sender_id,
                        "sender_username": sender_username,
                    });
                    for (uid, _) in &members {
                        let ping = if direct.contains(uid) { &named } else { &payload };
                        if let Err(e) =
                            crate::commands::livekit::publish_to_user_inbox(state, uid, ping.clone())
                                .await
                        {
                            crate::diag!("[realtime] send_message: @all inbox publish to {uid}: {e}");
                        }
                    }
                } else if let MentionAudience::Only(ref ids) = audience {
                    let payload = serde_json::json!({
                        "type": "user_mention",
                        "group_id": owning_group,
                        "channel_id": conversation_id,
                        "sender_id": sender_id,
                        "sender_username": sender_username,
                    });
                    for uid in ids {
                        if let Err(e) =
                            crate::commands::livekit::publish_to_user_inbox(state, uid, payload.clone())
                                .await
                        {
                            crate::diag!("[realtime] send_message: @mention inbox publish to {uid}: {e}");
                        }
                    }
                }
            }
        }
    };
    state.spawn_background(signal);

    Ok(Message {
        id,
        conversation_id,
        sender_id,
        content: Some(content),
        reply_to_id,
        thread_id,
        sent_at: now,
    })
}

/// Who a channel's mentions resolve against, `(user_id, username)`, the sender left out: the
/// group's members for a public channel; for a secret channel (#2555, its own MLS group, so
/// `mls_group_id == conversation_id`) only its own members, so `@everyone` and `@name` never
/// reach, nor reveal the channel to, anyone outside it.
async fn channel_roster(
    state: &Arc<AppState>,
    mls_group_id: &str,
    conversation_id: &str,
    sender_id: &str,
) -> Result<(String, Vec<(String, String)>, bool)> {
    let secret_members = if mls_group_id == conversation_id {
        crate::commands::groups::secret_channel_member_ids(state, conversation_id, sender_id).await?
    } else {
        None
    };
    // A channel id resolves to its owning group, whose roster carries the usernames.
    let group = crate::commands::ds_reads::group(state, conversation_id, sender_id, false).await?;
    // Whether the sender may mention a role only admins may (#294).
    let sender_is_admin = group.members.iter().any(|m| m.user_id == sender_id && m.role == "admin");
    let members = group
        .members
        .into_iter()
        .filter(|m| m.user_id != sender_id)
        .filter(|m| secret_members.as_ref().is_none_or(|ids| ids.contains(&m.user_id)))
        // A member with no `users` row still counts for `@all`.
        .map(|m| (m.user_id, m.username.unwrap_or_default()))
        .collect();
    Ok((group.group_id, members, sender_is_admin))
}

/// The DS push fields for a send: `(push_to, push_mentions)`. `push_to: Some([])` pushes every
/// other member (a channel's muters skipped unless named in `push_mentions`); `None` asks for no
/// push at all, which is what a message carrying an origin sends (#2429).
fn push_audience(is_channel: bool, notifies: bool, direct: &[String]) -> (Option<Vec<String>>, Option<Vec<String>>) {
    if !notifies {
        return (None, None);
    }
    let push_mentions = if is_channel { Some(direct.to_vec()) } else { None };
    (Some(Vec::new()), push_mentions)
}

/// Where a seal stands once its catch-up is done (#2160).
pub(super) struct SealContext {
    /// The MLS group the seal goes to: a channel's group, a DM's own id.
    pub mls_group_id: String,
    /// The conversation as a read made for this seal saw it: authorized, its kind, the
    /// membership version (#1874), a DM's members and block state.
    pub meta: super::ConversationMeta,
}

/// The one catch-up a send, an edit or a delete makes before it seals (#2160), the same for all
/// three: the group from the memo every catch-up read fills (or one read that resolves it), then
/// the group's interleaved catch-up, which drains Welcomes first when one is pending (#440,
/// #371) and hands back what its own read said about the conversation. When this caller's
/// request was answered by a pass someone else ran, it reads the metadata itself, as every seal
/// did before. Not a member: [`outbox::not_a_member`](super::outbox::not_a_member).
pub(super) async fn catch_up_before_seal(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
    what: &str,
) -> Result<SealContext> {
    let known = state
        .mls_group_memo
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(conversation_id)
        .cloned();
    let (mls_group_id, resolved) = match known {
        Some(group) => (group, None),
        None => {
            let resp = crate::commands::ds_reads::catch_up_for_seal(state, conversation_id).await?;
            if !resp.authorized {
                return Err(super::outbox::not_a_member());
            }
            (resp.mls_group_id.clone(), Some(super::ConversationMeta::of(&resp)))
        }
    };
    let from_pass = match super::catch_up_mls_group_before_seal(state, &mls_group_id, user_id).await {
        Ok(meta) => meta,
        Err(e) => {
            crate::diag!("[messages] {what}: catch_up_mls_group for {mls_group_id}: {e}");
            None
        }
    };
    let meta = match from_pass.or(resolved) {
        Some(meta) => meta,
        None => super::ConversationMeta::of(
            &crate::commands::ds_reads::catch_up_for_seal(state, conversation_id).await?,
        ),
    };
    if !meta.authorized {
        return Err(super::outbox::not_a_member());
    }
    Ok(SealContext { mls_group_id, meta })
}

/// Whether `sender_id` and another member of this DM block each other, either way: the read's
/// own answer, or (a DS that predates it) one block check over the members it listed.
async fn dm_blocked(
    state: &Arc<AppState>,
    sender_id: &str,
    meta: &super::ConversationMeta,
) -> Result<bool> {
    if let Some(blocked) = meta.blocked {
        return Ok(blocked);
    }
    let peers: Vec<String> = meta
        .dm
        .as_ref()
        .map(|dm| {
            dm.members
                .iter()
                .map(|m| m.user_id.clone())
                .filter(|id| id != sender_id)
                .collect()
        })
        .unwrap_or_default();
    crate::commands::blocks::any_blocked_either_way(state, sender_id, &peers).await
}

/// Whether the stored row has never been sealed — until then nothing of it can have
/// left the device, so its text and stamp may still change.
fn never_sealed_on(conn: &rusqlite::Connection, id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT length(ciphertext) = 0 FROM message WHERE id = ?1",
        rusqlite::params![id],
        |row| row.get(0),
    )?)
}

/// Apply the custom-emoji use rule (#848) to a queued message's text, and store the
/// result as the row's text, so the sender's copy matches what recipients get.
///
/// Only until the first seal: once the row has a ciphertext the DS may already hold that
/// envelope, so its text is fixed and every later attempt (Retry, the drain, a re-seal)
/// sends exactly what was stored. Before then a re-run is harmless: nothing has left the
/// device. Runs under the message's outbox lock, so no other attempt races it.
async fn apply_emoji_rule(state: &Arc<AppState>, id: &str, content: String) -> Result<String> {
    if crate::commands::emoji::parse_emoji_tokens(&content).is_empty() {
        return Ok(content);
    }
    let never_sealed = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        never_sealed_on(db.conn(), id)?
    };
    if !never_sealed {
        return Ok(content);
    }
    let ruled = crate::commands::emoji::enforce_use_rule(&content, state).await;
    if ruled != content {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        db.conn().execute(
            "UPDATE message SET content = ?1 WHERE id = ?2 AND length(ciphertext) = 0",
            rusqlite::params![ruled, id],
        )?;
    }
    Ok(ruled)
}

/// True when `content` contains an `@all` mention as a standalone token —
/// i.e. whitespace-delimited and ignoring trailing punctuation, so "@all" and
/// "@all," match but "@allison" and "email@allcorp" do not. Case-insensitive. Read through the
/// formatting parser (#2142), as clients draw it: `**@all**` counts, `@all` in a code block not.
fn mentions_all(content: &str) -> bool {
    crate::message_format::scan_text(content).split_whitespace().any(|w| {
        w.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '@')
            .eq_ignore_ascii_case("@all")
    })
}

/// The mention rule lives in pollis-app-manifest (#2006), shared with the
/// bot runtime's `on-mention` routing.
use pollis_app_manifest::mention_tokens;

/// What a message's text says about mentions (#843, #2160), parsed once: whether it says
/// `@all`, and the `@username` tokens, as clients draw them (inside formatting yes, inside a
/// code block no, #2142). It decides whether the roster is read at all, the wake-up audience
/// and the direct mentions, so the three can never disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mentions {
    all: bool,
    tokens: Vec<String>,
}

impl Mentions {
    pub(crate) fn parse(content: &str) -> Self {
        Self {
            all: mentions_all(content),
            tokens: mention_tokens(&crate::message_format::scan_text(content)),
        }
    }

    pub(crate) fn says_all(&self) -> bool {
        self.all
    }

    /// The `@name` tokens, lower case: usernames and role names alike (#294).
    pub(crate) fn tokens(&self) -> &[String] {
        &self.tokens
    }

    /// Whether it names anyone, so the roster is needed: exactly when the audience can be
    /// other than [`MentionAudience::Nobody`] or a direct mention can exist.
    pub(crate) fn names_anyone(&self) -> bool {
        self.all || !self.tokens.is_empty()
    }
}

/// Who should be woken for a message — i.e. who gets an inbox ping and a
/// background push, over and above the unread badge every recipient gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MentionAudience {
    /// Everyone in the conversation except the sender. A DM (always personal)
    /// or a channel `@all`.
    Everyone,
    /// Only these user ids — a channel message naming members by `@username`.
    Only(Vec<String>),
    /// Nobody — ordinary channel chatter. The accompanying `new_message`
    /// event still bumps the unread badge.
    Nobody,
}

/// Decide the wake-up audience for a message.
///
/// `members` is every other member of the conversation, so an `@name` never reaches outside the room.
pub(crate) fn mention_audience(
    is_channel: bool,
    mentions: &Mentions,
    members: &[(String, String)],
) -> MentionAudience {
    // A DM is personal by construction — every message notifies.
    if !is_channel {
        return MentionAudience::Everyone;
    }
    if mentions.all {
        return MentionAudience::Everyone;
    }
    let ids = direct_mentions(mentions, members);
    if ids.is_empty() {
        MentionAudience::Nobody
    } else {
        MentionAudience::Only(ids)
    }
}

/// `audience` widened by the members a `@role` reaches (#294): they are woken as if named.
pub(crate) fn with_tagged(audience: MentionAudience, tagged: &[String]) -> MentionAudience {
    if tagged.is_empty() {
        return audience;
    }
    match audience {
        MentionAudience::Everyone => MentionAudience::Everyone,
        MentionAudience::Nobody => MentionAudience::Only(tagged.to_vec()),
        MentionAudience::Only(mut ids) => {
            for id in tagged {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            MentionAudience::Only(ids)
        }
    }
}

/// The members `content` names directly by `@username`, whether or not it also
/// says `@all` — the ones a channel mute does not silence (#1431).
pub(crate) fn direct_mentions(mentions: &Mentions, members: &[(String, String)]) -> Vec<String> {
    let tokens = &mentions.tokens;
    let mut ids: Vec<String> = Vec::new();
    if tokens.is_empty() {
        return ids;
    }
    for (user_id, username) in members {
        let uname = username.to_lowercase();
        if !uname.is_empty() && tokens.contains(&uname) && !ids.contains(user_id) {
            ids.push(user_id.clone());
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2429: a message from another platform asks for no push at all; an ordinary one keeps
    /// today's audience (everyone, the directly named through a mute in a channel).
    #[test]
    fn a_message_from_another_platform_asks_for_no_push() {
        let named = vec!["u_bob".to_string()];
        assert_eq!(push_audience(true, false, &named), (None, None));
        assert_eq!(push_audience(false, false, &[]), (None, None));
        assert_eq!(push_audience(true, true, &named), (Some(Vec::new()), Some(named.clone())));
        assert_eq!(push_audience(false, true, &[]), (Some(Vec::new()), None));
    }

    fn members() -> Vec<(String, String)> {
        vec![
            ("u_dana".to_string(), "dana".to_string()),
            ("u_bob".to_string(), "Bob".to_string()),
            ("u_ann".to_string(), "ann_marie".to_string()),
        ]
    }

    // The invariant #843 exists to establish: naming someone in a CHANNEL
    // wakes them, even though the same channel's ordinary chatter does not.
    #[test]
    fn per_user_mention_in_channel_targets_only_the_named_member() {
        assert_eq!(
            mention_audience(true, &Mentions::parse("can you look at this @dana"), &members()),
            MentionAudience::Only(vec!["u_dana".to_string()])
        );
    }

    // The other half of the same invariant: a plain channel message wakes
    // nobody. Regressing this turns every channel into a notification storm.
    #[test]
    fn plain_channel_message_wakes_nobody() {
        assert_eq!(
            mention_audience(true, &Mentions::parse("shipping the build now"), &members()),
            MentionAudience::Nobody
        );
    }

    #[test]
    fn mention_matching_is_case_insensitive_and_dedupes() {
        assert_eq!(
            mention_audience(true, &Mentions::parse("@BOB @bob ping"), &members()),
            MentionAudience::Only(vec!["u_bob".to_string()])
        );
    }

    #[test]
    fn multiple_mentions_preserve_member_order() {
        assert_eq!(
            mention_audience(true, &Mentions::parse("@bob and @dana"), &members()),
            MentionAudience::Only(vec!["u_dana".to_string(), "u_bob".to_string()])
        );
    }

    // #2142: a mention wakes exactly where clients draw one — inside formatting, never in code.
    #[test]
    fn mentions_follow_the_formatting_parser() {
        assert_eq!(
            mention_audience(true, &Mentions::parse("hi**@dana**!"), &members()),
            MentionAudience::Only(vec!["u_dana".to_string()])
        );
        assert_eq!(
            mention_audience(true, &Mentions::parse("```\n@dana @all\n```"), &members()),
            MentionAudience::Nobody
        );
        assert_eq!(mention_audience(true, &Mentions::parse("~~@all~~ ok"), &members()), MentionAudience::Everyone);
    }

    // Trailing sentence punctuation must not swallow the mention.
    #[test]
    fn trailing_punctuation_is_trimmed() {
        assert_eq!(
            mention_audience(true, &Mentions::parse("thanks @dana."), &members()),
            MentionAudience::Only(vec!["u_dana".to_string()])
        );
        assert_eq!(
            mention_audience(true, &Mentions::parse("hey @ann_marie, look"), &members()),
            MentionAudience::Only(vec!["u_ann".to_string()])
        );
    }

    // An `@name` nobody in this conversation answers to resolves to nothing.
    // This is the no-leak property: mentions never reach outside the room.
    #[test]
    fn a_tag_mention_widens_the_audience_without_duplicates() {
        let tagged = vec!["u_bob".to_string(), "u_ann".to_string()];
        assert_eq!(with_tagged(MentionAudience::Nobody, &tagged), MentionAudience::Only(tagged.clone()));
        assert_eq!(
            with_tagged(MentionAudience::Only(vec!["u_bob".into()]), &tagged),
            MentionAudience::Only(vec!["u_bob".into(), "u_ann".into()])
        );
        assert_eq!(with_tagged(MentionAudience::Everyone, &tagged), MentionAudience::Everyone);
        assert_eq!(with_tagged(MentionAudience::Nobody, &[]), MentionAudience::Nobody);
        // A role's name is a token like any `@name`.
        assert_eq!(Mentions::parse("ping @raid-team now").tokens(), ["raid-team".to_string()]);
    }

    #[test]
    fn unknown_and_embedded_mentions_resolve_to_nobody() {
        assert_eq!(
            mention_audience(true, &Mentions::parse("@carol are you there"), &members()),
            MentionAudience::Nobody
        );
        assert_eq!(
            mention_audience(true, &Mentions::parse("mail me at bob@dana.com"), &members()),
            MentionAudience::Nobody
        );
    }

    // `@all` keeps its existing everyone-fanout, and never reads as a username.
    #[test]
    fn all_mention_still_means_everyone() {
        assert_eq!(
            mention_audience(true, &Mentions::parse("@all standup in 5"), &members()),
            MentionAudience::Everyone
        );
        assert_eq!(mention_tokens("@all standup"), Vec::<String>::new());
    }

    // A DM notifies its recipient whether or not anyone is named.
    #[test]
    fn dm_always_notifies_everyone() {
        assert_eq!(
            mention_audience(false, &Mentions::parse("hey"), &members()),
            MentionAudience::Everyone
        );
        assert_eq!(
            mention_audience(false, &Mentions::parse("hey @dana"), &members()),
            MentionAudience::Everyone
        );
    }

    #[test]
    fn mention_tokens_ignores_bare_at_and_embedded_at() {
        assert_eq!(mention_tokens("@ hello"), Vec::<String>::new());
        assert_eq!(mention_tokens("user@example.com"), Vec::<String>::new());
        assert_eq!(mention_tokens("hi @dana"), vec!["dana".to_string()]);
    }

    /// #2160: the one parse reads the roster exactly when the roster can change the answer: text
    /// that names nobody gets `Nobody` and no direct mentions whatever the roster is.
    #[test]
    fn the_roster_is_read_exactly_when_it_can_matter() {
        let texts = [
            "plain chatter", "@all standup", "hey @dana", "mail bob@dana.com", "```\n@dana\n```",
            "@ hello", "~~@all~~", "thanks @carol", "@ALL", "a@b c@d",
        ];
        for text in texts {
            let mentions = Mentions::parse(text);
            if !mentions.names_anyone() {
                assert_eq!(mention_audience(true, &mentions, &members()), MentionAudience::Nobody, "{text}");
                assert!(direct_mentions(&mentions, &members()).is_empty(), "{text}");
                assert_eq!(mention_audience(true, &mentions, &[]), MentionAudience::Nobody, "{text}");
            }
        }
        assert!(Mentions::parse("@all").names_anyone());
        assert!(Mentions::parse("hey @carol").names_anyone(), "a name not on the roster still needs the roster to say so");
        assert!(!Mentions::parse("mail bob@dana.com").names_anyone());
    }

    // #1431: the list that gets through a mute. A name inside an `@all` still
    // counts — being named is what matters — and `@all` itself names nobody.
    #[test]
    fn direct_mentions_survive_an_all_mention() {
        assert_eq!(
            direct_mentions(&Mentions::parse("@all and especially @Dana"), &members()),
            vec!["u_dana".to_string()]
        );
        assert_eq!(direct_mentions(&Mentions::parse("@all standup"), &members()), Vec::<String>::new());
        assert_eq!(direct_mentions(&Mentions::parse("plain chatter"), &members()), Vec::<String>::new());
        assert_eq!(direct_mentions(&Mentions::parse("@carol not here"), &members()), Vec::<String>::new());
    }
}

/// Test-only hooks (crashes, corruption); compiled out without `test-harness`.
pub mod test_hooks {
    /// The batched ingest's faults (#2174).
    #[cfg(feature = "test-harness")]
    pub use super::super::ingest::epoch_store::faults::{
        clear_ingest_faults, end_ingest_transaction, end_ingest_transaction_at, ingest_faults_left,
        set_ingest_chunk, TxnEnd,
    };
    #[cfg(feature = "test-harness")]
    pub use super::super::ingest::epoch_store::RunSite;

    /// Where a simulated process death cuts a send short (#1335).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Crash {
        /// The outbox row is written; nothing has touched the network.
        AfterEnqueue,
        /// The DS holds the envelope; this device has not recorded that.
        AfterPost,
        /// The envelope is sealed (the sender's ratchet has moved on) and
        /// nothing has been posted (#1524).
        AfterSeal,
        /// A receiving device opened an envelope (#1524) but has not written the row; unwinds.
        AfterDecrypt,
        /// An edit is stored in the edit outbox; nothing has touched the network (#1555).
        EditAfterEnqueue,
        /// The DS holds the edit envelope; this device has not recorded that
        /// (#1555).
        EditAfterPost,
        /// History transfer source (#1735): the sealed chunk is stored locally
        /// and `next_index` advanced; nothing uploaded.
        TransferSourceAfterStore,
        /// History transfer source: the DS holds the chunk; this device has not
        /// heard back.
        TransferSourceAfterPut,
        /// History transfer receiver: the chunk opened and validated; its import
        /// transaction has not committed (it rolls back).
        TransferReceiverAfterOpen,
        /// History transfer receiver: the import committed; the DS has no ack.
        TransferReceiverAfterCommit,
    }

    #[cfg(feature = "test-harness")]
    static NEXT_CRASH: std::sync::Mutex<Option<Crash>> = std::sync::Mutex::new(None);

    /// Make the next send in this process "die" at `at`. One-shot.
    #[cfg(feature = "test-harness")]
    pub fn crash_next_send(at: Crash) {
        *NEXT_CRASH.lock().expect("NEXT_CRASH poisoned") = Some(at);
    }

    /// Disarm any crash armed and never reached, so it cannot cut short an
    /// operation it was not meant for.
    #[cfg(feature = "test-harness")]
    pub fn disarm_crash() {
        *NEXT_CRASH.lock().expect("NEXT_CRASH poisoned") = None;
    }

    /// Consume an armed crash at `at`. Always `false` outside the harness.
    pub(crate) fn take(at: Crash) -> bool {
        #[cfg(feature = "test-harness")]
        {
            let mut armed = NEXT_CRASH.lock().expect("NEXT_CRASH poisoned");
            if *armed == Some(at) {
                *armed = None;
                return true;
            }
        }
        let _ = at;
        false
    }

    #[cfg(feature = "test-harness")]
    static ATTEMPTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Delivery attempts this process has run (#1335) — how a test tells one
    /// drain from two.
    #[cfg(feature = "test-harness")]
    pub fn delivery_attempts() -> usize {
        ATTEMPTS.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(feature = "test-harness")]
    pub(crate) fn count_attempt() {
        ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(feature = "test-harness")]
    static LINK_FAILURES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Make the next `n` delivery attempts fail as a dropped link would (#2055), before
    /// anything is sealed or posted.
    #[cfg(feature = "test-harness")]
    pub fn fail_next_deliveries(n: usize) {
        LINK_FAILURES.store(n, std::sync::atomic::Ordering::SeqCst);
    }

    /// Link failures armed and not yet consumed.
    #[cfg(feature = "test-harness")]
    pub fn pending_link_failures() -> usize {
        LINK_FAILURES.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Consume one armed link failure. Always `None` outside the harness.
    pub(crate) fn take_link_failure() -> Option<crate::error::Error> {
        #[cfg(feature = "test-harness")]
        {
            use std::sync::atomic::Ordering;
            if LINK_FAILURES
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Some(crate::error::Error::Other(anyhow::anyhow!(
                    "ds_post /v1/messages/send: error sending request (test harness)"
                )));
            }
        }
        None
    }

    #[cfg(feature = "test-harness")]
    static RETRY_DELAYS: std::sync::Mutex<Option<Vec<std::time::Duration>>> =
        std::sync::Mutex::new(None);

    /// Replace the outbox's in-place retry delays (#2055); `None` restores them.
    #[cfg(feature = "test-harness")]
    pub fn set_retry_delays(delays: Option<Vec<std::time::Duration>>) {
        *RETRY_DELAYS.lock().unwrap_or_else(|p| p.into_inner()) = delays;
    }

    /// The harness's retry delays, if a test set them.
    pub(crate) fn retry_delays() -> Option<Vec<std::time::Duration>> {
        #[cfg(feature = "test-harness")]
        {
            return RETRY_DELAYS.lock().unwrap_or_else(|p| p.into_inner()).clone();
        }
        #[allow(unreachable_code)]
        None
    }

    #[cfg(feature = "test-harness")]
    static KNOWN_OFFLINE: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

    /// Answer the outbox's "is this device offline?" (#2055) instead of the OS; `None` asks the OS.
    #[cfg(feature = "test-harness")]
    pub fn set_known_offline(offline: Option<bool>) {
        *KNOWN_OFFLINE.lock().unwrap_or_else(|p| p.into_inner()) = offline;
    }

    pub(crate) fn known_offline() -> Option<bool> {
        #[cfg(feature = "test-harness")]
        {
            return *KNOWN_OFFLINE.lock().unwrap_or_else(|p| p.into_inner());
        }
        #[allow(unreachable_code)]
        None
    }

    #[cfg(feature = "test-harness")]
    static STATES_WRITTEN: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

    /// Every `send_state` the outbox wrote for `id`, in order (#2055): what the UI could have read.
    #[cfg(feature = "test-harness")]
    pub fn states_written(id: &str) -> Vec<String> {
        STATES_WRITTEN
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|(m, _)| m == id)
            .map(|(_, s)| s.clone())
            .collect()
    }

    pub(crate) fn note_state_written(id: &str, send_state: &str) {
        #[cfg(feature = "test-harness")]
        STATES_WRITTEN
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((id.to_string(), send_state.to_string()));
        let _ = (id, send_state);
    }

    const SIMULATED_CRASH: &str = "simulated process death (test harness)";

    pub(crate) fn simulated_crash() -> crate::error::Error {
        crate::error::Error::Other(anyhow::anyhow!(SIMULATED_CRASH))
    }

    /// The stand-in for a death where there is no error to return: unwind, so
    /// nothing after this point runs and every open savepoint rolls back.
    pub(crate) fn die() -> ! {
        panic!("{SIMULATED_CRASH}")
    }

    /// A dead process marks nothing failed, so neither may its stand-in.
    pub(crate) fn is_simulated_crash(e: &crate::error::Error) -> bool {
        e.to_string().contains(SIMULATED_CRASH)
    }

    #[cfg(feature = "test-harness")]
    static FAIL_EMOJI_LOOKUP: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    /// Make the next usable-emoji lookup a send or edit runs fail (#1808). One-shot.
    #[cfg(feature = "test-harness")]
    pub fn fail_next_emoji_lookup() {
        FAIL_EMOJI_LOOKUP.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Consume an armed lookup failure. Always `false` outside the harness.
    pub(crate) fn take_emoji_lookup_failure() -> bool {
        #[cfg(feature = "test-harness")]
        {
            if FAIL_EMOJI_LOOKUP.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return true;
            }
        }
        false
    }

    #[cfg(feature = "test-harness")]
    static CORRUPT_NEXT_SEND: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    /// Corrupt the ciphertext of the next message this process sends. One-shot.
    #[cfg(feature = "test-harness")]
    pub fn corrupt_next_send() {
        CORRUPT_NEXT_SEND.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Flip the low bit of the envelope's last byte — inside the AEAD tag, so the
    /// MLS header (group, epoch) still parses and the DS still accepts it, but no
    /// recipient can open it.
    pub(super) fn maybe_corrupt(wire: String) -> String {
        #[cfg(feature = "test-harness")]
        {
            if CORRUPT_NEXT_SEND.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let split = wire.len() - 2;
                if let Ok(last) = u8::from_str_radix(&wire[split..], 16) {
                    return format!("{}{:02x}", &wire[..split], last ^ 0x01);
                }
            }
        }
        wire
    }
}
