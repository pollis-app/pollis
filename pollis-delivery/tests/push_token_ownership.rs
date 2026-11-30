//! #1090: a push token belongs to the install that registered it; #2219: proven by the
//! install secret, since a device id is per account.

use pollis_api::devices::PushTokenBody;
use pollis_delivery::devices::{
    apply_register_push_token, is_expo_push_token, PUSH_TOKENS_PER_USER,
};
use pollis_delivery::writes::WriteOutcome;

mod common;

const VICTIM: &str = "victim-1";
const MALLORY: &str = "mallory-1";
const TOKEN: &str = "ExponentPushToken[abc123def456]";

async fn fresh() -> common::TempDb {
    let db = common::TempDb::open("db.db").await;
    let conn = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&conn).await.expect("schema");
    conn.execute_batch(
        "INSERT INTO users (id, email, username) VALUES ('victim-1','v@x','victim');\
         INSERT INTO users (id, email, username) VALUES ('mallory-1','m@x','mallory');",
    )
    .await
    .expect("seed");
    db
}

fn body(token: &str) -> PushTokenBody {
    PushTokenBody {
        token: token.to_string(),
        platform: "ios".to_string(),
        updated_at: "2026-01-01T00:00:00.000000000+00:00".to_string(),
        user_id: None,
        caps: Vec::new(),
        install_secret: None,
    }
}

/// Two installs' secrets (#2219), shaped as the app mints them: 32 bytes, base64url.
const PHONE_SECRET: &str = "cGhvbmUtc2VjcmV0LXRoaXJ0eS10d28tYnl0ZXMtISE";
const OTHER_SECRET: &str = "b3RoZXItc2VjcmV0LXRoaXJ0eS10d28tYnl0ZXMtISE";
const CAROL: &str = "carol-1";

fn with_secret(token: &str, secret: &str) -> PushTokenBody {
    PushTokenBody {
        install_secret: Some(secret.to_string()),
        ..body(token)
    }
}

async fn fresh3() -> common::TempDb {
    let db = fresh().await;
    db.conn()
        .await
        .unwrap()
        .execute("INSERT INTO users (id, email, username) VALUES ('carol-1','c@x','carol')", ())
        .await
        .expect("seed carol");
    db
}

async fn caps_of(conn: &libsql::Connection, token: &str) -> i64 {
    let mut rows = conn
        .query(
            "SELECT caps FROM push_token WHERE token = ?1",
            libsql::params![token.to_string()],
        )
        .await
        .unwrap();
    rows.next().await.unwrap().unwrap().get(0).unwrap()
}

async fn owner_of(conn: &libsql::Connection, token: &str) -> Option<String> {
    let mut rows = conn
        .query(
            "SELECT user_id FROM push_token WHERE token = ?1",
            libsql::params![token.to_string()],
        )
        .await
        .unwrap();
    rows.next().await.unwrap().map(|row| row.get(0).unwrap())
}

#[tokio::test]
async fn another_device_cannot_steal_a_registered_token() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();

    apply_register_push_token(&conn, Some(VICTIM), Some("victim-phone"), &body(TOKEN))
        .await
        .unwrap();
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(VICTIM));

    let out =
        apply_register_push_token(&conn, Some(MALLORY), Some("mallory-phone"), &body(TOKEN))
            .await
            .unwrap();
    assert!(
        matches!(out, WriteOutcome::Forbidden),
        "a different device must not take the token over"
    );
    assert_eq!(
        owner_of(&conn, TOKEN).await.as_deref(),
        Some(VICTIM),
        "the victim keeps its own notifications"
    );
}

/// Same device, new account: an account switch, not a theft.
#[tokio::test]
async fn the_same_device_may_switch_accounts() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();

    apply_register_push_token(&conn, Some(VICTIM), Some("the-phone"), &body(TOKEN))
        .await
        .unwrap();
    let out = apply_register_push_token(&conn, Some(MALLORY), Some("the-phone"), &body(TOKEN))
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Ok), "an account switch is legitimate");
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(MALLORY));
}

/// A legacy unbound row is adopted by the first device to re-register.
#[tokio::test]
async fn a_legacy_unbound_row_is_adopted_then_defended() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    conn.execute(
        "INSERT INTO push_token (token, user_id, platform, updated_at) VALUES (?1,?2,'ios','t')",
        libsql::params![TOKEN.to_string(), VICTIM.to_string()],
    )
    .await
    .unwrap();

    apply_register_push_token(&conn, Some(VICTIM), Some("victim-phone"), &body(TOKEN))
        .await
        .unwrap();
    let out =
        apply_register_push_token(&conn, Some(MALLORY), Some("mallory-phone"), &body(TOKEN))
            .await
            .unwrap();
    assert!(matches!(out, WriteOutcome::Forbidden));
}

#[tokio::test]
async fn junk_that_was_never_a_token_is_refused() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    for bad in ["", "not-a-token", "ExponentPushToken[]", "ExponentPushToken[abc", "<script>"] {
        let out = apply_register_push_token(&conn, Some(VICTIM), Some("p"), &body(bad))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden), "{bad:?} must be refused");
    }
    assert!(is_expo_push_token("ExpoPushToken[xyz_1-2.3]"), "the other prefix is valid");
}

/// A reinstall loop must not turn one message into unbounded Expo calls.
#[tokio::test]
async fn tokens_per_user_are_capped_oldest_first() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();

    let n = PUSH_TOKENS_PER_USER + 5;
    for i in 0..n {
        let mut b = body(&format!("ExponentPushToken[tok{i}]"));
        b.updated_at = format!("2026-01-01T00:00:{:02}.000000000+00:00", i);
        apply_register_push_token(&conn, Some(VICTIM), Some("the-phone"), &b)
            .await
            .unwrap();
    }

    let mut rows = conn
        .query(
            "SELECT COUNT(*) FROM push_token WHERE user_id = ?1",
            libsql::params![VICTIM.to_string()],
        )
        .await
        .unwrap();
    let kept: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(kept, PUSH_TOKENS_PER_USER, "the cap holds");
    drop(rows);

    assert!(owner_of(&conn, "ExponentPushToken[tok0]").await.is_none(), "oldest evicted");
    assert!(
        owner_of(&conn, &format!("ExponentPushToken[tok{}]", n - 1)).await.is_some(),
        "newest kept"
    );
}

/// #1599: a body from a client before `caps` (no such key at all) still parses and
/// registers with no capabilities.
#[tokio::test]
async fn a_registration_without_caps_has_none() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    let old: PushTokenBody = serde_json::from_str(
        r#"{"token":"ExponentPushToken[abc123def456]","platform":"ios","updated_at":"t"}"#,
    )
    .expect("a pre-#1599 body parses");
    assert!(old.caps.is_empty());
    let out = apply_register_push_token(&conn, Some(VICTIM), Some("p"), &old)
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Ok));
    assert_eq!(caps_of(&conn, TOKEN).await, 0);
    // An empty `caps` never reaches the wire, so such a client's body is unchanged.
    assert!(!serde_json::to_string(&body(TOKEN)).unwrap().contains("caps"));
}

/// `rich` is stored; unknown values are dropped, not stored and not refused.
#[tokio::test]
async fn known_caps_are_stored_and_unknown_ones_ignored() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    let mut b = body(TOKEN);
    b.caps = vec!["future-thing".into(), "rich".into()];
    let out = apply_register_push_token(&conn, Some(VICTIM), Some("p"), &b)
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Ok));
    assert_eq!(caps_of(&conn, TOKEN).await, 1);

    b.caps = vec!["future-thing".into()];
    apply_register_push_token(&conn, Some(VICTIM), Some("p"), &b)
        .await
        .unwrap();
    assert_eq!(caps_of(&conn, TOKEN).await, 0, "unknown-only = none");
}

/// An install that goes back to a build without `rich` goes back to today's payload:
/// a re-register overwrites `caps`, never merges it.
#[tokio::test]
async fn re_registering_without_caps_clears_them() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    let mut b = body(TOKEN);
    b.caps = vec!["rich".into()];
    apply_register_push_token(&conn, Some(VICTIM), Some("p"), &b)
        .await
        .unwrap();
    assert_eq!(caps_of(&conn, TOKEN).await, 1);
    apply_register_push_token(&conn, Some(VICTIM), Some("p"), &body(TOKEN))
        .await
        .unwrap();
    assert_eq!(caps_of(&conn, TOKEN).await, 0);
}

/// The column cannot hold a negative bitmask, whoever writes it.
#[tokio::test]
async fn the_caps_column_refuses_a_negative_value() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    let bad = conn
        .execute(
            "INSERT INTO push_token (token, user_id, platform, updated_at, caps) \
             VALUES ('ExponentPushToken[neg]', 'victim-1', 'ios', 't', -1)",
            (),
        )
        .await;
    assert!(bad.is_err(), "a negative caps must violate the CHECK");
}

/// #2219: account A on a phone, the phone wiped or reinstalled without signing out (its
/// token and install secret survive, its device id for the next account does not), then
/// account B on it. B's register carries the install's secret and takes the token over.
#[tokio::test]
async fn the_install_holding_the_token_moves_it_to_the_next_account() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();

    let out = apply_register_push_token(&conn, Some(VICTIM), Some("a-device"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Ok));

    let out = apply_register_push_token(&conn, Some(MALLORY), Some("b-device"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Ok), "the holder of the token may move it");
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(MALLORY), "B is the push target");
}

/// #1090 kept: the token string alone, or with the wrong secret, or with none, moves nothing.
#[tokio::test]
async fn a_token_without_its_install_secret_cannot_be_taken() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    apply_register_push_token(&conn, Some(VICTIM), Some("victim-phone"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();

    for (what, b) in [
        ("the wrong secret", with_secret(TOKEN, OTHER_SECRET)),
        ("no secret", body(TOKEN)),
    ] {
        let out = apply_register_push_token(&conn, Some(MALLORY), Some("mallory-phone"), &b)
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden), "{what} must be refused");
    }
    // Nor does the old same-device-id rule open a row that has a secret.
    let out = apply_register_push_token(&conn, Some(MALLORY), Some("victim-phone"), &body(TOKEN))
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Forbidden), "a row with a secret needs the secret");
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(VICTIM), "the victim keeps its pushes");
}

/// A thief who failed cannot lock the install out either: the row still answers to the
/// install's own secret, so its next account moves the token as usual.
#[tokio::test]
async fn a_refused_takeover_leaves_the_install_free_to_move_its_token() {
    let db = fresh3().await;
    let conn = db.conn().await.unwrap();
    apply_register_push_token(&conn, Some(VICTIM), Some("a"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();
    let out = apply_register_push_token(&conn, Some(MALLORY), Some("m"), &with_secret(TOKEN, OTHER_SECRET))
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Forbidden));

    let out = apply_register_push_token(&conn, Some(CAROL), Some("c"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Ok));
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(CAROL));
}

/// A row from before #2219 gets its owner's secret on the owner's next register, and from
/// then on moves by the secret.
#[tokio::test]
async fn a_row_without_a_secret_takes_its_owners_on_the_next_register() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    apply_register_push_token(&conn, Some(VICTIM), Some("a-device"), &body(TOKEN))
        .await
        .unwrap();
    // Still #1090 until the owner's install sends its secret.
    let out = apply_register_push_token(&conn, Some(MALLORY), Some("b-device"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Forbidden), "a secret cannot claim a row it never reached");

    apply_register_push_token(&conn, Some(VICTIM), Some("a-device"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();
    // An older build's register (no secret) keeps the stored one.
    apply_register_push_token(&conn, Some(VICTIM), Some("a-device"), &body(TOKEN))
        .await
        .unwrap();
    let out = apply_register_push_token(&conn, Some(MALLORY), Some("b-device"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();
    assert!(matches!(out, WriteOutcome::Ok));
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(MALLORY));
}

/// The DS keeps the secret's hash, never the secret, and refuses one that is not shaped like one.
#[tokio::test]
async fn the_secret_is_stored_hashed_and_shape_checked() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    apply_register_push_token(&conn, Some(VICTIM), Some("p"), &with_secret(TOKEN, PHONE_SECRET))
        .await
        .unwrap();
    let mut rows = conn
        .query("SELECT install_secret_hash FROM push_token", ())
        .await
        .unwrap();
    let stored: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_ne!(stored, PHONE_SECRET);
    assert_eq!(stored.len(), 64, "a SHA-256, hex");
    drop(rows);

    for bad in ["short", &"a".repeat(129), "has spaces in it, which base64url never does!!"] {
        let out = apply_register_push_token(&conn, Some(VICTIM), Some("p"), &with_secret(TOKEN, bad))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Invalid(_)), "{bad:?} must be refused");
    }
    // An older client's body has no such key, and a body without one never sends it.
    assert!(!serde_json::to_string(&body(TOKEN)).unwrap().contains("install_secret"));
}
