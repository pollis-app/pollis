//! On-device message search (#850).
//!
//! Bodies are E2EE, so search runs only against this device's local database; never propose server-side search.
//! Raw user text never reaches `MATCH`: queries are parsed and re-emitted as well-formed FTS5.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::db::search_text::{
    has_attachment, has_cjk, segment_cjk, snippet_text, strip_sentinels, ATTACHMENT_SENTINEL,
    LINK_SENTINEL,
};
use crate::error::Result;
use crate::state::AppState;

use super::types::{
    SearchCorpus, SearchCursor, SearchPage, SearchResult, SearchSnippet, SearchSort,
};

/// Results per page when the caller does not say.
const DEFAULT_LIMIT: i64 = 25;

/// Hard ceiling on a page, so a caller cannot ask for the whole corpus in one
/// IPC message.
const MAX_LIMIT: i64 = 200;

/// How many bm25-ranked candidates the Rust rescorer considers.
/// Relevance needs a Rust rescore; 500 caps what a pathological term materialises.
const RESCORE_CANDIDATES: i64 = 500;

/// Half-life-ish constant for the relevance recency decay, in days.
/// `score = bm25 / (1 + age_days / 90)`; bm25 is negative, so age pulls a hit down.
const RECENCY_DECAY_DAYS: f64 = 90.0;

/// Characters of context either side of the first match in a snippet.
const SNIPPET_RADIUS: usize = 60;

/// A search query after parsing: free text separated from filters.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ParsedQuery {
    /// Bare words, in order. Sentinels are already stripped.
    pub terms: Vec<String>,
    /// `"quoted phrases"`, matched as adjacent tokens.
    pub phrases: Vec<String>,
    /// `from:@alice` — a username, not yet resolved to an id.
    pub from: Option<String>,
    /// `in:#general` or `in:@bob` — a conversation name, not yet resolved.
    pub in_conversation: Option<String>,
    /// `before:2026-01-31` — an ISO date.
    pub before: Option<String>,
    /// `after:2026-01-01`.
    pub after: Option<String>,
    /// `on:2026-01-15`.
    pub on: Option<String>,
    pub has_attachment: bool,
    pub has_link: bool,
}

impl ParsedQuery {
    /// Does this query say anything the index can answer?
    fn has_match_terms(&self) -> bool {
        !self.terms.is_empty()
            || !self.phrases.is_empty()
            || self.has_attachment
            || self.has_link
    }

    /// Is there anything to search for at all?
    fn is_empty(&self) -> bool {
        !self.has_match_terms()
            && self.from.is_none()
            && self.in_conversation.is_none()
            && self.before.is_none()
            && self.after.is_none()
            && self.on.is_none()
    }
}

/// Split a query into words and `"quoted phrases"`, tolerating an unbalanced
/// trailing quote (which is what a half-typed query always looks like).
fn tokenize(query: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for c in query.chars() {
        match c {
            '"' => {
                if in_quotes {
                    if !current.trim().is_empty() {
                        out.push((current.trim().to_string(), true));
                    }
                    current.clear();
                    in_quotes = false;
                } else {
                    if !current.trim().is_empty() {
                        out.push((current.trim().to_string(), false));
                    }
                    current.clear();
                    in_quotes = true;
                }
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.trim().is_empty() {
                    out.push((current.trim().to_string(), false));
                }
                current.clear();
            }
            c => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        // An unterminated quote degrades to a phrase rather than an error.
        out.push((current.trim().to_string(), in_quotes));
    }
    out
}

/// Parse Slack-style operators out of a raw query string.
/// Unknown `word:value` shapes stay ordinary terms, so `note:` stays findable.
pub fn parse_query(query: &str) -> ParsedQuery {
    let mut parsed = ParsedQuery::default();

    for (token, is_phrase) in tokenize(query) {
        if is_phrase {
            let cleaned = strip_sentinels(&token);
            if !cleaned.trim().is_empty() {
                parsed.phrases.push(cleaned.trim().to_string());
            }
            continue;
        }

        let lower = token.to_lowercase();
        if let Some(value) = lower.strip_prefix("has:") {
            match value {
                "attachment" | "attachments" | "file" | "files" => {
                    parsed.has_attachment = true;
                    continue;
                }
                "link" | "links" | "url" => {
                    parsed.has_link = true;
                    continue;
                }
                _ => {}
            }
        }

        let split = token.split_once(':');
        if let Some((key, value)) = split {
            let value = value.trim();
            if !value.is_empty() {
                match key.to_lowercase().as_str() {
                    "from" => {
                        parsed.from = Some(value.trim_start_matches('@').to_string());
                        continue;
                    }
                    "in" => {
                        parsed.in_conversation = Some(value.to_string());
                        continue;
                    }
                    "before" => {
                        if let Some(d) = normalize_date(value) {
                            parsed.before = Some(d);
                            continue;
                        }
                    }
                    "after" => {
                        if let Some(d) = normalize_date(value) {
                            parsed.after = Some(d);
                            continue;
                        }
                    }
                    "on" => {
                        if let Some(d) = normalize_date(value) {
                            parsed.on = Some(d);
                            continue;
                        }
                    }
                    _ => {}
                }
            }
        }

        let cleaned = strip_sentinels(&token);
        let cleaned = cleaned.trim();
        if !cleaned.is_empty() {
            parsed.terms.push(cleaned.to_string());
        }
    }

    parsed
}

/// Accept `YYYY-MM-DD` and reject everything else, so a malformed date stays a
/// search term instead of silently filtering the corpus to nothing.
fn normalize_date(value: &str) -> Option<String> {
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .map(|d| d.format("%Y-%m-%d").to_string())
}

/// The day after `date`, for the exclusive upper bound of `on:` and the
/// inclusive lower bound of `after:`.
fn next_day(date: &str) -> Option<String> {
    let parsed = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    parsed
        .succ_opt()
        .map(|d| d.format("%Y-%m-%d").to_string())
}

/// Turn one search term into a well-formed FTS5 expression fragment.
/// Latin text is quoted (operators become literals); CJK becomes the index's bigram phrase.
fn term_expression(term: &str, allow_prefix: bool) -> Option<String> {
    if has_cjk(term) {
        let segmented = segment_cjk(term);
        let segmented = segmented.trim();
        if segmented.is_empty() {
            return None;
        }
        return Some(format!("\"{}\"", escape_fts(segmented)));
    }
    let cleaned: String = term
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '-' || *c == '_' || *c == '.')
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    if allow_prefix {
        // As-you-type search should behave like a prefix search on the word
        // still being typed, and only on that one.
        Some(format!("\"{}\"*", escape_fts(&cleaned)))
    } else {
        Some(format!("\"{}\"", escape_fts(&cleaned)))
    }
}

/// A double quote is the only character with meaning inside an FTS5 string
/// literal, and it is escaped by doubling.
fn escape_fts(s: &str) -> String {
    s.replace('"', "\"\"")
}

/// Build the FTS5 MATCH expression, or `None` when the query has no text side
/// (filters only).
pub fn match_expression(parsed: &ParsedQuery) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    for phrase in &parsed.phrases {
        let body = if has_cjk(phrase) {
            segment_cjk(phrase).trim().to_string()
        } else {
            phrase.to_string()
        };
        if !body.is_empty() {
            parts.push(format!("\"{}\"", escape_fts(&body)));
        }
    }

    let last = parsed.terms.len().saturating_sub(1);
    for (i, term) in parsed.terms.iter().enumerate() {
        // Only the final term is a prefix match, so `the cat` doesn't match `theatre catalogue`.
        if let Some(expr) = term_expression(term, i == last) {
            parts.push(expr);
        }
    }

    if parsed.has_attachment {
        parts.push(format!("\"{ATTACHMENT_SENTINEL}\""));
    }
    if parsed.has_link {
        parts.push(format!("\"{LINK_SENTINEL}\""));
    }

    if parts.is_empty() {
        return None;
    }
    Some(parts.join(" AND "))
}

/// The filters, with names resolved to ids.
#[derive(Debug, Default)]
struct ResolvedFilters {
    sender_id: Option<String>,
    conversation_id: Option<String>,
    /// Every conversation of one group, through `conversation_cache` (#1972).
    group_id: Option<String>,
    /// A `from:`/`in:` that matched nothing. The correct answer is then zero
    /// results, NOT "ignore the filter and show everything".
    unresolved: bool,
}

/// Resolve `from:` against `user_cache`, falling back to one DS lookup.
async fn resolve_sender(state: &Arc<AppState>, username: &str) -> Result<Option<String>> {
    let cached: Option<String> = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::Other(anyhow::anyhow!("Not signed in")))?;
        db.conn()
            .query_row(
                "SELECT id FROM user_cache WHERE lower(username) = lower(?1)",
                rusqlite::params![username],
                |row| row.get(0),
            )
            .ok()
    };
    if cached.is_some() {
        return Ok(cached);
    }

    // Offline is not an error here: an unresolvable `from:` yields no results,
    // which is the honest answer for "messages from a person I cannot name".
    match crate::commands::ds_reads::users(state, Vec::new(), Some(username.to_string())).await {
        Ok(users) => Ok(users.into_iter().next().map(|u| u.id)),
        Err(e) => {
            crate::diag!("[search] from: lookup fell back to remote and failed: {e}");
            Ok(None)
        }
    }
}

/// Resolve `in:#channel` / `in:@person` against `conversation_cache`.
fn resolve_conversation(conn: &rusqlite::Connection, raw: &str) -> Option<String> {
    let (kind, name) = match raw.chars().next() {
        Some('#') => (Some("channel"), &raw[1..]),
        Some('@') => (Some("dm"), &raw[1..]),
        _ => (None, raw),
    };
    if name.is_empty() {
        return None;
    }

    let sql = match kind {
        Some(_) => {
            "SELECT id FROM conversation_cache WHERE kind = ?2 AND lower(name) = lower(?1) LIMIT 1"
        }
        None => "SELECT id FROM conversation_cache WHERE lower(name) = lower(?1) LIMIT 1",
    };
    let found: Option<String> = match kind {
        Some(k) => conn
            .query_row(sql, rusqlite::params![name, k], |row| row.get(0))
            .ok(),
        None => conn
            .query_row(sql, rusqlite::params![name], |row| row.get(0))
            .ok(),
    };
    // A raw id pasted into `in:` is a legitimate spelling too.
    found.or_else(|| {
        conn.query_row(
            "SELECT id FROM conversation_cache WHERE id = ?1",
            rusqlite::params![raw],
            |row| row.get(0),
        )
        .ok()
    })
}

/// One row as it comes back from SQLite, before enrichment.
struct RawHit {
    message_id: String,
    conversation_id: String,
    sender_id: String,
    content: String,
    sent_at: String,
    thread_id: Option<String>,
    rank: f64,
}

/// Search this device's decrypted message history.
/// `conversation_id` scopes the search and flips the default ordering to recency.
/// `group_id` scopes it to one group's channels (#1972) and keeps relevance.
pub async fn search_messages(
    query: String,
    conversation_id: Option<String>,
    group_id: Option<String>,
    sort: Option<SearchSort>,
    limit: Option<i64>,
    cursor: Option<SearchCursor>,
    state: &Arc<AppState>,
) -> Result<SearchPage> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let offset = cursor.as_ref().map(|c| c.offset).unwrap_or(0).max(0);
    let parsed = parse_query(&query);

    let scoped = conversation_id.is_some() || parsed.in_conversation.is_some();
    let sort = sort.unwrap_or(if scoped {
        SearchSort::Recent
    } else {
        SearchSort::Relevant
    });

    if parsed.is_empty() {
        let corpus = read_corpus(state).await?;
        return Ok(SearchPage {
            results: Vec::new(),
            total: 0,
            next_cursor: None,
            sort,
            corpus,
        });
    }

    // Filters first: an unresolvable `from:`/`in:` means zero results without querying.
    let mut filters = ResolvedFilters {
        conversation_id: conversation_id.clone(),
        group_id,
        ..Default::default()
    };
    if let Some(username) = parsed.from.as_deref() {
        match resolve_sender(state, username).await? {
            Some(id) => filters.sender_id = Some(id),
            None => filters.unresolved = true,
        }
    }
    if let Some(raw) = parsed.in_conversation.as_deref() {
        let resolved = {
            let guard = state.local_db.lock().await;
            let db = guard
                .as_ref()
                .ok_or_else(|| crate::error::Error::Other(anyhow::anyhow!("Not signed in")))?;
            resolve_conversation(db.conn(), raw)
        };
        match resolved {
            Some(id) => filters.conversation_id = Some(id),
            None => filters.unresolved = true,
        }
    }

    if filters.unresolved {
        let corpus = read_corpus(state).await?;
        return Ok(SearchPage {
            results: Vec::new(),
            total: 0,
            next_cursor: None,
            sort,
            corpus,
        });
    }

    let match_expr = match_expression(&parsed);

    // Terms typed but none survived tokenisation: zero results, not the whole corpus.
    if parsed.has_match_terms() && match_expr.is_none() {
        let corpus = read_corpus(state).await?;
        return Ok(SearchPage {
            results: Vec::new(),
            total: 0,
            next_cursor: None,
            sort,
            corpus,
        });
    }

    // Scoped so the non-`Send` rusqlite statements drop before the awaits.
    let (hits, total) = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::Other(anyhow::anyhow!("Not signed in")))?;
        run_query(db.conn(), &parsed, &filters, match_expr.as_deref(), sort, limit, offset)?
    };

    let mut results = enrich(state, hits, &parsed).await?;
    // Highlighting is the last step so it sees the final snippet text.
    for result in results.iter_mut() {
        result.snippet.highlights = highlight_ranges(&result.snippet.text, &parsed);
    }

    // Relevance can page no deeper than RESCORE_CANDIDATES; `total` stays the true count.
    let pageable = if sort == SearchSort::Relevant && match_expr.is_some() {
        total.min(RESCORE_CANDIDATES)
    } else {
        total
    };
    let returned = offset + results.len() as i64;
    let next_cursor = if results.len() as i64 == limit && returned < pageable {
        Some(SearchCursor { offset: returned })
    } else {
        None
    };

    // Only the first page pays for corpus stats.
    let corpus = if offset == 0 {
        read_corpus(state).await?
    } else {
        SearchCorpus::default()
    };

    Ok(SearchPage {
        results,
        total,
        next_cursor,
        sort,
        corpus,
    })
}

/// Build and run the ranked query. Everything here is synchronous SQLite work.
fn run_query(
    conn: &rusqlite::Connection,
    parsed: &ParsedQuery,
    filters: &ResolvedFilters,
    match_expr: Option<&str>,
    sort: SearchSort,
    limit: i64,
    offset: i64,
) -> Result<(Vec<RawHit>, i64)> {
    let mut wheres: Vec<String> = vec![
        "m.content IS NOT NULL".to_string(),
        "m.deleted_at IS NULL".to_string(),
    ];
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

    let from_clause = if let Some(expr) = match_expr {
        wheres.insert(0, "message_fts MATCH ?".to_string());
        params.push(Box::new(expr.to_string()));
        "FROM message_fts JOIN message m ON m.rowid = message_fts.rowid"
    } else {
        // Filters with no text side: an ordinary indexed scan, honestly
        // ordered by recency because there is nothing to rank.
        "FROM message m"
    };

    if let Some(id) = &filters.sender_id {
        wheres.push("m.sender_id = ?".to_string());
        params.push(Box::new(id.clone()));
    }
    if let Some(id) = &filters.conversation_id {
        wheres.push("m.conversation_id = ?".to_string());
        params.push(Box::new(id.clone()));
    }
    if let Some(id) = &filters.group_id {
        wheres.push(
            "m.conversation_id IN (SELECT id FROM conversation_cache WHERE group_id = ?)".to_string(),
        );
        params.push(Box::new(id.clone()));
    }
    // ISO-8601 sorts lexicographically, so a date compare is a string compare.
    if let Some(date) = &parsed.before {
        wheres.push("m.sent_at < ?".to_string());
        params.push(Box::new(date.clone()));
    }
    if let Some(date) = &parsed.after {
        if let Some(next) = next_day(date) {
            wheres.push("m.sent_at >= ?".to_string());
            params.push(Box::new(next));
        }
    }
    if let Some(date) = &parsed.on {
        wheres.push("m.sent_at >= ?".to_string());
        params.push(Box::new(date.clone()));
        if let Some(next) = next_day(date) {
            wheres.push("m.sent_at < ?".to_string());
            params.push(Box::new(next));
        }
    }

    let where_sql = wheres.join(" AND ");

    let count_sql = format!("SELECT count(*) {from_clause} WHERE {where_sql}");
    let total: i64 = conn.query_row(
        &count_sql,
        rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())),
        |row| row.get(0),
    )?;
    if total == 0 {
        return Ok((Vec::new(), 0));
    }

    let use_relevance = sort == SearchSort::Relevant && match_expr.is_some();
    let rank_select = if match_expr.is_some() {
        "bm25(message_fts)"
    } else {
        "0.0"
    };
    let (order_sql, row_limit, row_offset) = if use_relevance {
        // Pull the best candidates, then rescore in Rust where the formula is testable.
        ("ORDER BY bm25(message_fts)", RESCORE_CANDIDATES, 0)
    } else {
        ("ORDER BY m.sent_at DESC, m.id DESC", limit, offset)
    };

    let sql = format!(
        "SELECT m.id, m.conversation_id, m.sender_id, m.content, m.sent_at, m.thread_id, {rank_select} \
         {from_clause} WHERE {where_sql} {order_sql} LIMIT ? OFFSET ?"
    );
    params.push(Box::new(row_limit));
    params.push(Box::new(row_offset));

    let mut stmt = conn.prepare(&sql)?;
    let mapped = stmt.query_map(
        rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())),
        |row| {
            Ok(RawHit {
                message_id: row.get(0)?,
                conversation_id: row.get(1)?,
                sender_id: row.get(2)?,
                content: row.get(3)?,
                sent_at: row.get(4)?,
                thread_id: row.get(5)?,
                rank: row.get::<_, f64>(6)?,
            })
        },
    )?;
    let mut hits: Vec<RawHit> = mapped.flatten().collect();

    if use_relevance {
        rescore_by_recency(&mut hits);
        let start = (offset as usize).min(hits.len());
        let end = (start + limit as usize).min(hits.len());
        hits = hits.drain(start..end).collect();
    }

    Ok((hits, total))
}

/// Re-sort bm25 candidates so recency counts for something.
fn rescore_by_recency(hits: &mut [RawHit]) {
    let now = chrono::Utc::now();
    let mut scored: Vec<(usize, f64)> = hits
        .iter()
        .enumerate()
        .map(|(i, hit)| {
            let age_days = chrono::DateTime::parse_from_rfc3339(&hit.sent_at)
                .map(|t| (now - t.to_utc()).num_days().max(0) as f64)
                .unwrap_or(0.0);
            (i, hit.rank / (1.0 + age_days / RECENCY_DECAY_DAYS))
        })
        .collect();
    scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

    let order: Vec<usize> = scored.into_iter().map(|(i, _)| i).collect();
    apply_permutation(hits, &order);
}

/// Reorder `items` so that `items[i]` ends up holding what was at `order[i]`.
fn apply_permutation<T>(items: &mut [T], order: &[usize]) {
    let mut position: Vec<usize> = vec![0; items.len()];
    for (target, &source) in order.iter().enumerate() {
        position[source] = target;
    }
    for i in 0..items.len() {
        while position[i] != i {
            let target = position[i];
            items.swap(i, target);
            position.swap(i, target);
        }
    }
}

/// Attach the names, kinds and snippets a result needs to render.
async fn enrich(
    state: &Arc<AppState>,
    hits: Vec<RawHit>,
    parsed: &ParsedQuery,
) -> Result<Vec<SearchResult>> {
    if hits.is_empty() {
        return Ok(Vec::new());
    }

    let conversation_ids: HashSet<String> =
        hits.iter().map(|h| h.conversation_id.clone()).collect();
    let sender_ids: HashSet<String> = hits.iter().map(|h| h.sender_id.clone()).collect();

    struct CachedRow {
        kind: String,
        name: Option<String>,
        group_id: Option<String>,
        group_name: Option<String>,
    }

    let conversations = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::Other(anyhow::anyhow!("Not signed in")))?;

        let mut conversations: HashMap<String, CachedRow> = HashMap::new();
        let ids: Vec<String> = conversation_ids.into_iter().collect();
        for chunk in crate::db::chunk::bind_chunks(&ids, 0) {
            let sql = format!(
                "SELECT id, kind, name, group_id, group_name FROM conversation_cache WHERE id IN ({})",
                crate::db::chunk::placeholders(chunk.len(), 1)
            );
            let mut stmt = db.conn().prepare(&sql)?;
            let mapped = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    CachedRow {
                        kind: row.get(1)?,
                        name: row.get(2)?,
                        group_id: row.get(3)?,
                        group_name: row.get(4)?,
                    },
                ))
            })?;
            for (id, conv) in mapped.flatten() {
                conversations.insert(id, conv);
            }
        }

        conversations
    };

    // #2084: one request for whatever the cache cannot name freshly; offline, the id renders.
    let sender_ids: Vec<String> = sender_ids.into_iter().collect();
    let names = crate::commands::user_cache::names(state, &sender_ids, None).await;

    Ok(hits
        .into_iter()
        .map(|hit| {
            let conv = conversations.get(&hit.conversation_id);
            SearchResult {
                snippet: build_snippet(&hit.content, parsed),
                has_attachment: has_attachment(&hit.content),
                has_link: crate::db::search_text::has_link(&hit.content),
                conversation_kind: conv.map(|c| c.kind.clone()),
                conversation_name: conv.and_then(|c| c.name.clone()),
                group_id: conv.and_then(|c| c.group_id.clone()),
                group_name: conv.and_then(|c| c.group_name.clone()),
                sender_username: names.get(&hit.sender_id).map(|n| n.username.clone()),
                sender_display_name: names.get(&hit.sender_id).and_then(|n| n.display_name.clone()),
                message_id: hit.message_id,
                conversation_id: hit.conversation_id,
                sender_id: hit.sender_id,
                content: hit.content,
                sent_at: hit.sent_at,
                thread_id: hit.thread_id,
            }
        })
        .collect())
}

/// What this device actually holds, for the footer that says so (§6 of #850).
async fn read_corpus(state: &Arc<AppState>) -> Result<SearchCorpus> {
    if let Some(cached) = cached_corpus() {
        return Ok(cached);
    }

    let guard = state.local_db.lock().await;
    let db = guard
        .as_ref()
        .ok_or_else(|| crate::error::Error::Other(anyhow::anyhow!("Not signed in")))?;
    let corpus = corpus_of(db.conn())?;
    store_corpus(&corpus);
    Ok(corpus)
}

/// How many searchable messages this device holds, and the earliest one's `sent_at` (#2173).
///
/// Never a scan of `message` (every page of which SQLCipher decrypts: ~190 ms at 100k rows):
/// - **count**: FTS5's own row table, `message_fts_docsize`, which the triggers keep at exactly
///   the rows with `content IS NOT NULL AND deleted_at IS NULL`
///   (`db::local::tests::the_search_index_cannot_drift`). It lags while the backfill or a rebuild
///   is running, which `indexing` already reports.
/// - **earliest**: each conversation's first such row, found through the conversation index
///   (a loose scan over `conversation_id`, then the lowest `sent_at` in each), so the minimum
///   reads a handful of rows per conversation.
const CORPUS_COUNT_SQL: &str = "SELECT count(*) FROM message_fts_docsize";
const CORPUS_EARLIEST_SQL: &str = "WITH RECURSIVE convs(id) AS (
        SELECT (SELECT MIN(conversation_id) FROM message)
        UNION ALL
        SELECT (SELECT MIN(conversation_id) FROM message WHERE conversation_id > convs.id)
        FROM convs WHERE convs.id IS NOT NULL
    )
    SELECT MIN((SELECT m.sent_at FROM message m
                WHERE m.conversation_id = convs.id
                  AND m.content IS NOT NULL AND m.deleted_at IS NULL
                ORDER BY m.sent_at LIMIT 1))
    FROM convs WHERE convs.id IS NOT NULL";

fn corpus_of(conn: &rusqlite::Connection) -> Result<SearchCorpus> {
    let message_count: i64 = conn.query_row(CORPUS_COUNT_SQL, [], |row| row.get(0))?;
    let earliest_sent_at: Option<String> =
        conn.query_row(CORPUS_EARLIEST_SQL, [], |row| row.get(0))?;
    Ok(SearchCorpus {
        message_count,
        earliest_sent_at,
        retention_days: crate::db::local::get_message_retention_days(conn).unwrap_or(0),
        indexing: crate::db::local::search_backfill_pending(conn).unwrap_or(false),
    })
}

/// How long a corpus reading stays good enough to reuse.
/// Reading it is cheap now (#2173, ~2 ms at 100k rows), but it moves slowly and search asks per keystroke.
const CORPUS_TTL: std::time::Duration = std::time::Duration::from_secs(60);

static CORPUS_CACHE: std::sync::Mutex<Option<(std::time::Instant, SearchCorpus)>> =
    std::sync::Mutex::new(None);

fn cached_corpus() -> Option<SearchCorpus> {
    let guard = CORPUS_CACHE.lock().ok()?;
    let (at, corpus) = guard.as_ref()?;
    if at.elapsed() > CORPUS_TTL {
        return None;
    }
    Some(SearchCorpus {
        message_count: corpus.message_count,
        earliest_sent_at: corpus.earliest_sent_at.clone(),
        retention_days: corpus.retention_days,
        indexing: corpus.indexing,
    })
}

fn store_corpus(corpus: &SearchCorpus) {
    if let Ok(mut guard) = CORPUS_CACHE.lock() {
        *guard = Some((
            std::time::Instant::now(),
            SearchCorpus {
                message_count: corpus.message_count,
                earliest_sent_at: corpus.earliest_sent_at.clone(),
                retention_days: corpus.retention_days,
                indexing: corpus.indexing,
            },
        ));
    }
}

/// Drop the cached corpus reading.
/// Called on sign-out: the next user's corpus differs, and showing the old count would leak.
pub fn invalidate_corpus_cache() {
    if let Ok(mut guard) = CORPUS_CACHE.lock() {
        *guard = None;
    }
}

/// What a conversation id means, as the caller learned it from a remote list.
#[derive(Debug, Clone)]
pub struct CachedConversation {
    pub id: String,
    /// `channel` or `dm` — the CHECK constraint on the table rejects anything
    /// else, which is the point: an unknown kind cannot be routed.
    pub kind: &'static str,
    pub name: Option<String>,
    pub group_id: Option<String>,
    pub group_name: Option<String>,
}

/// Remember what these conversation ids mean, locally.
/// Lets results show a name and route to the right page, including offline.
///
/// Best-effort: a failed write costs a name, never a read.
pub async fn cache_conversations(state: &Arc<AppState>, entries: &[CachedConversation]) {
    if entries.is_empty() {
        return;
    }
    let guard = state.local_db.lock().await;
    let Some(db) = guard.as_ref() else {
        return;
    };
    for entry in entries {
        let _ = db.conn().execute(
            "INSERT INTO conversation_cache (id, kind, name, group_id, group_name, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, datetime('now')) \
             ON CONFLICT(id) DO UPDATE SET kind = ?2, name = ?3, group_id = ?4, group_name = ?5, \
             updated_at = datetime('now')",
            rusqlite::params![
                entry.id,
                entry.kind,
                entry.name,
                entry.group_id,
                entry.group_name
            ],
        );
    }
}

/// Throw the search index away and build it again from `message`.
/// Settings escape hatch for index drift if `pollis_search_text` ever changes its output.
pub async fn rebuild_search_index(state: &Arc<AppState>) -> Result<()> {
    let guard = state.local_db.lock().await;
    let db = guard
        .as_ref()
        .ok_or_else(|| crate::error::Error::Other(anyhow::anyhow!("Not signed in")))?;
    crate::db::local::rebuild_search_index(db.conn())
}

/// Cut a window of context around the first match.
/// Built from `message.content`: a contentless FTS5 table has no text for `snippet()`.
pub fn build_snippet(content: &str, parsed: &ParsedQuery) -> SearchSnippet {
    let text = snippet_text(content);
    let lower = text.to_lowercase();

    let first_match = needles(parsed)
        .iter()
        .filter_map(|needle| lower.find(needle.as_str()))
        .min();

    let Some(hit_at) = first_match else {
        return SearchSnippet {
            text: truncate_to(&text, SNIPPET_RADIUS * 3),
            highlights: Vec::new(),
        };
    };

    let start = floor_char_boundary(&text, hit_at.saturating_sub(SNIPPET_RADIUS));
    let end = ceil_char_boundary(&text, (hit_at + SNIPPET_RADIUS * 2).min(text.len()));

    let mut window = String::new();
    if start > 0 {
        window.push('…');
    }
    window.push_str(&text[start..end]);
    if end < text.len() {
        window.push('…');
    }

    SearchSnippet {
        text: window,
        highlights: Vec::new(),
    }
}

/// The lowercased literals a snippet should highlight.
fn needles(parsed: &ParsedQuery) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for phrase in &parsed.phrases {
        out.push(phrase.to_lowercase());
    }
    for term in &parsed.terms {
        out.push(term.to_lowercase());
    }
    out.retain(|n| !n.is_empty());
    out
}

/// Where to draw `<mark>`, as **UTF-16 code-unit** ranges.
pub fn highlight_ranges(text: &str, parsed: &ParsedQuery) -> Vec<(usize, usize)> {
    let lower = text.to_lowercase();
    let mut spans: Vec<(usize, usize)> = Vec::new();

    for needle in needles(parsed) {
        let mut from = 0usize;
        while let Some(at) = lower[from..].find(&needle) {
            let start = from + at;
            let end = start + needle.len();
            if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                from = start + 1;
                continue;
            }
            spans.push((utf16_len(&text[..start]), utf16_len(&text[..end])));
            from = end;
        }
    }

    spans.sort_unstable();
    // Overlapping spans (`cat` and `cats` both matching) would render nested
    // marks, so merge them into one range.
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

fn truncate_to(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let end = floor_char_boundary(text, max_bytes);
    format!("{}…", &text[..end])
}

fn floor_char_boundary(s: &str, mut at: usize) -> usize {
    at = at.min(s.len());
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn ceil_char_boundary(s: &str, mut at: usize) -> usize {
    at = at.min(s.len());
    while at < s.len() && !s.is_char_boundary(at) {
        at += 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_are_lifted_out_of_the_free_text() {
        let q = parse_query("from:@alice in:#general has:attachment budget report");
        assert_eq!(q.from.as_deref(), Some("alice"));
        assert_eq!(q.in_conversation.as_deref(), Some("#general"));
        assert!(q.has_attachment);
        assert_eq!(q.terms, vec!["budget", "report"]);
    }

    #[test]
    fn dates_parse_and_a_malformed_one_stays_a_search_term() {
        let q = parse_query("before:2026-01-31 after:2026-01-01 on:2026-01-15");
        assert_eq!(q.before.as_deref(), Some("2026-01-31"));
        assert_eq!(q.after.as_deref(), Some("2026-01-01"));
        assert_eq!(q.on.as_deref(), Some("2026-01-15"));

        let junk = parse_query("before:yesterday");
        assert!(junk.before.is_none());
        assert_eq!(junk.terms, vec!["before:yesterday"]);
    }

    #[test]
    fn quoted_phrases_survive_and_an_unbalanced_quote_does_not_error() {
        let q = parse_query("\"quarterly review\" notes");
        assert_eq!(q.phrases, vec!["quarterly review"]);
        assert_eq!(q.terms, vec!["notes"]);

        let half = parse_query("\"still typing");
        assert_eq!(half.phrases, vec!["still typing"]);
    }

    /// Nothing the user types reaches `MATCH` unquoted.
    #[test]
    fn fts_syntax_in_user_input_is_neutralised() {
        let expr = match_expression(&parse_query("cat AND NEAR* \"quo\"te")).expect("expr");
        assert!(!expr.contains(" NEAR "), "{expr}");
        for fragment in ["\"cat\"", "\"AND\"", "\"NEAR\""] {
            assert!(expr.contains(fragment), "{fragment} not quoted in {expr}");
        }
        // Every quote in the expression is either a delimiter or doubled.
        assert_eq!(expr.matches('"').count() % 2, 0, "{expr}");
    }

    #[test]
    fn only_the_last_term_is_a_prefix_match() {
        let expr = match_expression(&parse_query("the cat")).expect("expr");
        assert_eq!(expr, "\"the\" AND \"cat\"*");
    }

    #[test]
    fn a_sentinel_typed_by_a_user_cannot_forge_a_filter() {
        let q = parse_query("zzpollisatt");
        assert!(!q.has_attachment);
        assert!(q.terms.is_empty() || q.terms.iter().all(|t| !t.contains(ATTACHMENT_SENTINEL)));
    }

    #[test]
    fn has_filters_become_sentinel_terms() {
        let expr = match_expression(&parse_query("has:attachment has:link")).expect("expr");
        assert!(expr.contains(ATTACHMENT_SENTINEL));
        assert!(expr.contains(LINK_SENTINEL));
    }

    #[test]
    fn cjk_queries_become_the_same_bigrams_the_index_holds() {
        let expr = match_expression(&parse_query("今天")).expect("expr");
        assert_eq!(expr, "\"今天\"");
        let long = match_expression(&parse_query("会议明天")).expect("expr");
        assert_eq!(long, "\"会议 议明 明天\"");
    }

    #[test]
    fn a_filter_only_query_has_no_match_expression() {
        assert!(match_expression(&parse_query("from:@alice")).is_none());
    }

    #[test]
    fn snippet_is_a_window_not_the_whole_body() {
        let body = format!("{} needle {}", "x".repeat(400), "y".repeat(400));
        let q = parse_query("needle");
        let snippet = build_snippet(&body, &q);
        assert!(snippet.text.len() < body.len(), "{}", snippet.text);
        assert!(snippet.text.contains("needle"));
        assert!(snippet.text.starts_with('…'));
        assert!(snippet.text.ends_with('…'));
    }

    #[test]
    fn snippet_of_an_attachment_message_reads_as_text_not_json() {
        let body = r#"{"_att":[{"key":"media/abc","url":"https://r2/abc","name":"deck.pdf"}],"_txt":"slides attached"}"#;
        let snippet = build_snippet(body, &parse_query("deck"));
        assert!(snippet.text.contains("slides attached"));
        assert!(snippet.text.contains("deck.pdf"));
        assert!(!snippet.text.contains("media/abc"));
    }

    // #2142: the snippet reads as the message renders, and the highlight lands on the word.
    #[test]
    fn snippet_reads_without_formatting_markers() {
        let q = parse_query("bold");
        let mut snippet = build_snippet("a **bold** word and file_name_here", &q);
        snippet.highlights = highlight_ranges(&snippet.text, &q);
        assert_eq!(snippet.text, "a bold word and file_name_here");
        assert_eq!(snippet.highlights, vec![(2, 6)]);
        let caption = r#"{"_att":[{"name":"_draft_.pdf","ct":"application/pdf","size":1}],"_txt":"see __this__"}"#;
        assert_eq!(build_snippet(caption, &parse_query("this")).text, "see this _draft_.pdf");
    }

    #[test]
    fn highlights_are_utf16_ranges_and_never_overlap() {
        let text = "cat cats catalogue";
        let ranges = highlight_ranges(text, &parse_query("cat cats"));
        for pair in ranges.windows(2) {
            assert!(pair[0].1 <= pair[1].0, "overlapping ranges: {ranges:?}");
        }
        assert_eq!(ranges.first(), Some(&(0usize, 3usize)));
    }

    /// An emoji before the match is two UTF-16 units but one `char`. JS slices
    /// by code unit, so this is the offset that renders correctly.
    #[test]
    fn highlight_offsets_survive_an_astral_character() {
        let text = "🎉 party";
        let ranges = highlight_ranges(text, &parse_query("party"));
        assert_eq!(ranges, vec![(3, 8)]);
    }

    fn indexed_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("open");
        crate::db::local::apply_local_schema(&conn).expect("schema");
        conn
    }

    fn seed(conn: &rusqlite::Connection, id: &str, conv: &str, sender: &str, content: &str, sent_at: &str) {
        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, received_at)
             VALUES (?1, ?2, ?3, X'00', ?4, ?5, datetime('now'))",
            rusqlite::params![id, conv, sender, content, sent_at],
        )
        .expect("seed");
    }

    fn search(
        conn: &rusqlite::Connection,
        query: &str,
        filters: ResolvedFilters,
        sort: SearchSort,
    ) -> (Vec<String>, i64) {
        let parsed = parse_query(query);
        let expr = match_expression(&parsed);
        let (hits, total) =
            run_query(conn, &parsed, &filters, expr.as_deref(), sort, 25, 0).expect("run_query");
        (hits.into_iter().map(|h| h.message_id).collect(), total)
    }

    /// What `read_corpus` computed before #2173: a full scan of `message`.
    fn corpus_by_scan(conn: &rusqlite::Connection) -> (i64, Option<String>) {
        conn.query_row(
            "SELECT count(*), min(sent_at) FROM message WHERE content IS NOT NULL AND deleted_at IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("scan")
    }

    fn assert_corpus_matches_scan(conn: &rusqlite::Connection, after: &str) {
        let corpus = corpus_of(conn).expect("corpus");
        assert_eq!(
            (corpus.message_count, corpus.earliest_sent_at),
            corpus_by_scan(conn),
            "corpus differs from the full scan after {after}"
        );
    }

    /// The index-set states a device can be in (#2171): none, the old one, old and new, new only.
    fn index_sets() -> Vec<(&'static str, rusqlite::Connection)> {
        let old = "CREATE INDEX idx_message_conversation ON message(conversation_id, sent_at);";
        let none = indexed_db();
        let only_old = indexed_db();
        only_old.execute_batch(old).expect("old index");
        let both = indexed_db();
        both.execute_batch(old).expect("old index");
        both.execute_batch(crate::db::local::MESSAGE_INDEXES[0].1).expect("new index");
        let only_new = indexed_db();
        only_new.execute_batch(old).expect("old index");
        crate::db::local::apply_message_indexes(&only_new).expect("new indexes");
        vec![("no index", none), ("old index", only_old), ("old and new", both), ("new indexes", only_new)]
    }

    /// #2173: the corpus read from the FTS table and the conversation index equals the old full
    /// scan, through every write shape and on every index set a device can hold.
    #[test]
    fn the_corpus_equals_the_full_scan() {
        for (label, conn) in index_sets() {
            let conn = &conn;
            crate::db::local::finish_search_backfill(conn).expect("backfill done");
            assert_corpus_matches_scan(conn, &format!("an empty database ({label})"));
            assert_eq!(corpus_of(conn).expect("corpus").earliest_sent_at, None);

            seed(conn, "a1", "c-a", "alice", "first in a", "2026-03-01T10:00:00Z");
            seed(conn, "a2", "c-a", "bob", "second in a", "2026-03-02T10:00:00Z");
            seed(conn, "b1", "c-b", "alice", "oldest overall", "2026-01-05T10:00:00Z");
            seed(conn, "b2", "c-b", "bob", "later in b", "2026-04-01T10:00:00Z");
            seed(conn, "c1", "c-c", "carol", "only in c", "2026-02-01T10:00:00Z");
            assert_corpus_matches_scan(conn, &format!("inserts ({label})"));

            // An edit keeps the row in both.
            conn.execute("UPDATE message SET content = 'edited', edited_at = '2026-05-01T00:00:00Z' WHERE id = 'a1'", [])
                .expect("edit");
            assert_corpus_matches_scan(conn, &format!("an edit ({label})"));

            // Soft-deleting the overall oldest moves the earliest to another conversation's row.
            conn.execute("UPDATE message SET content = NULL, deleted_at = '2026-05-02T00:00:00Z' WHERE id = 'b1'", [])
                .expect("soft delete");
            assert_corpus_matches_scan(conn, &format!("a soft delete of the oldest ({label})"));

            // A deleted row that kept its content (tombstone written with the text still set).
            conn.execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, deleted_at)
                 VALUES ('t1', 'c-a', 'alice', X'00', 'still here', '2025-12-01T00:00:00Z', '2026-05-03T00:00:00Z')",
                [],
            )
            .expect("tombstone with content");
            // A placeholder for an envelope never decrypted: no content, older than everything.
            conn.execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, undecryptable)
                 VALUES ('p1', 'c-d', 'dave', X'00', NULL, '2025-11-01T00:00:00Z', 'stranded')",
                [],
            )
            .expect("placeholder");
            assert_corpus_matches_scan(conn, &format!("a tombstone and a placeholder ({label})"));

            // A conversation whose every row is deleted contributes nothing.
            conn.execute("UPDATE message SET content = NULL, deleted_at = '2026-05-04T00:00:00Z' WHERE id = 'c1'", [])
                .expect("delete c1");
            assert_corpus_matches_scan(conn, &format!("emptying a conversation ({label})"));

            // Retention eviction, the one hard DELETE.
            conn.execute("DELETE FROM message WHERE id = 'a2'", []).expect("evict");
            assert_corpus_matches_scan(conn, &format!("an eviction ({label})"));

            // Equal sent_at across conversations.
            seed(conn, "e1", "c-e", "erin", "tie one", "2026-03-01T10:00:00Z");
            seed(conn, "e2", "c-f", "erin", "tie two", "2026-03-01T10:00:00Z");
            assert_corpus_matches_scan(conn, &format!("tied timestamps ({label})"));
        }
    }

    /// #2173: equal to the scan on a larger, mixed corpus too.
    #[test]
    fn the_corpus_equals_the_full_scan_at_scale() {
        for (label, conn) in index_sets() {
            let conn = &conn;
            let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
            let mut next = || {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x
            };
            for i in 0..2_000u64 {
                let conv = format!("c{:02}", next() % 37);
                let day = 1 + next() % 28;
                let month = 1 + next() % 12;
                let sent = format!("2026-{month:02}-{day:02}T{:02}:00:00Z", next() % 24);
                seed(conn, &format!("m{i}"), &conv, "u", &format!("body {i}"), &sent);
                match next() % 10 {
                    0 => {
                        conn.execute(
                            "UPDATE message SET content = NULL, deleted_at = '2026-12-31T00:00:00Z' WHERE id = ?1",
                            [format!("m{i}")],
                        )
                        .expect("delete");
                    }
                    1 => {
                        conn.execute("UPDATE message SET content = NULL, undecryptable = 'failed' WHERE id = ?1", [format!("m{i}")])
                            .expect("placeholder");
                    }
                    _ => {}
                }
            }
            crate::db::local::finish_search_backfill(conn).expect("backfill done");
            assert_corpus_matches_scan(conn, label);
        }
    }

    /// #2173: neither corpus read scans the `message` table, on either conversation index.
    #[test]
    fn the_corpus_reads_never_scan_the_message_table() {
        for (label, conn) in index_sets().into_iter().skip(1) {
            for sql in [CORPUS_COUNT_SQL, CORPUS_EARLIEST_SQL] {
                let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).expect("plan");
                let plan: Vec<String> = stmt
                    .query_map([], |r| r.get::<_, String>(3))
                    .expect("plan rows")
                    .map(|r| r.expect("plan row"))
                    .collect();
                assert!(
                    !plan.iter().any(|l| l == "SCAN message" || l == "SCAN m"),
                    "{label}: a full scan of message in {plan:?}"
                );
            }
        }
    }

    /// #2173: while the backfill (or a rebuild) is still running the count can lag the scan, and
    /// the corpus says so; once it finishes they agree.
    #[test]
    fn a_pending_backfill_is_reported_as_indexing() {
        let conn = indexed_db();
        conn.execute_batch(
            "DROP TRIGGER message_fts_ai; DROP TRIGGER message_fts_au; DROP TRIGGER message_fts_ad;",
        )
        .expect("drop triggers");
        for i in 0..5 {
            seed(&conn, &format!("pre-{i}"), "c1", "alice", "historic", "2026-01-01T00:00:00Z");
        }
        crate::db::local::apply_local_schema(&conn).expect("restore triggers");

        let corpus = corpus_of(&conn).expect("corpus");
        assert!(corpus.indexing, "a pending backfill must report indexing");
        assert_eq!(corpus.message_count, 0, "premise: nothing indexed yet");

        while crate::db::local::backfill_search_index_chunk(&conn).expect("chunk") > 0 {}
        crate::db::local::finish_search_backfill(&conn).expect("finish");
        let corpus = corpus_of(&conn).expect("corpus");
        assert!(!corpus.indexing);
        assert_corpus_matches_scan(&conn, "the backfill");
    }

    #[test]
    fn the_ranked_query_runs_and_counts() {
        let conn = indexed_db();
        seed(&conn, "m1", "c1", "alice", "the quarterly budget review", "2026-08-01T10:00:00Z");
        seed(&conn, "m2", "c1", "bob", "budget", "2026-08-02T10:00:00Z");
        seed(&conn, "m3", "c2", "alice", "unrelated chatter", "2026-08-03T10:00:00Z");

        let (ids, total) = search(&conn, "budget", ResolvedFilters::default(), SearchSort::Relevant);
        assert_eq!(total, 2);
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"m1".to_string()) && ids.contains(&"m2".to_string()));
    }

    #[test]
    fn recency_ordering_is_newest_first() {
        let conn = indexed_db();
        seed(&conn, "old", "c1", "alice", "budget", "2026-08-01T10:00:00Z");
        seed(&conn, "new", "c1", "alice", "budget", "2026-08-09T10:00:00Z");
        let (ids, _) = search(&conn, "budget", ResolvedFilters::default(), SearchSort::Recent);
        assert_eq!(ids, vec!["new", "old"]);
    }

    #[test]
    fn a_deleted_message_leaves_the_results() {
        let conn = indexed_db();
        seed(&conn, "m1", "c1", "alice", "budget", "2026-08-01T10:00:00Z");
        conn.execute(
            "UPDATE message SET content = NULL, deleted_at = '2026-08-02T00:00:00Z' WHERE id = 'm1'",
            [],
        )
        .expect("soft delete");
        let (ids, total) = search(&conn, "budget", ResolvedFilters::default(), SearchSort::Recent);
        assert!(ids.is_empty());
        assert_eq!(total, 0);
    }

    #[test]
    fn filters_narrow_the_result_set() {
        let conn = indexed_db();
        seed(&conn, "m1", "c1", "alice", "budget", "2026-08-01T10:00:00Z");
        seed(&conn, "m2", "c2", "bob", "budget", "2026-08-05T10:00:00Z");

        let by_sender = ResolvedFilters {
            sender_id: Some("bob".into()),
            ..Default::default()
        };
        assert_eq!(search(&conn, "budget", by_sender, SearchSort::Recent).0, vec!["m2"]);

        let by_conversation = ResolvedFilters {
            conversation_id: Some("c1".into()),
            ..Default::default()
        };
        assert_eq!(
            search(&conn, "budget", by_conversation, SearchSort::Recent).0,
            vec!["m1"]
        );

        assert_eq!(
            search(&conn, "budget before:2026-08-03", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m1"]
        );

        // #1972: a group scope keeps that group's channels and nothing else.
        conn.execute_batch(
            "INSERT INTO conversation_cache (id, kind, name, group_id, group_name, updated_at) VALUES \
               ('c1', 'channel', 'general', 'g1', 'One', '2026-08-01'), \
               ('c2', 'channel', 'general', 'g2', 'Two', '2026-08-01');",
        )
        .expect("cache");
        let by_group = ResolvedFilters {
            group_id: Some("g2".into()),
            ..Default::default()
        };
        assert_eq!(search(&conn, "budget", by_group, SearchSort::Recent).0, vec!["m2"]);
        let unknown_group = ResolvedFilters {
            group_id: Some("g-none".into()),
            ..Default::default()
        };
        assert!(search(&conn, "budget", unknown_group, SearchSort::Recent).0.is_empty());
        assert_eq!(
            search(&conn, "budget after:2026-08-01", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m2"]
        );
        assert_eq!(
            search(&conn, "budget on:2026-08-05", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m2"]
        );
    }

    /// `has:attachment` with no free text has to work: the sentinel IS the
    /// query. Attachment metadata must still be unfindable.
    #[test]
    fn has_filters_and_attachment_hygiene_hold_end_to_end() {
        let conn = indexed_db();
        seed(
            &conn,
            "m-att",
            "c1",
            "alice",
            r#"{"_att":[{"key":"media/9f3c1a2b","url":"https://r2/9f3c1a2b","name":"Q3-budget.xlsx"}],"_txt":"here"}"#,
            "2026-08-01T10:00:00Z",
        );
        seed(&conn, "m-link", "c1", "alice", "see https://example.com", "2026-08-02T10:00:00Z");
        seed(&conn, "m-plain", "c1", "alice", "just words", "2026-08-03T10:00:00Z");

        assert_eq!(
            search(&conn, "has:attachment", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m-att"]
        );
        assert_eq!(
            search(&conn, "has:link", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m-link"]
        );
        assert_eq!(
            search(&conn, "Q3-budget.xlsx", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m-att"],
            "an attachment filename must be findable"
        );
        assert!(
            search(&conn, "9f3c1a2b", ResolvedFilters::default(), SearchSort::Recent).0.is_empty(),
            "the R2 object key must not be"
        );
    }

    /// Diacritics fold and two-character Mandarin words are findable (#855).
    #[test]
    fn accents_fold_and_cjk_is_findable() {
        let conn = indexed_db();
        seed(&conn, "m-fr", "c1", "alice", "on va au café", "2026-08-01T10:00:00Z");
        seed(&conn, "m-cn", "c1", "alice", "今天天气很好", "2026-08-02T10:00:00Z");

        assert_eq!(
            search(&conn, "cafe", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m-fr"]
        );
        assert_eq!(
            search(&conn, "今天", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m-cn"]
        );
        assert_eq!(
            search(&conn, "天气", ResolvedFilters::default(), SearchSort::Recent).0,
            vec!["m-cn"]
        );
    }

    /// The security property, executed rather than asserted about: a query full
    /// of FTS5 operators must return an answer, not an error.
    #[test]
    fn hostile_query_syntax_does_not_reach_match() {
        let conn = indexed_db();
        seed(&conn, "m1", "c1", "alice", "ordinary text", "2026-08-01T10:00:00Z");
        for hostile in [
            "\"unbalanced",
            "* ",
            "NEAR(a b)",
            "a AND OR b",
            "ordinary AND \"",
            "^start",
            "col:value",
            "-minus",
        ] {
            let parsed = parse_query(hostile);
            let expr = match_expression(&parsed);
            run_query(
                &conn,
                &parsed,
                &ResolvedFilters::default(),
                expr.as_deref(),
                SearchSort::Relevant,
                25,
                0,
            )
            .unwrap_or_else(|e| panic!("query {hostile:?} must not error: {e}"));
        }
    }

    #[test]
    fn recency_decay_demotes_an_equally_good_old_hit() {
        let now = chrono::Utc::now();
        let mut hits = vec![
            RawHit {
                message_id: "old".into(),
                conversation_id: "c".into(),
                sender_id: "s".into(),
                content: "x".into(),
                sent_at: (now - chrono::Duration::days(720)).to_rfc3339(),
                thread_id: None,
                rank: -5.0,
            },
            RawHit {
                message_id: "new".into(),
                conversation_id: "c".into(),
                sender_id: "s".into(),
                content: "x".into(),
                sent_at: (now - chrono::Duration::days(7)).to_rfc3339(),
                thread_id: None,
                rank: -5.0,
            },
        ];
        rescore_by_recency(&mut hits);
        assert_eq!(hits[0].message_id, "new");

        // ...but a substantially better old hit still wins.
        assert_eq!(hits[1].message_id, "old");
        hits[1].rank = -50.0;
        rescore_by_recency(&mut hits);
        assert_eq!(hits[0].message_id, "old");
    }
}
