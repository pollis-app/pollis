//! Remote verification: fetch the static read API over HTTP and verify the log
//! trusting only the public key, over plain HTTP with no special access.
//! All crypto reuses [`verifiable_log`]; discovery is driven by `/v1/index.json`.

use std::collections::BTreeMap;

use verifiable_log::{
    is_equivocation, proof, ConsistencyProof, Entry, InclusionProof, ResetBody, ResetStatement,
    Sth, UniqueDataInvariant, VerifiableLog,
};
use verifiable_log_builder::account_key::{self, AccountKeyInvariant};
use verifiable_log_builder::binaries::{self, BinaryInvariant};

use crate::account::ACCOUNT_TENANT;
use crate::bundle::{
    now_ms, short, AccountManifest, BinaryManifest, ConsistencyRef, InclusionRef, Manifest,
    PublicKeyDoc, FORMAT_VERSION, MIN_LEAF_FORMAT_VERSION,
};
use crate::error::{Result, ServeError};
use crate::layout::{COMMIT_LOG_2_API_PREFIX, RESET_STATEMENT_PATH};
use crate::release::BINARIES_TENANT;

/// The `format_version` alone, pulled out of a served manifest *before* any full
/// deserialize, so a version skew is reported as skew, not as tampering. Absent means 0.
#[derive(serde::Deserialize)]
struct FormatProbe {
    #[serde(default)]
    format_version: u32,
}

/// Gate a served manifest body on its wire [`FORMAT_VERSION`], **before** trusting
/// anything else in it.
///
/// A newer format is [`ServeError::VersionSkew`], kept distinct from a verification failure.
///
/// Applied to the commit-log manifest; the three trees share one bundle version.
///
/// Ceiling only; leaf-decoding paths use [`gate_leaf_format_version`].
pub(crate) fn gate_format_version(body: &str) -> Result<()> {
    let probe: FormatProbe = serde_json::from_str(body)
        .map_err(|e| ServeError::Http(format!("read manifest format_version: {e}")))?;
    if probe.format_version > FORMAT_VERSION {
        return Err(ServeError::VersionSkew {
            served: probe.format_version,
            supported: FORMAT_VERSION,
        });
    }
    Ok(())
}

/// [`gate_format_version`] plus the [`MIN_LEAF_FORMAT_VERSION`] **floor**, for the
/// paths that decode commit-log leaf contents rather than just checking bytes.
/// Without the floor, a newer verifier matches nothing in raw-id leaves and reports a false PASS.
pub(crate) fn gate_leaf_format_version(body: &str) -> Result<()> {
    // One parse, then both bounds; the ceiling reports first.
    let probe: FormatProbe = serde_json::from_str(body)
        .map_err(|e| ServeError::Http(format!("read manifest format_version: {e}")))?;
    if probe.format_version > FORMAT_VERSION {
        return Err(ServeError::VersionSkew {
            served: probe.format_version,
            supported: FORMAT_VERSION,
        });
    }
    if probe.format_version < MIN_LEAF_FORMAT_VERSION {
        return Err(ServeError::LogTooOld {
            served: probe.format_version,
            required: MIN_LEAF_FORMAT_VERSION,
        });
    }
    Ok(())
}

/// A pass/fail report over all remote checks. `ok` is the conjunction of every
/// individual check. `notes` are warnings that never flip `ok`.
pub struct Report {
    pub ok: bool,
    pub checks: Vec<(bool, String)>,
    pub notes: Vec<String>,
    /// Tagged information lines that never flip the verdict, e.g. `RETIRED` for
    /// the retired commit-log tree and `KNOWN` for each listed fork (#1579).
    pub info: Vec<(String, String)>,
}

impl Report {
    fn new() -> Self {
        Self {
            ok: true,
            checks: Vec::new(),
            notes: Vec::new(),
            info: Vec::new(),
        }
    }

    /// Record a tagged information line. Never flips the verdict.
    fn info(&mut self, tag: &str, message: impl Into<String>) {
        self.info.push((tag.to_string(), message.into()));
    }

    fn check(&mut self, passed: bool, label: impl Into<String>) {
        if !passed {
            self.ok = false;
        }
        self.checks.push((passed, label.into()));
    }

    /// Record a non-failing warning; never flips the verdict.
    fn note(&mut self, message: impl Into<String>) {
        self.notes.push(message.into());
    }

    /// Print the per-check report and the overall verdict to stdout.
    pub fn print(&self) {
        for (passed, label) in &self.checks {
            println!("{}  {}", if *passed { "PASS" } else { "FAIL" }, label);
        }
        for (tag, message) in &self.info {
            println!("{tag}  {message}");
        }
        for note in &self.notes {
            println!("NOTE  {note}");
        }
        if self.ok {
            println!("\nOK: all checks passed");
        } else {
            println!("\nFAILED: one or more checks did not pass");
        }
    }
}

/// Verify a log served at `base_url` (e.g. `http://127.0.0.1:1234`), trusting
/// only the pinned public key.
///
/// Missing prerequisite fetches are `Err`; every later problem is a failed check in the report.
///
/// With a reset statement (#1579) the retired tree reports RETIRED and `commit-log-2` is
/// verified in full.
pub fn verify_remote(base_url: &str) -> Result<Report> {
    let base = base_url.trim_end_matches('/');
    let agent = build_agent(None)?;

    let mut report = Report::new();

    let reset_url = format!("{base}/{RESET_STATEMENT_PATH}");
    let successor_index_url = format!("{base}/{COMMIT_LOG_2_API_PREFIX}/index.json");
    let reset_body = fetch_text_opt(&agent, &reset_url)?;
    let successor_index = fetch_text_opt(&agent, &successor_index_url)?;

    if reset_body.is_none() && successor_index.is_none() {
        verify_first_commit_log_as_live(&agent, base, &mut report)?;
    } else {
        verify_reset_commit_log(
            &agent,
            base,
            reset_body.as_deref(),
            successor_index.as_deref(),
            &mut report,
        )?;
    }

    // 6. Account-key tree: absent (404) is a warning, present but invalid fails.
    verify_account_tree(&agent, base, &mut report);

    // 7. Binaries tree: same shape as the account tree.
    verify_binaries_tree(&agent, base, &mut report);

    Ok(report)
}

/// The served key document at `pk_url`, reduced to the keys this verifier trusts
/// for `context`: the compiled pin plus any signer a root-signed key set
/// authorises (#754, #1454). Never the served key, so a self-serving log fails closed.
fn trusted_candidates(
    agent: &ureq::Agent,
    base: &str,
    pk_url: &str,
    context: &[u8],
    report: &mut Report,
) -> Result<Vec<(String, verifiable_log::VerifyingKey)>> {
    let pk_doc: PublicKeyDoc = fetch_json(agent, pk_url)?;
    // Both the new and the retiring key verify during an overlap window.
    let candidates = pk_doc.verifying_candidates(now_ms());
    if candidates.is_empty() {
        return Err(ServeError::BadBundle(format!(
            "{pk_url} has no usable key (all expired or malformed)"
        )));
    }
    let trust = crate::pinned::key_set_trust(agent, base, context);
    if let Some(v) = trust.alarm_violation() {
        report.check(false, v);
    }
    let candidates = crate::pinned::retain_trusted(candidates, &trust, &mut |ok, label| {
        report.check(ok, label);
    });
    if candidates.is_empty() {
        return Err(ServeError::BadBundle(
            "served public_key.json does not match the pinned log key — refusing to trust the served log".to_string(),
        ));
    }
    Ok(candidates)
}

/// The pre-#1579 path: the commit-log tree directly under `/v1/...` is the live
/// one. Used for a log that serves no reset statement and no successor tree.
fn verify_first_commit_log_as_live(
    agent: &ureq::Agent,
    base: &str,
    report: &mut Report,
) -> Result<()> {
    // Gate on the wire format first, before full parsing and before judging the key set, so
    // skew is never reported as tampering.
    let index_url = format!("{base}/v1/index.json");
    let index_body = fetch_text(agent, &index_url)?;
    gate_format_version(&index_body)?;
    let manifest: Manifest = serde_json::from_str(&index_body)
        .map_err(|e| ServeError::Http(format!("parse {index_url}: {e}")))?;
    let candidates = trusted_candidates(
        agent,
        base,
        &format!("{base}/v1/public_key.json"),
        verifiable_log::STH_CONTEXT_COMMIT_LOG,
        report,
    )?;
    verify_commit_tree(
        agent,
        &format!("{base}/v1"),
        "",
        verifiable_log::STH_CONTEXT_COMMIT_LOG,
        &manifest,
        &candidates,
        report,
    );
    Ok(())
}

/// The #1579 path: verify the reset statement, the retired first tree against
/// it, and the successor tree in full.
fn verify_reset_commit_log(
    agent: &ureq::Agent,
    base: &str,
    reset_body: Option<&str>,
    successor_index: Option<&str>,
    report: &mut Report,
) -> Result<()> {
    use verifiable_log::{STH_CONTEXT_COMMIT_LOG, STH_CONTEXT_COMMIT_LOG_2};

    let successor_manifest: Option<Manifest> = match successor_index {
        Some(body) => {
            gate_format_version(body)?;
            Some(serde_json::from_str(body).map_err(|e| {
                ServeError::Http(format!("parse {COMMIT_LOG_2_API_PREFIX}/index.json: {e}"))
            })?)
        }
        None => None,
    };

    let retired_candidates = trusted_candidates(
        agent,
        base,
        &format!("{base}/v1/public_key.json"),
        STH_CONTEXT_COMMIT_LOG,
        report,
    )?;
    let successor_candidates = match successor_manifest {
        Some(_) => Some(trusted_candidates(
            agent,
            base,
            &format!("{base}/{COMMIT_LOG_2_API_PREFIX}/public_key.json"),
            STH_CONTEXT_COMMIT_LOG_2,
            report,
        )?),
        None => None,
    };

    let statement: Option<ResetStatement> = match reset_body {
        None => {
            report.check(
                false,
                "commit-log: a commit-log-2 tree is served, but no reset statement retires the first commit-log tree",
            );
            None
        }
        Some(body) => match serde_json::from_str::<ResetStatement>(body) {
            Ok(st) => Some(st),
            Err(e) => {
                report.check(false, format!("commit-log reset statement is readable: {e}"));
                None
            }
        },
    };
    let mut verified: Option<&ResetBody> = None;
    if let Some(st) = &statement {
        let mut keys = retired_candidates.clone();
        keys.extend(successor_candidates.iter().flatten().cloned());
        match st.verify_any(&keys) {
            Ok(_) => {
                report.check(
                    true,
                    "commit-log reset statement: signature (reset context) and self-consistency",
                );
                verified = Some(&st.statement);
            }
            Err(e) => report.check(false, format!("commit-log reset statement: {e}")),
        }
    }
    if let Some(body) = verified {
        let names_this_log = body.retired.tree == "commit-log"
            && body.retired.sth_context.as_bytes() == STH_CONTEXT_COMMIT_LOG
            && body.retired.path == crate::layout::API_VERSION
            && body.successor.tree == "commit-log-2"
            && body.successor.sth_context.as_bytes() == STH_CONTEXT_COMMIT_LOG_2
            && body.successor.path == COMMIT_LOG_2_API_PREFIX;
        report.check(
            names_this_log,
            "commit-log reset statement: retires commit-log at /v1 in favour of commit-log-2 at /v1/commit-log-2",
        );
        verify_retired_commit_log(agent, base, body, &retired_candidates, report);
    }

    match (successor_manifest, successor_candidates) {
        (Some(manifest), Some(candidates)) => {
            let entries = verify_commit_tree(
                agent,
                &format!("{base}/{COMMIT_LOG_2_API_PREFIX}"),
                "commit-log-2: ",
                STH_CONTEXT_COMMIT_LOG_2,
                &manifest,
                &candidates,
                report,
            );
            if let Some(body) = verified {
                let genesis_ok = entries.first().is_some_and(|e| {
                    hex::encode(e.leaf_hash()) == body.successor.genesis_root_hash
                });
                report.check(
                    genesis_ok,
                    "commit-log-2: its first leaf is the genesis the reset statement names",
                );
            }
        }
        _ => report.check(
            false,
            "commit-log-2: the successor tree the reset statement names is not served",
        ),
    }
    Ok(())
}

/// Check the retired first commit-log tree against a verified reset statement.
fn verify_retired_commit_log(
    agent: &ureq::Agent,
    base: &str,
    body: &ResetBody,
    candidates: &[(String, verifiable_log::VerifyingKey)],
    report: &mut Report,
) {
    use verifiable_log::{HeadClass, STH_CONTEXT_COMMIT_LOG};
    let r = &body.retired;
    let last = r.last_consistent.tree_size;
    let head_url = |size: u64| format!("{base}/v1/sth/{size}.json");
    let signed = |sth: &Sth| sth.verify_any_with_context(candidates, STH_CONTEXT_COMMIT_LOG).is_some();

    report.info(
        "RETIRED",
        format!(
            "commit-log (/v1): retired by the reset statement issued {}; continued as commit-log-2",
            utc(body.issued_at_ms)
        ),
    );

    report.check(
        signed(&r.last_consistent),
        format!("commit-log (retired): last consistent head, size {last}, signature"),
    );
    let mut off_chain: Vec<u64> = Vec::new();
    for &size in &r.chain_sizes {
        let ok = match fetch_json::<Sth>(agent, &head_url(size)) {
            Ok(sth) => {
                sth.tree_size == size
                    && signed(&sth)
                    && body.classify(size, &sth.root_hash) == HeadClass::Chain
                    && (size != last || sth == r.last_consistent)
            }
            Err(_) => false,
        };
        if !ok {
            off_chain.push(size);
        }
    }
    report.check(
        off_chain.is_empty(),
        if off_chain.is_empty() {
            format!(
                "commit-log (retired): all {} served heads on the consistent chain are signed and extend each other, up to size {last}",
                r.chain_sizes.len()
            )
        } else {
            format!("commit-log (retired): chain heads not served as the reset statement lists them: sizes {off_chain:?}")
        },
    );

    for fork in &r.forks {
        let ok = match fetch_json::<Sth>(agent, &head_url(fork.tree_size)) {
            Ok(sth) => {
                sth.tree_size == fork.tree_size
                    && signed(&sth)
                    && matches!(body.classify(sth.tree_size, &sth.root_hash), HeadClass::ListedFork(_))
            }
            Err(_) => false,
        };
        if ok {
            report.info(
                "KNOWN",
                format!(
                    "commit-log (retired): forked head at size {} (root {}, signed {}), listed in the reset statement",
                    fork.tree_size,
                    short(&fork.root_hash),
                    utc(fork.timestamp)
                ),
            );
        } else {
            report.check(
                false,
                format!(
                    "commit-log (retired): the fork at size {} is not served as the reset statement lists it",
                    fork.tree_size
                ),
            );
        }
    }

    let mut superseded_bad: Vec<u64> = Vec::new();
    for old in &r.superseded {
        match fetch_json::<Sth>(agent, &head_url(old.tree_size)) {
            Ok(sth) if sth.root_hash == old.root_hash => {}
            _ => superseded_bad.push(old.tree_size),
        }
    }
    if superseded_bad.is_empty() {
        if !r.superseded.is_empty() {
            report.info(
                "KNOWN",
                format!(
                    "commit-log (retired): {} superseded heads from an earlier generation of the tree, listed in the reset statement",
                    r.superseded.len()
                ),
            );
        }
    } else {
        report.check(
            false,
            format!("commit-log (retired): superseded heads not served as listed: sizes {superseded_bad:?}"),
        );
    }

    // Every advertised head must be described, or the freeze was broken.
    let mut advertised: Vec<u64> = Vec::new();
    match fetch_text(agent, &format!("{base}/v1/index.json"))
        .ok()
        .and_then(|b| serde_json::from_str::<AdvertisedHeads>(&b).ok())
    {
        Some(m) => {
            advertised.extend(m.sth_sizes);
            advertised.extend(m.latest_tree_size);
        }
        None => report.check(false, "commit-log (retired): fetch and parse /v1/index.json"),
    }
    advertised.sort_unstable();
    advertised.dedup();
    let mut unlisted: Vec<u64> = Vec::new();
    let mut heads: Vec<(String, Sth)> = Vec::new();
    for size in &advertised {
        match fetch_json::<Sth>(agent, &head_url(*size)) {
            Ok(sth) => heads.push((format!("size {size}"), sth)),
            Err(_) => unlisted.push(*size),
        }
    }
    match fetch_json::<Sth>(agent, &format!("{base}/v1/sth/latest.json")) {
        Ok(sth) => heads.push(("latest.json".to_string(), sth)),
        Err(e) => report.check(false, format!("commit-log (retired): fetch latest.json: {e}")),
    }
    let mut undescribed: Vec<String> = Vec::new();
    for (label, sth) in &heads {
        let described = match body.classify(sth.tree_size, &sth.root_hash) {
            HeadClass::Chain | HeadClass::ListedFork(_) => signed(sth),
            HeadClass::Superseded(_) => true,
            HeadClass::Unlisted => false,
        };
        if !described {
            undescribed.push(label.clone());
        }
    }
    undescribed.extend(unlisted.iter().map(|s| format!("size {s} (not served)")));
    report.check(
        undescribed.is_empty(),
        if undescribed.is_empty() {
            "commit-log (retired): every head index.json and latest.json advertise is one the reset statement describes".to_string()
        } else {
            format!(
                "commit-log (retired): heads NOT described by the reset statement: {}",
                undescribed.join(", ")
            )
        },
    );
}

/// The two fields of a retired manifest the retired-tree check reads.
#[derive(serde::Deserialize)]
struct AdvertisedHeads {
    #[serde(default)]
    sth_sizes: Vec<u64>,
    #[serde(default)]
    latest_tree_size: Option<u64>,
}

/// `YYYY-MM-DD HH:MM UTC` for a millisecond timestamp (proleptic Gregorian).
fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let (h, m) = ((secs % 86_400) / 3600, (secs % 3600) / 60);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02} UTC")
}

/// Verify one commit-log tree served under `prefix` (e.g. `{base}/v1` or
/// `{base}/v1/commit-log-2`): every advertised head, equivocation, entries and
/// replay, inclusion and consistency, all under `context`. Returns the entries.
fn verify_commit_tree(
    agent: &ureq::Agent,
    prefix: &str,
    label: &str,
    context: &[u8],
    manifest: &Manifest,
    candidates: &[(String, verifiable_log::VerifyingKey)],
    report: &mut Report,
) -> Vec<Entry> {
    let spec = TreeSpec {
        prefix,
        label,
        context,
        signature_suffix: "",
        invariant_check: "all entries satisfy tenant invariants",
    };
    let advert = TreeAdvert::new(
        manifest.entry_count,
        manifest.latest_tree_size,
        &manifest.sth_sizes,
        &manifest.inclusion,
        &manifest.consistency,
    );
    let new_log = || {
        let mut log = VerifiableLog::new();
        for tenant in &manifest.enforce_unique {
            log.register_invariant(tenant.clone(), Box::new(UniqueDataInvariant));
        }
        log
    };
    verify_tree(agent, &spec, &advert, candidates, new_log, report)
}

/// How one served tree is fetched and how its checks are labelled.
struct TreeSpec<'a> {
    /// URL prefix the tree is served under, e.g. `{base}/v1/account-keys`.
    prefix: &'a str,
    /// Prepended to every check, e.g. `"account-keys: "` (empty for the first commit log).
    label: &'a str,
    /// Domain context every STH signature is verified under.
    context: &'a [u8],
    /// Appended to the signature checks, e.g. `" (account context)"`.
    signature_suffix: &'a str,
    /// The replay check's wording after `label`.
    invariant_check: &'a str,
}

/// The parts of a tree's manifest the checks walk, borrowed from whichever
/// manifest type serves it.
struct TreeAdvert<'a> {
    entry_count: u64,
    latest_tree_size: Option<u64>,
    sth_sizes: &'a [u64],
    inclusion: &'a [InclusionRef],
    consistency: &'a [ConsistencyRef],
}

impl<'a> TreeAdvert<'a> {
    fn new(
        entry_count: u64,
        latest_tree_size: Option<u64>,
        sth_sizes: &'a [u64],
        inclusion: &'a [InclusionRef],
        consistency: &'a [ConsistencyRef],
    ) -> Self {
        Self {
            entry_count,
            latest_tree_size,
            sth_sizes,
            inclusion,
            consistency,
        }
    }
}

/// The checks every tree shares: each advertised head, equivocation, entries and
/// replay through the log `new_log` builds, inclusion and consistency. Returns the entries.
fn verify_tree(
    agent: &ureq::Agent,
    spec: &TreeSpec<'_>,
    advert: &TreeAdvert<'_>,
    candidates: &[(String, verifiable_log::VerifyingKey)],
    new_log: impl FnOnce() -> VerifiableLog,
    report: &mut Report,
) -> Vec<Entry> {
    let TreeSpec {
        prefix,
        label,
        context,
        signature_suffix,
        invariant_check,
    } = *spec;

    // 1. Fetch every advertised STH and verify its signature, keyed by size.
    let mut sths: BTreeMap<u64, Sth> = BTreeMap::new();
    for size in advert.sth_sizes {
        let url = format!("{prefix}/sth/{size}.json");
        match fetch_json::<Sth>(agent, &url) {
            Ok(sth) => {
                report.check(
                    sth.tree_size == *size,
                    format!("{label}STH[{size}] tree_size matches its URL"),
                );
                report.check(
                    sth.verify_any_with_context(candidates, context).is_some(),
                    format!("{label}STH[{size}] signature{signature_suffix}"),
                );
                sths.insert(*size, sth);
            }
            Err(e) => report.check(false, format!("{label}fetch STH[{size}]: {e}")),
        }
    }

    // latest.json must agree with the largest head; it is the pointer clients follow.
    if let Some(max_size) = advert.latest_tree_size {
        match fetch_json::<Sth>(agent, &format!("{prefix}/sth/latest.json")) {
            Ok(latest) => {
                let agrees =
                    latest.tree_size == max_size && sths.get(&max_size) == Some(&latest);
                report.check(agrees, format!("{label}latest.json matches the newest STH"));
                report.check(
                    latest
                        .verify_any_with_context(candidates, context)
                        .is_some(),
                    format!("{label}latest.json signature{signature_suffix}"),
                );
            }
            Err(e) => report.check(false, format!("{label}fetch latest.json: {e}")),
        }
    }

    // 2. Equivocation: any two heads at the same size with different roots.
    let collected: Vec<&Sth> = sths.values().collect();
    for i in 0..collected.len() {
        for j in (i + 1)..collected.len() {
            report.check(
                !is_equivocation(collected[i], collected[j]),
                format!(
                    "{label}no equivocation between size {} and size {}",
                    collected[i].tree_size, collected[j].tree_size
                ),
            );
        }
    }

    // 3. Entries: cross-check per-entry files against the list, then replay and confirm roots.
    let entries: Vec<Entry> = match fetch_json(agent, &format!("{prefix}/entries.json")) {
        Ok(e) => e,
        Err(e) => {
            report.check(false, format!("{label}fetch entries.json: {e}"));
            Vec::new()
        }
    };
    report.check(
        entries.len() as u64 == advert.entry_count,
        format!("{label}entries.json count matches manifest"),
    );

    let mut per_entry_ok = true;
    for (i, entry) in entries.iter().enumerate() {
        match fetch_json::<Entry>(agent, &format!("{prefix}/entries/{i}.json")) {
            Ok(per) if &per == entry => {}
            _ => per_entry_ok = false,
        }
    }
    if !entries.is_empty() {
        report.check(per_entry_ok, format!("{label}per-entry files match entries.json"));
    }

    if !entries.is_empty() {
        let mut log = new_log();
        let mut replay_ok = true;
        for entry in &entries {
            if log.append(entry.clone()).is_err() {
                replay_ok = false;
            }
        }
        report.check(replay_ok, format!("{label}{invariant_check}"));

        if replay_ok {
            for (size, sth) in &sths {
                let matches = match log.root_at(*size as usize) {
                    Ok(root) => sth.root_bytes().map(|r| r == root).unwrap_or(false),
                    Err(_) => false,
                };
                report.check(matches, format!("{label}STH[{size}] root matches replayed entries"));
            }
        }
    }

    for r in advert.inclusion {
        let url = format!(
            "{prefix}/proof/inclusion/{}/{}.json",
            r.tree_size, r.leaf_index
        );
        let passed = match fetch_json::<InclusionProof>(agent, &url) {
            Ok(p) => {
                let entry = entries.get(r.leaf_index as usize);
                let sth = sths.get(&r.tree_size);
                match (entry, sth) {
                    (Some(entry), Some(sth)) => proof::verify_inclusion_proof(entry, &p, sth),
                    _ => false,
                }
            }
            Err(_) => false,
        };
        report.check(
            passed,
            format!("{label}inclusion: leaf {} in size {}", r.leaf_index, r.tree_size),
        );
    }

    for r in advert.consistency {
        let url = format!("{prefix}/proof/consistency/{}-{}.json", r.first, r.second);
        let passed = match fetch_json::<ConsistencyProof>(agent, &url) {
            Ok(p) => {
                let old = sths.get(&r.first);
                let new = sths.get(&r.second);
                match (old, new) {
                    (Some(o), Some(n)) => proof::verify_consistency_proof(o, n, &p),
                    _ => false,
                }
            }
            Err(_) => false,
        };
        report.check(
            passed,
            format!("{label}consistency: size {} -> size {}", r.first, r.second),
        );
    }
    entries
}

/// Fetch a subtree's own `public_key.json` and return its usable keys, or record
/// the failure under `label` and return `None`.
fn subtree_candidates(
    agent: &ureq::Agent,
    prefix: &str,
    label: &str,
    report: &mut Report,
) -> Option<Vec<(String, verifiable_log::VerifyingKey)>> {
    match fetch_json::<PublicKeyDoc>(agent, &format!("{prefix}/public_key.json")) {
        Ok(pk) => match Some(pk.verifying_candidates(now_ms())).filter(|c| !c.is_empty()) {
            Some(vk) => Some(vk),
            None => {
                report.check(
                    false,
                    format!("{label}public_key.json has no usable key (all expired or malformed)"),
                );
                None
            }
        },
        Err(e) => {
            report.check(false, format!("{label}fetch public_key.json: {e}"));
            None
        }
    }
}

/// Verify the account-key subtree served under `{base}/v1/account-keys/...`,
/// mirroring the commit-log checks but verifying STH signatures under the
/// account domain context and replaying through [`AccountKeyInvariant`].
fn verify_account_tree(agent: &ureq::Agent, base: &str, report: &mut Report) {
    let prefix = format!("{base}/v1/account-keys");

    // A 404 means not published yet (warn); any other error fails.
    let manifest: AccountManifest = match fetch_json_opt(agent, &format!("{prefix}/index.json")) {
        Ok(Some(m)) => m,
        Ok(None) => {
            report.note("account-keys tree not published (absent) — skipping account-tree checks");
            return;
        }
        Err(e) => {
            report.check(false, format!("account-keys: fetch index.json: {e}"));
            return;
        }
    };

    // Same key, published for a self-contained subtree.
    let Some(candidates) = subtree_candidates(agent, &prefix, "account-keys: ", report) else {
        return;
    };

    let spec = TreeSpec {
        prefix: &prefix,
        label: "account-keys: ",
        context: account_key::STH_CONTEXT,
        signature_suffix: " (account context)",
        invariant_check: "all entries satisfy the account invariant",
    };
    let advert = TreeAdvert::new(
        manifest.entry_count,
        manifest.latest_tree_size,
        &manifest.sth_sizes,
        &manifest.inclusion,
        &manifest.consistency,
    );
    // Stronger than generic uniqueness, so registered explicitly.
    let new_log = || {
        let mut log = VerifiableLog::new();
        log.register_invariant(ACCOUNT_TENANT, Box::new(AccountKeyInvariant));
        log
    };
    verify_tree(agent, &spec, &advert, &candidates, new_log, report);
}

/// Verify the binaries subtree served under `{base}/v1/binaries/...`, mirroring
/// the account-key checks but verifying STH signatures under the binaries domain
/// context and replaying through [`BinaryInvariant`] (no forked re-issue,
/// monotonic release tags, payload/signed pairing).
fn verify_binaries_tree(agent: &ureq::Agent, base: &str, report: &mut Report) {
    let prefix = format!("{base}/v1/binaries");

    // A 404 means not published yet (warn); any other error fails.
    let manifest: BinaryManifest = match fetch_json_opt(agent, &format!("{prefix}/index.json")) {
        Ok(Some(m)) => m,
        Ok(None) => {
            report.note("binaries tree not published (absent) — skipping binaries-tree checks");
            return;
        }
        Err(e) => {
            report.check(false, format!("binaries: fetch index.json: {e}"));
            return;
        }
    };

    // Same key, published for a self-contained subtree.
    let Some(candidates) = subtree_candidates(agent, &prefix, "binaries: ", report) else {
        return;
    };

    let spec = TreeSpec {
        prefix: &prefix,
        label: "binaries: ",
        context: binaries::STH_CONTEXT,
        signature_suffix: " (binaries context)",
        invariant_check: "all entries satisfy the binary invariant",
    };
    let advert = TreeAdvert::new(
        manifest.entry_count,
        manifest.latest_tree_size,
        &manifest.sth_sizes,
        &manifest.inclusion,
        &manifest.consistency,
    );
    // Registered explicitly rather than the generic UniqueDataInvariant.
    let new_log = || {
        let mut log = VerifiableLog::new();
        log.register_invariant(BINARIES_TENANT, Box::new(BinaryInvariant));
        log
    };
    verify_tree(agent, &spec, &advert, &candidates, new_log, report);
}

/// How long a fetch may take to connect.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How long a connected fetch may go without a byte either way (#2270). Not a bound on the whole
/// request: a large document over a slow link takes as long as it takes while data flows, and
/// [`MAX_DOCUMENT_BYTES`] bounds its size.
const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The deadline for a whole fetch, from sending the request to the last body byte: generous
/// enough for a [`MAX_DOCUMENT_BYTES`] document on a slow link, but a server that trickles bytes
/// just inside [`IDLE_TIMEOUT`] cannot hold a fetch open indefinitely.
///
/// Enforced by [`read_body`] between reads rather than by ureq: ureq 2's own overall timeout
/// replaces its idle (read) timeout instead of adding to it. A read in progress at the deadline
/// still ends within [`IDLE_TIMEOUT`].
pub(crate) const OVERALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// A blocking HTTP agent with connect and idle timeouts, shared by every fetch path. The
/// whole-fetch deadline ([`OVERALL_TIMEOUT`]) is [`read_body`]'s.
///
/// `proxy` (e.g. `socks5h://...`) routes fetches through the overlay to hide the client IP; a
/// malformed URL is an `Err`, never a silent direct fetch.
pub(crate) fn build_agent(proxy: Option<&str>) -> Result<ureq::Agent> {
    build_agent_with(proxy, CONNECT_TIMEOUT, IDLE_TIMEOUT)
}

fn build_agent_with(
    proxy: Option<&str>,
    connect: std::time::Duration,
    idle: std::time::Duration,
) -> Result<ureq::Agent> {
    // ureq's own default is the classical-only ring provider (#2310).
    let mut builder = ureq::AgentBuilder::new()
        .tls_config(pollis_tls::webpki_client_config())
        .timeout_connect(connect)
        .timeout_read(idle)
        .timeout_write(idle);
    if let Some(url) = proxy {
        let proxy = ureq::Proxy::new(url)
            .map_err(|e| ServeError::Http(format!("invalid overlay proxy {url}: {e}")))?;
        builder = builder.proxy(proxy);
    }
    Ok(builder.build())
}

/// The largest log document a fetch reads (#2206). ureq's `into_string` stops at 10 MB, which
/// dev's `account-keys/entries.json` passed at about 5,000 accounts (ML-DSA keys are large). This
/// limit leaves room for 50x that, and still bounds what a hostile server can make us buffer.
pub(crate) const MAX_DOCUMENT_BYTES: u64 = 512 * 1024 * 1024;

/// Read a fetched document's body as text, up to [`MAX_DOCUMENT_BYTES`], failing once
/// [`OVERALL_TIMEOUT`] has passed since `started` (taken before the request was sent). Every
/// fetch reads its body through here, so no path keeps a smaller cap or skips the deadline.
pub(crate) fn read_body(resp: ureq::Response, url: &str, started: std::time::Instant) -> Result<String> {
    read_body_within(resp, url, MAX_DOCUMENT_BYTES, started + OVERALL_TIMEOUT)
}

/// [`read_body`] with an explicit `limit` and `deadline`; a body over the limit is an error
/// naming it, and so is one still arriving at the deadline.
fn read_body_within(
    resp: ureq::Response,
    url: &str,
    limit: u64,
    deadline: std::time::Instant,
) -> Result<String> {
    use std::io::Read;
    let too_big = || {
        ServeError::Http(format!(
            "read body {url}: document is larger than the {limit}-byte limit"
        ))
    };
    // Refuse a declared oversize body up front; the bounded read below catches an undeclared one.
    if let Some(len) = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok()) {
        if len > limit {
            return Err(too_big());
        }
    }
    let mut reader = resp.into_reader().take(limit.saturating_add(1));
    let mut body = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(ServeError::Http(format!(
                "read body {url}: the document did not arrive within {} s",
                OVERALL_TIMEOUT.as_secs()
            )));
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(ServeError::Http(format!("read body {url}: {e}"))),
        };
        body.extend_from_slice(&buf[..n]);
    }
    if body.len() as u64 > limit {
        return Err(too_big());
    }
    String::from_utf8(body).map_err(|e| ServeError::Http(format!("read body {url}: {e}")))
}

/// Blocking GET returning the raw body text. Used where the caller needs the
/// bytes before deciding how to parse them (the version gate).
pub(crate) fn fetch_text(agent: &ureq::Agent, url: &str) -> Result<String> {
    let started = std::time::Instant::now();
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| ServeError::Http(format!("GET {url}: {e}")))?;
    read_body(resp, url, started)
}

/// Blocking GET + JSON parse. A non-2xx status, transport error, or malformed
/// body all map to [`ServeError::Http`].
pub(crate) fn fetch_json<T: serde::de::DeserializeOwned>(agent: &ureq::Agent, url: &str) -> Result<T> {
    let body = fetch_text(agent, url)?;
    serde_json::from_str(&body).map_err(|e| ServeError::Http(format!("parse {url}: {e}")))
}

/// Like [`fetch_text`], but a `404 Not Found` is `Ok(None)`: the document is
/// simply not published. Any other failure is still an error.
pub(crate) fn fetch_text_opt(agent: &ureq::Agent, url: &str) -> Result<Option<String>> {
    let started = std::time::Instant::now();
    match agent.get(url).call() {
        Ok(resp) => read_body(resp, url, started).map(Some),
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(e) => Err(ServeError::Http(format!("GET {url}: {e}"))),
    }
}

/// Like [`fetch_json`] but distinguishes a `404 Not Found` (the resource is
/// absent) from a real failure: a 404 returns `Ok(None)`.
pub(crate) fn fetch_json_opt<T: serde::de::DeserializeOwned>(
    agent: &ureq::Agent,
    url: &str,
) -> Result<Option<T>> {
    match fetch_text_opt(agent, url)? {
        Some(body) => serde_json::from_str(&body)
            .map(Some)
            .map_err(|e| ServeError::Http(format!("parse {url}: {e}"))),
        None => Ok(None),
    }
}

// #2206: the shared body reader enforces its limit with a clear error, and reads up to it.
#[cfg(test)]
mod read_body_tests {
    use super::*;

    fn far() -> std::time::Instant {
        std::time::Instant::now() + OVERALL_TIMEOUT
    }

    fn serve(body: &[u8]) -> (tempfile::TempDir, crate::DevServer) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("doc.json"), body).unwrap();
        let server = crate::DevServer::spawn(dir.path().to_path_buf(), 0).unwrap();
        (dir, server)
    }

    #[test]
    fn a_body_over_the_limit_fails_naming_the_limit() {
        let (_dir, server) = serve(&[b'x'; 2048]);
        let url = format!("{}/doc.json", server.base_url());
        let resp = build_agent(None).unwrap().get(&url).call().unwrap();
        let err = read_body_within(resp, &url, 1024, far()).unwrap_err().to_string();
        assert!(err.contains("larger than the 1024-byte limit"), "{err}");
        assert!(err.contains("doc.json"), "{err}");
        server.shutdown();
    }

    #[test]
    fn a_body_at_the_limit_is_read_whole() {
        let (_dir, server) = serve(&[b'x'; 1024]);
        let url = format!("{}/doc.json", server.base_url());
        let resp = build_agent(None).unwrap().get(&url).call().unwrap();
        assert_eq!(read_body_within(resp, &url, 1024, far()).unwrap().len(), 1024);
        server.shutdown();
    }
}

// #2270: the agent's timeouts bound connecting and silence, never the whole download.
#[cfg(test)]
mod timeout_tests {
    use super::*;

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    const CHUNK: usize = 1024;

    /// A one-connection server: after the request, the headers for `chunks` chunks, then each
    /// chunk `gap` apart. With `stall`, it stops after the first chunk until `release` fires.
    fn trickle(
        chunks: usize,
        gap: Duration,
        stall: bool,
    ) -> (String, mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("localhost:0").unwrap();
        let url = format!("http://localhost:{}/doc.json", listener.local_addr().unwrap().port());
        let (release, released) = mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap_or(0) == 1 {
                request.push(byte[0]);
            }
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", chunks * CHUNK);
            if conn.write_all(head.as_bytes()).is_err() {
                return;
            }
            for i in 0..chunks {
                if conn.write_all(&[b'x'; CHUNK]).is_err() {
                    return;
                }
                if stall && i == 0 {
                    let _ = released.recv_timeout(Duration::from_secs(30));
                    return;
                }
                std::thread::sleep(gap);
            }
        });
        (url, release, handle)
    }

    #[test]
    fn a_download_outlasting_the_idle_timeout_completes_while_data_flows() {
        let idle = Duration::from_millis(500);
        // 20 chunks 100 ms apart: about 2 s in all, four times the idle timeout.
        let (url, _release, server) = trickle(20, Duration::from_millis(100), false);
        let agent = build_agent_with(None, idle, idle).unwrap();
        let started = Instant::now();
        let body = fetch_text(&agent, &url).expect("data kept flowing");
        assert_eq!(body.len(), 20 * CHUNK);
        assert!(started.elapsed() > idle * 2, "took {:?}", started.elapsed());
        server.join().unwrap();
    }

    #[test]
    fn a_download_that_goes_silent_fails_at_the_idle_timeout() {
        let idle = Duration::from_millis(300);
        let (url, release, server) = trickle(4, Duration::ZERO, true);
        let agent = build_agent_with(None, Duration::from_secs(5), idle).unwrap();
        let started = Instant::now();
        let err = fetch_text(&agent, &url).expect_err("the body stalled").to_string();
        assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
        assert!(err.contains("doc.json"), "{err}");
        release.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn a_download_that_trickles_inside_the_idle_timeout_fails_at_the_overall_deadline() {
        let overall = Duration::from_secs(1);
        // 60 chunks 100 ms apart: never quiet for long, but about 6 s in all.
        let (url, _release, server) = trickle(60, Duration::from_millis(100), false);
        let agent = build_agent_with(None, overall, Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        let resp = agent.get(&url).call().unwrap();
        let err = read_body_within(resp, &url, MAX_DOCUMENT_BYTES, started + overall)
            .expect_err("the deadline cut it off")
            .to_string();
        let took = started.elapsed();
        assert!(took >= overall && took < Duration::from_secs(4), "took {took:?}: {err}");
        assert!(err.contains("did not arrive within"), "{err}");
        drop(agent);
        server.join().unwrap();
    }
}

// Overlay proxy tests: proxied fetches traverse an in-process relay, direct ones do not.
#[cfg(test)]
mod overlay_proxy_tests {
    use super::*;

    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use ml_dsa::{Keypair, MlDsa44, SigningKey};
    use pollis_relay::circuit::{Hop, SingleHopFactory};
    use pollis_relay::client::ClientIdentity;
    use pollis_relay::proto::DeviceCertMaterial;
    use pollis_relay::server::{RelayConfig, RelayServer, RelayStats};
    use pollis_relay::{Allowlist, CircuitFactory, OverlayMode, OverlayShim, RoutingPolicy};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const ORIGIN_NAME: &str = "origin.test";

    /// A client identity with a device key and a valid offline cert chain.
    fn identity() -> Arc<ClientIdentity> {
        // The cert binds the classic leaf key and nothing verifies under it.
        const DEVICE_ED_PUB: [u8; 32] = [11u8; 32];
        let device = SigningKey::<MlDsa44>::from_seed(&[11u8; 32].into());
        let account = SigningKey::<MlDsa44>::from_seed(&[12u8; 32].into());
        let cert = DeviceCertMaterial::mint(
            &account,
            "d_verify_test",
            &DEVICE_ED_PUB,
            &device.verifying_key().encode(),
            1,
            1_700_000_000,
        );
        Arc::new(ClientIdentity::new(
            "u_verify_test",
            "d_verify_test",
            DEVICE_ED_PUB,
            device,
            cert,
        ))
    }

    /// Spawn an in-process relay that allows `ORIGIN_NAME` and resolves it to
    /// loopback, returning its dial-through factory + the shared stats.
    fn spawn_relay() -> (Arc<dyn CircuitFactory>, Arc<RelayStats>) {
        let mut config = RelayConfig::new(
            "127.0.0.1:0".parse().unwrap(),
            Allowlist::from_patterns([format!("{ORIGIN_NAME}:*")]),
        )
        .unwrap();
        config
            .resolve_overrides
            .insert(ORIGIN_NAME.to_string(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        let cert = config.server_cert();
        let stats = config.stats.clone();
        let (_task, addr) = RelayServer::spawn(config).unwrap();
        std::mem::forget(_task);
        let factory: Arc<dyn CircuitFactory> =
            Arc::new(SingleHopFactory::new(Hop::new(addr, cert), identity()));
        (factory, stats)
    }

    /// A loopback HTTP origin answering `body` and counting connections.
    async fn spawn_plain_http(body: &'static str) -> (SocketAddr, Arc<AtomicUsize>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                c.fetch_add(1, Ordering::Relaxed);
                let body = body.to_string();
                tokio::spawn(async move {
                    let mut byte = [0u8; 1];
                    let mut buf = Vec::new();
                    while let Ok(n) = sock.read(&mut byte).await {
                        if n == 0 {
                            break;
                        }
                        buf.push(byte[0]);
                        if buf.ends_with(b"\r\n\r\n") {
                            break;
                        }
                    }
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (addr, count)
    }

    /// A malformed proxy URL is an error, never a silent direct fetch.
    #[test]
    fn build_agent_rejects_malformed_proxy() {
        assert!(build_agent(Some("socks6://127.0.0.1:9")).is_err());
        assert!(build_agent(Some("socks5://127.0.0.1:9050")).is_ok());
        assert!(build_agent(None).is_ok());
    }

    /// `build_agent(Some(shim))` routes the blocking fetch THROUGH the relay
    /// (the relay records the dial); `None` dials the origin directly.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn build_agent_proxy_traverses_relay_none_goes_direct() {
        let (origin_addr, origin_conns) = spawn_plain_http(r#"{"ok":true}"#).await;
        let (factory, stats) = spawn_relay();
        let policy = RoutingPolicy::new(
            OverlayMode::Strict,
            Allowlist::from_patterns([ORIGIN_NAME]),
            Allowlist::default(),
        );
        let shim = OverlayShim::start(policy, factory).await.unwrap();
        let proxy = format!("socks5://{}", shim.socks_addr());

        // Proxied fetch; `ureq` is blocking, so run it off the runtime.
        let origin_port = origin_addr.port();
        let proxy_c = proxy.clone();
        let via_overlay: serde_json::Value = tokio::task::spawn_blocking(move || {
            let agent = build_agent(Some(&proxy_c)).expect("agent with valid proxy");
            fetch_json(&agent, &format!("http://{ORIGIN_NAME}:{origin_port}/x.json"))
        })
        .await
        .unwrap()
        .expect("proxied fetch reaches the origin through the relay");
        assert_eq!(via_overlay["ok"], serde_json::json!(true));
        assert_eq!(stats.dials(), 1, "the relay must have dialed the origin");
        assert_eq!(origin_conns.load(Ordering::Relaxed), 1);

        // Direct: the relay sees no further dial.
        let direct: serde_json::Value = tokio::task::spawn_blocking(move || {
            let agent = build_agent(None).expect("proxy-less agent");
            fetch_json(&agent, &format!("http://127.0.0.1:{origin_port}/x.json"))
        })
        .await
        .unwrap()
        .expect("direct fetch reaches the origin");
        assert_eq!(direct["ok"], serde_json::json!(true));
        assert_eq!(stats.dials(), 1, "the direct fetch must NOT traverse the relay");
        assert_eq!(origin_conns.load(Ordering::Relaxed), 2);

        drop(shim);
    }
}
