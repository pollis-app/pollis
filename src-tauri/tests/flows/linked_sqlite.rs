//! The harness's local database is NOT encrypted, unlike the shipped client's.
//!
//! The in-process DS brings libsql's sqlite3, which wins the symbols, so `PRAGMA key` is silently ignored.
//! A green flows run is not evidence for at-rest encryption; the `db::local` tests are.
//! Checked on the file: a fresh connection would init sqlite3 and make libsql panic.

use serial_test::serial;

use crate::harness::{wipe, TestClient};

/// A database this harness writes is readable without a key.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_harness_local_database_is_not_encrypted() {
    wipe().await;

    let mut client = TestClient::new().await;
    let profile = client.sign_up("sqlite-probe@test.local").await;

    {
        let guard = client.state.local_db.lock().await;
        let db = guard.as_ref().expect("local db open after sign_up");
        pollis_core::db::local::reclaim(db.conn()).expect("checkpoint");
    }

    let path = client.state.local_data_dir().join(format!("pollis_{}.db", profile.id));
    let bytes = std::fs::read(&path).expect("read local database file");
    assert_eq!(
        &bytes[..16],
        b"SQLite format 3\0",
        "the flows harness's local database is encrypted after all — SQLCipher won the symbols \
         here, which is an improvement and not a failure. Delete this module, and with it the \
         second reason `sqlcipher_is_linked()` exists in pollis-core/src/db/local.rs."
    );

    drop(client);
}

/// #2233: a binary without SQLCipher refuses its local database, unless a harness opts out.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_binary_without_sqlcipher_refuses_to_create_a_local_database() {
    wipe().await;

    /// Restores the harness's opt-out even if an assertion below panics.
    struct OptOutRestored;
    impl Drop for OptOutRestored {
        fn drop(&mut self) {
            pollis_core::db::local::allow_unencrypted_local_db_for_test_harness(true);
        }
    }

    let dir = pollis_core::db::local::dirs_path().join("refuses-unencrypted");
    let user_id = ulid::Ulid::new().to_string();
    let db_path = pollis_core::db::local::user_db_path(&dir, &user_id).expect("db path");

    let _restore = OptOutRestored;
    pollis_core::db::local::allow_unencrypted_local_db_for_test_harness(false);
    assert!(
        pollis_core::db::local::require_sqlcipher().is_err(),
        "the startup check passed in a binary whose sqlite3 is libsql's"
    );
    let opened = pollis_core::db::local::LocalDb::open_for_user_in(&dir, &user_id, &[7u8; 32]);
    assert!(opened.is_err(), "opened a local database without SQLCipher");
    assert!(!db_path.exists(), "the refused open still created {db_path:?}");
}
