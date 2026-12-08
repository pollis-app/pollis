//! Thin wrappers over production code for the detached `fuzz/` crate (#1537).

pub use super::framing::{
    classify, pad, pad_claim, pad_receipt, pad_redaction, pad_threaded, strip, thread_of, Frame, ReceiptKind,
};
pub use rusqlite;

/// [`super::ingest`]'s per-epoch decrypt order: the run of `(conversation,
/// envelope)` indices sorted by the DS's group-wide arrival position.
pub fn into_sealing_order(run: &mut [(usize, usize)], arrival: &[Vec<Option<i64>>]) {
    super::ingest::into_sealing_order(run, arrival)
}

/// One catch-up's envelopes, bucketed per listed conversation the way ingest
/// buckets them: `(conversation, [(envelope id, seq)])` in listing order, plus
/// each envelope's arrival position in the same shape.
pub type Partitioned = (Vec<(String, Vec<(String, i64)>)>, Vec<Vec<Option<i64>>>);

/// [`super::ingest`]'s partition of a catch-up envelope list.
pub fn partition_envelopes(
    conversation_ids: Vec<String>,
    envelopes: Vec<pollis_api::directory::EnvelopeWire>,
) -> Partitioned {
    let (per_conv, arrival) = super::ingest::partition_envelopes(conversation_ids, envelopes);
    let per_conv = per_conv
        .into_iter()
        .map(|(cid, envs)| (cid, envs.into_iter().map(|e| (e.0, e.7)).collect()))
        .collect();
    (per_conv, arrival)
}

/// The outbox's row transitions on a fresh local schema, one connection.
///
/// Building the schema is most of an iteration's cost (#2229), so a target builds one `Outbox`
/// and calls [`Outbox::reset`] per input instead of building a new one.
pub struct Outbox {
    conn: rusqlite::Connection,
    /// The tables a fresh schema leaves empty, which [`Outbox::reset`] empties again.
    cleared: Vec<String>,
    /// The full-text indexes, whose segments outlive the rows they indexed.
    indexes: Vec<String>,
}

impl Outbox {
    pub fn new() -> crate::error::Result<Self> {
        let conn = rusqlite::Connection::open_in_memory()?;
        crate::db::local::apply_local_schema(&conn)?;
        let (cleared, indexes) = empty_tables(&conn)?;
        Ok(Self { conn, cleared, indexes })
    }

    /// Back to the state [`Outbox::new`] leaves, without rebuilding the schema: the emptied
    /// tables, and each full-text index, which keeps its segments after its rows are gone.
    pub fn reset(&self) -> crate::error::Result<()> {
        let mut sql = String::from("BEGIN;");
        for table in &self.cleared {
            sql.push_str(&format!("DELETE FROM \"{table}\";"));
        }
        for index in &self.indexes {
            sql.push_str(&format!("INSERT INTO \"{index}\"(\"{index}\") VALUES ('delete-all');"));
        }
        sql.push_str("COMMIT;");
        self.conn.execute_batch(&sql)?;
        Ok(())
    }

    /// A send's first step: store the row, or adopt the one already there.
    /// `Ok(true)` when the id was already delivered.
    pub fn enqueue(
        &self,
        id: &str,
        conversation_id: &str,
        sender_id: &str,
        content: &str,
        sent_at: &str,
    ) -> crate::error::Result<bool> {
        let queued = super::outbox::Queued {
            id: id.to_string(),
            conversation_id: conversation_id.to_string(),
            sender_id: sender_id.to_string(),
            content: content.to_string(),
            reply_to_id: None,
            thread_id: None,
            sent_at: sent_at.to_string(),
            link_preview: None,
            origin: None,
        };
        Ok(matches!(
            super::outbox::enqueue_on(&self.conn, &queued, &[])?,
            super::outbox::Enqueued::AlreadySent(_)
        ))
    }

    /// A failed attempt: `rejected` when no retry can fix it.
    pub fn fail(&self, id: &str, permanent: bool) -> crate::error::Result<()> {
        let state = if permanent {
            super::outbox::REJECTED
        } else {
            super::outbox::FAILED
        };
        super::outbox::mark_state_on(&self.conn, id, state)
    }

    /// The DS took it.
    pub fn settle(&self, id: &str) -> crate::error::Result<String> {
        super::outbox::settle_on(&self.conn, id)
    }

    /// Discard an unsent message. `Ok(false)` when there was none to discard.
    pub fn discard(&self, id: &str) -> crate::error::Result<bool> {
        super::outbox::remove_unsent_on(&self.conn, id)
    }

    /// What the drain would try, in order.
    pub fn unsent(&self) -> crate::error::Result<Vec<String>> {
        super::outbox::unsent_ids_on(&self.conn)
    }

    /// `None` = no row; `Some(None)` = delivered; `Some(Some(state))` = unsent.
    pub fn state(&self, id: &str) -> crate::error::Result<Option<Option<String>>> {
        Ok(super::outbox::load(&self.conn, id)?.map(|(_, s)| s))
    }

    /// The connection, for a target's deliberately broken mutant.
    pub fn conn(&self) -> &rusqlite::Connection {
        &self.conn
    }

    /// How many `message` rows carry this id (the table's key makes it ≤ 1).
    pub fn rows(&self, id: &str) -> crate::error::Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM message WHERE id = ?1",
            rusqlite::params![id],
            |r| r.get(0),
        )?)
    }
}

/// Every ordinary table in `conn` that holds no rows, skipping the shadow tables a virtual
/// table owns, and the virtual tables themselves (all FTS5 indexes in this schema).
fn empty_tables(conn: &rusqlite::Connection) -> crate::error::Result<(Vec<String>, Vec<String>)> {
    let virtuals = super::strings_on(
        conn,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%'",
    )?;
    let tables = super::strings_on(
        conn,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL TABLE%' ORDER BY name",
    )?;
    let mut out = Vec::new();
    for table in tables {
        if virtuals.iter().any(|v| table.starts_with(&format!("{v}_"))) {
            continue;
        }
        let rows: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |r| r.get(0))?;
        if rows == 0 {
            out.push(table);
        }
    }
    Ok((out, virtuals))
}

#[cfg(test)]
mod tests {
    use super::Outbox;

    /// Every row of every table, virtual and shadow tables included, in a stable order.
    fn dump(outbox: &Outbox) -> Vec<(String, Vec<String>)> {
        let conn = outbox.conn();
        let tables = super::super::strings_on(
            conn,
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
        )
        .unwrap();
        tables
            .into_iter()
            .map(|t| {
                let mut stmt = conn.prepare(&format!("SELECT * FROM \"{t}\"")).unwrap();
                let cols = stmt.column_count();
                let mut rows: Vec<String> = stmt
                    .query_map([], |r| {
                        Ok((0..cols)
                            .map(|i| format!("{:?}", r.get_ref(i).unwrap()))
                            .collect::<Vec<_>>()
                            .join("|"))
                    })
                    .unwrap()
                    .map(Result::unwrap)
                    .collect();
                rows.sort();
                (t, rows)
            })
            .collect()
    }

    /// #2229: a reset outbox is indistinguishable from a new one, so reusing it across fuzz
    /// inputs cannot carry state from one input into the next.
    #[test]
    fn a_reset_outbox_is_a_fresh_one() {
        let outbox = Outbox::new().unwrap();
        let fresh = dump(&outbox);
        for (i, id) in ["01J0000000000000000000000A", "01J0000000000000000000000B"].iter().enumerate() {
            let at = format!("2026-10-28T00:00:0{i}+00:00");
            outbox.enqueue(id, "conv", "me", "hello searchable words", &at).unwrap();
        }
        outbox.fail("01J0000000000000000000000A", false).unwrap();
        outbox.settle("01J0000000000000000000000B").unwrap();
        assert_ne!(dump(&outbox), fresh, "the ops changed nothing, so the test proves nothing");
        outbox.reset().unwrap();
        assert_eq!(dump(&outbox), fresh);
        assert!(outbox.unsent().unwrap().is_empty());
    }
}
