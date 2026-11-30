//! End-to-end gate for the **account-key** tree alongside the commit-log tree:
//! (a) the builder produces BOTH bundles (commit log + account keys), the layout
//!     generator writes both static trees into one root, and the dev server
//!     serves them;
//! (b) `verify_remote` verifies BOTH trees over HTTP (the account STHs under the
//!     account domain context) and `verify_account` checks one user's chain;
//! (c) tampering with an account-keys artifact fails the account tree while the
//!     commit-log tree still passes — the two are independent;
//! (d) when the account tree is absent, `verify_remote` warns and still passes
//!     the commit log.
//!
//! The fixtures come from the real builder.

use std::path::Path;

use verifiable_log::SigningKey;
use verifiable_log_builder::source::{AccountKeyRow, CommitRow};
use verifiable_log_builder::{build_account_bundle, build_bundle};
use verifiable_log_serve::bundle::Bundle;
use verifiable_log_serve::{account, group, layout, remote, DevServer};

const TS: u64 = 1_700_000_000_000;

fn signing_key() -> SigningKey {
    SigningKey::from_seed(&[9u8; 32].into())
}

/// Two conversations, a few commits each, in seq order.
fn commit_rows() -> Vec<CommitRow> {
    vec![
        CommitRow {
            seq: 1,
            conversation_id: "conv-1".to_string(),
            generation: 0,
            epoch: 0,
            sender_id: "u-alice".to_string(),
            commit_sha256: hex::encode([0x11u8; 32]),
        },
        CommitRow {
            seq: 2,
            conversation_id: "conv-1".to_string(),
            generation: 0,
            epoch: 1,
            sender_id: "u-bob".to_string(),
            commit_sha256: hex::encode([0x12u8; 32]),
        },
        CommitRow {
            seq: 3,
            conversation_id: "conv-2".to_string(),
            generation: 0,
            epoch: 0,
            sender_id: "u-bob".to_string(),
            commit_sha256: hex::encode([0x21u8; 32]),
        },
        CommitRow {
            seq: 4,
            conversation_id: "conv-1".to_string(),
            generation: 0,
            epoch: 2,
            sender_id: "u-alice".to_string(),
            commit_sha256: hex::encode([0x13u8; 32]),
        },
    ]
}

/// Two users, each rotating identity keys, interleaved in seq order.
fn account_rows() -> Vec<AccountKeyRow> {
    vec![
        AccountKeyRow {
            seq: 1,
            user_id: "u-alice".to_string(),
            identity_version: 1,
            account_id_pub: hex::encode([0xa1u8; 32]),
        },
        AccountKeyRow {
            seq: 2,
            user_id: "u-bob".to_string(),
            identity_version: 1,
            account_id_pub: hex::encode([0xb1u8; 32]),
        },
        AccountKeyRow {
            seq: 3,
            user_id: "u-alice".to_string(),
            identity_version: 2,
            account_id_pub: hex::encode([0xa2u8; 32]),
        },
        AccountKeyRow {
            seq: 4,
            user_id: "u-alice".to_string(),
            identity_version: 3,
            account_id_pub: hex::encode([0xa3u8; 32]),
        },
    ]
}

/// Round-trip a builder bundle into the serve crate's identical wire shape.
fn to_serve_bundle(b: &verifiable_log_builder::Bundle) -> Bundle {
    serde_json::from_slice(&serde_json::to_vec(b).unwrap()).unwrap()
}

/// Generate the commit-log tree into `root`.
fn generate_commit_tree(root: &Path) {
    let builder_bundle = build_bundle(&commit_rows(), &signing_key(), TS).unwrap();
    let bundle = to_serve_bundle(&builder_bundle);
    layout::generate(&bundle, root).unwrap();
}

/// Generate the account-key tree into `root` (alongside the commit-log tree).
fn generate_account_tree(root: &Path) {
    let builder_bundle = build_account_bundle(&account_rows(), &signing_key(), TS).unwrap();
    let bundle = to_serve_bundle(&builder_bundle);
    layout::generate_account(&bundle, root).unwrap();
}

#[test]
fn both_trees_generate_documented_files() {
    let dir = tempfile::tempdir().unwrap();
    generate_commit_tree(dir.path());
    generate_account_tree(dir.path());

    let v1 = dir.path().join("v1");
    let acct = v1.join("account-keys");

    assert!(v1.join("public_key.json").is_file());
    assert!(v1.join("index.json").is_file());
    assert!(v1.join("sth").join("latest.json").is_file());
    assert!(v1.join("entries.json").is_file());

    assert!(acct.join("public_key.json").is_file());
    assert!(acct.join("index.json").is_file());
    assert!(acct.join("sth").join("latest.json").is_file());
    assert!(acct.join("entries.json").is_file());

    assert!(dir.path().join("verify").join("account").join("u-alice").is_file());
    assert!(dir.path().join("verify").join("account").join("u-bob").is_file());

    let manifest: verifiable_log_serve::AccountManifest = serde_json::from_str(
        &std::fs::read_to_string(acct.join("index.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(manifest.entry_count, account_rows().len() as u64);
    assert_eq!(manifest.users, vec!["u-alice".to_string(), "u-bob".to_string()]);
    assert_eq!(manifest.enforce_unique, vec!["account-key".to_string()]);
}

#[test]
fn remote_verifies_both_trees_and_account_chain() {
    let dir = tempfile::tempdir().unwrap();
    generate_commit_tree(dir.path());
    generate_account_tree(dir.path());

    let server = DevServer::spawn(dir.path().to_path_buf(), 0).unwrap();

    let report = remote::verify_remote(&server.base_url()).unwrap();
    assert!(report.ok, "both trees should verify; checks: {:?}", report.checks);
    let account_checks = report
        .checks
        .iter()
        .filter(|(_, label)| label.starts_with("account-keys:"))
        .count();
    assert!(account_checks >= 4, "expected account-keys checks, got {account_checks}");
    // No absent-note about the account tree (the binaries one is expected here).
    assert!(
        !report.notes.iter().any(|n| n.contains("account")),
        "unexpected account-tree note: {:?}",
        report.notes
    );

    let alice = account::verify_account(&server.base_url(), "u-alice").unwrap();
    assert!(alice.found);
    assert!(alice.chain_valid, "violations: {:?}", alice.violations);
    assert_eq!(alice.keys.len(), 3);
    assert_eq!(
        alice.keys.iter().map(|k| k.identity_version).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(alice.keys.iter().all(|k| k.included));

    server.shutdown();
}

#[test]
fn tampered_account_tree_fails_while_commit_log_still_passes() {
    let dir = tempfile::tempdir().unwrap();
    generate_commit_tree(dir.path());
    generate_account_tree(dir.path());

    // Flip a nibble in the latest account STH signature; the commit-log tree is unaffected.
    let latest_path = dir
        .path()
        .join("v1")
        .join("account-keys")
        .join("sth")
        .join("latest.json");
    let mut sth: verifiable_log::Sth =
        serde_json::from_str(&std::fs::read_to_string(&latest_path).unwrap()).unwrap();
    let mut sig: Vec<char> = sth.signature.chars().collect();
    sig[0] = if sig[0] == 'a' { 'b' } else { 'a' };
    sth.signature = sig.into_iter().collect();
    std::fs::write(&latest_path, serde_json::to_string_pretty(&sth).unwrap()).unwrap();

    let server = DevServer::spawn(dir.path().to_path_buf(), 0).unwrap();

    let report = remote::verify_remote(&server.base_url()).unwrap();
    assert!(!report.ok, "tampered account tree must fail overall verification");

    // Every non-account check still passes: the trees are independent.
    let commit_failures: Vec<&String> = report
        .checks
        .iter()
        .filter(|(passed, label)| !*passed && !label.starts_with("account-keys:"))
        .map(|(_, label)| label)
        .collect();
    assert!(
        commit_failures.is_empty(),
        "commit-log checks must still pass; failures: {commit_failures:?}"
    );

    let alice = account::verify_account(&server.base_url(), "u-alice").unwrap();
    assert!(!alice.chain_valid, "tampered account chain must be invalid");

    let conv = group::verify_group(&server.base_url(), "conv-1").unwrap();
    assert!(conv.chain_valid, "violations: {:?}", conv.violations);

    server.shutdown();
}

#[test]
fn absent_account_tree_warns_and_commit_log_still_passes() {
    let dir = tempfile::tempdir().unwrap();
    generate_commit_tree(dir.path());

    let server = DevServer::spawn(dir.path().to_path_buf(), 0).unwrap();
    let report = remote::verify_remote(&server.base_url()).unwrap();

    assert!(report.ok, "commit log should verify; checks: {:?}", report.checks);
    assert!(
        report.notes.iter().any(|n| n.contains("absent")),
        "expected an 'absent' note; notes: {:?}",
        report.notes
    );
    assert!(report
        .checks
        .iter()
        .all(|(_, label)| !label.starts_with("account-keys:")));

    server.shutdown();
}

/// #2206: an account tree whose `entries.json` is over ureq's old 10 MB `into_string` cap still
/// verifies over HTTP. Dev's real file passed 10 MB at about 5,000 accounts with 1,312-byte
/// ML-DSA-44 keys; fewer, oversized keys reach the same size without 5,000 per-entry fetches.
#[test]
fn account_tree_over_ten_megabytes_verifies() {
    const USERS: i64 = 500;
    let rows: Vec<AccountKeyRow> = (1..=USERS)
        .map(|seq| AccountKeyRow {
            seq,
            user_id: format!("u-{seq:05}"),
            identity_version: 1,
            account_id_pub: hex::encode(vec![(seq % 251) as u8; 12 * 1024]),
        })
        .collect();

    let dir = tempfile::tempdir().unwrap();
    generate_commit_tree(dir.path());
    let builder_bundle = build_account_bundle(&rows, &signing_key(), TS).unwrap();
    layout::generate_account(&to_serve_bundle(&builder_bundle), dir.path()).unwrap();

    let entries = dir.path().join("v1").join("account-keys").join("entries.json");
    let size = std::fs::metadata(&entries).unwrap().len();
    assert!(size > 10 * 1024 * 1024, "entries.json is only {size} bytes");

    let server = DevServer::spawn(dir.path().to_path_buf(), 0).unwrap();

    let report = remote::verify_remote(&server.base_url()).unwrap();
    assert!(report.ok, "both trees should verify; checks: {:?}", report.checks);
    assert!(report
        .checks
        .iter()
        .any(|(passed, label)| *passed && label.starts_with("account-keys:")));

    let user = account::verify_account(&server.base_url(), "u-00321").unwrap();
    assert!(user.found);
    assert!(user.chain_valid, "violations: {:?}", user.violations);
    assert_eq!(user.keys.len(), 1);
    assert!(user.keys[0].included);

    server.shutdown();
}
