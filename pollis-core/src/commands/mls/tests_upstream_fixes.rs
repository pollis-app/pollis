//! #2337: regression tests for the upstream openmls fixes carried by `patches/openmls`.
//!
//! One test per upstream advisory, each driving the input or sequence through the same
//! Pollis entry points production uses wherever Pollis reaches the affected code:
//! - GHSA-gc79-23g3-8g52: nested extensions in a received KeyPackage ([`validate_key_package`]).
//! - GHSA-w62v-gv48-63rh: a KeyPackage with a very long extension list ([`validate_key_package`]).
//! - GHSA-rrmv-c79f-cf5r: openmls's byte-slice decoders. Pollis decodes through the
//!   `Read` API only (no caller of `tls_deserialize_bytes` / `_exact_bytes`), so this one
//!   calls openmls directly, plus the Pollis path for the same bytes.
//! - GHSA-94v4-rg25-x625: a device rejoining by external commit ([`build_external_commit`],
//!   applied with [`apply_one_commit`]).
//! - GHSA-p276-g3f3-wwgh: a damaged envelope ahead of the intact one in a decrypt run
//!   ([`MlsDecryptor`]).
//! - Upstream 94bf73a5 (no advisory): an external commit whose new leaf repeats a member's
//!   signature key, built from a Pollis-published GroupInfo with the device signer.
//!
//! Each fails (or aborts the test process) on the unpatched rev and passes on the copy.
//!
//! `mixed_version` at the bottom is the cross-build interop check: two builds, one on the
//! copy and one on the unpatched rev, take turns in one group through files on disk.

use super::*;
use std::time::{Duration, Instant};

/// A KeyPackage as wire bytes around the given leaf-node `extensions` field and
/// KeyPackage `extensions` field (both already length-prefixed). Every other field is the
/// smallest value that decodes; nothing here verifies, so these only reach the decoder
/// and the checks before signature verification.
fn raw_key_package(leaf_extensions: &[u8], kp_extensions: &[u8]) -> Vec<u8> {
    // version mls10, ciphersuite 0x0052, empty init_key
    let mut kp = vec![0x00, 0x01, 0x00, 0x52, 0x00];
    kp.extend_from_slice(LEAF_PREFIX);
    kp.extend_from_slice(leaf_extensions);
    // leaf signature
    kp.push(0x00);
    kp.extend_from_slice(kp_extensions);
    // KeyPackage signature
    kp.push(0x00);
    kp
}

/// `LeafNodePayload` up to its `extensions` field: empty keys, a basic credential with
/// empty identity, five empty capability lists, `leaf_node_source` = update.
const LEAF_PREFIX: &[u8] = &[0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02];

/// The MLS variable-length length prefix.
fn vl_prefix(len: usize) -> Vec<u8> {
    if len <= 0x3f {
        vec![len as u8]
    } else if len <= 0x3fff {
        (len as u16 | 0x4000).to_be_bytes().to_vec()
    } else {
        assert!(len <= 0x3fff_ffff);
        (len as u32 | 0x8000_0000).to_be_bytes().to_vec()
    }
}

fn vl(body: &[u8]) -> Vec<u8> {
    let mut out = vl_prefix(body.len());
    out.extend_from_slice(body);
    out
}

/// One extension: a `u16` type and a length-prefixed body.
fn extension(extension_type: u16, body: &[u8]) -> Vec<u8> {
    let mut out = extension_type.to_be_bytes().to_vec();
    out.extend_from_slice(&vl(body));
    out
}

/// A leaf-node `extensions` field holding one `ratchet_tree` extension whose tree holds a
/// leaf whose extensions hold the same again, `depth` levels down. Built inside out, so
/// building it needs no recursion.
fn nested_ratchet_tree_extensions(depth: usize) -> Vec<u8> {
    // innermost: a leaf with no extensions
    let mut extensions = vl(&[]);
    for _ in 0..depth {
        let mut leaf = LEAF_PREFIX.to_vec();
        leaf.extend_from_slice(&extensions);
        leaf.push(0x00);
        // Option::Some, NodeIn::LeafNode
        let mut node = vec![0x01, 0x01];
        node.extend_from_slice(&leaf);
        let tree = vl(&node);
        // ratchet_tree = 0x0002
        extensions = vl(&extension(0x0002, &tree));
    }
    extensions
}

/// Run `f` on a thread with a small stack, so a decoder whose depth follows the input
/// cannot pass by luck of a large default stack.
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .expect("decoder thread")
}

/// GHSA-gc79-23g3-8g52: an extension nested inside a received KeyPackage is refused by
/// its type before its body is read, so the decoder's depth does not follow the input.
#[test]
fn deeply_nested_extensions_in_a_key_package_are_refused_without_recursing() {
    let kp = raw_key_package(&nested_ratchet_tree_extensions(50_000), &vl(&[]));
    let started = Instant::now();
    let refused = on_small_stack(move || {
        validate_key_package(&kp, "anyone", &openmls_rust_crypto::RustCrypto::default()).is_err()
    });
    assert!(refused, "a KeyPackage with a ratchet_tree inside its leaf must not validate");
    assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());

    // One level is refused the same way, so it is the type check doing it.
    let shallow = raw_key_package(&nested_ratchet_tree_extensions(1), &vl(&[]));
    let err = validate_key_package(&shallow, "anyone", &openmls_rust_crypto::RustCrypto::default())
        .expect_err("a ratchet_tree is not a leaf-node extension");
    assert!(err.to_string().contains("kp deserialize"), "refused while decoding: {err}");
}

/// GHSA-w62v-gv48-63rh: a KeyPackage carrying tens of thousands of distinct extension
/// types decodes in time linear in their number.
#[test]
fn a_key_package_with_a_huge_extension_list_decodes_in_linear_time() {
    // Types from 0x1000 up are unknown to openmls, so all are allowed in a KeyPackage.
    let mut list = Vec::new();
    for extension_type in 0x1000u16..0x1000 + 60_000 {
        list.extend_from_slice(&extension(extension_type, &[]));
    }
    let kp = raw_key_package(&vl(&[]), &vl(&list));
    let started = Instant::now();
    let result = validate_key_package(&kp, "anyone", &openmls_rust_crypto::RustCrypto::default());
    let took = started.elapsed();
    assert!(result.is_err(), "the KeyPackage is unsigned, so it must not validate");
    assert!(
        took < Duration::from_millis(500),
        "60k extension types took {took:?}: the duplicate check must not be quadratic"
    );

    // A duplicate type is still refused.
    let mut dup = extension(0x1000, &[]);
    dup.extend_from_slice(&extension(0x1000, &[]));
    let err = validate_key_package(
        &raw_key_package(&vl(&[]), &vl(&dup)),
        "anyone",
        &openmls_rust_crypto::RustCrypto::default(),
    )
    .expect_err("duplicate extension types");
    assert!(err.to_string().contains("kp deserialize"), "refused while decoding: {err}");
}

/// GHSA-rrmv-c79f-cf5r: openmls's byte-slice decoders return the unread tail they were
/// given instead of recomputing it from the parsed value's length. An extension body of
/// exactly 0x3fff bytes is where the recomputed length used to run past the input.
#[test]
fn byte_slice_decoders_do_not_index_past_their_input() {
    use tls_codec::DeserializeBytes;

    let kp = raw_key_package(&vl(&[]), &vl(&extension(0xF000, &[0x5a; 0x3fff])));
    let (decoded, rest) = KeyPackageIn::tls_deserialize_bytes(&kp).expect("the KeyPackage decodes");
    assert!(rest.is_empty());
    assert_eq!(decoded.tls_serialize_detached().unwrap(), kp, "and re-encodes to the same bytes");

    // mls10, wire format mls_key_package
    let mut message = vec![0x00, 0x01, 0x00, 0x05];
    message.extend_from_slice(&kp);
    MlsMessageIn::tls_deserialize_exact_bytes(&message).expect("the message decodes");
    message.push(0x00);
    assert!(
        MlsMessageIn::tls_deserialize_exact_bytes(&message).is_err(),
        "a trailing byte is reported, not dropped"
    );

    // The path Pollis itself takes for a received KeyPackage: decodes, then fails to verify.
    let err = validate_key_package(&kp, "anyone", &openmls_rust_crypto::RustCrypto::default())
        .expect_err("unsigned");
    assert!(err.to_string().contains("kp validate"), "decoded, then refused: {err}");
}

/// GHSA-94v4-rg25-x625: a device that lost its state rejoins by external commit, which
/// also removes its old leaf. When that removal shrinks the tree and the new leaf grows it
/// again, the old leaf must stay gone (RFC 9420 §12.1.3, §12.4.3.2).
#[test]
fn an_external_rejoin_that_shrinks_the_tree_leaves_the_old_leaf_removed() {
    let conv = "01JT2337EXTERNALREJOIN0000";
    let alice_db = make_db();
    let bob_db = make_db();
    let carol_db = make_db();
    let dave_db = make_db();
    create_group(&alice_db, conv, "alice");
    let bob_kp = gen_key_package(&bob_db, "bob");
    add_member_to_group(&alice_db, conv, &bob_kp);
    let carol_kp = gen_key_package(&carol_db, "carol");
    add_member_to_group(&alice_db, conv, &carol_kp);
    // Dave's leaf carries his stable device signer, as production KeyPackages do.
    let dave_kp = {
        let provider = PollisProvider::new(&dave_db);
        build_key_package_in_suite(&provider, "dave", &test_device_id("dave"), CS_PQ).unwrap().1
    };
    let (_commit, dave_welcome) = add_member_to_group(&alice_db, conv, &dave_kp);
    join_via_welcome(&dave_db, &dave_welcome);
    remove_member(&alice_db, conv, "carol");

    let leaves = |db: &rusqlite::Connection| -> Vec<(u32, String)> {
        load_local_group(db, conv)
            .expect("group")
            .members()
            .map(|m| (m.index.u32(), parse_credential_user_id(&m.credential)))
            .collect()
    };
    assert_eq!(
        leaves(&alice_db),
        vec![(0, "alice".into()), (1, "bob".into()), (3, "dave".into())]
    );

    // Dave's device loses its group state, keeps its signer, and rejoins.
    {
        let provider = PollisProvider::new(&dave_db);
        let group_id = GroupId::from_slice(conv.as_bytes());
        let mut lost = MlsGroup::load(provider.storage(), &group_id).unwrap().unwrap();
        lost.delete(provider.storage()).unwrap();
    }
    let identities = no_identities();
    let (rejoin, _gi) = {
        let provider = PollisProvider::new(&dave_db);
        build_external_commit(
            &provider,
            conv,
            0,
            "dave",
            &test_device_id("dave"),
            CS_PQ,
            published_group_info(&alice_db, conv, 0),
            &LineageProvenance { identities: &identities, roster: None },
        )
        .expect("external rejoin builds")
    };

    let epoch = member_epoch(&alice_db, conv) as i64;
    assert!(
        matches!(apply_one(&alice_db, conv, epoch, &rejoin), CommitApply::Applied { .. }),
        "the rejoin applies"
    );
    let expected = vec![(0, "alice".into()), (1, "bob".into()), (2, "dave".into())];
    assert_eq!(leaves(&alice_db), expected, "the old leaf 3 must not come back");
    assert_eq!(leaves(&dave_db), expected, "the joiner computes the same tree");
    assert_eq!(member_auth(&alice_db, conv), member_auth(&dave_db, conv));

    let ct = try_mls_encrypt(&alice_db, conv, b"after the rejoin").unwrap();
    assert_eq!(try_mls_decrypt(&dave_db, conv, &ct).expect("dave decrypts").0, b"after the rejoin");
}

/// Upstream 94bf73a5: the signature key a commit's path installs counts in the uniqueness
/// check (RFC 9420 §7.3, valn0111), so a commit cannot put a second leaf with an existing
/// member's signature key into the tree. Pollis's own rejoin removes the old leaf (see the
/// test above); here the joiner keeps that removal out of the commit, and the commit must
/// be refused.
#[test]
fn an_external_commit_may_not_duplicate_a_members_signature_key() {
    let conv = "01JT2337DUPSIGNATUREKEY000";
    let alice_db = make_db();
    let dave_db = make_db();
    create_group(&alice_db, conv, "alice");
    let dave_kp = {
        let provider = PollisProvider::new(&dave_db);
        build_key_package_in_suite(&provider, "dave", &test_device_id("dave"), CS_PQ).unwrap().1
    };
    let (_commit, dave_welcome) = add_member_to_group(&alice_db, conv, &dave_kp);
    join_via_welcome(&dave_db, &dave_welcome);

    // Dave's device signer, the key his leaf already carries.
    let provider = PollisProvider::new(&dave_db);
    let (signer, credential_with_key) = super::super::device::device_signer_with_credential(
        &provider,
        "dave",
        &test_device_id("dave"),
        CS_PQ,
    )
    .unwrap();
    let builder = MlsGroup::external_commit_builder()
        .with_config(super::super::provider::join_config())
        .build_group(&provider, published_group_info(&alice_db, conv, 0), credential_with_key)
        .expect("the GroupInfo is valid")
        .load_psks(provider.storage())
        .unwrap();
    // Leave out the Remove of the leaf that already carries this key.
    let result = builder.build(provider.rand(), provider.crypto(), &signer, |proposal| {
        !matches!(proposal.proposal(), Proposal::Remove(_))
    });
    let err = result
        .map(|_| ())
        .expect_err("a second leaf with a member's signature key must be refused");
    assert_eq!(
        err,
        CreateCommitError::ProposalValidationError(ProposalValidationError::DuplicateSignatureKey),
    );

    // The group is untouched: alice's tree still holds one leaf per key.
    let group = load_local_group(&alice_db, conv).expect("group");
    let keys: Vec<Vec<u8>> = group.members().map(|m| m.signature_key).collect();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);
}

/// GHSA-p276-g3f3-wwgh: an envelope that fails to decrypt leaves the sender's ratchet as
/// it was, so the intact copy of the same message still opens in the same decrypt run.
#[test]
fn a_damaged_envelope_does_not_consume_the_key_of_the_intact_one() {
    let conv = "01JT2337DAMAGEDENVELOPE000";
    let (alice_db, bob_db) = alice_and_bob(conv);
    let first = try_mls_encrypt(&alice_db, conv, b"first").unwrap();
    let second = try_mls_encrypt(&alice_db, conv, b"second").unwrap();
    let mut damaged = second.clone();
    let last = damaged.len() - 1;
    damaged[last] ^= 0x01;

    let mut run = MlsDecryptor::open(&bob_db, conv).expect("group is stored");
    let why = run.decrypt(&damaged).expect_err("a damaged envelope must not open");
    assert_eq!(why.kind, DecryptFailureKind::AeadFailure, "got {why}");
    assert_eq!(run.decrypt(&second).expect("the intact copy opens").0, b"second");
    assert_eq!(run.decrypt(&first).expect("an earlier message still opens").0, b"first");
    drop(run);

    // And the consumed keys were persisted as consumed, not rolled back.
    let why = try_mls_decrypt_why(&bob_db, conv, &second).expect_err("already opened");
    assert_eq!(why.kind, DecryptFailureKind::SecretReuse, "got {why}");
}

/// Cross-build interop (#2337): one build on `patches/openmls` and one on the unpatched
/// rev share a group through files on disk, taking turns step by step. The wire format
/// and the stored state must both carry across in both directions.
///
/// Not run by `cargo test` (it needs the other build). To run it, build this test twice:
/// once as is ("new"), once with the root Cargo.toml's `[patch.crates-io]` openmls entry
/// pointed back at the git rev and its `[patch."https://github.com/openmls/openmls"]`
/// openmls entry dropped ("old"), each into its own target dir, then with
/// `POLLIS_INTEROP_DIR` set to one empty directory, run
/// `<bin> --ignored --exact commands::mls::tests::upstream_fixes::mixed_version::step`
/// with `POLLIS_INTEROP_STEP` = 1 to 12, odd steps on the old build and even on the new.
/// alice and carol live on the old build, bob and dave on the new one; steps 6 and 8 also have
/// the new build carry on from carol's stored state, and step 7 has the old one read it back.
/// Steps 9 to 12 are the one commit shape the builds compute differently (an external
/// rejoin that shrinks and regrows the tree): the old-build member must end up back in
/// the group either way.
mod mixed_version {
    use super::*;
    use std::path::PathBuf;

    const CONV: &str = "01JT2337MIXEDVERSION000000";

    fn dir() -> PathBuf {
        PathBuf::from(std::env::var("POLLIS_INTEROP_DIR").expect("POLLIS_INTEROP_DIR"))
    }

    fn db(name: &str) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open(dir().join(format!("{name}.db"))).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS mls_kv (
                scope TEXT NOT NULL,
                key   BLOB NOT NULL,
                value BLOB NOT NULL,
                PRIMARY KEY (scope, key)
            );",
        )
        .unwrap();
        conn
    }

    fn put(name: &str, bytes: &[u8]) {
        std::fs::write(dir().join(name), bytes).unwrap();
    }

    fn get(name: &str) -> Vec<u8> {
        std::fs::read(dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    fn device_kp(conn: &rusqlite::Connection, user: &str) -> Vec<u8> {
        let provider = PollisProvider::new(conn);
        build_key_package_in_suite(&provider, user, &test_device_id(user), CS_PQ).unwrap().1
    }

    fn opens(conn: &rusqlite::Connection, ct: &str, expected: &[u8]) {
        let (pt, _) = try_mls_decrypt(conn, CONV, &get(ct)).unwrap_or_else(|| panic!("{ct} must open"));
        assert_eq!(pt, expected, "{ct}");
    }

    fn seal(conn: &rusqlite::Connection, ct: &str, text: &[u8]) {
        put(ct, &try_mls_encrypt(conn, CONV, text).expect("seals"));
    }

    /// Write `conn`'s GroupInfo, as it would publish it, to `name`.
    fn put_group_info(conn: &rusqlite::Connection, name: &str) {
        let provider = PollisProvider::new(conn);
        put(name, &export_group_info_blob(&provider, CONV, 0).unwrap().unwrap().1);
    }

    /// `user` joins by external commit from the GroupInfo published as `group_info`.
    fn external_join(conn: &rusqlite::Connection, user: &str, group_info: &str) -> Vec<u8> {
        let bytes = get(group_info);
        let mut reader: &[u8] = &bytes;
        let vgi = match MlsMessageIn::tls_deserialize(&mut reader).unwrap().extract() {
            MlsMessageBodyIn::GroupInfo(gi) => gi,
            _ => panic!("expected GroupInfo"),
        };
        let identities = no_identities();
        let provider = PollisProvider::new(conn);
        build_external_commit(
            &provider,
            CONV,
            0,
            user,
            &test_device_id(user),
            CS_PQ,
            vgi,
            &LineageProvenance { identities: &identities, roster: None },
        )
        .expect("external join builds")
        .0
    }

    /// `(leaf index, user)` of every member in `conn`'s tree.
    fn leaves(conn: &rusqlite::Connection) -> Vec<(u32, String)> {
        load_local_group(conn, CONV)
            .expect("group")
            .members()
            .map(|m| (m.index.u32(), parse_credential_user_id(&m.credential)))
            .collect()
    }

    #[test]
    #[ignore = "cross-build: needs a second build of this test; see the module docs"]
    fn step() {
        let step: u32 = std::env::var("POLLIS_INTEROP_STEP").expect("POLLIS_INTEROP_STEP").parse().unwrap();
        match step {
            // old: alice creates the group; carol publishes a KeyPackage
            1 => {
                create_group(&db("alice"), CONV, "alice");
                put("carol_kp", &device_kp(&db("carol"), "carol"));
            }
            // new: bob publishes a KeyPackage
            2 => put("bob_kp", &device_kp(&db("bob"), "bob")),
            // old: alice adds bob (new), then carol (old); carol joins
            3 => {
                let alice = db("alice");
                let (_c, welcome_bob) = add_member_to_group(&alice, CONV, &get("bob_kp"));
                let (commit, welcome_carol) = add_member_to_group(&alice, CONV, &get("carol_kp"));
                join_via_welcome(&db("carol"), &welcome_carol);
                put("welcome_bob", &welcome_bob);
                put("commit_add_carol", &commit);
                seal(&alice, "ct_alice_1", b"alice 1");
            }
            // new: bob joins from the old build's Welcome, catches up, sends, commits, sends
            4 => {
                let bob = db("bob");
                join_via_welcome(&bob, &get("welcome_bob"));
                apply_commit(&bob, CONV, &get("commit_add_carol"));
                opens(&bob, "ct_alice_1", b"alice 1");
                seal(&bob, "ct_bob_1", b"bob 1");
                put("commit_bob", &self_update_and_merge(&bob, CONV));
                seal(&bob, "ct_bob_2", b"bob 2");
            }
            // old: alice and carol read bob, apply his commit; alice commits and publishes a GroupInfo
            5 => {
                for name in ["alice", "carol"] {
                    let conn = db(name);
                    opens(&conn, "ct_bob_1", b"bob 1");
                    apply_commit(&conn, CONV, &get("commit_bob"));
                    opens(&conn, "ct_bob_2", b"bob 2");
                }
                let alice = db("alice");
                put("commit_alice", &self_update_and_merge(&alice, CONV));
                apply_commit(&db("carol"), CONV, &get("commit_alice"));
                seal(&alice, "ct_alice_2", b"alice 2");
                put_group_info(&alice, "group_info");
            }
            // new: bob catches up; the new build sends from carol's old-written state;
            // dave external-joins from the old build's GroupInfo
            6 => {
                let bob = db("bob");
                apply_commit(&bob, CONV, &get("commit_alice"));
                opens(&bob, "ct_alice_2", b"alice 2");
                seal(&db("carol"), "ct_carol_new_build", b"carol via new build");
                opens(&bob, "ct_carol_new_build", b"carol via new build");

                let dave = db("dave");
                let commit = external_join(&dave, "dave", "group_info");
                put("commit_dave", &commit);
                apply_commit(&bob, CONV, &commit);
                seal(&dave, "ct_dave", b"dave");
            }
            // old: alice and carol (whose state the new build last wrote) apply dave's join and read everyone
            7 => {
                let alice = db("alice");
                opens(&alice, "ct_carol_new_build", b"carol via new build");
                for name in ["alice", "carol"] {
                    let conn = db(name);
                    apply_commit(&conn, CONV, &get("commit_dave"));
                    opens(&conn, "ct_dave", b"dave");
                }
                seal(&db("carol"), "ct_carol_3", b"carol 3");
                put("commit_alice_2", &self_update_and_merge(&alice, CONV));
                seal(&alice, "ct_alice_3", b"alice 3");
            }
            // new: bob and dave read the old build's last messages across its last commit
            8 => {
                for name in ["bob", "dave"] {
                    let conn = db(name);
                    opens(&conn, "ct_carol_3", b"carol 3");
                    apply_commit(&conn, CONV, &get("commit_alice_2"));
                    opens(&conn, "ct_alice_3", b"alice 3");
                }
                // carol's state, last written by the old build, carried on by the new one
                let carol = db("carol");
                apply_commit(&carol, CONV, &get("commit_alice_2"));
                opens(&carol, "ct_alice_3", b"alice 3");
                let auth = |name: &str| member_auth(&db(name), CONV);
                assert_eq!(auth("bob"), auth("dave"));
                assert_eq!(auth("bob"), auth("alice"), "all four agree on the epoch");
                assert_eq!(auth("bob"), auth("carol"));
            }
            // old: alice removes carol (leaf 2), leaving dave at the tree's last leaf
            9 => {
                let alice = db("alice");
                assert_eq!(
                    leaves(&alice),
                    vec![(0, "alice".into()), (1, "bob".into()), (2, "carol".into()), (3, "dave".into())]
                );
                put("commit_remove_carol", &remove_member(&alice, CONV, "carol"));
                put_group_info(&alice, "group_info_9");
            }
            // new: dave loses his group state and rejoins with the same device signer, so the
            // external commit removes his old leaf 3, shrinking the tree before his new leaf
            // grows it again: the commit shape the two builds compute differently
            10 => {
                let bob = db("bob");
                let dave = db("dave");
                apply_commit(&bob, CONV, &get("commit_remove_carol"));
                apply_commit(&dave, CONV, &get("commit_remove_carol"));
                {
                    let provider = PollisProvider::new(&dave);
                    let group_id = GroupId::from_slice(CONV.as_bytes());
                    let mut lost = MlsGroup::load(provider.storage(), &group_id).unwrap().unwrap();
                    lost.delete(provider.storage()).unwrap();
                }
                let rejoin = external_join(&dave, "dave", "group_info_9");
                put("commit_dave_rejoin", &rejoin);
                let epoch = member_epoch(&bob, CONV) as i64;
                assert!(matches!(apply_one(&bob, CONV, epoch, &rejoin), CommitApply::Applied { .. }));
                let expected = vec![(0, "alice".into()), (1, "bob".into()), (2, "dave".into())];
                assert_eq!(leaves(&bob), expected);
                assert_eq!(leaves(&dave), expected);
                seal(&bob, "ct_bob_10", b"bob 10");
                opens(&dave, "ct_bob_10", b"bob 10");
                put_group_info(&bob, "group_info_10");
            }
            // old: alice meets that commit. Whatever her build makes of it, she must end up
            // back in the group: applied, or refused and rejoined through the normal recovery.
            11 => {
                let alice = db("alice");
                let epoch = member_epoch(&alice, CONV) as i64;
                match apply_one(&alice, CONV, epoch, &get("commit_dave_rejoin")) {
                    CommitApply::Applied { .. } => {
                        put("step_11", b"applied");
                        opens(&alice, "ct_bob_10", b"bob 10");
                    }
                    CommitApply::Recover(reason) => {
                        put("step_11", format!("recover {reason:?}").as_bytes());
                        assert!(load_local_group(&alice, CONV).is_none(), "recovery deleted the group");
                        put("commit_alice_rejoin", &external_join(&alice, "alice", "group_info_10"));
                    }
                    other => panic!("alice wedged: {other:?}"),
                }
                seal(&alice, "ct_alice_11", b"alice 11");
            }
            // new: bob and dave take alice back (if she rejoined) and read her; all three agree
            12 => {
                let outcome = String::from_utf8(get("step_11")).unwrap();
                println!("old build on the rejoin commit: {outcome}");
                for name in ["bob", "dave"] {
                    let conn = db(name);
                    if outcome != "applied" {
                        apply_commit(&conn, CONV, &get("commit_alice_rejoin"));
                    }
                    opens(&conn, "ct_alice_11", b"alice 11");
                }
                let auth = |name: &str| member_auth(&db(name), CONV);
                assert_eq!(auth("bob"), auth("dave"));
                assert_eq!(auth("bob"), auth("alice"), "alice is back in the same epoch");
            }
            other => panic!("no step {other}"),
        }
    }
}
