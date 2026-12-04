//! #2158: the stored-group read (`StoredGroup`), the head read (`GroupHead`) and the Tree
//! row's two encodings. Each invalid state below is staged on purpose and shown not to
//! turn into a replay, a rebuild, a re-wrap or a lost row.

use super::*;
use crate::signal::mls_storage::{counters, tree_codec};
use openmls::treesync::TreeSync;
use super::provider::{load_stored_group, load_stored_group_at, GroupHead, StoredGroup};

/// The openmls rev the golden Tree fixtures were written by. A bump of openmls in
/// `Cargo.lock` fails [`tree_fixture_is_pinned_to_the_locked_openmls_rev`] until the
/// fixtures are checked (and, if the layout moved, a new layout byte is added).
const TREE_FIXTURE_OPENMLS_REV: &str = "34222ef632c87df58baaa7614c8a72ac235c5f07";

/// A two-member group's Tree row as this build writes it (JSON) …
const TREE_FIXTURE_JSON: &[u8] = include_bytes!("../../signal/fixtures/tree_v1.json");
/// … and the same tree in layout [`tree_codec::LAYOUT_POSTCARD_V1`].
const TREE_FIXTURE_COMPACT: &[u8] = include_bytes!("../../signal/fixtures/tree_v1.compact");

const LABEL_TREE: &[u8] = b"Tree";
const LABEL_CONTEXT: &[u8] = b"GroupContext";
const LABEL_STATE: &[u8] = b"GroupState";

/// The `mls_kv` key of one of `conv`'s generation-0 rows.
fn row_key(label: &[u8], conv: &str) -> Vec<u8> {
    let mut key = label.to_vec();
    key.extend_from_slice(&serde_json::to_vec(&GroupId::from_slice(conv.as_bytes())).unwrap());
    key.extend_from_slice(&openmls_traits::storage::CURRENT_VERSION.to_be_bytes());
    key
}

fn get_row(db: &rusqlite::Connection, label: &[u8], conv: &str) -> Option<Vec<u8>> {
    use rusqlite::OptionalExtension;
    db.query_row(
        "SELECT value FROM mls_kv WHERE scope = x'' AND key = ?1",
        [row_key(label, conv)],
        |r| r.get(0),
    )
    .optional()
    .unwrap()
}

fn set_row(db: &rusqlite::Connection, label: &[u8], conv: &str, value: &[u8]) {
    db.execute(
        "INSERT OR REPLACE INTO mls_kv (scope, key, value) VALUES (x'', ?1, ?2)",
        rusqlite::params![row_key(label, conv), value],
    )
    .unwrap();
}

fn delete_row(db: &rusqlite::Connection, label: &[u8], conv: &str) {
    db.execute("DELETE FROM mls_kv WHERE scope = x'' AND key = ?1", [row_key(label, conv)])
        .unwrap();
}

/// Every `mls_kv` row, to show a path left storage exactly as it found it.
fn all_rows(db: &rusqlite::Connection) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut stmt = db.prepare("SELECT key, value FROM mls_kv ORDER BY key").unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// A prefixed row whose body is not a tree.
const DAMAGED_COMPACT: &[u8] = &[tree_codec::MAGIC, tree_codec::LAYOUT_POSTCARD_V1, 0xff, 0xff, 0xff];

/// Rows that are present and cannot be read, in each shape a decode can fail.
fn unreadable_trees() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("damaged compact body", DAMAGED_COMPACT.to_vec()),
        ("unknown layout byte", vec![tree_codec::MAGIC, 0x7f, 1, 2, 3]),
        ("bare prefix", vec![tree_codec::MAGIC]),
        ("damaged JSON", b"{\"tree\": [1, 2".to_vec()),
        ("empty row", Vec::new()),
        ("a whole tree plus a trailing byte", [TREE_FIXTURE_COMPACT, &[0u8]].concat()),
    ]
}

/// The two ways a group with a head can fail to load (#2158): its tree row gone, as an
/// interrupted delete leaves it, or present and unreadable. Each head site must be a no-op
/// for both.
fn break_the_tree(db: &rusqlite::Connection, conv: &str, how: &str) {
    match how {
        "absent" => delete_row(db, LABEL_TREE, conv),
        "unreadable" => set_row(db, LABEL_TREE, conv, DAMAGED_COMPACT),
        other => panic!("{other}"),
    }
}

const BROKEN: [&str; 2] = ["absent", "unreadable"];

fn is_unreadable(stored: &StoredGroup) -> bool {
    matches!(stored, StoredGroup::Unreadable(_))
}

/// The tree, epoch and members a loaded group carries, to compare two encodings.
fn fingerprint(db: &rusqlite::Connection, conv: &str) -> (Vec<u8>, u64, Vec<Vec<u8>>) {
    let StoredGroup::Loaded(group) = load_stored_group(db, conv) else {
        panic!("{conv} should load");
    };
    let members = group.members().map(|m| m.signature_key).collect();
    // The whole public tree, and the epoch authenticator (derived over the tree hash).
    let mut tree = group.export_ratchet_tree().tls_serialize_detached().unwrap();
    tree.extend(group.epoch_authenticator().as_slice());
    (tree, group.epoch().as_u64(), members)
}

// --- encoding --------------------------------------------------------------------------

/// Writes the golden fixtures (the JSON fixture is the tree re-encoded as JSON, the form an
/// older build wrote). Run by hand only when the fixtures must change (a new layout byte):
/// `cargo test -p pollis-core --lib regenerate_tree_fixtures -- --ignored`.
#[test]
#[ignore]
fn regenerate_tree_fixtures() {
    let conv = "01JTREEFIXTURE000000000000";
    let (alice, bob) = (make_db(), make_db());
    create_group(&alice, conv, "alice");
    let kp = gen_key_package(&bob, "bob");
    add_member_to_group(&alice, conv, &kp);
    let tree: TreeSync = tree_codec::decode(&get_row(&alice, LABEL_TREE, conv).expect("tree row")).unwrap();
    let json = serde_json::to_vec(&tree).unwrap();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/signal/fixtures");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tree_v1.json"), &json).unwrap();
    std::fs::write(dir.join("tree_v1.compact"), tree_codec::encode_compact(&tree).unwrap()).unwrap();
}

/// The fixtures were written by the openmls rev this build locks. A bump makes this fail, so
/// whoever bumps openmls re-checks the compact layout ([`compact_tree_layout_is_unchanged`]).
///
/// Since #2337 `openmls` itself is the in-tree copy at `patches/openmls` (that rev plus
/// upstream's security fixes, which leave every serde shape alone), so the rev is read
/// from the copy's own Cargo.toml and from the sibling crates still locked to it.
#[test]
fn tree_fixture_is_pinned_to_the_locked_openmls_rev() {
    let lock = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../Cargo.lock"));
    let source = format!("git+https://github.com/openmls/openmls?rev={TREE_FIXTURE_OPENMLS_REV}#");
    let package = |name: &str| {
        lock.split("[[package]]")
            .find(|pkg| pkg.contains(&format!("\nname = \"{name}\"\n")))
            .unwrap_or_else(|| panic!("{name} in Cargo.lock"))
    };
    let moved = format!(
        "openmls moved off {TREE_FIXTURE_OPENMLS_REV}: re-run the compact-layout fixture tests \
         against the new rev, and give any layout change a new layout byte (#2158)"
    );
    assert!(package("openmls_traits").contains(&source), "{moved}");
    assert!(
        !package("openmls").contains("\nsource = "),
        "openmls no longer resolves to patches/openmls: {moved}"
    );
    let copy = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../patches/openmls/Cargo.toml"));
    assert!(copy.contains(&format!("({TREE_FIXTURE_OPENMLS_REV})")), "{moved}");
}

/// Golden: the compact layout of a tree written today is byte-for-byte the checked-in one,
/// and decodes back to the very JSON this build writes. Any openmls change to a type inside
/// `TreeSync` that moves the layout fails here.
#[test]
fn compact_tree_layout_is_unchanged() {
    let from_json: TreeSync = tree_codec::decode(TREE_FIXTURE_JSON).expect("JSON fixture decodes");
    assert_eq!(
        tree_codec::encode_compact(&from_json).unwrap(),
        TREE_FIXTURE_COMPACT,
        "the compact layout of the fixture tree changed: this needs a new layout byte"
    );
    let from_compact: TreeSync =
        tree_codec::decode(TREE_FIXTURE_COMPACT).expect("compact fixture decodes");
    assert_eq!(
        serde_json::to_vec(&from_compact).unwrap(),
        TREE_FIXTURE_JSON,
        "the compact fixture must decode to exactly the JSON tree"
    );
    assert!(
        TREE_FIXTURE_COMPACT.len() * 3 < TREE_FIXTURE_JSON.len(),
        "compact {} B vs JSON {} B",
        TREE_FIXTURE_COMPACT.len(),
        TREE_FIXTURE_JSON.len()
    );
}

/// JSON can never be mistaken for the prefix: no JSON text starts with `0x00`.
#[test]
fn a_json_tree_row_never_starts_with_the_prefix() {
    assert_ne!(TREE_FIXTURE_JSON[0], tree_codec::MAGIC);
    assert_eq!(TREE_FIXTURE_COMPACT[..2], [tree_codec::MAGIC, tree_codec::LAYOUT_POSTCARD_V1]);
}

/// A compact Tree row loads the same group as JSON: the same tree, epoch and members, and
/// the group still works. A JSON row an older build left is rewritten compact by its next
/// commit.
#[test]
fn a_compact_tree_row_loads_the_same_group_as_json() {
    let conv = "01JTREECOMPACTROUNDTRIP000";
    let (alice, bob, carol) = (make_db(), make_db(), make_db());
    let (commit2, _) = two_members_plus_valid_commit(conv, &alice, &bob, &carol);
    let before = fingerprint(&bob, conv);
    let json = get_row(&bob, LABEL_TREE, conv).unwrap();

    assert_eq!(json[0], tree_codec::MAGIC, "this build writes the compact layout");
    let tree: TreeSync = tree_codec::decode(&json).unwrap();
    set_row(&bob, LABEL_TREE, conv, &serde_json::to_vec(&tree).unwrap());
    assert_eq!(fingerprint(&bob, conv), before, "JSON and compact load the same group");

    // Still a working group: it seals a message and applies a commit.
    assert!(try_mls_encrypt(&bob, conv, b"over a compact tree").is_some(), "seals");
    assert!(matches!(apply_one(&bob, conv, 1, &commit2), CommitApply::Applied { .. }));
    assert_eq!(
        get_row(&bob, LABEL_TREE, conv).unwrap()[0],
        tree_codec::MAGIC,
        "the commit rewrote the older build's JSON row compact"
    );
}

/// Only the Tree row is compact: the join config (an untagged field postcard cannot read)
/// and every other entity stay JSON.
#[test]
fn only_the_tree_row_is_written_compact() {
    let conv = "01JTREECOMPACTONLYTREE0000";
    let db = make_db();
    create_group(&db, conv, "alice");
    assert_eq!(get_row(&db, LABEL_TREE, conv).unwrap()[..2], [tree_codec::MAGIC, tree_codec::LAYOUT_POSTCARD_V1]);
    for label in [LABEL_CONTEXT, LABEL_STATE, b"MlsGroupJoinConfig".as_slice()] {
        let row = get_row(&db, label, conv).expect("row");
        assert!(serde_json::from_slice::<serde_json::Value>(&row).is_ok(), "{} is JSON", String::from_utf8_lossy(label));
    }
}

/// Every unreadable shape reads as `Unreadable`, never `Absent`, and a missing tree as `Absent`.
#[test]
fn a_tree_row_that_does_not_decode_is_unreadable_not_absent() {
    let conv = "01JTREEUNREADABLE000000000";
    let db = make_db();
    create_group(&db, conv, "alice");
    let good = get_row(&db, LABEL_TREE, conv).unwrap();
    for (shape, bytes) in unreadable_trees() {
        set_row(&db, LABEL_TREE, conv, &bytes);
        assert!(is_unreadable(&load_stored_group(&db, conv)), "{shape}: must be Unreadable");
        assert!(!has_local_group(&db, conv), "{shape}: not held");
    }
    delete_row(&db, LABEL_TREE, conv);
    assert!(matches!(load_stored_group(&db, conv), StoredGroup::Absent));
    set_row(&db, LABEL_TREE, conv, &good);
    assert!(matches!(load_stored_group(&db, conv), StoredGroup::Loaded(_)));
}

// --- head --------------------------------------------------------------------------------

#[test]
fn the_head_reads_epoch_and_pending_commit_without_the_tree() {
    let conv = "01JGROUPHEADREAD0000000000";
    let db = make_db();
    create_group(&db, conv, "alice");
    let before = counters::tree_reads();
    let head = GroupHead::read(&db, conv, 0).expect("head");
    assert_eq!(counters::tree_reads(), before, "a head read never touches the tree");
    assert_eq!(head.position(), (0, 0));
    assert!(!head.pending_commit());

    let provider = PollisProvider::new(&db);
    stage_self_update(&provider, conv, 0).unwrap().expect("staged");
    let head = GroupHead::read(&db, conv, 0).expect("head");
    assert!(head.pending_commit(), "a staged commit shows on the head");
    assert_eq!(head.position(), (0, 0), "a staged commit does not move the epoch");
}

/// A half-deleted group (one of the two rows gone) has no head. A group whose tree alone is
/// gone or unreadable still has one: the head never says the group exists or loads.
#[test]
fn the_head_carries_no_existence_meaning() {
    let conv = "01JGROUPHEADHALFDELETED000";
    for label in [LABEL_CONTEXT, LABEL_STATE] {
        let db = make_db();
        create_group(&db, conv, "alice");
        delete_row(&db, label, conv);
        assert!(GroupHead::read(&db, conv, 0).is_none(), "{} deleted: no head", String::from_utf8_lossy(label));
    }
    let db = make_db();
    create_group(&db, conv, "alice");
    delete_row(&db, LABEL_TREE, conv);
    assert!(GroupHead::read(&db, conv, 0).is_some());
    assert!(matches!(load_stored_group(&db, conv), StoredGroup::Absent), "…yet no group");
    set_row(&db, LABEL_TREE, conv, DAMAGED_COMPACT);
    assert!(GroupHead::read(&db, conv, 0).is_some());
    assert!(is_unreadable(&load_stored_group(&db, conv)), "…yet no loadable group");
}

/// #2224: a history request takes a held lineage's join position without needing it to load.
/// The full load still decides "held": an absent group has none. An unreadable one takes the
/// recorded join, else the head's current epoch (the bar a load would give).
#[test]
fn an_unreadable_group_still_has_a_join_position() {
    let conv = "01JJOINPOSITIONUNREADABLE0";
    let db = make_db();
    create_group(&db, conv, "alice");
    super::join_branch::record_added(&db, conv, 0, 5);
    assert_eq!(join_position(&db, conv), Some((0, 5)));
    break_the_tree(&db, conv, "unreadable");
    assert_eq!(join_position(&db, conv), Some((0, 5)), "the recorded join, without a load");
    db.execute("DELETE FROM mls_kv WHERE scope = 'pollis_first_join'", []).unwrap();
    assert_eq!(join_position(&db, conv), Some((0, 0)), "no recorded join: the head's epoch");
    delete_row(&db, LABEL_CONTEXT, conv);
    assert_eq!(join_position(&db, conv), None, "no head either: nothing to ask from");

    let db = make_db();
    create_group(&db, conv, "alice");
    break_the_tree(&db, conv, "absent");
    assert_eq!(join_position(&db, conv), None, "an absent group is not held");
}

// --- the head sites: "head present, load fails" is a no-op ---------------------------

/// Dangling-commit clear: nothing staged costs no load; a staged commit is cleared; a staged
/// commit on an unreadable group is left exactly as it is.
#[test]
fn the_dangling_commit_clear_loads_only_for_a_staged_commit() {
    let conv = "01JDANGLINGCLEAR0000000000";
    let db = make_db();
    create_group(&db, conv, "alice");
    let before = counters::tree_reads();
    assert!(!super::group_state::clear_dangling_commit(&db, conv, 0));
    assert_eq!(counters::tree_reads(), before, "nothing staged: no load");

    stage_self_update(&PollisProvider::new(&db), conv, 0).unwrap().expect("staged");
    assert!(super::group_state::clear_dangling_commit(&db, conv, 0));
    assert!(!GroupHead::read(&db, conv, 0).unwrap().pending_commit());

    for how in BROKEN {
        let db = make_db();
        create_group(&db, conv, "alice");
        stage_self_update(&PollisProvider::new(&db), conv, 0).unwrap().expect("staged");
        break_the_tree(&db, conv, how);
        let rows = all_rows(&db);
        assert!(!super::group_state::clear_dangling_commit(&db, conv, 0), "{how}");
        assert_eq!(all_rows(&db), rows, "{how}: a group that does not load is never touched");
        assert!(GroupHead::read(&db, conv, 0).unwrap().pending_commit(), "{how}");
    }
}

/// GroupInfo backstop: a group whose head reads and whose tree does not exports nothing, so
/// nothing is published and nothing is confirmed.
#[test]
fn the_group_info_backstop_exports_nothing_for_an_unreadable_group() {
    let conv = "01JGROUPINFOUNREADABLE0000";
    for how in BROKEN {
        let db = make_db();
        create_mls_group_in_suite(&PollisProvider::new(&db), conv, 0, "alice", "alice_dev", CS_PQ).unwrap();
        let provider = PollisProvider::new(&db);
        assert!(super::group_state::export_group_info_blob(&provider, conv, 0).unwrap().is_some());
        break_the_tree(&db, conv, how);
        assert!(GroupHead::read(&db, conv, 0).is_some(), "{how}");
        assert!(super::group_state::export_group_info_blob(&provider, conv, 0).unwrap().is_none(), "{how}");
    }
}

/// Pin and file re-wraps: a current wrap costs no load; a stale one re-wraps under the
/// LOADED group's position; an unreadable group re-wraps nothing.
#[test]
fn the_rewraps_compare_the_head_then_load_and_label_with_the_loaded_group() {
    let conv = "01JREWRAPHEADGATE000000000";
    let db = make_db();
    create_group(&db, conv, "alice");

    let before = counters::tree_reads();
    assert!(crate::commands::pinned_messages::rewrap_kek_if_behind(&db, conv, (0, 0)).is_none());
    assert!(crate::commands::file_keys::rewrap_kek_if_behind(&db, conv, (0, 0)).is_none());
    assert_eq!(counters::tree_reads(), before, "current wraps: no group load, no export");

    self_update_and_merge(&db, conv);
    let pin = crate::commands::pinned_messages::rewrap_kek_if_behind(&db, conv, (0, 0)).expect("pin re-wrap");
    let file = crate::commands::file_keys::rewrap_kek_if_behind(&db, conv, (0, 0)).expect("file re-wrap");
    assert_eq!(pin.position(), (0, 1));
    assert_eq!(file.position(), (0, 1));
    // Wrapped in a later generation than the group holds: not behind.
    assert!(crate::commands::pinned_messages::rewrap_kek_if_behind(&db, conv, (1, 0)).is_none());

    let good = get_row(&db, LABEL_TREE, conv).unwrap();
    for how in BROKEN {
        break_the_tree(&db, conv, how);
        assert!(GroupHead::read_local(&db, conv).unwrap().is_past((0, 0)), "{how}: the head says behind…");
        assert!(crate::commands::pinned_messages::rewrap_kek_if_behind(&db, conv, (0, 0)).is_none(), "{how}: …the load decides");
        assert!(crate::commands::file_keys::rewrap_kek_if_behind(&db, conv, (0, 0)).is_none(), "{how}");
        set_row(&db, LABEL_TREE, conv, &good);
    }
}

// --- Unreadable holds everything ----------------------------------------------------

/// Replay: a commit against an unreadable group applies nothing and deletes nothing.
#[test]
fn an_unreadable_group_is_never_replayed_or_rebuilt() {
    let conv = "01JUNREADABLEREPLAY0000000";
    let (alice, bob, carol) = (make_db(), make_db(), make_db());
    let (commit2, _) = two_members_plus_valid_commit(conv, &alice, &bob, &carol);
    for (shape, bytes) in unreadable_trees() {
        set_row(&bob, LABEL_TREE, conv, &bytes);
        let rows = all_rows(&bob);
        assert!(
            matches!(apply_one(&bob, conv, 1, &commit2), CommitApply::Unreadable),
            "{shape}: held, not recovered"
        );
        assert_eq!(all_rows(&bob), rows, "{shape}: storage untouched");
        assert_eq!(
            MlsDecryptor::open(&bob, conv).err(),
            Some(super::NoDecryptor::Unreadable),
            "{shape}: no decryptor, and not 'no group'"
        );
        assert_eq!(
            try_mls_decrypt_why(&bob, conv, b"x").err().map(|why| why.kind),
            Some(DecryptFailureKind::GroupUnreadable),
            "{shape}"
        );
    }
    assert_eq!(MlsDecryptor::open(&make_db(), conv).err(), Some(super::NoDecryptor::NoGroup));
}

/// Welcome: never replaces an unreadable group.
#[test]
fn a_welcome_never_replaces_an_unreadable_group() {
    let conv = "01JUNREADABLEWELCOME000000";
    let (alice, bob) = (make_db(), make_db());
    create_group(&alice, conv, "alice");
    let kp = gen_key_package(&bob, "bob");
    let (_commit, welcome_bytes) = add_member_to_group(&alice, conv, &kp);
    // Bob holds a group for the same lineage that he cannot read.
    create_group(&bob, conv, "bob");
    set_row(&bob, LABEL_TREE, conv, DAMAGED_COMPACT);
    let group_rows = |db: &rusqlite::Connection| {
        [LABEL_TREE, LABEL_CONTEXT, LABEL_STATE].map(|l| get_row(db, l, conv))
    };
    let before = group_rows(&bob);

    let mut reader: &[u8] = &welcome_bytes;
    let MlsMessageBodyIn::Welcome(welcome) = MlsMessageIn::tls_deserialize(&mut reader).unwrap().extract()
    else {
        panic!("a Welcome");
    };
    let joined = super::welcomes::join_from_welcome(&PollisProvider::new(&bob), welcome, Some(conv));
    assert!(joined.is_err(), "refused");
    assert_eq!(group_rows(&bob), before, "the unreadable group is kept as it was");
}

/// Create (the repair path) never builds over an unreadable group.
#[test]
fn create_never_builds_over_an_unreadable_group() {
    let conv = "01JUNREADABLECREATE0000000";
    let db = make_db();
    create_group(&db, conv, "alice");
    set_row(&db, LABEL_TREE, conv, DAMAGED_COMPACT);
    let before = get_row(&db, LABEL_TREE, conv);
    let created =
        create_mls_group_in_suite(&PollisProvider::new(&db), conv, 0, "alice", "alice_dev", CS_PQ);
    assert!(created.is_err());
    assert_eq!(get_row(&db, LABEL_TREE, conv), before);
    assert!(is_unreadable(&load_stored_group_at(&db, conv, 0)));
}

/// The one way in: no production code calls `MlsGroup::load` except `StoredGroup::read`, so
/// none can fold an unreadable group into "no group" again.
#[test]
fn every_stored_group_load_goes_through_stored_group_read() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &mut files);
    let needle = ["MlsGroup", "::load("].concat();
    let offenders: Vec<String> = files
        .iter()
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            !name.starts_with("tests") && !p.ends_with("commands/mls/provider.rs")
        })
        .filter(|p| std::fs::read_to_string(p).unwrap().contains(&needle))
        .map(|p| p.display().to_string())
        .collect();
    assert!(offenders.is_empty(), "load through StoredGroup::read instead: {offenders:?}");
}

/// The head read is used at exactly its sites (the GroupInfo backstop, the dangling-commit
/// clear, the pin/file re-wrap gate, and the history-request join position once a full load
/// has found the group held); anywhere else it could be mistaken for "the group exists".
#[test]
fn the_head_read_is_used_only_at_its_sites() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
    let uses = |file: &str| {
        let text = std::fs::read_to_string(src.join(file)).unwrap();
        text.lines().filter(|l| l.contains("GroupHead::")).count()
    };
    assert_eq!(uses("mls/group_state.rs"), 2, "ensure_group_info_published + clear_dangling_commit");
    assert_eq!(uses("pinned_messages.rs"), 1, "rewrap_kek_if_behind");
    assert_eq!(uses("file_keys.rs"), 1, "rewrap_kek_if_behind");
    assert_eq!(uses("mls/mod.rs"), 1, "join_position, after the full load found the group held (#2224)");
    let mut elsewhere = Vec::new();
    let mut stack = vec![src.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let rel = path.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
            let allowed = ["mls/group_state.rs", "pinned_messages.rs", "file_keys.rs", "mls/provider.rs", "mls/mod.rs"];
            let name = path.file_name().unwrap().to_string_lossy();
            if allowed.contains(&rel.as_str()) || name.starts_with("tests") {
                continue;
            }
            if std::fs::read_to_string(&path).unwrap_or_default().contains("GroupHead") {
                elsewhere.push(rel);
            }
        }
    }
    assert!(elsewhere.is_empty(), "GroupHead used outside its sites: {elsewhere:?}");
}

/// A generation hop stops at an unreadable successor wherever it sits before the first
/// readable one: gen+1 absent and gen+2 unreadable stays put too (#2158).
#[test]
fn a_generation_hop_never_passes_an_unreadable_successor() {
    use super::group_state::{stored_successor, Successor};
    let conv = "01JHOPUNREADABLE0000000000";
    let gen_key = |g: i64| {
        let mut key = LABEL_TREE.to_vec();
        key.extend_from_slice(&serde_json::to_vec(&super::generation::mls_group_id(conv, g)).unwrap());
        key.extend_from_slice(&openmls_traits::storage::CURRENT_VERSION.to_be_bytes());
        key
    };
    let damage = |db: &rusqlite::Connection, g: i64| {
        db.execute(
            "UPDATE mls_kv SET value = ?2 WHERE scope = x'' AND key = ?1",
            rusqlite::params![gen_key(g), DAMAGED_COMPACT],
        )
        .unwrap();
    };
    let create = |db: &rusqlite::Connection, g: i64| {
        create_mls_group_in_suite(&PollisProvider::new(db), conv, g, "alice", "alice_dev", CS_PQ).unwrap();
    };

    let db = make_db();
    create(&db, 0);
    assert_eq!(stored_successor(&db, conv, 0), Successor::None);
    create(&db, 2);
    assert_eq!(stored_successor(&db, conv, 0), Successor::Stored(2));
    damage(&db, 2);
    assert_eq!(stored_successor(&db, conv, 0), Successor::Unreadable(2), "gen+1 absent, gen+2 unreadable");
    create(&db, 1);
    assert_eq!(stored_successor(&db, conv, 0), Successor::Stored(1), "a readable gen+1 is the nearest");
    damage(&db, 1);
    assert_eq!(stored_successor(&db, conv, 0), Successor::Unreadable(1));
}

/// An external join into a newer lineage never leaves an unreadable one behind (#2158).
#[test]
fn an_external_join_never_leaves_an_unreadable_lineage_behind() {
    let conv = "01JJOINPASTUNREADABLE00000";
    let db = make_db();
    create_group(&db, conv, "alice");
    assert!(StoredGroup::first_unreadable(&db, conv, 1).is_none());
    set_row(&db, LABEL_TREE, conv, DAMAGED_COMPACT);
    assert_eq!(StoredGroup::first_unreadable(&db, conv, 1).map(|(g, _)| g), Some(0), "gen 0 is behind gen 1");
    assert_eq!(StoredGroup::first_unreadable(&db, conv, 0).map(|(g, _)| g), Some(0));
}

/// A Welcome into a later lineage is adopted over an empty predecessor only when nothing in
/// between is unreadable: gen 0 absent, gen 1 unreadable, gen 2 joined stays put (#2158).
#[test]
fn a_welcome_is_never_adopted_past_an_unreadable_lineage() {
    let conv = "01JADOPTPASTUNREADABLE0000";
    let tree_key = |g: i64| {
        let mut key = LABEL_TREE.to_vec();
        key.extend_from_slice(&serde_json::to_vec(&super::generation::mls_group_id(conv, g)).unwrap());
        key.extend_from_slice(&openmls_traits::storage::CURRENT_VERSION.to_be_bytes());
        key
    };
    let db = make_db();
    for g in [1, 2] {
        create_mls_group_in_suite(&PollisProvider::new(&db), conv, g, "alice", "alice_dev", CS_PQ).unwrap();
    }
    assert!(matches!(load_stored_group_at(&db, conv, 0), StoredGroup::Absent));
    db.execute(
        "UPDATE mls_kv SET value = ?2 WHERE scope = x'' AND key = ?1",
        rusqlite::params![tree_key(1), DAMAGED_COMPACT],
    )
    .unwrap();
    assert_eq!(super::welcomes::adoptable(&db, conv, 2), None, "gen 1 unreadable: no adoption");
    db.execute("DELETE FROM mls_kv WHERE scope = x'' AND key = ?1", [tree_key(1)]).unwrap();
    assert_eq!(super::welcomes::adoptable(&db, conv, 2), Some(0), "gen 1 gone: adopt over gen 0");
    assert_eq!(super::welcomes::adoptable(&db, conv, 0), None, "not a later lineage");
}
