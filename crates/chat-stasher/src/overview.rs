//! Render an at-a-glance overview of the archive: a machine × harness
//! matrix, total line count, a dedicated "time unknown" tally, and a
//! width-adaptive character heatmap.
//!
//! This module is deliberately **pure**: no IO of any kind (no file reads, no
//! network), just string aggregation + rendering. That keeps it trivially
//! unit-testable. The input rows are produced by a separate worker (the
//! collector); we only aggregate and render. Field names match the agreed
//! contract and must not be renamed — an equivalent local struct is defined
//! here so this module never imports a not-yet-existing one.
//!
//! Design rules baked in:
//! * Time-unknown sessions are **never** silently merged into a time bucket.
//!   They surface in a dedicated tally and as a distinct `?` marker in the
//!   heatmap, with an explicit legend.
//! * Width is caller-driven (`width: usize`), never a hardcoded 80. The
//!   heatmap picks day vs week buckets from the available width.

use chrono::NaiveDate;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Density ramp, low → high. `EMPTY` marks a time bucket with nothing in it
/// and `UNKNOWN` marks a row that carries time-unknown sessions; both are
/// distinct from every density level and are documented in the heatmap legend.
const DENSITY: [char; 9] = ['.', ':', '-', '=', '+', '*', '#', '%', '@'];
const EMPTY: char = ' ';
const UNKNOWN: char = '?';

/// A machine snapshot older than one full week is stale. A weekly window
/// leaves room for a quiet machine while matching the existing critical
/// freshness horizon used by the backup health check.
const MACHINE_STALE_AFTER_DAYS: i64 = 7;

/// Whether a session's time is attested as exact, inferred, or unavailable.
///
/// `Serialize` carries the exact tagged shape of [`crate::activity::TimeSource`]
/// (`{"kind":"exact"}` / `{"kind":"inferred","how":…}` /
/// `{"kind":"unknown","why":…}`), so `overview --json` and the sidecar index
/// never drift apart on the one field whose tri-state is a contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "snake_case"
)]
pub enum TimeSource {
    Exact,
    Inferred {
        how: String,
    },
    /// Web chat harness: span derived from per-message timestamps.
    Messages {
        exact: bool,
    },
    /// Web chat harness: span from the conversation list's update time only.
    #[serde(rename = "list-updated")]
    ListUpdated,
    /// No conversation content at all (empty shard, or metadata-only lines);
    /// distinct from `Unknown` per ADR-035.
    NoConversationContent,
    /// The bounds are only **part** of the session's conversation span: the
    /// session also holds records that could not be placed in time. Mirrors
    /// [`crate::activity::TimeSource::PartialRange`], which documents the
    /// semantics; `has_known_time` is false for it, because a bucket claim
    /// ("this session happened here") is not something an inner bound supports.
    PartialRange {
        how: String,
        why: String,
    },
    Unknown {
        why: String,
    },
}

impl From<&crate::activity::TimeSource> for TimeSource {
    /// The activity index's tri-state, as this module's copy of it.
    ///
    /// The two enums exist separately because `overview` is pure and was
    /// written before `activity` existed; both serialise to the same tagged
    /// shape, and this is the **single** conversion between them. Anything that
    /// needs to feed index rows to [`OverviewRow`] must go through here rather
    /// than match on the variants itself — a second copy of this mapping is how
    /// the two would drift apart on the one field whose tri-state is a contract.
    fn from(value: &crate::activity::TimeSource) -> Self {
        match value {
            crate::activity::TimeSource::Exact => TimeSource::Exact,
            crate::activity::TimeSource::Inferred { how } => {
                TimeSource::Inferred { how: how.clone() }
            }
            crate::activity::TimeSource::Messages { exact } => {
                TimeSource::Messages { exact: *exact }
            }
            crate::activity::TimeSource::ListUpdated => TimeSource::ListUpdated,
            crate::activity::TimeSource::NoConversationContent => TimeSource::NoConversationContent,
            crate::activity::TimeSource::PartialRange { how, why } => TimeSource::PartialRange {
                how: how.clone(),
                why: why.clone(),
            },
            crate::activity::TimeSource::Unknown { why } => {
                TimeSource::Unknown { why: why.clone() }
            }
        }
    }
}

impl TimeSource {
    /// True when the session holds no conversation content at all (ADR-035),
    /// as opposed to a conversation whose time could not be found.
    pub fn is_no_conversation_content(&self) -> bool {
        matches!(self, TimeSource::NoConversationContent)
    }
}

/// One session summary line, as handed to us by the collector worker.
#[derive(Debug, Clone)]
pub struct OverviewRow {
    pub session_id: String,
    pub machine: String,
    pub harness: String,
    pub first_unix: Option<i64>,
    pub last_unix: Option<i64>,
    pub line_count: u64,
    pub time_source: TimeSource,
    pub provenance: Option<crate::activity::ProjectProvenance>,
    /// W219 · the comparable account keys the session's own records carry —
    /// see [`crate::activity::ActivityRow::account_keys`]. Empty means no
    /// comparable key was recorded, which is the only state this module needs.
    pub account_keys: Vec<crate::activity::AccountKey>,
}

/// The vertical axis of the heatmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeatmapAxis {
    Machine,
    Harness,
}

/// Horizontal bucket granularity of the heatmap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Granularity {
    Day,
    Week,
}

impl OverviewRow {
    /// A session's time counts as *known* only when the source attests a real
    /// time (Exact or Inferred) **and that time is the session's span**, and we
    /// actually carry one. Anything tagged Unknown — regardless of stray Option
    /// values — is treated as unknown, and so is a `PartialRange`: its bounds
    /// are measured but are only *part* of the span, so they cannot back the
    /// bucket claim "this session happened in this bucket". Those sessions are
    /// listed with the unplaceable ones, carrying their own reason.
    pub fn has_known_time(&self) -> bool {
        matches!(
            self.time_source,
            TimeSource::Exact
                | TimeSource::Inferred { .. }
                | TimeSource::Messages { .. }
                | TimeSource::ListUpdated
        ) && (self.first_unix.is_some() || self.last_unix.is_some())
    }

    /// Anchor used to place the session on the time axis / span: its start
    /// time, falling back to the end time for a known session.
    fn anchor(&self) -> Option<i64> {
        self.first_unix.or(self.last_unix)
    }

    /// True when this session was archived with no conversation content at all
    /// (ADR-035): it is not a time bucket and not a time-unknown, it is a third
    /// state.
    pub fn is_no_conversation_content(&self) -> bool {
        self.time_source.is_no_conversation_content()
    }
}

/// Total lines across every row.
pub fn total_lines(rows: &[OverviewRow]) -> u64 {
    rows.iter().map(|r| r.line_count).sum()
}

/// Number of distinct machines.
pub fn machine_count(rows: &[OverviewRow]) -> usize {
    distinct_labels(rows, |r| &r.machine).len()
}

/// Number of distinct harnesses **as this row set prints them**.
///
/// One per platform, except for an id space holding both producers (`grok`:
/// a web platform and a local CLI harness), which counts twice — because that
/// is how many rows the summary, the matrix and the JSON carry for it. Counting
/// the bare id here while the report prints the split would put a number in the
/// headline that contradicts the table under it.
pub fn harness_count(rows: &[OverviewRow]) -> usize {
    let split = producer_split(rows);
    rows.iter()
        .map(|r| producer_label(r, &split))
        .collect::<BTreeSet<String>>()
        .len()
}

/// The producer split over a row set, for a caller that groups by harness.
///
/// See [`producer_label`]. Built once per report so the "is this id space
/// shared" question is answered from the same rows the report prints.
fn producer_split(rows: &[OverviewRow]) -> crate::sidecar::ProducerSplit {
    crate::sidecar::ProducerSplit::scan(
        rows.iter()
            .map(|r| (r.harness.as_str(), r.session_id.as_str())),
    )
}

/// The grouping label for one row in a report that groups by harness.
///
/// The bare harness id, unless the row set holds **both** producers under it —
/// then `<harness> (<producer>)`, read off the id's own shape through the
/// ADR-002 identity ladder ([`crate::sidecar::ProducerSplit`]). `grok` is the
/// one id space this build knows to be shared (a web platform and a local CLI
/// harness), and a merged label would report the healthy producer's arrival for
/// a stalled one — the reassuring answer and the wrong one. A harness with one
/// producer here is named exactly as it was before.
fn producer_label(row: &OverviewRow, split: &crate::sidecar::ProducerSplit) -> String {
    split.label(&row.harness, &row.session_id)
}

/// Distinct, sorted labels extracted from `rows` via `pick`.
fn distinct_labels(rows: &[OverviewRow], pick: impl Fn(&OverviewRow) -> &str) -> Vec<String> {
    let mut set = BTreeSet::new();
    for r in rows {
        set.insert(pick(r).to_string());
    }
    set.into_iter().collect()
}

// ---------------------------------------------------------------------------
// W219 · conversation identity: one conversation per archive id, however many
// machines observed it, and an explicit verdict when two accounts share one id.
// ---------------------------------------------------------------------------

/// What the archive can say about the account behind one conversation id.
///
/// The three states are three different claims and must stay three:
///
/// * [`AccountVerdict::NotRecorded`] — no comparable key exists (no fingerprint
///   on any record, or every one was `kind: "unknown"`). This is *not* "one
///   account": a comparison that had nothing to compare with proves nothing.
/// * [`AccountVerdict::Consistent`] — at least one comparable key exists and no
///   two of them disagree within a salt.
/// * [`AccountVerdict::Collision`] — two different fingerprint values were
///   recorded **under the same `saltId`**, which is the only comparison the
///   format licenses (`contracts/inbox.schema.json`: values from different
///   installs or profiles are incomparable "and that must not be read as an
///   account switch"). So a collision is a *provable* statement: one install
///   wrote records for one archive id under two different accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountVerdict {
    NotRecorded,
    Consistent,
    /// One archive id, **every** salt that holds more than one fingerprint under
    /// it — never emptied, and never narrowed to the first one.
    ///
    /// A list rather than a single salt because one id can disagree under two
    /// installs at once, and a report that named only the first would tell a
    /// reader the archive holds one disagreement where it holds two. They are
    /// reported side by side and never summed: a salt is only comparable to
    /// itself, so two salts holding two values each is two disagreements, not
    /// four accounts.
    Collision {
        salts: Vec<CollidingSalt>,
    },
}

/// One install salt under which one archive id recorded more than one
/// fingerprint. `accounts` is always ≥ 2 — a salt holding a single value is not
/// a disagreement, and `NotRecorded` is a different state again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollidingSalt {
    /// The public half of the salt the values were computed under. Opaque.
    pub salt_id: String,
    /// Distinct fingerprint values recorded under this salt.
    pub accounts: usize,
}

impl AccountVerdict {
    /// True only for the provable collision — the state that must never be
    /// silently merged, and the one the UI badges.
    pub fn is_collision(&self) -> bool {
        matches!(self, AccountVerdict::Collision { .. })
    }
}

/// One archive conversation: the id that names it, every machine that archived
/// it, and what the archive can say about its account.
///
/// `session_id` **is** the archive identity axis (D3, 2026-09-26): it is
/// `platform.sessionId`, machine-independent by construction
/// (`inbox::session_dir_id`), which is exactly why the same conversation
/// captured on a laptop and a desktop lands under one id in two machine
/// partitions — two rows, one conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationIdentity {
    pub session_id: String,
    pub harness: String,
    /// Distinct machines that hold this conversation, sorted. Always ≥ 1.
    pub machines: Vec<String>,
    pub accounts: AccountVerdict,
}

impl ConversationIdentity {
    /// How many machines archived this conversation. `> 1` is the
    /// "seen on N machines" fact.
    pub fn seen_on_machines(&self) -> usize {
        self.machines.len()
    }
}

/// Group `rows` by archive id — the conversation axis — and judge each one.
///
/// Deliberately grouped by `session_id` **alone**, not by `(machine,
/// session_id)`: `session_id` already carries the platform prefix
/// (`session_dir_id` builds `platform.sessionId`), so it is archive-wide unique
/// and two machines holding it are two observations of one conversation, not
/// two conversations. That is the whole point of this function, and it is the
/// axis [`crate::ui::merge`] does **not** cover: that merge collapses the
/// *destination* axis (one machine, two backup copies), which is a different key
/// and stays a different fact.
///
/// Rows are visited in order and the output is sorted by id, so the result is a
/// pure function of the row set.
pub fn conversation_identities(rows: &[OverviewRow]) -> Vec<ConversationIdentity> {
    // session_id -> (harness, machines, salt_id -> distinct fingerprint values)
    let mut by_id: BTreeMap<&str, (&str, BTreeSet<&str>, BTreeMap<&str, BTreeSet<&str>>)> =
        BTreeMap::new();
    for r in rows {
        let entry = by_id
            .entry(r.session_id.as_str())
            .or_insert_with(|| (r.harness.as_str(), BTreeSet::new(), BTreeMap::new()));
        entry.1.insert(r.machine.as_str());
        for key in &r.account_keys {
            entry
                .2
                .entry(key.salt_id.as_str())
                .or_default()
                .insert(key.value.as_str());
        }
    }
    by_id
        .into_iter()
        .map(|(session_id, (harness, machines, salts))| {
            // A collision is reported per salt — every salt that holds more than
            // one value, and not the union of all of them, which would count
            // incomparable values as if they were comparable. Each colliding
            // salt is its own provable statement about one install, so each is
            // carried; `salts` is sorted because the map is, and the first entry
            // is the one the rendered lines lead with.
            let colliding: Vec<CollidingSalt> = salts
                .iter()
                .filter(|(_, values)| values.len() > 1)
                .map(|(salt_id, values)| CollidingSalt {
                    salt_id: (*salt_id).to_string(),
                    accounts: values.len(),
                })
                .collect();
            let collision =
                (!colliding.is_empty()).then_some(AccountVerdict::Collision { salts: colliding });
            let accounts = match collision {
                Some(verdict) => verdict,
                None if salts.values().any(|values| !values.is_empty()) => {
                    AccountVerdict::Consistent
                }
                None => AccountVerdict::NotRecorded,
            };
            ConversationIdentity {
                session_id: session_id.to_string(),
                harness: harness.to_string(),
                machines: machines.into_iter().map(str::to_string).collect(),
                accounts,
            }
        })
        .collect()
}

/// Number of distinct conversations — the count that must not inflate when the
/// same conversation was archived on more than one machine.
pub fn conversation_count(rows: &[OverviewRow]) -> usize {
    rows.iter()
        .map(|r| r.session_id.as_str())
        .collect::<BTreeSet<_>>()
        .len()
}

/// Conversations archived on more than one machine — the size of the
/// cross-machine duplication, reported rather than hidden by the deduped count.
pub fn cross_machine_count(rows: &[OverviewRow]) -> usize {
    conversation_identities(rows)
        .iter()
        .filter(|c| c.seen_on_machines() > 1)
        .count()
}

/// Conversations holding a provable account collision. Zero here is a
/// measurement over rows that carried comparable keys, not a proof of
/// consistency: [`AccountVerdict::NotRecorded`] conversations are counted
/// separately, never folded in.
pub fn collision_count(rows: &[OverviewRow]) -> usize {
    conversation_identities(rows)
        .iter()
        .filter(|c| c.accounts.is_collision())
        .count()
}

/// Conversations with no comparable account key at all. Reported so a zero
/// collision count can be read for what it is — see [`collision_count`].
pub fn account_not_recorded_count(rows: &[OverviewRow]) -> usize {
    conversation_identities(rows)
        .iter()
        .filter(|c| c.accounts == AccountVerdict::NotRecorded)
        .count()
}

/// Aggregate everything into a single rendered report.
///
/// W219 · the headline count is **conversations**, not rows: one conversation
/// archived on a laptop and a desktop is one conversation with two observations,
/// and adding the two rows together would inflate the archive by exactly the
/// redundancy the backup is supposed to provide. The row count is printed beside
/// it so the raw reading stays recoverable, and the cross-machine share is named
/// rather than left for the reader to infer.
pub fn render_overview(rows: &[OverviewRow], width: usize) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "machines {} · harnesses {} · conversations {} (of {} observation{}) · total lines {}\n",
        machine_count(rows),
        harness_count(rows),
        conversation_count(rows),
        rows.len(),
        if rows.len() == 1 { "" } else { "s" },
        total_lines(rows)
    ));
    out.push('\n');
    out.push_str(&render_matrix(rows, width));
    out.push('\n');
    out.push_str(&render_time_unknown(rows));
    out.push('\n');
    out.push_str(&render_no_conversation_content(rows));
    out.push('\n');
    out.push_str(&render_conversation_identity(rows));
    out.push('\n');
    out.push_str(&render_heatmap(rows, width, HeatmapAxis::Machine));
    out
}

/// One line per conversation archived on more than one machine, plus every
/// provable account collision, plus the tally of conversations that carried no
/// comparable account key.
///
/// The third tally is the reason this section is not empty when there is nothing
/// to report: "0 collisions" over conversations nobody could compare is not the
/// same statement as "0 collisions" over conversations that were compared, and a
/// reader who is shown only the first will take the second from it.
pub fn render_conversation_identity(rows: &[OverviewRow]) -> String {
    let ids = conversation_identities(rows);
    let not_recorded = ids
        .iter()
        .filter(|c| c.accounts == AccountVerdict::NotRecorded)
        .count();
    let shared: Vec<&ConversationIdentity> =
        ids.iter().filter(|c| c.seen_on_machines() > 1).collect();
    let collisions: Vec<&ConversationIdentity> =
        ids.iter().filter(|c| c.accounts.is_collision()).collect();

    let mut out = String::new();
    out.push_str(&format!(
        "conversation identity: {} conversation(s) · {} on more than one machine · \
         {} with two or more accounts under one id\n",
        ids.len(),
        shared.len(),
        collisions.len()
    ));
    for c in &shared {
        out.push_str(&format!(
            "  {} / {}: seen on {} machines ({})\n",
            crate::id::short_session_id(&c.session_id),
            c.harness,
            c.seen_on_machines(),
            c.machines.join(", ")
        ));
    }
    for c in &collisions {
        let AccountVerdict::Collision { salts } = &c.accounts else {
            continue;
        };
        // One line per conversation, so the lines below match the count the
        // header states. `salts` is never empty — `conversation_identities`
        // builds a `Collision` only from a salt that held more than one value —
        // so the `if let` is a shape, not a case that can drop a line.
        if let Some((first, also)) = salts.split_first() {
            out.push_str(&format!(
                "  COLLISION {id} / {harness}: one archive id, {accounts} account fingerprint(s) \
                 under install salt {salt} — these records are NOT the same account and were not \
                 merged\n",
                id = crate::id::short_session_id(&c.session_id),
                harness = c.harness,
                accounts = first.accounts,
                salt = crate::id::short_session_id(&first.salt_id),
            ));
            for salt in also {
                out.push_str(&format!(
                    "    also colliding under install salt {} ({accounts} fingerprint(s)) — a \
                     salt is only comparable to itself, so this is a further disagreement under \
                     the same id and not the same one\n",
                    crate::id::short_session_id(&salt.salt_id),
                    accounts = salt.accounts,
                ));
            }
        }
    }
    out.push_str(&format!(
        "  not comparable: {not_recorded} conversation(s) recorded no account fingerprint \
         (an unknown account is not an account), so no comparison was possible for them\n"
    ));
    out
}

// ---------------------------------------------------------------------------
// `overview --json` serialisation (pure, no IO — tested with synthetic rows)
// ---------------------------------------------------------------------------

/// The `overview --json` object for a run that *did* read the destination
/// (exit 0 = at least one index rendered, exit 1 = read in full, no index
/// anywhere). `rows.is_empty()` is exactly the exit-1 case and is carried as
/// `no_index_anywhere`.
///
/// Every count is a number only when measured; the per-session first/last
/// times are tri-state ([`crate::json_out::TimeState`]) so a missing time is
/// never `null`. `display_names` maps a partition id to the ADR-018 display
/// name, keeping the raw id (the archive key) and the human name both visible.
pub fn overview_json(
    rows: &[OverviewRow],
    snapshot_machines: &BTreeSet<String>,
    index_machines: &BTreeSet<String>,
    declared_machines: &BTreeSet<String>,
    display_names: &BTreeMap<String, String>,
    exit_code: u8,
) -> serde_json::Value {
    let missing = snapshot_machines
        .iter()
        .filter(|m| !index_machines.contains(*m))
        .cloned()
        .collect::<Vec<_>>();
    let undeclared = snapshot_machines
        .iter()
        .filter(|m| !declared_machines.contains(*m))
        .cloned()
        .collect::<Vec<_>>();
    serde_json::json!({
        "schema_version": 1,
        "command": "overview",
        "healthy": exit_code == 0,
        "exit_code": exit_code,
        "no_index_anywhere": rows.is_empty(),
        "summary": {
            "machines": machine_count(rows),
            "harnesses": harness_count(rows),
            // W219 · the total is the **conversation** count, deduped by archive
            // id: one conversation archived on a laptop and a desktop is one
            // conversation, and two rows. `observations` carries the raw reading
            // so nothing is lost by the dedup — the two are never derived from
            // one another, exactly as `ui::merge` keeps its distinct and raw
            // session counts apart.
            "sessions": conversation_count(rows),
            "observations": rows.len(),
            "conversations_on_multiple_machines": cross_machine_count(rows),
            "account_collisions": collision_count(rows),
            // A zero collision count over conversations nobody could compare is
            // a weaker statement than a zero over conversations that were
            // compared, so the size of that blind spot travels with the number.
            "account_not_recorded_conversations": account_not_recorded_count(rows),
            "lines": total_lines(rows),
            // ADR-035: "time unknown" counts only real conversations whose time
            // could not be obtained; "no conversation content" is a separate
            // state and is never folded into it.
            "unknown_time_sessions": rows
                .iter()
                .filter(|r| !r.has_known_time() && !r.is_no_conversation_content())
                .count(),
            "no_conversation_content_sessions": rows
                .iter()
                .filter(|r| r.is_no_conversation_content())
                .count(),
        },
        "machines": {
            "with_snapshot": snapshot_machines.len(),
            "with_index": index_machines.len(),
            "with_declaration": declared_machines.len(),
            "missing_index": missing.iter().map(|m| display_name(m, display_names)).collect::<Vec<_>>(),
            "undeclared": undeclared.iter().map(|m| display_name(m, display_names)).collect::<Vec<_>>(),
        },
        // W219 · one record per archive conversation: which machines archived it
        // and what the archive can say about its account. `session_id` is the
        // archive identity axis, unchanged (D3) — this is a *reading* of the
        // existing key, never a migration of it.
        "conversations": conversation_identities(rows)
            .iter()
            .map(|c| conversation_json(c, display_names))
            .collect::<Vec<_>>(),
        "sessions": rows.iter().map(|r| row_json(r, display_names)).collect::<Vec<_>>(),
    })
}

/// One [`ConversationIdentity`] as JSON.
///
/// `account` is a tagged object, never a bare string: the three verdicts are
/// three different claims, and a consumer that had to read "collision": true
/// would have no way to tell "one account" from "nothing was comparable" — the
/// exact collapse this field exists to prevent.
///
/// The fingerprint values are deliberately **not** emitted. They are opaque and
/// irreversible, but a reader only ever needs "how many accounts under this
/// salt", and the archive's own rule is that a value is comparable only within
/// its salt; printing values would invite exactly the cross-salt comparison the
/// schema forbids. The `salt_id` is emitted because it is the scope that makes
/// the collision claim checkable.
fn conversation_json(
    c: &ConversationIdentity,
    display_names: &BTreeMap<String, String>,
) -> serde_json::Value {
    let account = match &c.accounts {
        AccountVerdict::NotRecorded => serde_json::json!({"state": "not_recorded"}),
        AccountVerdict::Consistent => serde_json::json!({"state": "consistent"}),
        AccountVerdict::Collision { salts } => serde_json::json!({
            "state": "collision",
            // Every salt the id disagrees under, each with its own count. A
            // list rather than one scalar per field because an id can collide
            // under more than one salt, and a document that published only the
            // first would under-report the archive by exactly that difference.
            // They are never summed — a salt is comparable only to itself.
            "salts": salts
                .iter()
                .map(|s| serde_json::json!({"salt_id": s.salt_id, "accounts": s.accounts}))
                .collect::<Vec<_>>(),
        }),
    };
    serde_json::json!({
        "session_id": c.session_id,
        "short_id": crate::id::short_session_id(&c.session_id),
        "harness": c.harness,
        "seen_on_machines": c.seen_on_machines(),
        "machines": c
            .machines
            .iter()
            .map(|m| display_name(m, display_names))
            .collect::<Vec<_>>(),
        "account": account,
    })
}

/// One machine's freshness verdict, from the index and writer states the
/// caller already computed. `missing_index` outranks a stale writer: a machine
/// whose index is absent is not "healthy but behind", it is unreadable.
fn machine_health(
    machine: &str,
    missing_index: &[String],
    writers: &[crate::sidecar::MachineWriterStatus],
    stale: bool,
) -> &'static str {
    if missing_index.contains(&machine.to_string()) {
        return "missing_index";
    }
    match writers
        .iter()
        .find(|writer| writer.machine == machine)
        .and_then(|status| status.behind_newest_writer)
    {
        Some(true) => "writer_behind",
        Some(false) if stale => "stale",
        Some(false) => "healthy",
        None if stale => "stale",
        None => "unknown",
    }
}

fn snapshot_is_stale(
    snapshot_unix: i64,
    today: NaiveDate,
    day_of: &dyn Fn(i64) -> Option<NaiveDate>,
) -> bool {
    day_of(snapshot_unix)
        .is_some_and(|snapshot_day| (today - snapshot_day).num_days() >= MACHINE_STALE_AFTER_DAYS)
}

/// Additive per-machine freshness records. Missing snapshot timestamps remain
/// JSON null so consumers can show unknown as an em dash; health combines the
/// index and writer states with the caller's local-day age judgment.
pub fn machine_freshness_json(
    snapshot_times: &BTreeMap<String, i64>,
    missing_index: &[String],
    writers: &[crate::sidecar::MachineWriterStatus],
    display_names: &BTreeMap<String, String>,
    today: NaiveDate,
    day_of: &dyn Fn(i64) -> Option<NaiveDate>,
) -> Vec<serde_json::Value> {
    snapshot_times
        .iter()
        .map(|(machine, unix)| {
            let health = machine_health(
                machine,
                missing_index,
                writers,
                snapshot_is_stale(*unix, today, day_of),
            );
            serde_json::json!({
                "machine": display_name(machine, display_names),
                "newest_snapshot_unix": unix,
                "health": health,
            })
        })
        .collect()
}

/// How many local days [`overview_summary_json`]'s `days` histogram covers,
/// including today. The menubar draws exactly this many mini-bars.
pub const SUMMARY_WINDOW_DAYS: usize = 30;

/// A report is stale when its timestamp is unreadable or is more than 48 hours old.
pub fn extension_status_is_stale(reported_at: Option<&str>, now_unix: i64) -> bool {
    reported_at
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .is_none_or(|value| now_unix.saturating_sub(value.timestamp()) > 48 * 60 * 60)
}

/// The private marker `main::read_overview_indexes` sets on a record read from
/// the legacy flat `ext-status/<install_id>.json` layout. Kept in step with that
/// constant by [`normalize_extension_installs`], which is the only reader.
const LEGACY_STATUS_LAYOUT: &str = "\u{0}legacy-status-layout";

/// Add archived per-install records without folding their counts together.
pub fn with_extension_installs(
    mut document: serde_json::Value,
    mut installs: Vec<serde_json::Value>,
) -> serde_json::Value {
    normalize_extension_installs(&mut installs);
    if let Some(object) = document.as_object_mut() {
        object.insert("installs".into(), serde_json::json!(installs));
    }
    document
}

/// EXT-13 · Two things an aggregated list of per-install records owes a reader,
/// both of them about not mistaking one installation for two or two for one.
///
/// **A superseded pre-migration record is dropped.** A status record is stored
/// under `ext-status/<machine>/<install_id>.json`, and an install that has been
/// through the EXT-13 migration also still has its earlier flat
/// `ext-status/<install_id>.json` — that file is deliberately not deleted, so its
/// history stays inspectable. Both describe one installation, so publishing both
/// would list a single browser profile twice. A keyed record always supersedes
/// the flat one for the same `(machine, install_id)`: the keyed file exists only
/// because a report arrived after the migration, so it is strictly later.
///
/// **A shared `install_id` is flagged, and neither copy overwrites the other.**
/// The host can only prove an id is shared by watching two writers diverge on
/// *one* machine; two machines cannot observe each other at all (ADR-045, D1:
/// there is no server). Aggregation is the only place that can see both, so it
/// is where the same id appearing under two machines is marked — on **every**
/// record carrying it, because the host's rule that neither copy may be assumed
/// to be the original applies here too. Nothing is merged or averaged: the rows
/// stay separate and each keeps its own counts.
pub fn normalize_extension_installs(installs: &mut Vec<serde_json::Value>) {
    let keyed: std::collections::BTreeSet<(String, String)> = installs
        .iter()
        .filter(|install| install.get(LEGACY_STATUS_LAYOUT).is_none())
        .filter_map(|install| {
            Some((
                install.get("machine")?.as_str()?.to_string(),
                install.get("install_id")?.as_str()?.to_string(),
            ))
        })
        .collect();
    installs.retain_mut(|install| {
        let legacy = install
            .as_object_mut()
            .and_then(|object| object.remove(LEGACY_STATUS_LAYOUT))
            .is_some();
        if !legacy {
            return true;
        }
        // A record whose key cannot be read is **kept**. There is no keyed
        // successor it could be matched against, and dropping a record on the
        // strength of a field that could not be read is the failure this whole
        // codebase is arranged against.
        match (
            install.get("machine").and_then(|v| v.as_str()),
            install.get("install_id").and_then(|v| v.as_str()),
        ) {
            (Some(machine), Some(id)) => !keyed.contains(&(machine.to_string(), id.to_string())),
            _ => true,
        }
    });

    // Which machines each install id was seen on. A machine with no readable id
    // is not counted as a second machine: `None` is "we cannot tell", and this
    // pass may not manufacture a collision out of an unreadable field.
    let mut machines: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for install in installs.iter() {
        let (Some(id), Some(machine)) = (
            install.get("install_id").and_then(|v| v.as_str()),
            install.get("machine").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        machines
            .entry(id.to_string())
            .or_default()
            .insert(machine.to_string());
    }
    for install in installs.iter_mut() {
        let Some(id) = install.get("install_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(seen) = machines.get(id) else {
            continue;
        };
        if seen.len() < 2 {
            continue;
        }
        let Some(object) = install.as_object_mut() else {
            continue;
        };
        object.insert("identity_conflict".into(), serde_json::Value::Bool(true));
        if object
            .get("identity_conflict_evidence")
            .is_none_or(serde_json::Value::is_null)
        {
            object.insert(
                "identity_conflict_evidence".into(),
                serde_json::Value::String(format!(
                    "this install id was reported by {} different machines: the copies cannot be told apart until one of them is given a new identity",
                    seen.len()
                )),
            );
        }
    }
}

/// One record per source (harness), ordered by name: its session count and the
/// newest conversation time among its known-time sessions.
///
/// `last_saved_unix` is a number or `null`. `null` means no session of that
/// source has a known time — the same "unknown is not zero" rule the
/// per-machine `newest_snapshot_unix` follows — and never a fabricated epoch.
fn silence_after_days<'a>(
    rows: impl Iterator<Item = &'a OverviewRow>,
    day_of: &dyn Fn(i64) -> Option<NaiveDate>,
) -> u64 {
    let mut days: Vec<NaiveDate> = rows
        .filter(|row| row.has_known_time())
        .filter_map(|row| row.first_unix.or(row.last_unix))
        .filter_map(day_of)
        .collect();
    days.sort_unstable();
    days.dedup();
    let mut gaps: Vec<i64> = days
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).num_days())
        .collect();
    if gaps.is_empty() {
        return 7;
    }
    gaps.sort_unstable();
    let median = gaps[gaps.len() / 2].max(1);
    // reason: this threshold is inferred from observed activity cadence; 1.4x
    // allows a small delay, while the two-day floor avoids same-day flapping.
    ((median as f64 * 1.4).ceil() as u64).max(2)
}

fn active_days<'a>(
    rows: impl Iterator<Item = &'a OverviewRow>,
    day_of: &dyn Fn(i64) -> Option<NaiveDate>,
) -> usize {
    rows.filter(|row| row.has_known_time())
        .filter_map(|row| row.first_unix.or(row.last_unix))
        .filter_map(day_of)
        .collect::<BTreeSet<_>>()
        .len()
}

fn summary_sources_json(
    rows: &[OverviewRow],
    day_of: &dyn Fn(i64) -> Option<NaiveDate>,
) -> Vec<serde_json::Value> {
    let split = producer_split(rows);
    // `harness` is the producer-split label, not the bare harness id: this is
    // the menubar's per-source **arrival** reading (`last_saved_unix` /
    // `silence_after_days`), and a merged `grok` would carry the CLI leg's
    // recent date for a web leg that has been dead for days. A single-producer
    // harness is named exactly as before.
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut last: BTreeMap<String, i64> = BTreeMap::new();
    for r in rows {
        let key = producer_label(r, &split);
        *counts.entry(key.clone()).or_insert(0) += 1;
        if r.has_known_time() {
            if let Some(at) = r.last_unix.or(r.first_unix) {
                let entry = last.entry(key).or_insert(at);
                if at > *entry {
                    *entry = at;
                }
            }
        }
    }
    counts
        .into_iter()
        .map(|(harness, count)| {
            let group = || {
                rows.iter()
                    .filter(|row| producer_label(row, &split) == harness)
            };
            serde_json::json!({
                "harness": harness,
                "count": count,
                "last_saved_unix": last.get(&harness).copied(),
                "active_days": active_days(group(), day_of),
                "silence_after_days": silence_after_days(group(), day_of),
            })
        })
        .collect()
}

/// The last [`SUMMARY_WINDOW_DAYS`] local days' session-start counts, oldest
/// first and zero-filled.
///
/// A session counts on the local day its *start* falls on (`first_unix`, or
/// `last_unix` for a known-time session whose start is unknown); a
/// time-unknown or no-content session is never placed in a bucket. `day_of`
/// maps one unix second to the local calendar day, so the caller owns the
/// timezone and DST rule and this stays pure and testable. A day with no
/// session is a measured zero — the histogram always carries every day, so a
/// missing bar is "none", never "not read".
pub fn summary_daily_counts(
    rows: &[OverviewRow],
    today: NaiveDate,
    day_of: &dyn Fn(i64) -> Option<NaiveDate>,
) -> Vec<(String, u64)> {
    let mut by_day: BTreeMap<NaiveDate, u64> = BTreeMap::new();
    for r in rows {
        if !r.has_known_time() {
            continue;
        }
        let Some(anchor) = r.first_unix.or(r.last_unix) else {
            continue;
        };
        let Some(day) = day_of(anchor) else {
            continue;
        };
        *by_day.entry(day).or_insert(0) += 1;
    }

    let mut out = Vec::with_capacity(SUMMARY_WINDOW_DAYS);
    for back in (0..SUMMARY_WINDOW_DAYS).rev() {
        let Some(day) = today.checked_sub_days(chrono::Days::new(back as u64)) else {
            continue;
        };
        // reason: `by_day` is written only for days that had a known-time
        // session, so a day absent from it genuinely held none; 0 is that
        // measured zero, not a substituted unknown.
        let count = by_day.get(&day).copied().unwrap_or(0);
        out.push((day.format("%Y-%m-%d").to_string(), count));
    }
    out
}

/// The additive `overview --json --summary` document: aggregate totals, one
/// record per machine and per source, and the last [`SUMMARY_WINDOW_DAYS`]
/// local days' counts — and deliberately no per-session array, which is the
/// whole point of the variant for a large archive.
///
/// Per machine, `machine` is the raw archive partition id (the same value a
/// session row carries) and `display` is its ADR-018 display name; the full
/// document's `machines.by_machine` keeps its older display-in-`machine`
/// shape, which is why this is a separate variant rather than an edit to it.
/// `last_saved_unix` is nullable exactly as `newest_snapshot_unix` is.
pub fn overview_summary_json(
    rows: &[OverviewRow],
    snapshot_times: &BTreeMap<String, i64>,
    missing_index: &[String],
    writers: &[crate::sidecar::MachineWriterStatus],
    display_names: &BTreeMap<String, String>,
    exit_code: u8,
    today: NaiveDate,
    day_of: &dyn Fn(i64) -> Option<NaiveDate>,
) -> serde_json::Value {
    let machines: Vec<serde_json::Value> = snapshot_times
        .iter()
        .map(|(machine, unix)| {
            serde_json::json!({
                "machine": machine,
                "display": display_name(machine, display_names),
                "newest_snapshot_unix": unix,
                "health": machine_health(
                    machine,
                    missing_index,
                    writers,
                    snapshot_is_stale(*unix, today, day_of),
                ),
                "silence_after_days": silence_after_days(
                    rows.iter().filter(|row| row.machine == *machine),
                    day_of,
                ),
            })
        })
        .collect();
    let days: Vec<serde_json::Value> = summary_daily_counts(rows, today, day_of)
        .into_iter()
        .map(|(date, count)| serde_json::json!({"date": date, "count": count}))
        .collect();
    serde_json::json!({
        "schema_version": 1,
        "command": "overview",
        "variant": "summary",
        "healthy": exit_code == 0
            && !machines
                .iter()
                .any(|machine| machine["health"] == "stale"),
        "exit_code": exit_code,
        "no_index_anywhere": rows.is_empty(),
        "totals": {
            "machines": machine_count(rows),
            "sources": harness_count(rows),
            // W219 · same reading as the full document's `summary.sessions`:
            // the deduped conversation count, with the raw row count beside it.
            "sessions": conversation_count(rows),
            "observations": rows.len(),
            "conversations_on_multiple_machines": cross_machine_count(rows),
            "account_collisions": collision_count(rows),
            "account_not_recorded_conversations": account_not_recorded_count(rows),
            "lines": total_lines(rows),
            // ADR-035, same split as the full document: a session with no
            // conversation content is never folded into time-unknown.
            "unknown_time_sessions": rows
                .iter()
                .filter(|r| !r.has_known_time() && !r.is_no_conversation_content())
                .count(),
            "no_conversation_content_sessions": rows
                .iter()
                .filter(|r| r.is_no_conversation_content())
                .count(),
        },
        "machines": machines,
        "sources": summary_sources_json(rows, day_of),
        "days": days,
    })
}

/// Serialize the stable overview document with per-machine freshness. The base
/// schema remains version 1; top-level health also reflects stale snapshots.
pub fn overview_json_with_freshness(
    rows: &[OverviewRow],
    snapshot_machines: &BTreeSet<String>,
    index_machines: &BTreeSet<String>,
    declared_machines: &BTreeSet<String>,
    display_names: &BTreeMap<String, String>,
    exit_code: u8,
    snapshot_times: &BTreeMap<String, i64>,
    writers: &[crate::sidecar::MachineWriterStatus],
    today: NaiveDate,
    day_of: &dyn Fn(i64) -> Option<NaiveDate>,
) -> serde_json::Value {
    let mut value = overview_json(
        rows,
        snapshot_machines,
        index_machines,
        declared_machines,
        display_names,
        exit_code,
    );
    let missing = crate::sidecar::missing_index_machines(snapshot_machines, index_machines);
    let freshness = machine_freshness_json(
        snapshot_times,
        &missing,
        writers,
        display_names,
        today,
        day_of,
    );
    let stale = freshness.iter().any(|machine| machine["health"] == "stale");
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "healthy".into(),
            serde_json::Value::Bool(exit_code == 0 && !stale),
        );
    }
    if let Some(machines) = value
        .get_mut("machines")
        .and_then(serde_json::Value::as_object_mut)
    {
        machines.insert("by_machine".to_string(), serde_json::json!(freshness));
    }
    value
}

/// The `overview --json` object for a run that could not produce data at all
/// (usage error exit 2, or unreadable archive exit 3). The `error` text is the
/// same sentence `cmd_overview` prints to stderr; `error_kind` is the stable
/// machine-readable slug of the failure, decided at the site that knows it —
/// `usage`, `config`, `credentials` (a `file:` / `env-file:` / `keychain:`
/// reference the process could not resolve), `key` (the master key could not
/// be loaded) or `read` (the archive read itself failed) — so a reader like
/// the menubar classifies on that, not on prose. An unknown slug is a newer
/// CLI's kind; the reader still has `exit_code`, whose documented semantics
/// (`2` usage error · `3` did not finish reading) are the fallback. The
/// object keeps stdout a single parseable JSON value even on the failure path.
pub fn overview_error_json(exit_code: u8, error: String, error_kind: &str) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "command": "overview",
        "healthy": false,
        "exit_code": exit_code,
        "error": error,
        "error_kind": error_kind,
    })
}

/// One session row of `overview --json`. `first_unix` / `last_unix` are
/// tri-state: when the session's time is `Unknown` they carry the same `why`
/// as `time_source`, never `null`.
fn row_json(r: &OverviewRow, display_names: &BTreeMap<String, String>) -> serde_json::Value {
    let why = match &r.time_source {
        TimeSource::Unknown { why } => Some(why.as_str()),
        _ => None,
    };
    let no_content = r.is_no_conversation_content();
    let boundary = |v: Option<i64>| match (v, why, no_content) {
        (Some(unix), _, _) => crate::json_out::TimeState::known(unix),
        (None, Some(why), _) => crate::json_out::TimeState::unknown(why.to_string()),
        (None, None, true) => crate::json_out::TimeState::no_conversation_content(),
        (None, None, false) => crate::json_out::TimeState::unknown(
            "this session recorded no time boundary on this end",
        ),
    };
    let mut row = serde_json::json!({
        "session_id": r.session_id,
        "machine": r.machine,
        "machine_display": display_name(&r.machine, display_names),
        "harness": r.harness,
        "line_count": r.line_count,
        "time_source": r.time_source,
        "first_unix": boundary(r.first_unix),
        "last_unix": boundary(r.last_unix),
    });
    if let Some(provenance) = &r.provenance {
        row["provenance"] = serde_json::json!(provenance);
    }
    row
}

fn display_name(machine: &str, display_names: &BTreeMap<String, String>) -> String {
    display_names
        .get(machine)
        .cloned()
        .unwrap_or_else(|| machine.to_string())
}

/// The machine × harness matrix. Each cell shows `N sessions · L lines · [span]`,
/// where `span` is `earliest~latest` over that cell's known-time sessions, or `?`
/// when the cell has sessions but none with a known time. A trailing
/// `unknown` column tallies each machine's time-unknown sessions so they are
/// never folded into a time-based cell.
pub fn render_matrix(rows: &[OverviewRow], width: usize) -> String {
    let machines = distinct_labels(rows, |r| &r.machine);
    let split = producer_split(rows);
    // Columns are harness ids, except where one id space holds both producers
    // (grok): then two columns, so the cell's span is that producer's own
    // arrival and not the healthy leg's date shown for the stalled one.
    let harnesses = rows
        .iter()
        .map(|r| producer_label(r, &split))
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect::<Vec<_>>();
    if machines.is_empty() {
        return "(no sessions)".to_string();
    }

    // Per (machine, harness/producer) aggregation.
    let mut cell_sessions: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut cell_lines: BTreeMap<(String, String), u64> = BTreeMap::new();
    let mut cell_first: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut cell_last: BTreeMap<(String, String), i64> = BTreeMap::new();
    // Per machine unknown tally.
    let mut unknown_by_machine: BTreeMap<String, usize> = BTreeMap::new();

    for r in rows {
        let key = (r.machine.clone(), producer_label(r, &split));
        *cell_sessions.entry(key.clone()).or_insert(0) += 1;
        *cell_lines.entry(key.clone()).or_insert(0) += r.line_count;
        if r.has_known_time() {
            if let Some(a) = r.anchor() {
                let e = cell_first.entry(key.clone()).or_insert(a);
                if a < *e {
                    *e = a;
                }
            }
            if let Some(b) = r.last_unix.or(r.first_unix) {
                let e = cell_last.entry(key.clone()).or_insert(b);
                if b > *e {
                    *e = b;
                }
            }
        } else if !r.is_no_conversation_content() {
            *unknown_by_machine.entry(r.machine.clone()).or_insert(0) += 1;
        }
    }

    // Column widths from content (never a hardcoded 80; `width` trims long
    // machine labels below).
    let label_w = machines
        .iter()
        .map(|m| m.len())
        .max()
        // reason: `machines.is_empty()` returned "(no sessions)" above, so this
        // iterator is non-empty and max() is Some; 0 is an unreachable default.
        .unwrap_or(0)
        .clamp(1, width.saturating_sub(2).max(1));
    let mut col_w: Vec<usize> = harnesses.iter().map(|h| h.len()).collect::<Vec<_>>();
    for m in &machines {
        for (hi, h) in harnesses.iter().enumerate() {
            let n = cell_sessions
                .get(&(m.clone(), h.clone()))
                .copied()
                // reason: column width is derived from the cell's real content,
                // and cell_sessions only ever receives keys with ≥1 session — a
                // missing key is a genuinely empty cell, 0 sessions.
                .unwrap_or(0);
            let text = cell_text(n, &cell_lines, &cell_first, &cell_last, m, h);
            col_w[hi] = col_w[hi].max(text.len());
        }
    }
    // Cap total columns so the matrix never exceeds `width` by truncating
    // each column to a fair share.
    let total = label_w + 1 + col_w.iter().sum::<usize>() + col_w.len() + 1 + 8;
    if total > width && width > 8 {
        let slack = total - width;
        let per = (slack / col_w.len().max(1)) + 1;
        for cw in col_w.iter_mut() {
            *cw = cw.saturating_sub(per).max(1);
        }
    }

    let mut out = String::new();
    out.push_str("machine × harness matrix (per cell: sessions · lines · [span])\n");
    // Header row.
    let mut head = format!("{:<label_w$} ", "");
    for (hi, h) in harnesses.iter().enumerate() {
        head.push_str(&pad_right(&truncate(h, col_w[hi]), col_w[hi]));
        head.push(' ');
    }
    head.push_str(&pad_right("unknown", 8));
    out.push_str(head.trim_end());
    out.push('\n');

    for m in &machines {
        let mut line = format!("{:<label_w$} ", truncate(m, label_w));
        for (hi, h) in harnesses.iter().enumerate() {
            let n = cell_sessions
                .get(&(m.clone(), h.clone()))
                .copied()
                // reason: same per-cell lookup as the width pass — the map is
                // only written for pairs that had ≥1 session, so an absent key
                // renders as an empty cell, never a dropped count.
                .unwrap_or(0);
            let text = cell_text(n, &cell_lines, &cell_first, &cell_last, m, h);
            line.push_str(&pad_right(&truncate(&text, col_w[hi]), col_w[hi]));
            line.push(' ');
        }
        // reason: unknown_by_machine is an accumulator only written for machines
        // that had time-unknown sessions; a machine absent from it has zero such
        // sessions, and 0 is that true zero.
        let uk = unknown_by_machine.get(m).copied().unwrap_or(0);
        line.push_str(&pad_right(&format!("{uk}"), 8));
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Text for one matrix cell.
fn cell_text(
    n: usize,
    lines: &BTreeMap<(String, String), u64>,
    first: &BTreeMap<(String, String), i64>,
    last: &BTreeMap<(String, String), i64>,
    m: &str,
    h: &str,
) -> String {
    if n == 0 {
        return "-".to_string();
    }
    let key = (m.to_string(), h.to_string());
    // reason: only reachable when n > 0 (n == 0 returned "-" above), and
    // cell_lines is filled in the same loop, same key, unconditionally — so the
    // lookup is guaranteed present; 0 is an unreachable type-level default.
    let l = lines.get(&key).copied().unwrap_or(0);
    match (first.get(&key), last.get(&key)) {
        (Some(a), Some(b)) => format!("{n} sessions·{l} lines·[{}~{}]", fmt_date(*a), fmt_date(*b)),
        _ => format!("{n} sessions·{l} lines·[?]"),
    }
}

/// A dedicated tally for time-unknown sessions — one line per
/// (machine, harness) plus a total. These are never merged into a time cell.
pub fn render_time_unknown(rows: &[OverviewRow]) -> String {
    let split = producer_split(rows);
    let mut by_key: BTreeMap<(String, String), (usize, u64, String)> = BTreeMap::new();
    for r in rows {
        if r.has_known_time() || r.is_no_conversation_content() {
            continue;
        }
        let why = match &r.time_source {
            TimeSource::Unknown { why } => why.clone(),
            // A partial range is unplaceable in a bucket for its own reason;
            // the variant carries it, so the group header is never blank.
            TimeSource::PartialRange { why, .. } => why.clone(),
            _ => String::new(),
        };
        let e = by_key
            .entry((r.machine.clone(), producer_label(r, &split)))
            .or_insert((0, 0, why));
        e.0 += 1;
        e.1 += r.line_count;
    }
    if by_key.is_empty() {
        return "time unknown: 0 sessions (all have times)\n".to_string();
    }

    let mut out = String::new();
    out.push_str("sessions with unknown time (not merged into any time bucket):\n");
    let mut total_s = 0usize;
    let mut total_l = 0u64;
    for ((m, h), (s, l, why)) in &by_key {
        total_s += s;
        total_l += l;
        let reason = if why.is_empty() {
            String::new()
        } else {
            format!(" ({why})")
        };
        out.push_str(&format!("  {m} / {h}: {s} sessions · {l} lines{reason}\n"));
    }
    out.push_str(&format!("  total: {total_s} sessions · {total_l} lines\n"));
    out
}

/// A dedicated tally for sessions archived with **no conversation content**
/// (ADR-035): empty shards or metadata-only lines. Listed separately so they
/// are never read as time-unknown or as a missing session.
pub fn render_no_conversation_content(rows: &[OverviewRow]) -> String {
    let split = producer_split(rows);
    let mut by_key: BTreeMap<(String, String), (usize, u64)> = BTreeMap::new();
    for r in rows {
        if !r.is_no_conversation_content() {
            continue;
        }
        let e = by_key
            .entry((r.machine.clone(), producer_label(r, &split)))
            .or_insert((0, 0));
        e.0 += 1;
        e.1 += r.line_count;
    }
    if by_key.is_empty() {
        return "no conversation content: 0 sessions\n".to_string();
    }

    let mut out = String::new();
    out.push_str("sessions with no conversation content (no user/assistant message; not time-unknown, not in any bucket):\n");
    let mut total_s = 0usize;
    let mut total_l = 0u64;
    for ((m, h), (s, l)) in &by_key {
        total_s += s;
        total_l += l;
        out.push_str(&format!("  {m} / {h}: {s} sessions · {l} lines\n"));
    }
    out.push_str(&format!("  total: {total_s} sessions · {total_l} lines\n"));
    out
}

/// One column of the heatmap: a day or a week, with the instants it covers.
///
/// `start_unix..=end_unix` is the bucket's own half-open day range in **UTC**
/// days — the same arithmetic [`render_heatmap_gran`] buckets with. Carried as
/// data so a second renderer (the `ui` dashboard) can turn a column into a time
/// filter without re-deriving the calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeatmapBucket {
    /// `YYYY-MM-DD`, the bucket's first day. Also the key in
    /// [`HeatmapRow::counts`].
    pub label: String,
    /// `YYYY-MM-DD`, the bucket's last day — equal to `label` for a day bucket,
    /// and six days later for a week bucket.
    pub last_day: String,
    /// Inclusive lower bound, unix seconds.
    pub start_unix: i64,
    /// Inclusive upper bound, unix seconds.
    pub end_unix: i64,
}

/// One row of the heatmap: a label, its per-bucket session counts, and its
/// time-unknown tally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeatmapRow {
    pub label: String,
    /// Session count per bucket label. A bucket absent from the map is a true
    /// empty bucket for this row — zero, not "unknown".
    pub counts: BTreeMap<String, usize>,
    /// Sessions of this row whose conversation time is unknown. Counted here
    /// and never folded into a time bucket.
    pub unknown: usize,
}

/// The heatmap as **data**, before any character is chosen for it.
///
/// Split out of [`render_heatmap_gran`] so there is exactly one place that
/// decides which bucket a session falls in. The terminal rendering below is one
/// consumer of this value; the `ui` dashboard, which draws the same columns as
/// clickable cells, is another. A second implementation of the bucketing is
/// what this type exists to prevent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeatmapData {
    /// Empty `buckets` means no session on this axis has a known time, so there
    /// is no time axis at all — deliberately distinguishable from a real,
    /// fully-empty range (which has buckets and zero counts).
    pub buckets: Vec<HeatmapBucket>,
    pub rows: Vec<HeatmapRow>,
    pub granularity: Granularity,
    /// `false` when every session on this axis has an unknown time.
    pub has_time_axis: bool,
    /// Largest per-bucket session count in this value — the denominator
    /// [`density_char`] maps each cell against. Zero only when there is no time
    /// axis.
    pub max_count: usize,
}

/// The characters a heatmap cell can take, lowest density first, and the two
/// markers that mean "nothing here" and "time unknown".
///
/// Public because the dashboard draws the same ramp: a second definition of it
/// would let the terminal and the page disagree about which machine looks busy.
pub fn heatmap_ramp() -> (char, char) {
    (DENSITY[0], DENSITY[DENSITY.len() - 1])
}

/// The character for one heatmap cell. The single mapping from a session count
/// to a glyph — [`render_heatmap_gran`] and the dashboard both call this.
pub fn heatmap_cell_char(count: usize, max_count: usize) -> char {
    density_char(count, max_count)
}

/// The marker for a bucket with nothing in it.
pub fn heatmap_empty_char() -> char {
    EMPTY
}

/// The marker for a row that carries time-unknown sessions.
pub fn heatmap_unknown_char() -> char {
    UNKNOWN
}

/// Aggregate `rows` into heatmap data. `force` pins the bucket granularity
/// (tests, and the dashboard's weekly view); `None` picks day or week by width.
pub fn heatmap_data(
    rows: &[OverviewRow],
    width: usize,
    axis: HeatmapAxis,
    force: Option<Granularity>,
) -> HeatmapData {
    let labels = distinct_labels(rows, |r| match axis {
        HeatmapAxis::Machine => &r.machine,
        HeatmapAxis::Harness => &r.harness,
    });
    if labels.is_empty() {
        return HeatmapData {
            buckets: Vec::new(),
            rows: Vec::new(),
            granularity: force.unwrap_or(Granularity::Day),
            has_time_axis: false,
            max_count: 0,
        };
    }
    let label_w = labels
        .iter()
        .map(|l| l.len())
        .max()
        // reason: `labels.is_empty()` returned above, so this iterator is
        // non-empty and max() is Some; 0 is an unreachable default.
        .unwrap_or(0)
        .clamp(1, 20);

    // Per-axis known-time bucket counts and unknown counts.
    let mut counts: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    let mut unknown: BTreeMap<String, usize> = BTreeMap::new();
    // Horizontal axis covers the full activity span: earliest start to latest
    // end across all known-time sessions.
    let mut lo: Option<i64> = None;
    let mut hi: Option<i64> = None;
    for r in rows {
        let l = match axis {
            HeatmapAxis::Machine => &r.machine,
            HeatmapAxis::Harness => &r.harness,
        };
        if r.has_known_time() {
            if let Some(f) = r.first_unix {
                lo = Some(lo.map_or(f, |m: i64| m.min(f)));
            }
            if let Some(e) = r.last_unix {
                hi = Some(hi.map_or(e, |m: i64| m.max(e)));
            }
        } else if !r.is_no_conversation_content() {
            *unknown.entry(l.clone()).or_insert(0) += 1;
        }
    }

    // No known time at all → no horizontal axis.
    let (Some(lo), Some(hi)) = (lo, hi) else {
        return HeatmapData {
            buckets: Vec::new(),
            rows: labels
                .into_iter()
                .map(|label| {
                    // reason: `unknown` is an accumulator written only for labels
                    // that had time-unknown sessions; a label absent from it has
                    // zero such sessions, and 0 is that true zero.
                    let unknown = unknown.get(&label).copied().unwrap_or(0);
                    HeatmapRow {
                        label,
                        counts: BTreeMap::new(),
                        unknown,
                    }
                })
                .collect(),
            granularity: force.unwrap_or(Granularity::Day),
            has_time_axis: false,
            max_count: 0,
        };
    };

    let available = width.saturating_sub(label_w + 4).max(1) as i64;
    let day_buckets = (hi - lo) / 86_400 + 1;
    let gran = force.unwrap_or(if day_buckets <= available {
        Granularity::Day
    } else {
        Granularity::Week
    });

    // Ordered buckets from lo..=hi.
    let mut buckets: Vec<HeatmapBucket> = Vec::new();
    match gran {
        Granularity::Day => {
            let mut d = days_from_epoch(lo);
            let end = days_from_epoch(hi);
            while d <= end {
                buckets.push(bucket_of_day(d, Granularity::Day));
                d += 1;
            }
        }
        Granularity::Week => {
            let mut monday = monday_of(lo);
            let last_monday = monday_of(hi);
            while monday <= last_monday {
                buckets.push(bucket_of_day(monday, Granularity::Week));
                monday += 7;
            }
        }
    }

    // Fill counts into buckets.
    for r in rows {
        if !r.has_known_time() {
            continue;
        }
        let Some(a) = r.anchor() else { continue };
        let l = match axis {
            HeatmapAxis::Machine => &r.machine,
            HeatmapAxis::Harness => &r.harness,
        };
        let bucket = match gran {
            Granularity::Day => fmt_ymd(civil_from_days(days_from_epoch(a))),
            Granularity::Week => fmt_ymd(civil_from_days(monday_of(a))),
        };
        *counts
            .entry(l.clone())
            .or_default()
            .entry(bucket)
            .or_insert(0) += 1;
    }

    let max_count = counts
        .values()
        .flat_map(|m| m.values().copied())
        .max()
        // reason: this branch is reached only when `has_time_axis` is true, i.e.
        // at least one session with a known time was bucketed above, so `counts`
        // is non-empty and every value is >= 1; 0 is an unreachable default.
        .unwrap_or(0);
    let rows = labels
        .into_iter()
        .map(|label| {
            // reason: same accumulator as the no-known-times branch above — a
            // label absent from it has zero time-unknown sessions, and 0 is that
            // true zero.
            let unknown = unknown.get(&label).copied().unwrap_or(0);
            // reason: `counts` is filled only for (label, bucket) pairs that had
            // a session, so a label with no entry has no bucketed sessions at
            // all; the empty map is that true zero, not a missing measurement.
            let counts = counts.remove(&label).unwrap_or_default();
            HeatmapRow {
                label,
                counts,
                unknown,
            }
        })
        .collect();
    HeatmapData {
        rows,
        buckets,
        granularity: gran,
        has_time_axis: true,
        max_count,
    }
}

/// The bucket starting at UTC day `d`, for the given granularity.
fn bucket_of_day(d: i64, gran: Granularity) -> HeatmapBucket {
    let span = match gran {
        Granularity::Day => 1,
        Granularity::Week => 7,
    };
    let start_unix = d * 86_400;
    HeatmapBucket {
        label: fmt_ymd(civil_from_days(d)),
        last_day: fmt_ymd(civil_from_days(d + span - 1)),
        start_unix,
        end_unix: start_unix + span * 86_400 - 1,
    }
}

impl HeatmapAxis {
    fn name(self) -> &'static str {
        match self {
            HeatmapAxis::Machine => "machine",
            HeatmapAxis::Harness => "harness",
        }
    }
}

/// The width-adaptive character heatmap. Vertical axis is `axis`, horizontal
/// axis is time buckets (day or week, chosen to fit `width`). Each row's
/// trailing `?` marks time-unknown sessions; `EMPTY` marks an empty bucket —
/// the legend states both.
pub fn render_heatmap(rows: &[OverviewRow], width: usize, axis: HeatmapAxis) -> String {
    render_heatmap_gran(rows, width, axis, None)
}

/// Same as [`render_heatmap`] but lets a caller force the bucket granularity
/// (used by tests for determinism, and by the `ui` dashboard's weekly view).
///
/// Renders exactly what [`heatmap_data`] aggregated — this function decides
/// nothing about which session lands in which bucket.
pub fn render_heatmap_gran(
    rows: &[OverviewRow],
    width: usize,
    axis: HeatmapAxis,
    force: Option<Granularity>,
) -> String {
    let data = heatmap_data(rows, width, axis, force);
    let axis_name = axis.name();
    if data.rows.is_empty() {
        return "(no sessions)\n".to_string();
    }

    let label_w = data
        .rows
        .iter()
        .map(|r| r.label.len())
        .max()
        // reason: `rows.is_empty()` returned "(no sessions)" above, so this
        // iterator is non-empty and max() is Some; 0 is an unreachable default.
        .unwrap_or(0)
        .clamp(1, 20);

    // No known time at all → no horizontal axis; still show the unknown rows.
    if !data.has_time_axis {
        let mut out = String::new();
        out.push_str(&format!("heatmap · y-axis={axis_name} · no known times\n"));
        for r in &data.rows {
            let uk_char = if r.unknown > 0 { UNKNOWN } else { EMPTY };
            out.push_str(&format!(
                "{:<label_w$} {} {}\n",
                truncate(&r.label, label_w),
                "",
                uk_char
            ));
        }
        out.push_str(&format!(
            "legend: '{}'=empty bucket '{}'=time unknown (see the \"time unknown\" section above)\n",
            EMPTY, UNKNOWN
        ));
        return out;
    }

    let bucket_labels: Vec<&str> = data.buckets.iter().map(|b| b.label.as_str()).collect();
    let max_count = data
        .rows
        .iter()
        .flat_map(|r| r.counts.values().copied())
        .max()
        // reason: a session with a known time was bucketed above, so at least
        // one count exists and is >= 1; 0 is an unreachable default.
        .unwrap_or(0);

    let n_buckets = bucket_labels.len();
    let gran_name = match data.granularity {
        Granularity::Day => "by day",
        Granularity::Week => "by week",
    };
    let mut out = String::new();
    // reason: `has_time_axis` is true only when a known-time session produced a
    // bucket, so the bucket list is non-empty; the empty-string default only
    // satisfies the type checker.
    let x_lo = bucket_labels.first().copied().unwrap_or_default();
    // reason: same provable non-emptiness as x_lo.
    let x_hi = bucket_labels.last().copied().unwrap_or_default();
    out.push_str(&format!(
        "heatmap · y-axis={axis_name} · {gran_name} · x-axis {}..{} ({} buckets)\n",
        x_lo, x_hi, n_buckets
    ));

    for r in &data.rows {
        let mut chars = String::with_capacity(n_buckets);
        for b in &bucket_labels {
            // reason: the heatmap's horizontal axis spans the full time range, so
            // a bucket with no sessions for this label is a true empty bucket (0).
            let c = r.counts.get(*b).copied().unwrap_or(0);
            chars.push(density_char(c, max_count));
        }
        let uk_char = if r.unknown > 0 { UNKNOWN } else { EMPTY };
        out.push_str(&format!(
            "{:<label_w$}{:<n_buckets$} {}\n",
            truncate(&r.label, label_w),
            chars,
            uk_char
        ));
    }
    out.push_str(&format!(
        "legend: '{}'=empty bucket · '{}'=time unknown · density {} (lowest)..{} (highest)\n",
        EMPTY,
        UNKNOWN,
        DENSITY[0],
        DENSITY[DENSITY.len() - 1]
    ));
    out
}

/// Map a per-bucket session count onto a density character. Zero → empty;
/// smallest non-zero count → lowest density, `max_count` → highest. When there
/// is only one non-empty bucket (`max_count <= 1`) it renders at the lowest
/// level so that a single session still reads as lighter than two.
fn density_char(count: usize, max_count: usize) -> char {
    if count == 0 {
        return EMPTY;
    }
    if max_count <= 1 {
        return DENSITY[0];
    }
    let idx = (count - 1) * (DENSITY.len() - 1) / (max_count - 1);
    DENSITY[idx]
}

// ---- date math (pure, no external deps) ----

/// Truncate `s` to `max` chars, appending an ellipsis when cut.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut = max.saturating_sub(1);
    let mut out: String = s.chars().take(cut).collect();
    out.push('…');
    out
}

/// Left-justify `s` to `width`.
fn pad_right(s: &str, width: usize) -> String {
    let mut out = s.to_string();
    while out.chars().count() < width {
        out.push(' ');
    }
    out
}

fn floor_div(a: i64, b: i64) -> i64 {
    let q = a / b;
    let r = a % b;
    if r != 0 && (r < 0) != (b < 0) {
        q - 1
    } else {
        q
    }
}

fn floor_mod(a: i64, b: i64) -> i64 {
    a - floor_div(a, b) * b
}

/// Whole days since the Unix epoch for a unix timestamp.
fn days_from_epoch(unix: i64) -> i64 {
    floor_div(unix, 86_400)
}

/// Days since 1970-01-01 → (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = floor_div(z, 146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// Days since 1970-01-01 of the Monday of the ISO week containing `days`.
fn monday_of(unix: i64) -> i64 {
    let days = days_from_epoch(unix);
    days - floor_mod(days + 3, 7)
}

/// `YYYY-MM-DD` for a unix timestamp.
fn fmt_date(unix: i64) -> String {
    fmt_ymd(civil_from_days(days_from_epoch(unix)))
}

fn fmt_ymd((y, m, d): (i64, u32, u32)) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_status_stale_uses_the_48_hour_boundary_and_preserves_unknown() {
        let now = 1_790_000_000;
        let fresh = chrono::DateTime::from_timestamp(now - 48 * 60 * 60, 0)
            .expect("fixed timestamp")
            .to_rfc3339();
        let old = chrono::DateTime::from_timestamp(now - 48 * 60 * 60 - 1, 0)
            .expect("fixed timestamp")
            .to_rfc3339();
        assert!(!extension_status_is_stale(Some(&fresh), now));
        assert!(extension_status_is_stale(Some(&old), now));
        assert!(extension_status_is_stale(None, now));
        assert!(extension_status_is_stale(Some("invalid"), now));
    }

    #[test]
    fn legacy_overview_without_extension_reports_has_an_empty_install_list() {
        let document = with_extension_installs(serde_json::json!({"command":"overview"}), vec![]);
        assert_eq!(document["installs"], serde_json::json!([]));
    }

    /// An archived status record, as the reader hands it over.
    fn install(id: &str, machine: &str, extra: serde_json::Value) -> serde_json::Value {
        let mut value = serde_json::json!({
            "install_id": id,
            "machine": machine,
            "browser": "Chrome",
            "profile_label": "Personal",
            "reported_at": "2026-09-29T10:00:00Z",
            "platforms": [],
        });
        let object = value.as_object_mut().expect("object");
        for (key, field) in extra.as_object().expect("object") {
            object.insert(key.clone(), field.clone());
        }
        value
    }

    /// EXT-13 · The same `install_id` seen on two machines is a collision, and
    /// neither report may be treated as the original. A host can only prove a
    /// shared id from two writers diverging *on its own machine*: two machines
    /// cannot see each other (ADR-045 D1 — there is no server). Aggregation is
    /// therefore the only place this collision is visible at all.
    #[test]
    fn one_install_id_on_two_machines_is_flagged_on_both_rows() {
        let mut installs = vec![
            install("shared-id", "mba-m3", serde_json::json!({})),
            install("shared-id", "mbp-m1max", serde_json::json!({})),
        ];
        normalize_extension_installs(&mut installs);
        assert_eq!(installs.len(), 2, "neither row is merged away or hidden");
        for row in &installs {
            assert_eq!(row["identity_conflict"], true, "{row}");
            assert!(
                row["identity_conflict_evidence"]
                    .as_str()
                    .is_some_and(|text| text.contains('2')),
                "the reason names how many machines reported the id: {row}"
            );
        }
    }

    #[test]
    fn one_install_id_on_one_machine_is_not_flagged() {
        let mut installs = vec![
            install("own-id", "mba-m3", serde_json::json!({})),
            install("other-id", "mba-m3", serde_json::json!({})),
        ];
        normalize_extension_installs(&mut installs);
        for row in &installs {
            assert!(row.get("identity_conflict").is_none(), "{row}");
        }
    }

    /// A record that names no machine cannot be counted as a second machine:
    /// `None` is "we cannot tell", and this pass may not manufacture a collision
    /// out of a field it could not read.
    #[test]
    fn an_unreadable_machine_is_not_a_second_machine() {
        let mut installs = vec![
            install("own-id", "mba-m3", serde_json::json!({})),
            install("own-id", "", serde_json::json!({"machine": null})),
        ];
        normalize_extension_installs(&mut installs);
        assert_eq!(
            installs[0].get("identity_conflict"),
            None,
            "{}",
            installs[0]
        );
        assert_eq!(
            installs[1].get("identity_conflict"),
            None,
            "{}",
            installs[1]
        );
    }

    /// EXT-13 · The migration leaves the pre-migration file in place, so an
    /// upgraded install has two records for one `(machine, install_id)`. The
    /// keyed one is strictly later — it exists only because a report arrived
    /// after the migration — and listing both would present one browser profile
    /// as two installations.
    #[test]
    fn a_keyed_record_supersedes_the_legacy_one_for_the_same_key() {
        let mut installs = vec![
            install(
                "migrated-id",
                "mba-m3",
                serde_json::json!({ LEGACY_STATUS_LAYOUT: true, "daily_report_streak": 2 }),
            ),
            install(
                "migrated-id",
                "mba-m3",
                serde_json::json!({ "daily_report_streak": 3 }),
            ),
        ];
        normalize_extension_installs(&mut installs);
        assert_eq!(installs.len(), 1, "one installation, one row");
        assert_eq!(
            installs[0]["daily_report_streak"], 3,
            "the later record wins"
        );
        assert!(
            installs[0].get(LEGACY_STATUS_LAYOUT).is_none(),
            "the private marker is never published: {}",
            installs[0]
        );
    }

    /// A legacy record with no keyed successor is still the only record this
    /// install has — an install that has not reported since the upgrade. It must
    /// survive, and be published without the private marker.
    #[test]
    fn a_legacy_record_with_no_successor_is_kept() {
        let mut installs = vec![install(
            "not-yet-migrated",
            "mba-m3",
            serde_json::json!({ LEGACY_STATUS_LAYOUT: true }),
        )];
        normalize_extension_installs(&mut installs);
        assert_eq!(installs.len(), 1);
        assert!(
            installs[0].get(LEGACY_STATUS_LAYOUT).is_none(),
            "{}",
            installs[0]
        );
        assert_eq!(installs[0]["install_id"], "not-yet-migrated");
    }

    /// The host's own verdict is sticky and must survive aggregation: a record
    /// already marked `identity_conflict` on one machine keeps the flag, and its
    /// evidence is not replaced by the cross-machine sentence.
    #[test]
    fn a_host_reported_conflict_keeps_its_own_evidence() {
        let mut installs = vec![install(
            "diverged-id",
            "mba-m3",
            serde_json::json!({
                "identity_conflict": true,
                "identity_conflict_evidence": "report_seq 4 is at or below the recorded high-water mark",
            }),
        )];
        normalize_extension_installs(&mut installs);
        assert_eq!(installs[0]["identity_conflict"], true);
        assert_eq!(
            installs[0]["identity_conflict_evidence"],
            "report_seq 4 is at or below the recorded high-water mark"
        );
    }

    fn row(
        id: &str,
        machine: &str,
        harness: &str,
        first: Option<i64>,
        last: Option<i64>,
        lines: u64,
        ts: TimeSource,
    ) -> OverviewRow {
        OverviewRow {
            session_id: id.to_string(),
            machine: machine.to_string(),
            harness: harness.to_string(),
            first_unix: first,
            last_unix: last,
            line_count: lines,
            time_source: ts,
            provenance: None,
            account_keys: Vec::new(),
        }
    }

    // Fixed unix timestamps (UTC) for test convenience.
    const D1: i64 = 1_777_651_200; // 2026-05-01T16:00:00Z → civil date 2026-05-01

    // ------------------------------------------------ W219 · conversation identity

    fn key(salt: &str, value: &str) -> crate::activity::AccountKey {
        crate::activity::AccountKey {
            salt_id: salt.to_string(),
            value: value.to_string(),
        }
    }

    /// One machine's observation of `id`, with `keys` recorded on its records.
    fn observed(id: &str, machine: &str, keys: Vec<crate::activity::AccountKey>) -> OverviewRow {
        let mut r = row(
            id,
            machine,
            "deepseek",
            Some(D1),
            Some(D1),
            1,
            TimeSource::Exact,
        );
        r.account_keys = keys;
        r
    }

    /// One conversation archived on two machines is **one** conversation. This
    /// is the count that used to inflate: `sessions` was `rows.len()`, so a
    /// laptop and a desktop holding the same id added up to two.
    #[test]
    fn one_conversation_on_two_machines_is_counted_once() {
        let rows = vec![
            observed("deepseek.s1", "mbp", Vec::new()),
            observed("deepseek.s1", "air", Vec::new()),
            observed("deepseek.s2", "mbp", Vec::new()),
        ];
        assert_eq!(rows.len(), 3, "three observations …");
        assert_eq!(conversation_count(&rows), 2, "… of two conversations");
        assert_eq!(cross_machine_count(&rows), 1);

        let ids = conversation_identities(&rows);
        let shared = ids
            .iter()
            .find(|c| c.session_id == "deepseek.s1")
            .expect("the shared id is grouped");
        assert_eq!(shared.seen_on_machines(), 2);
        assert_eq!(
            shared.machines,
            vec!["air", "mbp"],
            "every machine is named"
        );
        assert_eq!(
            shared.accounts,
            AccountVerdict::NotRecorded,
            "no fingerprint here: counted once, and nothing claimed about its account"
        );
    }

    /// The **same** account seen on two machines is not a collision: two
    /// installs hold two salts, so the two values are incomparable, and the
    /// schema says that must not be read as an account switch. Two rows, one
    /// conversation, no collision — all three at once.
    #[test]
    fn the_same_account_on_two_machines_is_not_a_collision() {
        let rows = vec![
            observed("deepseek.s1", "mbp", vec![key("salt-mbp", "aa")]),
            observed("deepseek.s1", "air", vec![key("salt-air", "zz")]),
        ];
        let ids = conversation_identities(&rows);
        assert_eq!(ids.len(), 1);
        assert_eq!(ids[0].accounts, AccountVerdict::Consistent);
        assert_eq!(collision_count(&rows), 0);
        assert_eq!(
            cross_machine_count(&rows),
            1,
            "the duplicate is still reported"
        );
    }

    /// Two fingerprints under **one** salt are two accounts, provably: the
    /// comparison is the only one the format licenses. This is the case that
    /// must never be merged, and it is reported as an explicit collision.
    #[test]
    fn two_accounts_under_one_salt_is_an_explicit_collision() {
        let rows = vec![
            observed("deepseek.s1", "mbp", vec![key("salt-1", "aa")]),
            observed("deepseek.s1", "mbp", vec![key("salt-1", "bb")]),
        ];
        let ids = conversation_identities(&rows);
        assert_eq!(
            ids.len(),
            1,
            "one id, so one conversation — not merged away"
        );
        assert_eq!(
            ids[0].accounts,
            AccountVerdict::Collision {
                salts: vec![CollidingSalt {
                    salt_id: "salt-1".into(),
                    accounts: 2
                }]
            }
        );
        assert!(ids[0].accounts.is_collision());
        assert_eq!(collision_count(&rows), 1);
        assert_eq!(rows.len(), 2, "both observations are still in the archive");
    }

    /// A collision is judged **per salt**. One value under each of two salts is
    /// not a collision, however different the two values look: they were never
    /// comparable.
    #[test]
    fn values_under_different_salts_never_collide() {
        let rows = vec![observed(
            "deepseek.s1",
            "mbp",
            vec![key("salt-1", "aa"), key("salt-2", "bb")],
        )];
        let ids = conversation_identities(&rows);
        assert_eq!(ids[0].accounts, AccountVerdict::Consistent);
        assert_eq!(collision_count(&rows), 0);
    }

    /// No comparable key is a **third** state, not a quiet "consistent": a
    /// conversation nobody could compare must not be counted as one that was
    /// checked and agreed.
    #[test]
    fn a_conversation_with_no_comparable_key_is_not_recorded() {
        let rows = vec![observed("deepseek.s1", "mbp", Vec::new())];
        let ids = conversation_identities(&rows);
        assert_eq!(ids[0].accounts, AccountVerdict::NotRecorded);
        assert!(!ids[0].accounts.is_collision());
        assert_eq!(collision_count(&rows), 0);
        assert_eq!(account_not_recorded_count(&rows), 1);
    }

    /// The rendered text names the collision, names the machines a shared
    /// conversation was seen on, and always states the size of the blind spot.
    #[test]
    fn the_rendered_report_names_collisions_and_the_blind_spot() {
        let rows = vec![
            observed("deepseek.s1", "mbp", vec![key("salt-1", "aa")]),
            observed("deepseek.s1", "air", vec![key("salt-1", "bb")]),
            observed("deepseek.s2", "mbp", Vec::new()),
        ];
        let text = render_conversation_identity(&rows);
        assert!(text.contains("2 conversation(s)"), "{text}");
        assert!(text.contains("1 on more than one machine"), "{text}");
        assert!(
            text.contains("1 with two or more accounts under one id"),
            "{text}"
        );
        assert!(text.contains("COLLISION"), "{text}");
        assert!(text.contains("not merged"), "{text}");
        assert!(text.contains("not comparable: 1 conversation(s)"), "{text}");
        // The rendered text never carries a fingerprint value.
        assert!(
            !text.contains("aa"),
            "a fingerprint value was printed: {text}"
        );
        assert!(
            !text.contains("bb"),
            "a fingerprint value was printed: {text}"
        );
    }

    /// One id colliding under two salts is **two** disagreements, not one. The
    /// report names every salt it holds for: a reader shown only the first is
    /// told the archive holds one where it holds two. They stay separate because
    /// a salt is only comparable to itself, so they can never be added up into
    /// "three accounts".
    #[test]
    fn every_colliding_salt_is_named_not_only_the_first() {
        const VALUE_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        const VALUE_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        const VALUE_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        const VALUE_D: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
        let rows = vec![
            observed(
                "deepseek.s1",
                "mbp",
                vec![key("salt-1", VALUE_A), key("salt-2", VALUE_B)],
            ),
            observed(
                "deepseek.s1",
                "air",
                vec![key("salt-1", VALUE_C), key("salt-2", VALUE_D)],
            ),
        ];
        let ids = conversation_identities(&rows);
        assert_eq!(
            ids[0].accounts,
            AccountVerdict::Collision {
                salts: vec![
                    CollidingSalt {
                        salt_id: "salt-1".into(),
                        accounts: 2,
                    },
                    CollidingSalt {
                        salt_id: "salt-2".into(),
                        accounts: 2,
                    },
                ],
            }
        );
        assert_eq!(collision_count(&rows), 1, "still one conversation");

        let text = render_conversation_identity(&rows);
        assert!(text.contains("COLLISION"), "{text}");
        assert!(text.contains("salt-1~"), "the first colliding salt: {text}");
        assert!(
            text.contains("salt-2~"),
            "the second colliding salt is named too: {text}"
        );
        for value in [VALUE_A, VALUE_B, VALUE_C, VALUE_D] {
            assert!(
                !text.contains(value),
                "a fingerprint value was printed: {text}"
            );
        }
    }

    /// The whole rendered report states the conversation reading and keeps the
    /// row reading beside it, so the dedup destroys no evidence.
    #[test]
    fn the_rendered_report_headline_counts_conversations_not_rows() {
        let rows = vec![
            observed("deepseek.s1", "mbp", Vec::new()),
            observed("deepseek.s1", "air", Vec::new()),
        ];
        let text = render_overview(&rows, 100);
        assert!(
            text.contains("conversations 1 (of 2 observations)"),
            "{text}"
        );
    }

    /// The `--json` document carries the same reading under `summary`, plus the
    /// per-conversation records. Both are additive: `schema_version` stays 1.
    #[test]
    fn overview_json_carries_the_conversation_axis() {
        let rows = vec![
            observed("deepseek.s1", "mbp", vec![key("salt-1", "aa")]),
            observed("deepseek.s1", "air", vec![key("salt-1", "bb")]),
        ];
        let snap: BTreeSet<String> = ["air", "mbp"].iter().map(|s| s.to_string()).collect();
        let v = overview_json(&rows, &snap, &snap, &snap, &BTreeMap::new(), 0);
        assert_eq!(v["schema_version"], serde_json::json!(1));
        assert_eq!(v["summary"]["sessions"], serde_json::json!(1));
        assert_eq!(v["summary"]["observations"], serde_json::json!(2));
        assert_eq!(
            v["summary"]["conversations_on_multiple_machines"],
            serde_json::json!(1)
        );
        assert_eq!(v["summary"]["account_collisions"], serde_json::json!(1));
        assert_eq!(
            v["summary"]["account_not_recorded_conversations"],
            serde_json::json!(0)
        );
        let c = &v["conversations"][0];
        assert_eq!(c["session_id"], serde_json::json!("deepseek.s1"));
        assert_eq!(c["seen_on_machines"], serde_json::json!(2));
        assert_eq!(c["account"]["state"], serde_json::json!("collision"));
        assert_eq!(
            c["account"]["salts"],
            serde_json::json!([{"salt_id": "salt-1", "accounts": 2}]),
            "one entry per colliding salt, each with its own count"
        );
        // The fingerprint values themselves are never published.
        let rendered = v.to_string();
        assert!(!rendered.contains("\"aa\""), "{rendered}");
    }

    /// The summary variant carries the same totals — a menubar reading
    /// `totals.sessions` must get the deduped number, not the row count.
    #[test]
    fn the_summary_variant_dedupes_too() {
        let rows = vec![
            observed("deepseek.s1", "mbp", Vec::new()),
            observed("deepseek.s1", "air", Vec::new()),
        ];
        let times: BTreeMap<String, i64> = BTreeMap::new();
        let v = overview_summary_json(
            &rows,
            &times,
            &[],
            &[],
            &BTreeMap::new(),
            0,
            NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
            &|_| None,
        );
        assert_eq!(v["totals"]["sessions"], serde_json::json!(1));
        assert_eq!(v["totals"]["observations"], serde_json::json!(2));
    }

    const D1P1: i64 = 1_777_737_600; // D1 + 1 day → 2026-05-02
    const D1P7: i64 = 1_777_651_200 + 7 * 86_400; // D1 + 7 days → 2026-05-08

    #[test]
    fn empty_input_renders_safely() {
        let rows: Vec<OverviewRow> = Vec::new();
        assert_eq!(total_lines(&rows), 0);
        assert_eq!(machine_count(&rows), 0);
        assert_eq!(harness_count(&rows), 0);
        let report = render_overview(&rows, 80);
        assert!(report.contains("total lines 0"));
        assert!(report.contains("(no sessions)"));
    }

    #[test]
    fn no_conversation_content_is_listed_separately_from_time_unknown() {
        let rows = vec![
            row(
                "s1",
                "air",
                "claude-code",
                None,
                None,
                0,
                TimeSource::NoConversationContent,
            ),
            row(
                "s2",
                "air",
                "claude-code",
                None,
                None,
                1,
                TimeSource::Unknown {
                    why: "no timestamp".into(),
                },
            ),
        ];
        let json = overview_json(
            &rows,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &BTreeSet::new(),
            &BTreeMap::new(),
            0,
        );
        assert_eq!(
            json["summary"]["no_conversation_content_sessions"]
                .as_u64()
                .unwrap(),
            1
        );
        assert_eq!(
            json["summary"]["unknown_time_sessions"].as_u64().unwrap(),
            1,
            "the no-content row must not be counted as time-unknown"
        );
        assert_eq!(
            json["sessions"][0]["first_unix"]["kind"],
            "no_conversation_content"
        );
        let unknown_tally = render_time_unknown(&rows);
        assert!(
            !unknown_tally.contains("no conversation content"),
            "the unknown tally must not fold in the no-content row: {unknown_tally}"
        );
        assert!(unknown_tally.contains("total: 1 sessions"));
        let no_content = render_no_conversation_content(&rows);
        assert!(no_content.contains("1 sessions · 0 lines"), "{no_content}");
    }

    #[test]
    fn single_row_renders() {
        let rows = vec![row(
            "s1",
            "air",
            "claude-code",
            Some(D1),
            Some(D1),
            42,
            TimeSource::Exact,
        )];
        let report = render_overview(&rows, 60);
        assert!(report.contains("total lines 42"));
        // matrix cell
        assert!(report.contains("1 sessions·42 lines"));
        assert!(report.contains("[2026-05-01~2026-05-01]"));
        // unknown tally empty
        assert!(report.contains("all have times"));
        // heatmap has one bucket and the row
        assert!(report.contains("air"));
        assert!(report.contains("(1 buckets)"));
    }

    #[test]
    fn all_unknown_never_merged_into_a_bucket() {
        let rows = vec![
            row(
                "u1",
                "air",
                "claude-code",
                None,
                None,
                10,
                TimeSource::Unknown {
                    why: "mtime absent".into(),
                },
            ),
            row(
                "u2",
                "pro",
                "codex",
                Some(D1),
                Some(D1),
                5,
                TimeSource::Unknown {
                    why: "corrupt header".into(),
                },
            ),
        ];
        let report = render_overview(&rows, 60);
        // dedicated tally lists both
        assert!(report.contains("air / claude-code: 1 sessions · 10 lines"));
        assert!(report.contains("pro / codex: 1 sessions · 5 lines"));
        assert!(report.contains("total: 2 sessions"));
        // heatmap shows "no known times" and the '?' markers, no time axis buckets
        let hm = render_heatmap(&rows, 60, HeatmapAxis::Machine);
        assert!(hm.contains("no known times"));
        assert!(hm.contains("'?'=time unknown"));
        assert!(!hm.contains("by day"));
        assert!(!hm.contains("x-axis"));
    }

    #[test]
    fn cross_year_weeks_bucket_by_monday() {
        // 2025-12-29 (Mon) and 2026-01-05 (Mon) are two distinct weeks.
        let mon_dec29 = days_from_epoch_for_test(2025, 12, 29);
        let mon_jan05 = mon_dec29 + 7 * 86_400;
        let rows = vec![
            row(
                "y1",
                "air",
                "claude-code",
                Some(mon_dec29),
                Some(mon_dec29),
                1,
                TimeSource::Exact,
            ),
            row(
                "y2",
                "air",
                "claude-code",
                Some(mon_jan05),
                Some(mon_jan05),
                1,
                TimeSource::Exact,
            ),
        ];
        let hm = render_heatmap_gran(&rows, 60, HeatmapAxis::Machine, Some(Granularity::Week));
        assert!(hm.contains("x-axis 2025-12-29..2026-01-05 (2 buckets)"));
        assert!(hm.contains("2025-12-29"));
        assert!(hm.contains("2026-01-05"));
    }

    #[test]
    fn matrix_splits_machines_and_harnesses_with_spans() {
        let rows = vec![
            row(
                "a1",
                "air",
                "claude-code",
                Some(D1),
                Some(D1P1),
                10,
                TimeSource::Exact,
            ),
            row(
                "a2",
                "air",
                "codex",
                Some(D1),
                Some(D1),
                20,
                TimeSource::Exact,
            ),
            row(
                "a3",
                "pro",
                "claude-code",
                Some(D1P1),
                Some(D1P7),
                30,
                TimeSource::Exact,
            ),
        ];
        // Width 140 so the longer English cell texts (sessions·lines·[span])
        // are not column-truncated before the span can be asserted.
        let m = render_matrix(&rows, 140);
        assert!(m.contains("air"));
        assert!(m.contains("pro"));
        assert!(m.contains("claude-code"));
        assert!(m.contains("codex"));
        assert!(m.contains("[2026-05-01~2026-05-02]"));
        assert!(m.contains("[2026-05-02~2026-05-08]"));
    }

    /// W911 · a shared id space (grok: a web platform and a local CLI harness)
    /// is **two** matrix columns, so the web leg's stalled span is not hidden
    /// behind the CLI's recent one — the reassuring answer and the wrong one.
    /// A single-producer harness keeps one column, named exactly as before.
    #[test]
    fn matrix_splits_a_shared_id_space_by_producer() {
        let rows = vec![
            row(
                "grok.019bf00d-97b6-7eb2-9bf8-eacbacc09765",
                "air",
                "grok",
                Some(D1),
                Some(D1),
                5,
                TimeSource::Exact,
            ),
            row(
                "grok.air.019bf00d-97b6-7eb2-9bf8-eacbacc09765",
                "air",
                "grok",
                Some(D1P7),
                Some(D1P7),
                7,
                TimeSource::Exact,
            ),
            row(
                "codex.air.019bf00d-97b6-7eb2-9bf8-eacbacc09765",
                "air",
                "codex",
                Some(D1),
                Some(D1),
                3,
                TimeSource::Exact,
            ),
        ];
        let m = render_matrix(&rows, 200);
        assert!(m.contains("grok (web capture)"), "{m}");
        assert!(m.contains("grok (local harness)"), "{m}");
        // Each producer column carries its own span: the web leg's date is the
        // old one, never the CLI's fresh date.
        assert!(m.contains("[2026-05-01~2026-05-01]"), "{m}");
        assert!(m.contains("[2026-05-08~2026-05-08]"), "{m}");
        // The single-producer harness is unchanged — one column, bare id.
        assert!(m.contains("codex"), "{m}");
        assert!(!m.contains("codex ("), "{m}");
    }

    #[test]
    fn density_ramp_is_monotonic_and_empty_is_distinct() {
        // One row, one bucket: two sessions → higher density than one session.
        let r1 = vec![row(
            "x1",
            "air",
            "h",
            Some(D1),
            Some(D1),
            1,
            TimeSource::Exact,
        )];
        let r2 = vec![
            row("x1", "air", "h", Some(D1), Some(D1), 1, TimeSource::Exact),
            row("x2", "air", "h", Some(D1), Some(D1), 1, TimeSource::Exact),
        ];
        let hm1 = render_heatmap_gran(&r1, 60, HeatmapAxis::Machine, Some(Granularity::Day));
        let hm2 = render_heatmap_gran(&r2, 60, HeatmapAxis::Machine, Some(Granularity::Day));
        // Both render one row of one bucket; 1 vs 2 sessions must differ.
        let c1 = row_density_char(&hm1, "air");
        let c2 = row_density_char(&hm2, "air");
        assert_ne!(
            c1, c2,
            "1 session must render a different density from 2 sessions"
        );
        // Both carry the empty-bucket / unknown legend.
        assert!(hm1.contains("' '=empty bucket"));
        assert!(hm1.contains("'?'=time unknown"));
    }

    /// First density character (just after the left label) of a heatmap row.
    fn row_density_char(hm: &str, label: &str) -> char {
        let line = hm.lines().find(|l| l.starts_with(label)).unwrap();
        line[label.len()..]
            .chars()
            .find(|c| *c != ' ')
            .unwrap_or(EMPTY)
    }

    #[test]
    fn width_drives_granularity_choice() {
        // Span many days: narrow width → week, wide width → day.
        let start = D1;
        let end = D1 + 60 * 86_400;
        let rows = vec![row(
            "w1",
            "air",
            "h",
            Some(start),
            Some(end),
            1,
            TimeSource::Exact,
        )];
        let narrow = render_heatmap(&rows, 12, HeatmapAxis::Machine);
        let wide = render_heatmap(&rows, 200, HeatmapAxis::Machine);
        assert!(narrow.contains("by week"));
        assert!(wide.contains("by day"));
    }

    #[test]
    fn density_maps_zero_to_empty_and_extremes_to_ramp_ends() {
        assert_eq!(density_char(0, 5), EMPTY);
        assert_eq!(density_char(1, 5), DENSITY[0]);
        assert_eq!(density_char(5, 5), DENSITY[DENSITY.len() - 1]);
        // Single non-empty bucket renders at the lowest level.
        assert_eq!(density_char(1, 1), DENSITY[0]);
    }

    #[test]
    fn date_math_round_trips() {
        // 1970-01-01
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // leap day
        assert_eq!(civil_from_days(days_for_test(2024, 2, 29)), (2024, 2, 29));
        // round trip through fmt (fmt_date takes seconds, not days)
        assert_eq!(fmt_date(days_for_test(2025, 12, 31) * 86_400), "2025-12-31");
    }

    // ---- `overview --json` schema stability -------------------------------

    fn machines(
        snapshot: &[&str],
        index: &[&str],
        declared: &[&str],
    ) -> (BTreeSet<String>, BTreeSet<String>, BTreeSet<String>) {
        (
            snapshot.iter().map(|s| s.to_string()).collect(),
            index.iter().map(|s| s.to_string()).collect(),
            declared.iter().map(|s| s.to_string()).collect(),
        )
    }

    /// Field-name stability for the success shape. Bumping a key here is a
    /// breaking change for every script that parsed `overview --json`, so the
    /// names are pinned, not just "contains the obvious ones".
    #[test]
    fn overview_json_field_names_are_stable() {
        let (snap, idx, decl) = machines(&["air"], &["air"], &["air"]);
        let mut display = BTreeMap::new();
        display.insert("air".to_string(), "air (air)".to_string());
        let rows = vec![row(
            "s1",
            "air",
            "claude-code",
            Some(D1),
            Some(D1),
            42,
            TimeSource::Exact,
        )];
        let v = overview_json(&rows, &snap, &idx, &decl, &display, 0);
        let obj = v.as_object().expect("overview json is an object");
        let top: Vec<&str> = obj.keys().map(String::as_str).collect();
        assert_eq!(
            top,
            [
                "command",
                // W219 · the conversation axis, one record per archive id.
                // Deliberate and additive: a consumer that does not know the
                // key ignores it, and `schema_version` stays 1.
                "conversations",
                "exit_code",
                "healthy",
                "machines",
                "no_index_anywhere",
                "schema_version",
                "sessions",
                "summary",
            ]
        );
        let summary = obj["summary"].as_object().expect("summary object");
        assert_eq!(
            summary.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                // W219 · the collision count is never reported without the size
                // of the blind spot it was measured over.
                "account_collisions",
                "account_not_recorded_conversations",
                "conversations_on_multiple_machines",
                "harnesses",
                "lines",
                "machines",
                "no_conversation_content_sessions",
                // W219 · the raw row count, so the deduped `sessions` reading
                // does not destroy its own evidence.
                "observations",
                "sessions",
                "unknown_time_sessions",
            ]
        );
        let machine_obj = obj["machines"].as_object().expect("machines object");
        assert_eq!(
            machine_obj.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "missing_index",
                "undeclared",
                "with_declaration",
                "with_index",
                "with_snapshot",
            ]
        );
        let session = obj["sessions"][0].as_object().expect("session object");
        assert_eq!(
            session.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "first_unix",
                "harness",
                "last_unix",
                "line_count",
                "machine",
                "machine_display",
                "session_id",
                "time_source",
            ]
        );
    }

    /// A known time serialises as `{"kind":"known","unix":…}` and the
    /// `time_source` keeps the exact/inferred/unknown tagged shape.
    #[test]
    fn overview_json_known_time_is_explicit() {
        let (snap, idx, decl) = machines(&["air"], &["air"], &["air"]);
        let mut display = BTreeMap::new();
        display.insert("air".to_string(), "air".to_string());
        let rows = vec![row(
            "s1",
            "air",
            "claude-code",
            Some(D1),
            Some(D1P1),
            42,
            TimeSource::Exact,
        )];
        let v = overview_json(&rows, &snap, &idx, &decl, &display, 0);
        let session = &v["sessions"][0];
        assert_eq!(
            session["first_unix"],
            serde_json::json!({"kind":"known","unix":D1})
        );
        assert_eq!(
            session["last_unix"],
            serde_json::json!({"kind":"known","unix":D1P1})
        );
        assert_eq!(session["time_source"], serde_json::json!({"kind":"exact"}));
        assert_eq!(v["no_index_anywhere"], serde_json::json!(false));
        assert_eq!(v["exit_code"], serde_json::json!(0));
        assert_eq!(v["healthy"], serde_json::json!(true));
    }

    /// An unknown time must NOT serialise `first_unix`/`last_unix` as `null`:
    /// they are `{"kind":"unknown","why":…}` carrying the same reason as
    /// `time_source`, so a consumer can never read a null as "1970".
    #[test]
    fn overview_json_unknown_time_is_never_null() {
        let (snap, idx, decl) = machines(&["air"], &["air"], &["air"]);
        let display = BTreeMap::new();
        let rows = vec![row(
            "u1",
            "air",
            "codex",
            None,
            None,
            10,
            TimeSource::Unknown {
                why: "corrupt header".into(),
            },
        )];
        let v = overview_json(&rows, &snap, &idx, &decl, &display, 0);
        let session = &v["sessions"][0];
        assert_eq!(
            session["first_unix"],
            serde_json::json!({"kind":"unknown","why":"corrupt header"})
        );
        assert_eq!(
            session["last_unix"],
            serde_json::json!({"kind":"unknown","why":"corrupt header"})
        );
        assert_eq!(
            session["time_source"],
            serde_json::json!({"kind":"unknown","why":"corrupt header"})
        );
        let text = serde_json::to_string(&v).unwrap();
        assert!(
            !text.contains("null"),
            "unknown time must never serialise as null: {text}"
        );
        assert_eq!(v["summary"]["unknown_time_sessions"], serde_json::json!(1));
    }

    /// `overview --json` carries each session's project provenance, and a row
    /// whose archive recorded none carries **no key at all** rather than a
    /// `null` — the JSON half of the same three-state rule `row_json` keeps for
    /// time.
    #[test]
    fn overview_json_carries_project_provenance() {
        let (snap, idx, decl) = machines(&["air"], &["air"], &["air"]);
        let display = BTreeMap::new();
        let mut known = row(
            "s1",
            "air",
            "chatgpt",
            Some(D1),
            Some(D1),
            5,
            TimeSource::Exact,
        );
        known.provenance = Some(crate::activity::ProjectProvenance {
            captured: Some(serde_json::json!({
                "workspace": "unknown",
                "project": "unknown",
                "archived": false,
            })),
            effective_project: Some(serde_json::json!({
                "id": "project-fixture",
                "name": "Synthetic Project",
            })),
            supplement: Some(serde_json::json!({
                "workspace": "workspace-fixture",
                "project": {"id": "project-fixture", "name": "Synthetic Project"},
                "source": "project-list",
                "observedAt": "2026-09-25T12:00:00.000Z",
            })),
        });
        let rows = vec![
            known,
            row(
                "s2",
                "air",
                "chatgpt",
                Some(D1),
                Some(D1),
                5,
                TimeSource::Exact,
            ),
        ];
        let v = overview_json(&rows, &snap, &idx, &decl, &display, 0);
        let sessions = v["sessions"].as_array().unwrap();
        assert_eq!(
            sessions[0]["provenance"]["captured"]["project"], "unknown",
            "the capture-time fact must travel unchanged, marker included"
        );
        assert_eq!(
            sessions[0]["provenance"]["effectiveProject"]["name"], "Synthetic Project",
            "the later attribution is what the overview shows as the project"
        );
        assert_eq!(
            sessions[0]["provenance"]["supplement"]["source"],
            "project-list"
        );
        assert!(
            sessions[1].get("provenance").is_none(),
            "a row with no provenance record carries no key at all, never null: {}",
            sessions[1]
        );
    }

    /// The exit-1 shape (read the whole repo, no index anywhere) is the same
    /// object with `no_index_anywhere: true`, empty sessions and exit_code 1.
    #[test]
    fn overview_json_no_index_anywhere_shape() {
        let (snap, idx, decl) = machines(&["air"], &[], &[]);
        let display = BTreeMap::new();
        let rows = Vec::new();
        let v = overview_json(&rows, &snap, &idx, &decl, &display, 1);
        assert_eq!(v["no_index_anywhere"], serde_json::json!(true));
        assert_eq!(v["exit_code"], serde_json::json!(1));
        assert_eq!(v["healthy"], serde_json::json!(false));
        assert_eq!(v["sessions"], serde_json::json!([]));
        // The snapshot-without-index machine is named, never dropped.
        assert_eq!(v["machines"]["missing_index"], serde_json::json!(["air"]));
    }

    #[test]
    fn machine_freshness_json_preserves_snapshot_time_and_health_states() {
        let times = BTreeMap::from([
            ("air".to_string(), D1),
            ("pro".to_string(), D1 + 1),
            ("mini".to_string(), D1 + 2),
            ("old".to_string(), D1 + 3),
        ]);
        let missing = vec!["pro".to_string()];
        let writer = |machine: &str, behind| crate::sidecar::MachineWriterStatus {
            machine: machine.to_string(),
            chat_stasher_version: Some("1.0.0".to_string()),
            version_recorded: true,
            version_unreadable: false,
            behind_newest_writer: behind,
        };
        let statuses = vec![
            writer("air", Some(false)),
            writer("pro", Some(false)),
            writer("old", Some(true)),
        ];
        let labels = BTreeMap::from([("air".to_string(), "My Air".to_string())]);

        let rows = machine_freshness_json(
            &times,
            &missing,
            &statuses,
            &labels,
            NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
            &day_of_offset(0),
        );
        assert_eq!(
            rows[0],
            serde_json::json!({
                "machine": "My Air", "newest_snapshot_unix": D1, "health": "healthy"
            })
        );
        assert_eq!(rows[1]["health"], "unknown");
        assert_eq!(rows[2]["health"], "writer_behind");
        assert_eq!(rows[3]["health"], "missing_index");
        assert_eq!(rows[2]["newest_snapshot_unix"], D1 + 3);
    }

    /// L1: both JSON shapes flag a 7-day gap while a 6-day quiet machine stays healthy.
    #[test]
    fn seven_day_old_machine_snapshot_is_not_healthy() {
        let today = NaiveDate::from_ymd_opt(2026, 5, 8).unwrap();
        let snapshots =
            BTreeMap::from([("air".to_string(), D1), ("quiet".to_string(), D1 + 86_400)]);
        let writer = |machine: &str| crate::sidecar::MachineWriterStatus {
            machine: machine.to_string(),
            chat_stasher_version: Some("1.0.0".to_string()),
            version_recorded: true,
            version_unreadable: false,
            behind_newest_writer: Some(false),
        };
        let writers = [writer("air"), writer("quiet")];
        let result = overview_summary_json(
            &[],
            &snapshots,
            &[],
            &writers,
            &BTreeMap::new(),
            0,
            today,
            &day_of_offset(0),
        );

        assert_eq!(result["machines"][0]["health"], "stale");
        assert_eq!(result["machines"][1]["health"], "healthy");
        assert_eq!(result["healthy"], false);

        let machines = BTreeSet::from(["air".to_string(), "quiet".to_string()]);
        let full = overview_json_with_freshness(
            &[],
            &machines,
            &machines,
            &machines,
            &BTreeMap::new(),
            0,
            &snapshots,
            &writers,
            today,
            &day_of_offset(0),
        );
        assert_eq!(full["machines"]["by_machine"][0]["health"], "stale");
        assert_eq!(full["healthy"], false);
    }

    #[test]
    fn overview_json_adds_by_machine_without_bumping_schema_version() {
        let (snap, idx, decl) = machines(&["air"], &["air"], &["air"]);
        let display = BTreeMap::from([("air".to_string(), "Studio Mac".to_string())]);
        let rows = vec![row(
            "s1",
            "air",
            "codex",
            Some(D1),
            Some(D1),
            1,
            TimeSource::Exact,
        )];
        let times = BTreeMap::from([("air".to_string(), D1)]);
        let writers = vec![crate::sidecar::MachineWriterStatus {
            machine: "air".to_string(),
            chat_stasher_version: Some("1.0.0".to_string()),
            version_recorded: true,
            version_unreadable: false,
            behind_newest_writer: Some(false),
        }];

        let value = overview_json_with_freshness(
            &rows,
            &snap,
            &idx,
            &decl,
            &display,
            0,
            &times,
            &writers,
            NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
            &day_of_offset(0),
        );
        assert_eq!(value["schema_version"], 1);
        assert_eq!(
            value["machines"]["by_machine"],
            serde_json::json!([{
                "machine": "Studio Mac", "newest_snapshot_unix": D1, "health": "healthy"
            }])
        );
    }

    /// The error shape (exit 2 / 3) carries the same fixed top-level keys plus
    /// `error` and `error_kind`; the schema-stability story is that the
    /// machine-readable reason lives in those two, never on `sessions`. The
    /// kind is what a reader like the menubar classifies on (see the function's
    /// doc comment); the exit code is the fallback for a kind it does not know.
    #[test]
    fn overview_json_error_shape_is_stable() {
        let v = overview_error_json(3, "no key".to_string(), "key");
        let obj = v.as_object().expect("error json is an object");
        assert_eq!(
            obj.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "command",
                "error",
                "error_kind",
                "exit_code",
                "healthy",
                "schema_version"
            ]
        );
        assert_eq!(v["exit_code"], serde_json::json!(3));
        assert_eq!(v["error"], serde_json::json!("no key"));
        assert_eq!(v["error_kind"], serde_json::json!("key"));
        assert_eq!(v["healthy"], serde_json::json!(false));
    }

    /// Every kind (`usage` / `config` / `credentials` / `key` / `read`) passes
    /// through verbatim — the classifier on the reading side is the presence
    /// of the slug, so two failures must never collapse onto one slug.
    #[test]
    fn overview_json_error_kind_is_carried_verbatim() {
        for kind in ["usage", "config", "credentials", "key", "read"] {
            let v = overview_error_json(3, format!("{kind} failure"), kind);
            assert_eq!(v["error_kind"], serde_json::json!(kind));
        }
    }

    // ---- `overview --json --summary` ------------------------------------

    /// A closure that converts a unix second to a date in a fixed offset,
    /// standing in for the caller's local-zone rule.
    fn day_of_offset(offset_secs: i32) -> impl Fn(i64) -> Option<NaiveDate> {
        use chrono::{FixedOffset, TimeZone};
        // reason: the fixed offset is constructed from a valid, small value
        // supplied by the test itself; a bad offset is a test bug, not input.
        let tz = FixedOffset::east_opt(offset_secs).unwrap();
        move |unix| tz.timestamp_opt(unix, 0).single().map(|dt| dt.date_naive())
    }

    #[test]
    fn summary_json_has_no_sessions_and_carries_aggregates() {
        let rows = vec![
            row(
                "s1",
                "air",
                "claude-code",
                Some(D1),
                Some(D1P1),
                42,
                TimeSource::Exact,
            ),
            row(
                "s2",
                "pro",
                "codex",
                Some(D1),
                Some(D1),
                5,
                TimeSource::Exact,
            ),
            row(
                "s3",
                "air",
                "claude-code",
                None,
                None,
                3,
                TimeSource::Unknown {
                    why: "no time".into(),
                },
            ),
        ];
        let times = BTreeMap::from([
            ("air".to_string(), D1),
            ("pro".to_string(), D1 + 1),
            ("ghost".to_string(), D1 + 2),
        ]);
        let missing = vec!["pro".to_string()];
        let writer = |machine: &str, behind| crate::sidecar::MachineWriterStatus {
            machine: machine.to_string(),
            chat_stasher_version: Some("1.0.0".to_string()),
            version_recorded: true,
            version_unreadable: false,
            behind_newest_writer: behind,
        };
        let writers = vec![writer("air", Some(false)), writer("pro", Some(false))];
        let display = BTreeMap::from([("air".to_string(), "Studio Mac".to_string())]);
        let today = NaiveDate::from_ymd_opt(2026, 5, 1).unwrap();

        let v = overview_summary_json(
            &rows,
            &times,
            &missing,
            &writers,
            &display,
            0,
            today,
            &day_of_offset(0),
        );

        let obj = v.as_object().expect("summary json is an object");
        assert_eq!(
            obj.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "command",
                "days",
                "exit_code",
                "healthy",
                "machines",
                "no_index_anywhere",
                "schema_version",
                "sources",
                "totals",
                "variant",
            ]
        );
        assert!(
            obj.get("sessions").is_none(),
            "the summary variant must not carry the per-session array"
        );
        assert_eq!(v["variant"], serde_json::json!("summary"));
        assert_eq!(v["totals"]["sessions"], serde_json::json!(3));
        assert_eq!(v["totals"]["sources"], serde_json::json!(2));
        assert_eq!(v["totals"]["machines"], serde_json::json!(2));
        assert_eq!(v["totals"]["lines"], serde_json::json!(50));
        assert_eq!(v["totals"]["unknown_time_sessions"], serde_json::json!(1));

        // Per-machine: raw id in `machine`, ADR-018 name in `display`.
        assert_eq!(
            v["machines"][0],
            serde_json::json!({
                "machine": "air",
                "display": "Studio Mac",
                "newest_snapshot_unix": D1,
                "health": "healthy",
                "silence_after_days": 7,
            })
        );
        // `snapshot_times` is a BTreeMap, so machines are ordered by raw id.
        assert_eq!(v["machines"][1]["health"], serde_json::json!("unknown"));
        assert_eq!(v["machines"][1]["display"], serde_json::json!("ghost"));
        assert_eq!(
            v["machines"][2]["health"],
            serde_json::json!("missing_index")
        );

        // Per-source: count and the newest known conversation time.
        assert_eq!(
            v["sources"][0],
            serde_json::json!({
                "harness": "claude-code",
                "count": 2,
                "last_saved_unix": D1P1,
                "active_days": 1,
                "silence_after_days": 7,
            })
        );
        assert_eq!(
            v["sources"][1],
            serde_json::json!({"harness": "codex", "count": 1, "last_saved_unix": D1, "active_days": 1, "silence_after_days": 7})
        );

        assert_eq!(v["days"].as_array().unwrap().len(), SUMMARY_WINDOW_DAYS);
    }

    #[test]
    fn summary_source_with_no_known_time_is_null_not_zero() {
        let rows = vec![row(
            "u1",
            "air",
            "claude-code",
            None,
            None,
            4,
            TimeSource::Unknown {
                why: "mtime absent".into(),
            },
        )];
        let v = overview_summary_json(
            &rows,
            &BTreeMap::new(),
            &[],
            &[],
            &BTreeMap::new(),
            0,
            NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
            &day_of_offset(0),
        );
        assert_eq!(v["sources"][0]["count"], serde_json::json!(1));
        assert_eq!(v["sources"][0]["active_days"], serde_json::json!(0));
        assert_eq!(
            v["sources"][0]["last_saved_unix"],
            serde_json::json!(null),
            "no known time must be null, never a fabricated epoch"
        );
    }

    /// W911 · the menubar's per-source arrival (`last_saved_unix`) is split by
    /// producer for a shared id space, so a fresh local leg cannot report the
    /// web leg as current. The two entries carry their own newest dates.
    #[test]
    fn summary_sources_split_a_shared_id_space_by_producer() {
        let rows = vec![
            row(
                "grok.019bf00d-97b6-7eb2-9bf8-eacbacc09765",
                "air",
                "grok",
                Some(D1),
                Some(D1),
                5,
                TimeSource::Exact,
            ),
            row(
                "grok.air.019bf00d-97b6-7eb2-9bf8-eacbacc09765",
                "air",
                "grok",
                Some(D1P7),
                Some(D1P7),
                7,
                TimeSource::Exact,
            ),
        ];
        let day_of = |_unix: i64| None;
        let sources = summary_sources_json(&rows, &day_of);
        let harnesses: Vec<&str> = sources
            .iter()
            .filter_map(|entry| entry["harness"].as_str())
            .collect();
        assert_eq!(
            harnesses,
            ["grok (local harness)", "grok (web capture)"],
            "two entries, sorted by label"
        );
        let web = sources
            .iter()
            .find(|entry| entry["harness"] == "grok (web capture)")
            .expect("the web producer entry");
        assert_eq!(
            web["last_saved_unix"],
            serde_json::json!(D1),
            "the web leg's own (old) arrival"
        );
        let local = sources
            .iter()
            .find(|entry| entry["harness"] == "grok (local harness)")
            .expect("the local producer entry");
        assert_eq!(
            local["last_saved_unix"],
            serde_json::json!(D1P7),
            "the local leg's own (fresh) arrival"
        );
    }

    #[test]
    fn silence_threshold_tracks_daily_and_weekly_history_with_two_day_floor() {
        let daily = vec![
            row("d1", "air", "h", Some(D1), Some(D1), 1, TimeSource::Exact),
            row(
                "d2",
                "air",
                "h",
                Some(D1P1),
                Some(D1P1),
                1,
                TimeSource::Exact,
            ),
            row(
                "d3",
                "air",
                "h",
                Some(D1P1 + 86_400),
                Some(D1P1 + 86_400),
                1,
                TimeSource::Exact,
            ),
        ];
        assert_eq!(silence_after_days(daily.iter(), &day_of_offset(0)), 2);

        let weekly = vec![
            row("w1", "air", "h", Some(D1), Some(D1), 1, TimeSource::Exact),
            row(
                "w2",
                "air",
                "h",
                Some(D1P7),
                Some(D1P7),
                1,
                TimeSource::Exact,
            ),
            row(
                "w3",
                "air",
                "h",
                Some(D1P7 + 7 * 86_400),
                Some(D1P7 + 7 * 86_400),
                1,
                TimeSource::Exact,
            ),
        ];
        assert_eq!(silence_after_days(weekly.iter(), &day_of_offset(0)), 10);
        assert_eq!(
            silence_after_days(std::iter::empty::<&OverviewRow>(), &day_of_offset(0)),
            7
        );
    }

    #[test]
    fn summary_daily_counts_bucket_by_local_day_and_zero_fill() {
        let rows = vec![
            row("s1", "air", "h", Some(D1), Some(D1), 1, TimeSource::Exact),
            row(
                "s2",
                "air",
                "h",
                Some(D1P1),
                Some(D1P1),
                1,
                TimeSource::Exact,
            ),
            row(
                "s3",
                "air",
                "h",
                None,
                None,
                1,
                TimeSource::Unknown {
                    why: "no time".into(),
                },
            ),
        ];
        let today = NaiveDate::from_ymd_opt(2026, 5, 2).unwrap();
        // UTC: D1 is 2026-05-01, D1P1 is 2026-05-02.
        let utc = summary_daily_counts(&rows, today, &day_of_offset(0));
        assert_eq!(utc.len(), SUMMARY_WINDOW_DAYS);
        assert_eq!(utc.last().unwrap().0, "2026-05-02");
        assert_eq!(utc.last().unwrap().1, 1);
        assert_eq!(utc[utc.len() - 2].0, "2026-05-01");
        assert_eq!(utc[utc.len() - 2].1, 1);
        // An earlier day in the window is a measured zero, not omitted.
        assert_eq!(utc[0].0, "2026-04-03");
        assert_eq!(utc[0].1, 0);

        // +08:00 pushes D1 (2026-05-01T16:00Z) onto 2026-05-02 local, while
        // D1P1 lands on 2026-05-03 and falls outside the window's last day.
        let east = summary_daily_counts(&rows, today, &day_of_offset(8 * 3600));
        assert_eq!(east.last().unwrap().0, "2026-05-02");
        assert_eq!(east.last().unwrap().1, 1);
        assert_eq!(east[east.len() - 2].1, 0);
    }

    // ---- test-only calendar helpers ----

    fn days_for_test(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = floor_div(y, 400);
        let yoe = y - era * 400;
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    fn days_from_epoch_for_test(y: i64, m: i64, d: i64) -> i64 {
        days_for_test(y, m, d) * 86_400
    }
}
