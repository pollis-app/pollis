//! A moved group's Discord pins (#1180): a message pinned on Discord ends up pinned in Pollis.
//!
//! The relay cannot pin in Pollis: a pin is a snapshot sealed under the conversation's pin key,
//! which only members hold. So it writes each pin or unpin as a signed, sealed record, which the
//! DS keeps apart from the record stream (the newest per message, until applied). The catch-up
//! read says when this member should apply some (`IngestHead::pins`: an admin for the group's
//! public channels, a member for a secret channel's); the device opens each, as it opens any
//! record, and pins or unpins through `/v1/pins/*` naming it. The DS changes the pin only while
//! that record is still unapplied, in the same transaction, so the first device to get there
//! applies it and a later one (or a later joiner) never pins again what a member unpinned since.
//!
//! A pin whose message this device does not hold yet stays owed; the device tries again at a
//! later catch-up, with a backoff while none applies.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;

use pollis_api::ingest::{IngestKind, IngestPinsBody, IngestPinsResponse, IngestRecordWire};

use super::ingest::{self, Opened};
use super::keys;
use crate::error::{Error, Result};
use crate::state::AppState;

/// What a pin record holds.
#[derive(Debug, Deserialize)]
pub(crate) struct PinBody {
    pub v: u8,
    pub pinned: bool,
}

/// Per group: when to try owed pins again, and how many passes in a row applied none. The wait
/// is a kept record's ([`ingest::next_try_ms`]: 30 s, doubling, at most 6 h).
static BACKOFF: LazyLock<Mutex<HashMap<String, (i64, i64)>>> = LazyLock::new(Default::default);

fn due(group_id: &str, now: i64) -> bool {
    let map = BACKOFF.lock().unwrap_or_else(|p| p.into_inner());
    map.get(group_id).is_none_or(|(at, _)| now >= *at)
}

/// After a pass: none left owed clears the backoff; some left owed with none applied waits longer.
fn note_pass(group_id: &str, now: i64, applied: usize, left: usize) {
    let mut map = BACKOFF.lock().unwrap_or_else(|p| p.into_inner());
    if left == 0 || applied > 0 {
        if left == 0 {
            map.remove(group_id);
        } else {
            map.insert(group_id.to_string(), (now, -1));
        }
        return;
    }
    let tries = map.get(group_id).map(|(_, t)| t + 1).unwrap_or(0);
    map.insert(group_id.to_string(), (ingest::next_try_ms(now, tries), tries));
}

/// What applying one opened pin record asks of the DS: pin or unpin `target` in `conversation`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PinStep {
    pub record_id: String,
    pub conversation_id: String,
    pub target_id: String,
    pub pinned: bool,
}

/// The step an opened pin record asks for, or `None` for one that is not a pin of a message.
pub(crate) fn step_of(rec: &IngestRecordWire, plain: &[u8]) -> Option<PinStep> {
    if rec.kind != IngestKind::Pin {
        return None;
    }
    let body: PinBody = serde_json::from_slice(plain).ok()?;
    if body.v != 1 {
        return None;
    }
    Some(PinStep {
        record_id: rec.id.clone(),
        conversation_id: rec.conversation_id.clone(),
        target_id: rec.target_id.clone()?,
        pinned: body.pinned,
    })
}

/// Apply the group's owed Discord pins, when the catch-up said there are some for this member.
pub(crate) async fn apply_if_owed(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    if !due(group_id, ingest::now_ms()) {
        return;
    }
    match apply(state, group_id, user_id).await {
        Ok((applied, left)) => note_pass(group_id, ingest::now_ms(), applied, left),
        Err(e) => {
            crate::diag!("[discord_move] {group_id}: pins not applied: {e}");
            note_pass(group_id, ingest::now_ms(), 0, 1);
        }
    }
}

/// One pass: read the owed pins, open each and pin or unpin. Returns how many applied (or were
/// found already applied by another device) and how many stay owed.
pub async fn apply(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<(usize, usize)> {
    let body = IngestPinsBody { group_id: group_id.to_string(), user_id: Some(user_id.to_string()) };
    let resp: IngestPinsResponse = crate::commands::mls::ds_post_json(state, &body).await?;
    if resp.pins.is_empty() {
        return Ok((0, 0));
    }
    let (_, reset) = super::with_db(state, |conn| ingest::cursor(conn, group_id)).await?;
    // Read the records first (the pull did): a pin of the run before an Undo is not this one's.
    if resp.reset != reset {
        return Ok((0, resp.pins.len()));
    }
    let prod = state.config.ds_is_prod();
    let ring = keys::ring_caught_up(state, group_id, user_id).await?;
    let channel = ingest::channel_keys_for(state, user_id, resp.pins.iter()).await;
    let (mut applied, mut left) = (0, 0);
    for rec in &resp.pins {
        let step = match ingest::try_open(group_id, rec, ring.as_ref(), &channel, reset, prod) {
            Opened::Plain(plain) => step_of(rec, &plain),
            Opened::Forged => {
                crate::diag!("[discord_move] {group_id}: a pin that is not the relay's was ignored");
                None
            }
            Opened::Unopened => {
                left += 1;
                continue;
            }
        };
        let Some(step) = step else {
            continue;
        };
        let done = if step.pinned {
            crate::commands::pinned_messages::pin_message_for(
                step.conversation_id.clone(),
                step.target_id.clone(),
                user_id.to_string(),
                Some(step.record_id.clone()),
                state,
            )
            .await
        } else {
            crate::commands::pinned_messages::unpin_message_for(
                step.conversation_id.clone(),
                step.target_id.clone(),
                user_id.to_string(),
                Some(step.record_id.clone()),
                state,
            )
            .await
        };
        match done {
            Ok(()) => applied += 1,
            // Its message is not on this device yet (or no pin key here yet): later.
            Err(Error::UserDetail(crate::error::UserError::PinUnavailable, _)) => left += 1,
            Err(e) => {
                crate::diag!("[discord_move] {group_id}: pin {} not applied: {e}", step.record_id);
                left += 1;
            }
        }
    }
    Ok((applied, left))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(kind: IngestKind, target: Option<&str>) -> IngestRecordWire {
        IngestRecordWire {
            id: "p1".into(),
            conversation_id: "c1".into(),
            seq: 0,
            kind,
            target_id: target.map(str::to_string),
            key_id: 1,
            ciphertext: String::new(),
            quiet: true,
            sent_at_ms: 5,
            sig: None,
            sig_kid: None,
            channel_key: false,
        }
    }

    #[test]
    fn a_pin_record_asks_to_pin_or_unpin_its_message() {
        let pin = step_of(&rec(IngestKind::Pin, Some("m1")), br#"{"v":1,"discord_message_id":"9","pinned":true}"#);
        assert_eq!(
            pin,
            Some(PinStep { record_id: "p1".into(), conversation_id: "c1".into(), target_id: "m1".into(), pinned: true })
        );
        let unpin = step_of(&rec(IngestKind::Pin, Some("m1")), br#"{"v":1,"discord_message_id":"9","pinned":false}"#);
        assert!(unpin.is_some_and(|s| !s.pinned));
        // Not a pin, an unknown version, no target, or no body: nothing to do.
        assert!(step_of(&rec(IngestKind::Edit, Some("m1")), br#"{"v":1,"pinned":true}"#).is_none());
        assert!(step_of(&rec(IngestKind::Pin, Some("m1")), br#"{"v":2,"pinned":true}"#).is_none());
        assert!(step_of(&rec(IngestKind::Pin, None), br#"{"v":1,"pinned":true}"#).is_none());
        assert!(step_of(&rec(IngestKind::Pin, Some("m1")), b"garbage").is_none());
    }

    #[test]
    fn owed_pins_back_off_while_none_applies_and_reset_when_one_does() {
        const FIRST: i64 = 30_000;
        let g = "backoff-group";
        assert!(due(g, 0));
        note_pass(g, 0, 0, 1);
        assert!(!due(g, FIRST - 1));
        assert!(due(g, FIRST));
        note_pass(g, FIRST, 0, 1);
        assert!(!due(g, FIRST * 3 - 1), "the wait doubles");
        assert!(due(g, FIRST * 3));
        // One applied: the next catch-up tries again at once, and a later miss waits 30 s again.
        note_pass(g, FIRST * 3, 1, 1);
        assert!(due(g, FIRST * 3));
        note_pass(g, FIRST * 3, 0, 1);
        assert!(!due(g, FIRST * 4 - 1) && due(g, FIRST * 4));
        note_pass(g, FIRST * 4, 0, 0);
        assert!(due(g, 0));
    }
}
