//! MLS StorageProvider backed by the local SQLite `mls_kv` table.
//!
//! Implements `openmls_traits::storage::StorageProvider<CURRENT_VERSION>`.
//!
//! Key layout (mirrors openmls_memory_storage):
//!   scope = the entity-type label (e.g. b"KeyPackage", b"Tree", …)
//!   key   = serde_json-serialised lookup key + VERSION as 2-byte big-endian suffix
//!   value = serde_json-serialised entity (or JSON array of byte-arrays for lists), except the
//!           Tree row, written in the compact encoding in [`tree_codec`] (#2158; older rows
//!           stay JSON until their next commit and are read forever)

use openmls_traits::storage::{traits, Entity, StorageProvider, CURRENT_VERSION};
use rusqlite::Connection;
use serde::Serialize;

const KEY_PACKAGE_LABEL: &[u8] = b"KeyPackage";
const PSK_LABEL: &[u8] = b"Psk";
const ENCRYPTION_KEY_PAIR_LABEL: &[u8] = b"EncryptionKeyPair";
const SIGNATURE_KEY_PAIR_LABEL: &[u8] = b"SignatureKeyPair";
const EPOCH_KEY_PAIRS_LABEL: &[u8] = b"EpochKeyPairs";
const TREE_LABEL: &[u8] = b"Tree";
const GROUP_CONTEXT_LABEL: &[u8] = b"GroupContext";
const INTERIM_TRANSCRIPT_HASH_LABEL: &[u8] = b"InterimTranscriptHash";
const CONFIRMATION_TAG_LABEL: &[u8] = b"ConfirmationTag";
const JOIN_CONFIG_LABEL: &[u8] = b"MlsGroupJoinConfig";
const OWN_LEAF_NODES_LABEL: &[u8] = b"OwnLeafNodes";
const GROUP_STATE_LABEL: &[u8] = b"GroupState";
const QUEUED_PROPOSAL_LABEL: &[u8] = b"QueuedProposal";
const PROPOSAL_QUEUE_REFS_LABEL: &[u8] = b"ProposalQueueRefs";
const OWN_LEAF_NODE_INDEX_LABEL: &[u8] = b"OwnLeafNodeIndex";
const EPOCH_SECRETS_LABEL: &[u8] = b"EpochSecrets";
const RESUMPTION_PSK_STORE_LABEL: &[u8] = b"ResumptionPsk";
const MESSAGE_SECRETS_LABEL: &[u8] = b"MessageSecrets";

#[derive(Debug, thiserror::Error)]
pub enum MlsStorageError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serde: {0}")]
    Serde(#[from] serde_json::Error),
    /// A Tree row in the compact encoding that did not decode (#2158). Surfaced, never read
    /// as "no group".
    #[error("tree row (compact encoding): {0}")]
    Postcard(#[from] postcard::Error),
    /// A Tree row whose layout byte this build does not know (#2158): written by a newer
    /// build, or damaged.
    #[error("tree row: unknown layout {0:#04x}")]
    UnknownTreeLayout(u8),
    /// A compact Tree row with bytes after its tree (#2158): damaged, never read as a tree.
    #[error("tree row: {0} byte(s) after the tree")]
    TrailingTreeBytes(usize),
}

impl From<MlsStorageError> for crate::error::Error {
    fn from(e: MlsStorageError) -> Self {
        crate::error::Error::Other(anyhow::anyhow!("MLS storage: {e}"))
    }
}

/// The Tree row's encodings (#2158).
///
/// A row is either the JSON every build has written, or a Pollis-owned prefix followed by
/// a compact binary body:
///
/// ```text
///   [MAGIC = 0x00] [layout byte] [body]
/// ```
///
/// JSON text never starts with `0x00` (RFC 8259: a value or whitespace), so the first
/// byte tells the two apart, and JSON rows are read forever: an idle group's tree is only
/// rewritten by its next commit.
///
/// The compact body is postcard, which is NOT self-describing: a field openmls adds,
/// removes or reorders in any type inside `TreeSync` changes the layout, where JSON would
/// have absorbed it. The layout byte names the layout, so a change gets a new byte and a
/// migration instead of a misread; the golden fixture in this module's tests fails any
/// openmls bump that moves it. A body that does not decode, or a layout byte this build
/// does not know, is an error, so the group reads as unreadable (held), never as absent.
pub(crate) mod tree_codec {
    use super::MlsStorageError;

    /// First byte of a prefixed Tree row.
    pub(crate) const MAGIC: u8 = 0x00;

    /// postcard of openmls `TreeSync` at the openmls rev pinned in `Cargo.lock`
    /// (`tests::TREE_FIXTURE_OPENMLS_REV`).
    pub(crate) const LAYOUT_POSTCARD_V1: u8 = 0x01;

    /// Decode a stored Tree row in either encoding.
    pub(crate) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, MlsStorageError> {
        match bytes {
            [MAGIC, LAYOUT_POSTCARD_V1, body @ ..] => {
                // The body must be exactly one tree: bytes left over mean a damaged row.
                let (tree, rest) = postcard::take_from_bytes(body)?;
                if !rest.is_empty() {
                    return Err(MlsStorageError::TrailingTreeBytes(rest.len()));
                }
                Ok(tree)
            }
            [MAGIC, layout, ..] => Err(MlsStorageError::UnknownTreeLayout(*layout)),
            [MAGIC] => Err(MlsStorageError::UnknownTreeLayout(MAGIC)),
            json => Ok(serde_json::from_slice(json)?),
        }
    }

    /// Encode a Tree in the compact layout [`LAYOUT_POSTCARD_V1`]: what `write_tree` writes.
    ///
    /// Written only from the release after the reader shipped (#2158's follow-up): a build
    /// older than the reader would read this row as unreadable.
    pub(crate) fn encode_compact<T: serde::Serialize>(tree: &T) -> Result<Vec<u8>, MlsStorageError> {
        let mut out = vec![MAGIC, LAYOUT_POSTCARD_V1];
        out.extend_from_slice(&postcard::to_allocvec(tree)?);
        Ok(out)
    }
}

/// Test-harness only: one lineage's raw Tree row, so an integration test can stage what an
/// interrupted delete, damage or another build would leave behind (#2158).
#[cfg(feature = "test-harness")]
pub mod tree_rows {
    use super::{build_key, tree_codec, CURRENT_VERSION, TREE_LABEL};
    use rusqlite::{Connection, OptionalExtension};

    fn key(conversation_id: &str, generation: i64) -> Vec<u8> {
        let group_id = crate::commands::mls::generation::mls_group_id(conversation_id, generation);
        build_key::<CURRENT_VERSION>(
            TREE_LABEL,
            serde_json::to_vec(&group_id).expect("group id serializes"),
        )
    }

    /// The stored Tree row, as bytes.
    pub fn get(conn: &Connection, conversation_id: &str, generation: i64) -> Option<Vec<u8>> {
        conn.query_row(
            "SELECT value FROM mls_kv WHERE scope = ?1 AND key = ?2",
            rusqlite::params![b"" as &[u8], key(conversation_id, generation)],
            |row| row.get(0),
        )
        .optional()
        .expect("read tree row")
    }

    /// Overwrite the Tree row with `bytes`.
    pub fn set(conn: &Connection, conversation_id: &str, generation: i64, bytes: &[u8]) {
        conn.execute(
            "INSERT OR REPLACE INTO mls_kv (scope, key, value) VALUES (?1, ?2, ?3)",
            rusqlite::params![b"" as &[u8], key(conversation_id, generation), bytes],
        )
        .expect("write tree row");
    }

    /// Delete the Tree row alone, as a delete interrupted after it would.
    pub fn delete(conn: &Connection, conversation_id: &str, generation: i64) {
        conn.execute(
            "DELETE FROM mls_kv WHERE scope = ?1 AND key = ?2",
            rusqlite::params![b"" as &[u8], key(conversation_id, generation)],
        )
        .expect("delete tree row");
    }

    /// Re-encode a compact Tree row as JSON, as a build before the compact writer left it.
    pub fn rewrite_json(conn: &Connection, conversation_id: &str, generation: i64) {
        let compact = get(conn, conversation_id, generation).expect("a tree row");
        let tree: openmls::treesync::TreeSync = tree_codec::decode(&compact).expect("decode tree row");
        set(
            conn,
            conversation_id,
            generation,
            &serde_json::to_vec(&tree).expect("encode tree row"),
        );
    }

    /// Re-encode a JSON Tree row in the compact layout, as this build writes it.
    pub fn rewrite_compact(conn: &Connection, conversation_id: &str, generation: i64) {
        let json = get(conn, conversation_id, generation).expect("a tree row");
        let tree: openmls::treesync::TreeSync = tree_codec::decode(&json).expect("decode tree row");
        set(
            conn,
            conversation_id,
            generation,
            &tree_codec::encode_compact(&tree).expect("encode tree row"),
        );
    }
}

/// Builds the composite storage key: label || serialised_key || VERSION (2 bytes BE).
fn build_key<const V: u16>(label: &[u8], key_bytes: Vec<u8>) -> Vec<u8> {
    let mut out = label.to_vec();
    out.extend_from_slice(&key_bytes);
    out.extend_from_slice(&V.to_be_bytes());
    out
}

fn epoch_key_pairs_id<const V: u16>(
    group_id: &impl Serialize,
    epoch: &impl Serialize,
    leaf_index: u32,
) -> Result<Vec<u8>, MlsStorageError> {
    let mut key = serde_json::to_vec(group_id)?;
    key.extend_from_slice(&serde_json::to_vec(epoch)?);
    key.extend_from_slice(&serde_json::to_vec(&leaf_index)?);
    Ok(key)
}

/// Per-thread count of `mls_kv` statements, so tests assert a hot path's shape, not its timing (#875).
/// **Per-thread**: tests run concurrently, and MLS storage ops are synchronous, so measured sections must not `.await`.
#[cfg(any(test, feature = "test-harness"))]
pub mod counters {
    use std::cell::Cell;

    thread_local! {
        pub(super) static READS: Cell<u64> = const { Cell::new(0) };
        pub(super) static WRITES: Cell<u64> = const { Cell::new(0) };
        pub(super) static TREE_READS: Cell<u64> = const { Cell::new(0) };
    }

    pub(super) static TREE_READS_ALL: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);

    /// Tree rows read on THIS thread so far: one per full `MlsGroup::load` (#2158), none
    /// for a head read.
    pub fn tree_reads() -> u64 {
        TREE_READS.with(|c| c.get())
    }

    /// [`tree_reads`] across every thread of the process, for a serial integration test
    /// whose pass hops threads at its awaits.
    pub fn tree_reads_all_threads() -> u64 {
        TREE_READS_ALL.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `(reads, writes)` executed against `mls_kv` on THIS thread so far.
    pub fn snapshot() -> (u64, u64) {
        (READS.with(|c| c.get()), WRITES.with(|c| c.get()))
    }

    /// `(reads, writes)` executed since `before`, as returned by [`snapshot`].
    pub fn since(before: (u64, u64)) -> (u64, u64) {
        let (r, w) = snapshot();
        (r - before.0, w - before.1)
    }
}

#[cfg(any(test, feature = "test-harness"))]
#[inline]
fn count_read() {
    counters::READS.with(|c| c.set(c.get() + 1));
}

#[cfg(not(any(test, feature = "test-harness")))]
#[inline(always)]
fn count_read() {}

#[cfg(any(test, feature = "test-harness"))]
#[inline]
fn count_write() {
    counters::WRITES.with(|c| c.set(c.get() + 1));
}

#[cfg(not(any(test, feature = "test-harness")))]
#[inline(always)]
fn count_write() {}

#[cfg(any(test, feature = "test-harness"))]
#[inline]
fn count_tree_read() {
    counters::TREE_READS.with(|c| c.set(c.get() + 1));
    counters::TREE_READS_ALL.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(not(any(test, feature = "test-harness")))]
#[inline(always)]
fn count_tree_read() {}

/// Thin wrapper around a `rusqlite::Connection` that maps all MLS storage
/// operations to the `mls_kv(scope, key, value)` table.
///
/// Borrows `&Connection`, so it cannot outlive the local DB guard.
pub struct MlsStore<'a> {
    conn: &'a Connection,
}

impl<'a> MlsStore<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Borrow the connection, for sibling modules' custom `mls_kv` rows.
    pub fn raw_conn(&self) -> &Connection {
        self.conn
    }

    // `prepare_cached`: three fixed statements run a dozen-plus times per MLS message.
    fn raw_write(&self, storage_key: Vec<u8>, value: Vec<u8>) -> Result<(), MlsStorageError> {
        count_write();
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO mls_kv (scope, key, value) VALUES (?1, ?2, ?3)")?
            .execute(rusqlite::params![b"" as &[u8], storage_key, value])?;
        Ok(())
    }

    fn raw_read(&self, storage_key: &[u8]) -> Result<Option<Vec<u8>>, MlsStorageError> {
        count_read();
        let mut stmt = self
            .conn
            .prepare_cached("SELECT value FROM mls_kv WHERE scope = ?1 AND key = ?2")?;
        match stmt.query_row(rusqlite::params![b"" as &[u8], storage_key], |row| {
            row.get::<_, Vec<u8>>(0)
        }) {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn raw_delete(&self, storage_key: &[u8]) -> Result<(), MlsStorageError> {
        count_write();
        self.conn
            .prepare_cached("DELETE FROM mls_kv WHERE scope = ?1 AND key = ?2")?
            .execute(rusqlite::params![b"" as &[u8], storage_key])?;
        Ok(())
    }

    fn write<const V: u16>(
        &self,
        label: &[u8],
        key: &[u8],
        value: Vec<u8>,
    ) -> Result<(), MlsStorageError> {
        let storage_key = build_key::<V>(label, key.to_vec());
        self.raw_write(storage_key, value)
    }

    fn read<const V: u16, Ent: Entity<V>>(
        &self,
        label: &[u8],
        key: &[u8],
    ) -> Result<Option<Ent>, MlsStorageError> {
        let storage_key = build_key::<V>(label, key.to_vec());
        match self.raw_read(&storage_key)? {
            Some(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            None => Ok(None),
        }
    }

    fn delete<const V: u16>(
        &self,
        label: &[u8],
        key: &[u8],
    ) -> Result<(), MlsStorageError> {
        let storage_key = build_key::<V>(label, key.to_vec());
        self.raw_delete(&storage_key)
    }

    // Lists are JSON arrays of byte-arrays, matching openmls_memory_storage.

    fn read_list<const V: u16, Ent: Entity<V>>(
        &self,
        label: &[u8],
        key: &[u8],
    ) -> Result<Vec<Ent>, MlsStorageError> {
        let mut storage_key = label.to_vec();
        storage_key.extend_from_slice(key);
        storage_key.extend_from_slice(&V.to_be_bytes());
        match self.raw_read(&storage_key)? {
            None => Ok(vec![]),
            Some(bytes) => {
                let list: Vec<Vec<u8>> = serde_json::from_slice(&bytes)?;
                list.iter()
                    .map(|item| Ok(serde_json::from_slice(item)?))
                    .collect()
            }
        }
    }

    fn append<const V: u16>(
        &self,
        label: &[u8],
        key: &[u8],
        value: Vec<u8>,
    ) -> Result<(), MlsStorageError> {
        let mut storage_key = label.to_vec();
        storage_key.extend_from_slice(key);
        storage_key.extend_from_slice(&V.to_be_bytes());

        let mut list: Vec<Vec<u8>> = match self.raw_read(&storage_key)? {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => vec![],
        };
        list.push(value);
        self.raw_write(storage_key, serde_json::to_vec(&list)?)
    }

    fn remove_item<const V: u16>(
        &self,
        label: &[u8],
        key: &[u8],
        value: Vec<u8>,
    ) -> Result<(), MlsStorageError> {
        let mut storage_key = label.to_vec();
        storage_key.extend_from_slice(key);
        storage_key.extend_from_slice(&V.to_be_bytes());

        let mut list: Vec<Vec<u8>> = match self.raw_read(&storage_key)? {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => return Ok(()),
        };
        if let Some(pos) = list.iter().position(|item| item == &value) {
            list.remove(pos);
        }
        self.raw_write(storage_key, serde_json::to_vec(&list)?)
    }
}

impl StorageProvider<CURRENT_VERSION> for MlsStore<'_> {
    type Error = MlsStorageError;

    fn write_mls_join_config<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MlsGroupJoinConfig: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        config: &MlsGroupJoinConfig,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            JOIN_CONFIG_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(config)?,
        )
    }

    fn append_own_leaf_node<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNode: traits::LeafNode<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        leaf_node: &LeafNode,
    ) -> Result<(), Self::Error> {
        self.append::<CURRENT_VERSION>(
            OWN_LEAF_NODES_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(leaf_node)?,
        )
    }

    fn queue_proposal<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
        QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        proposal_ref: &ProposalRef,
        proposal: &QueuedProposal,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            QUEUED_PROPOSAL_LABEL,
            &serde_json::to_vec(&(group_id, proposal_ref))?,
            serde_json::to_vec(proposal)?,
        )?;
        self.append::<CURRENT_VERSION>(
            PROPOSAL_QUEUE_REFS_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(proposal_ref)?,
        )
    }

    fn write_tree<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        TreeSync: traits::TreeSync<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        tree: &TreeSync,
    ) -> Result<(), Self::Error> {
        // Compact (#2158): 3.6x smaller than JSON and ~10x faster to load. Every other
        // entity stays JSON (`MlsGroupJoinConfig` has an untagged field postcard cannot read).
        self.write::<CURRENT_VERSION>(
            TREE_LABEL,
            &serde_json::to_vec(group_id)?,
            tree_codec::encode_compact(tree)?,
        )
    }

    fn write_interim_transcript_hash<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        interim_transcript_hash: &InterimTranscriptHash,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            INTERIM_TRANSCRIPT_HASH_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(interim_transcript_hash)?,
        )
    }

    fn write_context<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupContext: traits::GroupContext<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_context: &GroupContext,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            GROUP_CONTEXT_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(group_context)?,
        )
    }

    fn write_confirmation_tag<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        confirmation_tag: &ConfirmationTag,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            CONFIRMATION_TAG_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(confirmation_tag)?,
        )
    }

    fn write_group_state<
        GroupState: traits::GroupState<CURRENT_VERSION>,
        GroupId: traits::GroupId<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_state: &GroupState,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            GROUP_STATE_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(group_state)?,
        )
    }

    fn write_message_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MessageSecrets: traits::MessageSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        message_secrets: &MessageSecrets,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            MESSAGE_SECRETS_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(message_secrets)?,
        )
    }

    fn write_resumption_psk_store<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ResumptionPskStore: traits::ResumptionPskStore<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        resumption_psk_store: &ResumptionPskStore,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            RESUMPTION_PSK_STORE_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(resumption_psk_store)?,
        )
    }

    fn write_own_leaf_index<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNodeIndex: traits::LeafNodeIndex<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        own_leaf_index: &LeafNodeIndex,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            OWN_LEAF_NODE_INDEX_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(own_leaf_index)?,
        )
    }

    fn write_group_epoch_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupEpochSecrets: traits::GroupEpochSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_epoch_secrets: &GroupEpochSecrets,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            EPOCH_SECRETS_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(group_epoch_secrets)?,
        )
    }

    fn write_signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
        SignatureKeyPair: traits::SignatureKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
        signature_key_pair: &SignatureKeyPair,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            SIGNATURE_KEY_PAIR_LABEL,
            &serde_json::to_vec(public_key)?,
            serde_json::to_vec(signature_key_pair)?,
        )
    }

    fn write_encryption_key_pair<
        EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &EncryptionKey,
        key_pair: &HpkeKeyPair,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            ENCRYPTION_KEY_PAIR_LABEL,
            &serde_json::to_vec(public_key)?,
            serde_json::to_vec(key_pair)?,
        )
    }

    fn write_encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
        key_pairs: &[HpkeKeyPair],
    ) -> Result<(), Self::Error> {
        let key = epoch_key_pairs_id::<CURRENT_VERSION>(group_id, epoch, leaf_index)?;
        self.write::<CURRENT_VERSION>(EPOCH_KEY_PAIRS_LABEL, &key, serde_json::to_vec(key_pairs)?)
    }

    fn write_key_package<
        HashReference: traits::HashReference<CURRENT_VERSION>,
        KeyPackage: traits::KeyPackage<CURRENT_VERSION>,
    >(
        &self,
        hash_ref: &HashReference,
        key_package: &KeyPackage,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            KEY_PACKAGE_LABEL,
            &serde_json::to_vec(hash_ref)?,
            serde_json::to_vec(key_package)?,
        )
    }

    fn write_psk<
        PskId: traits::PskId<CURRENT_VERSION>,
        PskBundle: traits::PskBundle<CURRENT_VERSION>,
    >(
        &self,
        psk_id: &PskId,
        psk: &PskBundle,
    ) -> Result<(), Self::Error> {
        self.write::<CURRENT_VERSION>(
            PSK_LABEL,
            &serde_json::to_vec(psk_id)?,
            serde_json::to_vec(psk)?,
        )
    }

    fn mls_group_join_config<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MlsGroupJoinConfig: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<MlsGroupJoinConfig>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(JOIN_CONFIG_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn own_leaf_nodes<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNode: traits::LeafNode<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Vec<LeafNode>, Self::Error> {
        self.read_list::<CURRENT_VERSION, _>(OWN_LEAF_NODES_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn queued_proposal_refs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Vec<ProposalRef>, Self::Error> {
        self.read_list::<CURRENT_VERSION, _>(
            PROPOSAL_QUEUE_REFS_LABEL,
            &serde_json::to_vec(group_id)?,
        )
    }

    fn queued_proposals<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
        QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Vec<(ProposalRef, QueuedProposal)>, Self::Error> {
        let refs: Vec<ProposalRef> = self.read_list::<CURRENT_VERSION, _>(
            PROPOSAL_QUEUE_REFS_LABEL,
            &serde_json::to_vec(group_id)?,
        )?;
        refs.into_iter()
            .map(|proposal_ref| {
                let key = serde_json::to_vec(&(group_id, &proposal_ref))?;
                let proposal: QueuedProposal = self
                    .read::<CURRENT_VERSION, _>(QUEUED_PROPOSAL_LABEL, &key)?
                    .ok_or_else(|| {
                        serde_json::Error::io(std::io::Error::other("missing queued proposal"))
                    })?;
                Ok((proposal_ref, proposal))
            })
            .collect()
    }

    fn tree<GroupId: traits::GroupId<CURRENT_VERSION>, TreeSync: traits::TreeSync<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<TreeSync>, Self::Error> {
        // Either encoding (#2158); every full group load reads this row once.
        count_tree_read();
        let storage_key = build_key::<CURRENT_VERSION>(TREE_LABEL, serde_json::to_vec(group_id)?);
        match self.raw_read(&storage_key)? {
            Some(bytes) => Ok(Some(tree_codec::decode(&bytes)?)),
            None => Ok(None),
        }
    }

    fn group_context<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupContext: traits::GroupContext<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<GroupContext>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(GROUP_CONTEXT_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn interim_transcript_hash<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<InterimTranscriptHash>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(
            INTERIM_TRANSCRIPT_HASH_LABEL,
            &serde_json::to_vec(group_id)?,
        )
    }

    fn confirmation_tag<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<ConfirmationTag>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(CONFIRMATION_TAG_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn group_state<
        GroupState: traits::GroupState<CURRENT_VERSION>,
        GroupId: traits::GroupId<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<GroupState>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(GROUP_STATE_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn message_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MessageSecrets: traits::MessageSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<MessageSecrets>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(MESSAGE_SECRETS_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn resumption_psk_store<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ResumptionPskStore: traits::ResumptionPskStore<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<ResumptionPskStore>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(
            RESUMPTION_PSK_STORE_LABEL,
            &serde_json::to_vec(group_id)?,
        )
    }

    fn own_leaf_index<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNodeIndex: traits::LeafNodeIndex<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<LeafNodeIndex>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(OWN_LEAF_NODE_INDEX_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn group_epoch_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupEpochSecrets: traits::GroupEpochSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<Option<GroupEpochSecrets>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(EPOCH_SECRETS_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
        SignatureKeyPair: traits::SignatureKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
    ) -> Result<Option<SignatureKeyPair>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(
            SIGNATURE_KEY_PAIR_LABEL,
            &serde_json::to_vec(public_key)?,
        )
    }

    fn encryption_key_pair<
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
        EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>,
    >(
        &self,
        public_key: &EncryptionKey,
    ) -> Result<Option<HpkeKeyPair>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(
            ENCRYPTION_KEY_PAIR_LABEL,
            &serde_json::to_vec(public_key)?,
        )
    }

    fn encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
    ) -> Result<Vec<HpkeKeyPair>, Self::Error> {
        let key = epoch_key_pairs_id::<CURRENT_VERSION>(group_id, epoch, leaf_index)?;
        let storage_key = build_key::<CURRENT_VERSION>(EPOCH_KEY_PAIRS_LABEL, key);
        match self.raw_read(&storage_key)? {
            None => Ok(vec![]),
            Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
        }
    }

    fn key_package<
        KeyPackageRef: traits::HashReference<CURRENT_VERSION>,
        KeyPackage: traits::KeyPackage<CURRENT_VERSION>,
    >(
        &self,
        hash_ref: &KeyPackageRef,
    ) -> Result<Option<KeyPackage>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(KEY_PACKAGE_LABEL, &serde_json::to_vec(hash_ref)?)
    }

    fn psk<
        PskBundle: traits::PskBundle<CURRENT_VERSION>,
        PskId: traits::PskId<CURRENT_VERSION>,
    >(
        &self,
        psk_id: &PskId,
    ) -> Result<Option<PskBundle>, Self::Error> {
        self.read::<CURRENT_VERSION, _>(PSK_LABEL, &serde_json::to_vec(psk_id)?)
    }

    fn remove_proposal<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        proposal_ref: &ProposalRef,
    ) -> Result<(), Self::Error> {
        self.remove_item::<CURRENT_VERSION>(
            PROPOSAL_QUEUE_REFS_LABEL,
            &serde_json::to_vec(group_id)?,
            serde_json::to_vec(proposal_ref)?,
        )?;
        self.delete::<CURRENT_VERSION>(
            QUEUED_PROPOSAL_LABEL,
            &serde_json::to_vec(&(group_id, proposal_ref))?,
        )
    }

    fn delete_own_leaf_nodes<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(OWN_LEAF_NODES_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_group_config<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(JOIN_CONFIG_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_tree<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(TREE_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_confirmation_tag<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(CONFIRMATION_TAG_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_group_state<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(GROUP_STATE_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_context<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(GROUP_CONTEXT_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_interim_transcript_hash<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(
            INTERIM_TRANSCRIPT_HASH_LABEL,
            &serde_json::to_vec(group_id)?,
        )
    }

    fn delete_message_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(MESSAGE_SECRETS_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_all_resumption_psk_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(RESUMPTION_PSK_STORE_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_own_leaf_index<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(OWN_LEAF_NODE_INDEX_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_group_epoch_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(EPOCH_SECRETS_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn clear_proposal_queue<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> Result<(), Self::Error> {
        let refs: Vec<ProposalRef> = self.read_list::<CURRENT_VERSION, _>(
            PROPOSAL_QUEUE_REFS_LABEL,
            &serde_json::to_vec(group_id)?,
        )?;
        for proposal_ref in &refs {
            let key = serde_json::to_vec(&(group_id, proposal_ref))?;
            self.delete::<CURRENT_VERSION>(QUEUED_PROPOSAL_LABEL, &key)?;
        }
        self.delete::<CURRENT_VERSION>(PROPOSAL_QUEUE_REFS_LABEL, &serde_json::to_vec(group_id)?)
    }

    fn delete_signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(
            SIGNATURE_KEY_PAIR_LABEL,
            &serde_json::to_vec(public_key)?,
        )
    }

    fn delete_encryption_key_pair<EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>>(
        &self,
        public_key: &EncryptionKey,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(
            ENCRYPTION_KEY_PAIR_LABEL,
            &serde_json::to_vec(public_key)?,
        )
    }

    fn delete_encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
    ) -> Result<(), Self::Error> {
        let key = epoch_key_pairs_id::<CURRENT_VERSION>(group_id, epoch, leaf_index)?;
        self.delete::<CURRENT_VERSION>(EPOCH_KEY_PAIRS_LABEL, &key)
    }

    fn delete_key_package<KeyPackageRef: traits::HashReference<CURRENT_VERSION>>(
        &self,
        hash_ref: &KeyPackageRef,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(KEY_PACKAGE_LABEL, &serde_json::to_vec(hash_ref)?)
    }

    fn delete_psk<PskKey: traits::PskId<CURRENT_VERSION>>(
        &self,
        psk_id: &PskKey,
    ) -> Result<(), Self::Error> {
        self.delete::<CURRENT_VERSION>(PSK_LABEL, &serde_json::to_vec(psk_id)?)
    }
}
