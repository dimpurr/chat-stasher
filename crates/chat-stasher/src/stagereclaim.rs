//! stagereclaim — reclaim the sealed shard body from the staging tree.
//!
//! The stage is an intentionally unbounded local full copy; nothing ever
//! shrinks it. ADR-020 Phase 4 retires the shard body once the archive
//! provably holds every byte, keeping only the per-session digest summaries
//! ([`crate::manifest`]) that L3 verify uses as its baseline.
//!
//! The hard rule (ADR-060 D1, amending ADR-020's role B): **no shard is
//! deleted before the archive is proven to hold it — enforced for every
//! healthy declared destination, with at least one proof overall.** Proof
//! means asking the archive itself — never a local cursor, never "I
//! pushed, so it should be there" — for each session's digest triple
//! `(shard_count, concat_bytes, concat_sha256)` and matching it against
//! the stage.
//!
//! Who must prove is decided by destination *health*, derived from the
//! durable push record through the one classifier in [`crate::destdiag`]
//! (ADR-060 D2/D3): `healthy` (and fail-safe `unknown`) destinations form
//! the must-prove set; `lagging` and `never-pushed` destinations are
//! degraded — **not consulted**, listed with their health and their stats
//! on every run, and never allowed to hold the whole machine's reclaim
//! hostage. A degraded destination's protection is the alarm layer and the
//! union backfill (ADR-013 via ADR-021's cumulative read), never stage
//! retention. The ≥1 guard is what keeps that safe: with no destination
//! left to prove against (the empty healthy set), nothing is deleted and
//! the loud refusal of D7's own shape speaks. A must-prove destination
//! that cannot be consulted is still *unproven* and blocks: unreachable is
//! never "does not have it" nor "has it".
//!
//! The mirror precondition (ADR-060 D6(ii), 47 §5.3) is wired: on a machine
//! whose configured-and-on mirror mirrors a destination this run consults,
//! a session is proven but still **held back** — `not-mirrored` — until the
//! copy's completed-round record ([`crate::mirrorstate`]) holds the proof's
//! snapshot closure-complete. The caller hands the mirror in as
//! [`MirrorHoldback`]; `None` (no section, switch off) runs the reclaim
//! exactly as it ran before mirrors existed. With a mirror enabled the leg
//! fails closed (ADR-062 D4): a `mirror_of` that is undeclared, or declared
//! but degraded and so not consulted, holds every candidate as
//! `mirror-unresolved` and deletes nothing.
//!
//! Default is a dry run: report what would be reclaimed and delete nothing.
//! `--apply` writes each machine's retained summaries first — so the L3
//! baseline lands before the body goes — then removes every proven
//! session's shard body while keeping the session's persistent `shard-seq`
//! counter, which is what stops the next sequence from falling back onto
//! archived shard names. Deletion is per session, resumable and idempotent,
//! and narrowed to the proof (W1062): the delete removes only the sealed
//! shards the survey enumerated — the same bytes the proof's digest triple
//! was computed over — so a shard a concurrent collect pass seals after the
//! survey stays on the stage, unpushed and unharmed, until a later pass
//! pushes it and a later run proves it.

use anyhow::Context;
use rustic_core::repofile::MasterKey;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::destdiag::DestinationHealth;
use crate::manifest;
use crate::pushstate::PushStateRead;
use crate::reclaimstate::{StageOutcome, StageRecordRead, StageResult};
use crate::stagelock::{self, LockTiming, ReclaimLock};
use crate::store::{self, BackupStore, StoreConfig};

/// One declared destination handed to the reclaim: its config plus its
/// name for reporting, plus the health the one classifier derived for it
/// (ADR-060 D2). The classification is the caller's job — `reclaim-stage`
/// reads the durable push record through `destdiag` the same way the
/// three surfaces do, so the reclaim and `status` can never disagree about
/// health — never a clock read or a push-state read inside this module.
///
/// The masterkey is loaded by the reclaim itself, so a destination whose
/// key cannot be read is reported `Unreachable` rather than aborting.
#[derive(Debug, Clone)]
pub struct NamedStore {
    pub name: String,
    pub cfg: StoreConfig,
    /// The derived health, consulted only through
    /// [`DestinationHealth::is_degraded`] and its slug — this module holds
    /// no second classification.
    pub health: DestinationHealth,
}

/// One row of D7's per-destination report rows: the health the run judged
/// and the proof role that fell out of it. Every declared destination gets
/// one, on every run — degradation is listed, never swallowed.
#[derive(Debug, Clone)]
pub struct DestinationProofState {
    pub name: String,
    pub health: DestinationHealth,
    /// `must-prove` / `degraded-not-consulted`, D7's words.
    pub role: &'static str,
}

/// The run's health rows in the durable record's shape (D7's snapshot):
/// one row per declared destination, recorded verbatim from the same
/// classification the report carries — the CLI calls this for every
/// outcome, so even a refused run's record says what the run saw.
pub fn destination_states_as_state(
    destinations: &[NamedStore],
) -> Vec<crate::reclaimstate::ReclaimDestinationHealth> {
    destinations
        .iter()
        .map(|dest| crate::reclaimstate::ReclaimDestinationHealth {
            destination: dest.name.clone(),
            health: dest.health.slug().to_string(),
            role: dest.health.proof_role_word().to_string(),
        })
        .collect()
}

/// A session with a body in the stage, carrying the expected digest triple.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub machine: String,
    pub session_id: String,
    pub shard_count: usize,
    pub concat_bytes: u64,
    pub sha256: String,
}

/// Why the reclaim is refused. `sessions` / `bytes` count what is held back.
#[derive(Debug, Clone)]
pub struct Blocked {
    /// Destination that failed the proof.
    pub destination: String,
    pub kind: BlockedKind,
    /// Sessions held back by this block.
    pub sessions: usize,
    /// Body bytes held back by this block.
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub enum BlockedKind {
    /// The destination could not be opened, or its masterkey could not be
    /// read. Unreachable is "unproven", never "does not have it".
    ///
    /// `kind` is the ADR-023 classifier's verdict for the failure when it
    /// produced one (W1012 / SG-1 C3): an R2 destination whose credentials a
    /// timer cannot resolve used to reach the user as a third-party
    /// "We believe this is a bug" chain with no verdict at all, and the
    /// same error text is what decides the advice the report now leads with.
    Unreachable {
        kind: Option<crate::remote_err::RemoteErrorKind>,
        error: String,
    },
    /// The destination was read but not to completion; its absences are
    /// unproven and therefore block, exactly like unreachable.
    PartialRead { detail: String },
    /// The destination is readable but holds no such session.
    SessionNotHeld,
    /// The destination holds the session but with a different digest triple.
    TripleMismatch,
    /// The mirror leg (ADR-060 D6(ii) / 47 §5.3): the session is proven on
    /// every must-prove destination, but the machine's configured-and-on
    /// mirror of the mirroring destination has not reached the proof's
    /// snapshot — the copy is this machine's offline fallback, so the stage
    /// body stays until the mirror has durably taken it over. The word and
    /// sentence this kind prints are [`crate::mirror::HELD_BACK_KIND`] and
    /// [`crate::mirror::HELD_BACK_SENTENCE`], the one spelling D6.3 fixed.
    NotMirrored,
    /// The mirror leg could not be resolved (ADR-062 D4 fail-safe): `[mirror]`
    /// is enabled but `mirror_of` is not a declared destination, or it is
    /// declared but degraded and so not consulted this run. No snapshot can
    /// be designated for the mirror, so the leg reads "not covered" and every
    /// candidate is held; nothing is deleted. `detail` is the clear reason.
    MirrorUnresolved { detail: String },
}

/// What the caller states about this machine's mirror, for the mirror leg
/// of the proof (ADR-060 D6(ii) / 47 §5.3). Built by the CLI from the
/// config and the state dir — never loaded inside this module, so a test
/// can state any mirror record the fixtures write.
///
/// `None` is the no-mirror machine: no section, or `[mirror] enabled =
/// false` — the reclaim then has no mirror precondition, exactly as it
/// ran before LM-2. `Some` binds only when the consult set actually holds
/// `mirror_of` as a must-prove, successfully consulted destination;
/// a mirror pointed at a degraded destination is not a proof input.
#[derive(Debug, Clone)]
pub struct MirrorHoldback {
    /// The declared destination this machine mirrors (`[mirror] mirror_of`).
    pub mirror_of: String,
    /// The copy's directory under the data root. Coverage is a claim about
    /// bytes on disk, so a record no directory backs ([`Path::is_dir`] is
    /// false — deleted, or a stale record from a copy that is gone) vouches
    /// for nothing and the leg holds everything back.
    pub mirror_root: std::path::PathBuf,
    /// The mirror's durable completed-round record, read by the caller.
    pub state: crate::mirrorstate::MirrorStateRead,
}

/// One session whose body was deleted by `--apply`.
#[derive(Debug, Clone)]
pub struct Reclaimed {
    pub machine: String,
    pub session_id: String,
    pub shard_count: usize,
    pub bytes: u64,
}

/// One whole-content opencode session the pre-pass reclaimed without
/// synthesizing an increment map for. The reason is structural and the
/// same for every entry: the staged body is not the snapshot-records
/// family, but a byte-verbatim capture (a W213 `inbox@*` bundle stored
/// under an `opencode.*` id), and such a body has no records to map —
/// demanding one would abort every reclaim on a session that can never
/// grow a map. The session is reclaimed like any other candidate.
#[derive(Debug, Clone)]
pub struct MapOmitted {
    pub machine: String,
    pub session_id: String,
}

/// Full result of a proof (and optional reclaim).
#[derive(Debug, Default)]
pub struct ReclaimReport {
    /// Destination names consulted, in the order given.
    pub destinations: Vec<String>,
    /// D7's per-destination rows — every declared destination's derived
    /// health and proof role, in the order given. Degraded destinations
    /// appear with their role even though they produced no `Blocked` row:
    /// a state the user must see may not fold into silence.
    pub destination_states: Vec<DestinationProofState>,
    /// Every session with a body in the stage, with its expected triple.
    pub candidates: Vec<Candidate>,
    /// Sessions that have a stored summary but no body (already reclaimed).
    pub already_reclaimed: usize,
    /// The empty-proof-set refusal (ADR-060 D7): every declared destination
    /// was degraded, so no destination could be consulted and the ≥1
    /// guard deleted nothing. Its own blocked shape — `blocked()` reports
    /// it, the caller prints D7's prose, the refusal exit code stays.
    pub no_healthy_prover: bool,
    /// Non-empty means the reclaim is refused and nothing was deleted.
    pub blocked: Vec<Blocked>,
    /// Only populated when `apply` ran with an empty `blocked`.
    pub reclaimed: Vec<Reclaimed>,
    /// Whole-content opencode sessions the apply run reclaimed without an
    /// increment map: each entry is the exemption's record and its
    /// reason ([`MapOmitted`]), so the run never silently decides a session
    /// owes no map. Empty on dry runs and whenever every opencode
    /// candidate either has or gets a map.
    pub map_omitted: Vec<MapOmitted>,
    /// Total body bytes across candidates.
    pub candidate_bytes: u64,
    /// Sessions left for next time by the candidate cut-off
    /// ([`ReclaimOptions::sealed_before`]): not proven, not deleted.
    pub recent_sessions: usize,
    /// Body bytes of those sessions.
    pub recent_bytes: u64,
    /// The proof passed and [`ReclaimOptions::before_delete`] refused, so
    /// nothing was written and nothing was deleted.
    pub deferred: bool,
}

/// What narrows a reclaim beyond the proof. The default narrows nothing.
/// Neither cut-off field can add a session: they only exclude.
#[derive(Default)]
pub struct ReclaimOptions<'a> {
    /// The clock. When set, a session with a shard whose modification time is
    /// missing or later than this is left out.
    pub now: Option<SystemTime>,
    /// A session is a candidate only when every shard was modified before this
    /// ([`sealed_before`]). Read only when `now` is set.
    pub sealed_before: Option<SystemTime>,
    /// Asked once, on an apply run whose proof passed, before the first write
    /// to the stage. `false` leaves the stage as it is.
    pub before_delete: Option<&'a mut dyn FnMut() -> bool>,
}

/// The start of the last successful push of every destination this run has to
/// prove against (ADR-067 D3): the earliest of them. A destination with no
/// readable push record does not move it; the proof still has to pass there.
pub fn sealed_before(destinations: &[NamedStore], pushes: &PushStateRead) -> Option<SystemTime> {
    let PushStateRead::Present(state) = pushes else {
        return None;
    };
    destinations
        .iter()
        .filter(|dest| !dest.health.is_degraded())
        .filter_map(|dest| state.pushes.get(&dest.name))
        .map(|record| UNIX_EPOCH + Duration::from_secs(record.effective_started_at()))
        .min()
}

/// Whether the cut-off leaves a session for next time.
fn left_for_next_time(
    stage: &Path,
    machine: &str,
    session_id: &str,
    surveyed: &BTreeSet<u64>,
    now: SystemTime,
    sealed_before: Option<SystemTime>,
) -> bool {
    let dir = store::session_shard_dir(stage, machine, session_id);
    let Ok(entries) = store::sealed_shard_entries(&dir) else {
        return true;
    };
    let mut seen = 0_usize;
    for (_, path) in entries.iter().filter(|(seq, _)| surveyed.contains(seq)) {
        let Ok(modified) = fs::metadata(path).and_then(|meta| meta.modified()) else {
            return true;
        };
        if modified > now || sealed_before.is_some_and(|before| modified >= before) {
            return true;
        }
        seen += 1;
    }
    seen < surveyed.len()
}

impl ReclaimReport {
    /// Whether the reclaim is refused (a proof failed on some destination,
    /// or no destination could prove at all — the empty healthy set).
    pub fn blocked(&self) -> bool {
        !self.blocked.is_empty() || self.no_healthy_prover
    }
}

/// The machine-readable word for one block kind, as `cmd_reclaim_stage`
/// prints it and [`crate::reclaimstate`] persists it (W1012 / SG-1): the
/// printed line and the stored record name the same failure the same way,
/// so a weekly streak computed from the file never disagrees with the log
/// the user can read.
pub fn block_kind_word(kind: &BlockedKind) -> &'static str {
    match kind {
        BlockedKind::Unreachable { .. } => "unreachable",
        BlockedKind::PartialRead { .. } => "partial-read",
        BlockedKind::SessionNotHeld => "not-held",
        BlockedKind::TripleMismatch => "triple-mismatch",
        // D6.3's fixed `--json` spelling, shared with every surface that
        // repeats it, so the report word never becomes a second vocabulary.
        BlockedKind::NotMirrored => crate::mirror::HELD_BACK_KIND,
        BlockedKind::MirrorUnresolved { .. } => crate::mirror::UNRESOLVED_KIND,
    }
}

/// The blocked list in the durable record's shape (SG-1 C1④): per
/// destination, the block's word plus the classifier's slug when the
/// failure produced one — counts only, never error text bodies.
pub fn blocks_as_state(blocks: &[Blocked]) -> Vec<crate::reclaimstate::ReclaimBlock> {
    blocks
        .iter()
        .map(|block| crate::reclaimstate::ReclaimBlock {
            destination: block.destination.clone(),
            kind: block_kind_word(&block.kind).to_string(),
            error_kind: match &block.kind {
                BlockedKind::Unreachable { kind, .. } => kind.map(|k| k.slug().to_string()),
                _ => None,
            },
            sessions: block.sessions,
            bytes: block.bytes,
        })
        .collect()
}

/// Reclaim the stage body, proving every session against every **healthy**
/// destination first (ADR-060 D1/D3), then past the mirror leg
/// (ADR-060 D6(ii) / 47 §5.3): with a configured-and-on mirror of a
/// consulted destination, only sessions whose proof's snapshot the
/// mirror's completed-round record holds closure-complete are reclaimable
/// — the rest are held back per session as `not-mirrored`. Degraded
/// destinations are listed on every run but not consulted; the ≥1 guard
/// refuses the whole run when no destination is left to prove.
///
/// Returns `Ok(report)` even when the reclaim is refused: the refusal lives in
/// [`ReclaimReport::blocked`], and the caller decides the exit code from it.
pub fn reclaim_stage(
    stage: &Path,
    destinations: &[NamedStore],
    apply: bool,
    mirror: Option<&MirrorHoldback>,
) -> anyhow::Result<ReclaimReport> {
    reclaim_stage_with(
        stage,
        destinations,
        apply,
        mirror,
        ReclaimOptions::default(),
    )
}

/// [`reclaim_stage`] narrowed by [`ReclaimOptions`].
pub fn reclaim_stage_with(
    stage: &Path,
    destinations: &[NamedStore],
    apply: bool,
    mirror: Option<&MirrorHoldback>,
    options: ReclaimOptions<'_>,
) -> anyhow::Result<ReclaimReport> {
    let mut report = ReclaimReport {
        destinations: destinations.iter().map(|d| d.name.clone()).collect(),
        ..Default::default()
    };

    // Candidates: every session with a body in the stage. A session directory
    // that holds only `shard-seq` (already reclaimed) has no body and is not a
    // candidate. The survey runs before any destination is consulted, and
    // remembers — beside each candidate — the sealed-shard sequence numbers it
    // enumerated, the exact set the proof's digest triple is computed over
    // (W1062): the delete below may remove a shard only from this set, so a
    // shard a concurrent pass seals later is provably outside the deletion.
    let mut proven_seqs: BTreeMap<(String, String), BTreeSet<u64>> = BTreeMap::new();
    let mut recent: BTreeSet<(String, String)> = BTreeSet::new();
    for surveyed in crate::verify::expected_manifest_surveyed(stage)? {
        let exp = surveyed.expectation;
        if exp.shard_count == 0 {
            continue;
        }
        if let Some(now) = options.now {
            if left_for_next_time(
                stage,
                &exp.machine,
                &exp.session_id,
                &surveyed.shard_sequences,
                now,
                options.sealed_before,
            ) {
                report.recent_sessions += 1;
                report.recent_bytes = report.recent_bytes.saturating_add(exp.concat_bytes);
                recent.insert((exp.machine, exp.session_id));
                continue;
            }
        }
        report.candidate_bytes = report.candidate_bytes.saturating_add(exp.concat_bytes);
        proven_seqs.insert(
            (exp.machine.clone(), exp.session_id.clone()),
            surveyed.shard_sequences,
        );
        report.candidates.push(Candidate {
            machine: exp.machine,
            session_id: exp.session_id,
            shard_count: exp.shard_count,
            concat_bytes: exp.concat_bytes,
            sha256: exp.sha256,
        });
    }

    // Sessions with a stored summary but no body were reclaimed by an earlier
    // run; informational, and it must never make a missing baseline look like
    // zero sessions.
    if let Ok(stored) = manifest::stored_manifest_rows(stage) {
        let body_keys: BTreeSet<(String, String)> = report
            .candidates
            .iter()
            .map(|c| (c.machine.clone(), c.session_id.clone()))
            .collect();
        report.already_reclaimed = stored
            .rows
            .iter()
            .filter(|r| {
                let key = (r.machine.clone(), r.session_id.clone());
                !body_keys.contains(&key) && !recent.contains(&key)
            })
            .count();
    }

    if report.candidates.is_empty() {
        // The no-candidate run is a genuine no-op (nothing at stake, nothing
        // held back), and D7's per-destination rows still record what the
        // run's classification saw — the snapshot below is filled here too,
        // because the phases that follow are the ones with something to do.
        report.destination_states = destinations
            .iter()
            .map(|dest| DestinationProofState {
                name: dest.name.clone(),
                health: dest.health.clone(),
                role: dest.health.proof_role_word(),
            })
            .collect();
        return Ok(report);
    }

    // Defensive: the CLI always hands at least one destination, but an empty
    // set would make the proof vacuous (everything "proven" against nothing).
    if destinations.is_empty() {
        report.blocked.push(Blocked {
            destination: "<none>".to_string(),
            kind: BlockedKind::Unreachable {
                kind: None,
                error: "no destination declared; nothing can be proven against an empty set"
                    .to_string(),
            },
            sessions: report.candidates.len(),
            bytes: report.candidate_bytes,
        });
        return Ok(report);
    }

    // Phase 0 (ADR-060 D1/D2/D3/D7): partition the declared set by the
    // health the caller classified. Degraded destinations (`lagging` /
    // `never-pushed`) are not consulted — D3's own words — but are listed
    // on every run through `destination_states`, so their state is a
    // report row rather than a swallowed row. `unknown` stays in the
    // must-prove set: an unreadable push record is fail-safe, never
    // permission to skip a destination.
    report.destination_states = destinations
        .iter()
        .map(|dest| DestinationProofState {
            name: dest.name.clone(),
            health: dest.health.clone(),
            role: dest.health.proof_role_word(),
        })
        .collect();
    let must_prove: Vec<&NamedStore> = destinations
        .iter()
        .filter(|dest| !dest.health.is_degraded())
        .collect();

    // D7's empty-proof-set refusal, the ≥1 guard's own blocked shape: with
    // no destination able to prove, nothing can be proven at all — never
    // 0-with-success, never silence, and the exit code stays the refusal
    // code for it. The destination rows above are what name the degraded
    // set; `blocked` stays empty so the per-destination arms keep meaning
    // "this destination answered and failed".
    if must_prove.is_empty() {
        report.no_healthy_prover = true;
        return Ok(report);
    }

    // Phase 1 — consult every must-prove destination, keeping each answer's
    // per-session digest map and the machine → newest-snapshot map the
    // mirror leg needs beside it. One unconsultable destination in the
    // must-prove set blocks the whole reclaim: nothing at all can be proven
    // against it (an unconsultable destination is *unproven*, never "does
    // not have it" nor "has it").
    type Consulted<'a> = (&'a NamedStore, HeldSessions, ProofSnapshots);
    let mut ready: Vec<Consulted> = Vec::new();
    let wanted: BTreeSet<(String, String)> = report
        .candidates
        .iter()
        .map(|c| (c.machine.clone(), c.session_id.clone()))
        .collect();
    for dest in must_prove {
        let mk = match store::load_key_file(&dest.cfg) {
            Ok(mk) => mk,
            Err(e) => {
                let error = format!("cannot read masterkey: {e:#}");
                report.blocked.push(Blocked {
                    destination: dest.name.clone(),
                    kind: BlockedKind::Unreachable {
                        kind: crate::remote_err::classify_error_str(&error),
                        error,
                    },
                    sessions: report.candidates.len(),
                    bytes: report.candidate_bytes,
                });
                continue;
            }
        };
        match consult_destination(dest, &mk, &wanted) {
            DestinationRead::Ready(map, snapshots) => ready.push((dest, map, snapshots)),
            DestinationRead::Unreachable { kind, error } => report.blocked.push(Blocked {
                destination: dest.name.clone(),
                kind: BlockedKind::Unreachable { kind, error },
                sessions: report.candidates.len(),
                bytes: report.candidate_bytes,
            }),
            DestinationRead::PartialRead(detail) => report.blocked.push(Blocked {
                destination: dest.name.clone(),
                kind: BlockedKind::PartialRead { detail },
                sessions: report.candidates.len(),
                bytes: report.candidate_bytes,
            }),
        }
    }
    if report.blocked() {
        return Ok(report);
    }

    // Phase 2 — per-session proof across every must-prove destination. A
    // session that any of them fails to hold is held back (exactly that
    // session and its bytes, in the report), and one held-back session
    // blocks the whole reclaim: nothing is deleted while any healthy
    // destination's answer stands against it — the blocked ⇒ delete-nothing
    // / exit-1 contract, narrowed to the must-prove set, intact for it
    // (ADR-060's Invalidates).
    let mut held: BTreeMap<&str, (usize, u64, BlockedKind)> = BTreeMap::new();
    for cand in &report.candidates {
        let key = (cand.machine.clone(), cand.session_id.clone());
        for (dest, map, _) in &ready {
            match map.get(&key) {
                None => {
                    let entry =
                        held.entry(&dest.name)
                            .or_insert((0, 0, BlockedKind::SessionNotHeld));
                    entry.0 += 1;
                    entry.1 += cand.concat_bytes;
                }
                Some((obs, sequences))
                    if obs.shard_count != cand.shard_count
                        || obs.concat_bytes != cand.concat_bytes
                        || obs.sha256 != cand.sha256
                        || !same_sequences(sequences, proven_seqs.get(&key)) =>
                {
                    let entry =
                        held.entry(&dest.name)
                            .or_insert((0, 0, BlockedKind::TripleMismatch));
                    entry.0 += 1;
                    entry.1 += cand.concat_bytes;
                }
                Some(_) => {}
            }
        }
    }
    if !held.is_empty() {
        for (name, (sessions, bytes, kind)) in held {
            report.blocked.push(Blocked {
                destination: name.to_string(),
                kind,
                sessions,
                bytes,
            });
        }
        return Ok(report);
    }

    // Phase 2½ — the mirror leg (ADR-060 D6(ii) / 47 §5.3). Every candidate
    // is proven on every must-prove destination; a machine whose
    // configured-and-on mirror copies a consulted destination may still
    // not delete a body until the copy's durable completed-round record
    // holds that proof's snapshot closure-complete. Binding follows the
    // consult set, not the config alone: the holdback applies only when
    // `mirror_of` was a must-prove destination this run actually consulted
    // — a mirror of a degraded destination binds nothing (D3's rule: a
    // degraded destination may not hold the whole machine's reclaim
    // hostage; its protection is the alarm layer and the union backfill).
    // A held-back session is blocked per session as `not-mirrored`
    // ([`crate::mirror::HELD_BACK_KIND`]), the same word the row and
    // `--json` spell.
    //
    // Fail closed (ADR-062 D4, last bullet: a mirror source outside the
    // healthy set designates no snapshot, so the leg is "not covered" and
    // the reclaim holds back and alarms — "the safe direction"): with the
    // mirror enabled, a `mirror_of` that is not a consulted must-prove
    // destination (undeclared, or degraded) holds EVERY candidate. With
    // `mirror == None` (no section / switch off) none of this runs.
    if let Some(holdback) = mirror {
        if !ready
            .iter()
            .any(|(dest, _, _)| dest.name == holdback.mirror_of)
        {
            let detail = match destinations.iter().find(|d| d.name == holdback.mirror_of) {
                None if holdback.mirror_of.is_empty() => {
                    "`[mirror] mirror_of` is empty while the mirror is enabled".to_string()
                }
                None => format!(
                    "`[mirror] mirror_of` names \"{}\", which is not a declared destination",
                    holdback.mirror_of
                ),
                Some(dest) => format!(
                    "`[mirror] mirror_of` names \"{}\", which is {} and was not consulted \
                     this run",
                    holdback.mirror_of,
                    dest.health.proof_role_word()
                ),
            };
            if !report.candidates.is_empty() {
                report.blocked.push(Blocked {
                    destination: holdback.mirror_of.clone(),
                    kind: BlockedKind::MirrorUnresolved { detail },
                    sessions: report.candidates.len(),
                    bytes: report.candidate_bytes,
                });
            }
        }
    }
    if let Some((holdback, mirroring, snapshots)) = mirror.and_then(|holdback| {
        ready
            .iter()
            .find(|(dest, _, _)| dest.name == holdback.mirror_of)
            .map(|(dest, _, snaps)| (holdback, dest, snaps))
    }) {
        // A record no directory backs vouches for nothing: coverage is a
        // claim about bytes on this machine's disk, so a deleted (or never
        // filled) copy holds everything back, whatever the record says.
        let copy_on_disk = holdback.mirror_root.is_dir();
        let mut held_sessions = 0_usize;
        let mut held_bytes = 0_u64;
        for cand in &report.candidates {
            let covered = copy_on_disk
                && snapshots
                    .get(&(cand.machine.clone(), cand.session_id.clone()))
                    .is_some_and(|snapshot_id| {
                        crate::mirrorstate::snapshot_covered(
                            &holdback.state,
                            &holdback.mirror_of,
                            snapshot_id,
                        )
                    });
            if !covered {
                held_sessions += 1;
                held_bytes = held_bytes.saturating_add(cand.concat_bytes);
            }
        }
        if held_sessions > 0 {
            report.blocked.push(Blocked {
                destination: mirroring.name.clone(),
                kind: BlockedKind::NotMirrored,
                sessions: held_sessions,
                bytes: held_bytes,
            });
        }
    }
    if report.blocked() {
        return Ok(report);
    }

    // Phase 3 — every candidate proven on every destination. Apply deletes;
    // dry-run only reports.
    if !apply {
        return Ok(report);
    }
    if let Some(before_delete) = options.before_delete {
        if !before_delete() {
            report.deferred = true;
            return Ok(report);
        }
    }

    // Pre-synthesize and persist any missing opencode meta increment maps
    // BEFORE deleting any bodies ("collect first"), so an unreadable,
    // unfoldable or unpersistable map errors out and aborts before a single
    // body is deleted. The requirement is gated on the body family that
    // owes a map: snapshot-record bodies fold into their increment map,
    // while a whole-content body — a W213 `inbox@*` capture bundle sealed
    // byte-verbatim under an `opencode.*` id — has no records to map, and
    // demanding one would permanently abort every reclaim of the stage,
    // siblings included. So when the fold of a map-less candidate fails,
    // the pre-pass classifies the body: the whole-content family is
    // exempted with a recorded reason ([`MapOmitted`]) and the reclaim
    // proceeds, while a snapshot-records body — or a body whose family
    // cannot even be established, which may not claim the exemption the
    // way an unknown may not read as empty — still aborts before any
    // deletion.
    for cand in &report.candidates {
        if !crate::opencode_records::harness_is_opencode(&cand.session_id) {
            continue;
        }
        let meta_path =
            crate::collect::opencode_record_map_meta_path(stage, &cand.machine, &cand.session_id)?;
        if meta_path.exists() {
            continue;
        }
        let records = match crate::collect::fold_opencode_staged_map(
            stage,
            &cand.machine,
            &cand.session_id,
        ) {
            Ok(Some(records)) => records,
            Ok(None) => {
                // Unreachable for a candidate this run surveyed: every
                // candidate has ≥1 sealed shard, because candidates are
                // the same `sealed_shard_entries` scan `expected_manifest`
                // counts. Reaching this arm means the body vanished between
                // the survey and this pre-pass — a concurrent reclaim or
                // delete touched the stage mid-run — and this report's
                // candidate list no longer describes the stage, so the
                // safe direction is to abort before deleting anything.
                anyhow::bail!(
                    "staged session {} has no sealed shards to fold",
                    cand.session_id
                );
            }
            Err(e) => match staged_body_family(stage, &cand.machine, &cand.session_id) {
                Some(crate::opencode_records::BodyFamily::Other) => {
                    report.map_omitted.push(MapOmitted {
                        machine: cand.machine.clone(),
                        session_id: cand.session_id.clone(),
                    });
                    continue;
                }
                _ => {
                    return Err(e).with_context(|| {
                        format!(
                            "fold staged increment map for {} before reclaim",
                            cand.session_id
                        )
                    });
                }
            },
        };
        crate::collect::save_opencode_record_map(&meta_path, &cand.session_id, &records)
            .with_context(|| {
                format!(
                    "persist synthesized increment map for {} before reclaim",
                    cand.session_id
                )
            })?;
    }

    // The summary must land before the body goes: refresh each machine's
    // manifest from the current body (preserving rows of already-reclaimed
    // sessions), then delete session by session.
    let mut machines: BTreeMap<&str, Vec<&Candidate>> = BTreeMap::new();
    for cand in &report.candidates {
        machines
            .entry(cand.machine.as_str())
            .or_default()
            .push(cand);
    }
    for (machine, cands) in &machines {
        let mut fresh = manifest::generate_manifest(stage, machine)
            .with_context(|| format!("generate manifest for machine {machine}"))?;
        // A session left for next time keeps the row it has.
        fresh.retain(|row| !recent.contains(&(machine.to_string(), row.session_id.clone())));
        refresh_manifest(stage, machine, &fresh)?;
        for cand in cands {
            #[cfg(test)]
            tests_support::before_session_delete(machine, &cand.session_id);
            let key = (cand.machine.clone(), cand.session_id.clone());
            let Some(proven) = proven_seqs.get(&key) else {
                // Unreachable by construction — candidates and their proof
                // sets come from one survey — but an absent entry is never
                // read as "nothing may be deleted" or "everything may": the
                // whole run stops with nothing deleted.
                anyhow::bail!(
                    "surveyed shard set is missing for session `{}` on machine `{}`",
                    cand.session_id,
                    cand.machine
                );
            };
            let removed = reclaim_session_body(stage, &cand.machine, &cand.session_id, proven)
                .with_context(|| {
                    format!(
                        "reclaim session `{}` on machine `{}`",
                        cand.session_id, cand.machine
                    )
                })?;
            report.reclaimed.push(Reclaimed {
                machine: cand.machine.clone(),
                session_id: cand.session_id.clone(),
                shard_count: removed,
                bytes: cand.concat_bytes,
            });
        }
    }

    Ok(report)
}

/// One reclaim of one stage under its locks, with its record (ADR-067 D4, D5).
pub struct LockedRequest<'a> {
    pub stage: &'a Path,
    pub destinations: &'a [NamedStore],
    pub apply: bool,
    pub mirror: Option<&'a MirrorHoldback>,
    pub state_dir: &'a Path,
    /// [`crate::stagepolicy::legacy_owner`].
    pub legacy_owner: Option<&'a str>,
    pub sealed_before: Option<SystemTime>,
    /// How long the delete phase waits for the stage lock.
    pub timing: LockTiming,
    /// Asked again once the reclaim lock is held; `false` ends the run.
    pub still_due: Option<&'a dyn Fn(&StageRecordRead) -> bool>,
    /// The time the record is dated with; the clock's when `None`.
    pub now_unix: Option<u64>,
}

/// Why a locked reclaim never began. Nothing was read and nothing deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotStarted {
    /// Another reclaim of this stage holds the reclaim lock.
    Busy,
    /// `still_due` said no.
    NotDue,
    /// The stage could not be identified, a lock could not be taken, or the
    /// attempt could not be recorded.
    Cannot(String),
}

/// A locked reclaim that ran.
#[derive(Debug)]
pub struct LockedRun {
    pub report: anyhow::Result<ReclaimReport>,
    pub outcome: StageOutcome,
    /// Why a proven run deleted nothing (`deferred`, or a lock problem).
    pub not_deleted: Option<String>,
    /// The attempt's result could not be written.
    pub record_warning: Option<String>,
    /// Held until this is dropped, so the caller can finish under it.
    pub reclaim_lock: Option<ReclaimLock>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        // reason: a clock before the epoch dates the attempt 1970, which
        // makes nothing due and nothing fresh.
        .unwrap_or(0)
}

/// Reclaim under the reclaim lock: mark the attempt, prove, take the stage
/// lock exclusively, note the destinations left out, delete, record.
///
/// A dry run takes no lock and records nothing. A stage that does not exist has
/// nothing to lock or record, and nothing is deleted from it. The caller must
/// not hold the shared stage lock.
pub fn reclaim_stage_locked(request: LockedRequest<'_>) -> Result<LockedRun, NotStarted> {
    let LockedRequest {
        stage,
        destinations,
        apply,
        mirror,
        state_dir,
        legacy_owner,
        sealed_before,
        timing,
        still_due,
        now_unix,
    } = request;
    let clock = || now_unix.unwrap_or_else(unix_now);
    let id = if apply {
        match crate::stagepolicy::stage_id(stage) {
            Ok(id) => Some(id),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(NotStarted::Cannot(format!(
                    "the stage could not be identified: {e}"
                )))
            }
        }
    } else {
        None
    };
    let mut reclaim_lock = None;
    if let Some(id) = id.as_deref() {
        reclaim_lock = match stagelock::try_reclaim_lock(state_dir, id) {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => return Err(NotStarted::Busy),
            Err(e) => {
                return Err(NotStarted::Cannot(format!(
                    "the reclaim lock could not be taken: {e}"
                )))
            }
        };
        if let Some(still_due) = still_due {
            let record = crate::reclaimstate::load_stage(state_dir, id, legacy_owner);
            if !still_due(&record) {
                return Err(NotStarted::NotDue);
            }
        }
        crate::reclaimstate::mark_started(state_dir, id, legacy_owner, apply, clock())
            .map_err(|e| NotStarted::Cannot(format!("the attempt could not be recorded: {e:#}")))?;
    }
    #[cfg(test)]
    tests_support::after_mark();

    let skipped: Vec<String> = destinations
        .iter()
        .filter(|dest| dest.health.is_degraded())
        .map(|dest| dest.name.clone())
        .collect();
    let mut stage_lock = None;
    let mut not_deleted = None;
    let mut deferred = false;
    let mut before_delete = || {
        let Some(id) = id.as_deref() else {
            not_deleted = Some("the stage does not exist".to_string());
            return false;
        };
        match stagelock::lock_stage_exclusive_with(state_dir, id, timing) {
            Ok(Some(lock)) => stage_lock = Some(lock),
            Ok(None) => {
                deferred = true;
                not_deleted = Some("the stage is in use by another command".to_string());
                return false;
            }
            Err(e) => {
                not_deleted = Some(format!("the stage lock could not be taken: {e}"));
                return false;
            }
        }
        // Before the first delete, so a reclaim killed half-way still owes them.
        match crate::reclaimstate::record_skipped(state_dir, id, legacy_owner, &skipped) {
            Ok(()) => true,
            Err(e) => {
                not_deleted = Some(format!(
                    "the destinations left out of this reclaim could not be recorded: {e:#}"
                ));
                false
            }
        }
    };
    let proof_started = std::time::Instant::now();
    let report = reclaim_stage_with(
        stage,
        destinations,
        apply,
        mirror,
        ReclaimOptions {
            now: Some(SystemTime::now()),
            sealed_before,
            before_delete: Some(&mut before_delete),
        },
    );
    drop(stage_lock);

    let outcome = match &report {
        Err(_) => StageOutcome::Refused,
        Ok(report) if report.blocked() => StageOutcome::Blocked,
        Ok(report) if report.deferred && deferred => StageOutcome::Deferred,
        Ok(report) if report.deferred => StageOutcome::Refused,
        Ok(_) => StageOutcome::Ok,
    };
    let mut record_warning = None;
    if let Some(id) = id.as_deref() {
        let survey = report.as_ref().ok();
        let result = StageResult {
            apply,
            finished_at_unix: clock(),
            duration_ms: u64::try_from(proof_started.elapsed().as_millis()).ok(),
            outcome,
            blocked: survey.map_or_else(Vec::new, |r| blocks_as_state(&r.blocked)),
            destination_health: Some(destination_states_as_state(destinations)),
            candidates: survey.map(|r| r.candidates.len()),
            candidate_bytes: survey.map(|r| r.candidate_bytes),
        };
        if let Err(e) = crate::reclaimstate::record_finished(state_dir, id, legacy_owner, &result) {
            record_warning = Some(format!("{e:#}"));
        }
    }
    Ok(LockedRun {
        report,
        outcome,
        not_deleted,
        record_warning,
        reclaim_lock,
    })
}

/// The body family of one staged opencode session, read the way the fold
/// reads it (global sequence order), so the exemption in the map pre-pass
/// decides on the same bytes a fold saw. `None` means the family could not
/// be established — the shard entries cannot be listed, or a shard body
/// cannot be read — and must never be read as "whole-content": an unknown
/// family may not claim the exemption, exactly the way an unknown may not
/// be recorded as empty.
fn staged_body_family(
    stage: &Path,
    machine: &str,
    session_id: &str,
) -> Option<crate::opencode_records::BodyFamily> {
    let dir = store::session_shard_dir(stage, machine, session_id);
    let mut shards = store::sealed_shard_entries(&dir).ok()?;
    shards.sort_by_key(|(sequence, _)| *sequence);
    let mut bodies = Vec::with_capacity(shards.len());
    for (_, shard_path) in &shards {
        bodies.push(fs::read(shard_path).ok()?);
    }
    Some(crate::opencode_records::classify_session_body(&bodies))
}

/// Per session, what a destination holds: the digest triple and the shard
/// sequence numbers (`None` for a file name that carries none).
type HeldSessions = BTreeMap<(String, String), (Candidate, BTreeSet<Option<u64>>)>;

/// Whether the archive's shards carry exactly the sequence numbers the stage's
/// survey enumerated (ADR-067 D3).
fn same_sequences(archived: &BTreeSet<Option<u64>>, staged: Option<&BTreeSet<u64>>) -> bool {
    staged.is_some_and(|staged| {
        archived.len() == staged.len() && staged.iter().all(|seq| archived.contains(&Some(*seq)))
    })
}

/// Per session, the snapshot its proof was read from.
type ProofSnapshots = BTreeMap<(String, String), String>;

/// How a destination answered the consult. The unreachable arm carries the
/// classifier's verdict ([`crate::remote_err::RemoteErrorKind`]) beside the
/// raw chain, so the report can say which failure it was while the original
/// text stays whole (SG-1 C3).
enum DestinationRead {
    /// The per-session digest map, plus each session's snapshot id —
    /// the snapshot the proof came from, which is what the mirror leg must
    /// find coverage for (ADR-060 D6(ii): the proof's snapshot, named by the
    /// destination's own answer, never by a local cursor).
    Ready(HeldSessions, ProofSnapshots),
    Unreachable {
        kind: Option<crate::remote_err::RemoteErrorKind>,
        error: String,
    },
    PartialRead(String),
}

/// Ask one destination for the digest triple of the sessions this run would
/// delete. The answer comes from the archive itself
/// ([`BackupStore::read_latest_wanted`], the newest snapshot per host), never
/// from a local cursor. A read that did not finish is a `PartialRead` — its
/// absences prove nothing.
///
/// Note on latest snapshot sufficiency (ADR-021 Decision 1 / Task 6):
/// Reclaim candidates are all present in the stage right now (only sessions with
/// un-reclaimed bodies in the stage are candidates). Therefore, if a candidate
/// has been pushed to a destination, it is guaranteed to be present in that
/// destination's newest snapshot.
fn consult_destination(
    dest: &NamedStore,
    mk: &MasterKey,
    wanted: &BTreeSet<(String, String)>,
) -> DestinationRead {
    let store = BackupStore::for_metadata_query(dest.cfg.clone());
    let report = match store.read_latest_wanted(mk, wanted, &dest.name) {
        Ok(r) => r,
        Err(e) => {
            let error = format!("{e:#}");
            return DestinationRead::Unreachable {
                kind: crate::remote_err::classify_error_str(&error),
                error,
            };
        }
    };
    if !report.warnings.is_empty() {
        return DestinationRead::PartialRead(report.warnings.join("; "));
    }
    let mut map = BTreeMap::new();
    let mut snapshots = BTreeMap::new();
    for session in report.sessions {
        let key = (session.machine.clone(), session.session_id.clone());
        // The proof's snapshot for this session: the one its bytes were read
        // out of, which is what the mirror leg must find covered.
        snapshots.insert(key.clone(), session.snapshot_id);
        map.insert(
            key,
            (
                Candidate {
                    machine: session.machine,
                    session_id: session.session_id,
                    shard_count: session.shard_count,
                    concat_bytes: session.concat_bytes,
                    sha256: session.sha256,
                },
                session.shard_sequences.into_iter().collect(),
            ),
        );
    }
    DestinationRead::Ready(map, snapshots)
}

/// Merge freshly derived summaries into one machine's manifest file. Rows for
/// sessions whose body is still present replace (or add) the stored row; rows
/// for already-reclaimed sessions (no body, so `shard_count == 0` in the fresh
/// derivation) are skipped so their stored baseline survives. A fresh row
/// that carries no captured start time never erases the stored row's
/// (ADR-054 D4): a session whose stage-side fact file went missing regenerates
/// from the *stored* fact, and an absent fact stays absent — unknown, never
/// zero, never a file time.
fn refresh_manifest(
    stage: &Path,
    machine: &str,
    fresh: &[manifest::SessionManifest],
) -> anyhow::Result<()> {
    let mut merged: BTreeMap<String, manifest::SessionManifest> = BTreeMap::new();
    if let manifest::ManifestFileState::Loaded(rows) = manifest::read_manifest(stage, machine)? {
        for row in rows {
            merged.insert(row.session_id.clone(), row);
        }
    }
    for row in fresh {
        if row.shard_count > 0 {
            let mut row = row.clone();
            if row.captured_start.is_none() {
                if let Some(stored) = merged.get(&row.session_id) {
                    row.captured_start = stored.captured_start.clone();
                }
            }
            merged.insert(row.session_id.clone(), row);
        }
    }
    let rows: Vec<manifest::SessionManifest> = merged.into_values().collect();
    manifest::write_manifest(stage, machine, &rows)
}

/// Delete one session's *proven* sealed shard body, leaving the session
/// directory and its persistent `shard-seq` counter in place so the next
/// sequence number never falls back onto archived shard names (W1062).
///
/// `proven` is the set of sealed-shard sequence numbers the proof's digest
/// triple was computed over — the enumeration the survey made before any
/// destination was consulted. Only those sequences are removed: a shard
/// sealed after the survey — a concurrent collect pass writing an unpushed
/// increment while this reclaim runs — is not in the set, was never proven,
/// and survives, to be pushed by a later pass and proved and reclaimed by a
/// later run. The set is not a filter on freshness; it is the deletion's
/// whole authority: a file not enumerated when the proof was made does not
/// leave the stage in this call, whatever its sequence is.
///
/// The body-tier sidecars (ADR-054 D5/D9) leave with the body only when no
/// sealed shard survives: with a surviving shard the session still holds a
/// body, so the `extra-*` raw sidecars sealed beside it — including any
/// sealed after the survey — and the `shard-facts` digest record stay too,
/// and leave with whatever the run that proves the survivor deletes.
///
/// Idempotent: a sequence in the set whose file is already gone removes
/// nothing, and a session whose body is gone as a whole is a no-op. Returns
/// how many shard files this call removed.
pub fn reclaim_session_body(
    stage: &Path,
    machine: &str,
    session_id: &str,
    proven: &BTreeSet<u64>,
) -> anyhow::Result<usize> {
    let dir = store::session_shard_dir(stage, machine, session_id);
    let entries = store::sealed_shard_entries(&dir)?;
    if session_id.starts_with("codex.") {
        remember_reclaimed_shards(&dir, &entries, proven)?;
    }
    let mut removed = 0_usize;
    let mut survivors = 0_usize;
    for (seq, path) in &entries {
        if !proven.contains(seq) {
            // Sealed after the survey (or outside it another way): never
            // proven, never deleted by the reclaim.
            survivors += 1;
            continue;
        }
        match fs::remove_file(path) {
            Ok(()) => removed += 1,
            // reason: a proven shard that vanished between the survey and
            // this delete was removed by someone else (a concurrent reclaim
            // or repair), which is the idempotent re-run shape — reported
            // as not removed by this call rather than counted.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("remove reclaimed shard {}", path.display()))
            }
        }
    }
    if survivors > 0 {
        // The session still holds an unproven body; its sidecars and its
        // bucket directories belong to that body now and are left alone.
        return Ok(removed);
    }
    // Remove the sealed raw sidecar files too (ADR-054 D5/D9): they are
    // body-tier content — `chat-meta.json`'s `firstPrompt` is a truncated
    // copy of user text — so a reclaimed body must not quietly leave them
    // behind in the stage. The archive already holds every generation, and
    // the metadata this directory must keep (`shard-seq`,
    // `captured-start`) is not prefixed `extra-`.
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(removed),
        Err(e) => return Err(e).with_context(|| format!("read session dir {}", dir.display())),
    };
    for entry in rd {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            match fs::remove_dir(entry.path()) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    // Not empty (or not ours); harmless — the bucket keeps
                    // whatever non-shard files it has.
                }
            }
        } else if store::is_extra_file(&entry.file_name().to_string_lossy()) {
            fs::remove_file(entry.path())
                .with_context(|| format!("remove reclaimed sidecar {}", entry.path().display()))?;
        } else if entry.file_name().to_string_lossy() == crate::shard_facts::FILE_NAME {
            // The per-shard digest record describes the body being deleted;
            // with the body gone it is neither metadata nor retained summary
            // (that is the manifest's job), so it leaves with the shards.
            fs::remove_file(entry.path())
                .with_context(|| format!("remove reclaimed sidecar {}", entry.path().display()))?;
        }
    }
    Ok(removed)
}

/// File in a session directory naming every shard reclaim ever removed there.
pub(crate) const RECLAIMED_SHARDS_FILE: &str = "reclaimed-shards";

/// Record length and digest of the shards about to leave, beside `shard-seq`.
///
/// The retained manifest row describes only the body of the latest reclaim, so
/// after a second one the earlier shards would be unknown. A Codex rollout
/// that exists in several copies can only be appended to by proving a copy
/// continues everything sealed, which needs all of them. Written before any
/// delete: a failure leaves the body where it is.
fn remember_reclaimed_shards(
    dir: &Path,
    entries: &[(u64, PathBuf)],
    proven: &BTreeSet<u64>,
) -> anyhow::Result<()> {
    let mut facts = read_reclaimed_shards(dir)?;
    let mut added = false;
    for (seq, path) in entries.iter().filter(|(seq, _)| proven.contains(seq)) {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("read shard {}", path.display())),
        };
        facts.insert(*seq, crate::shard_facts::fact_for(*seq, &bytes));
        added = true;
    }
    if !added {
        return Ok(());
    }
    let mut body = Vec::new();
    for fact in facts.values() {
        serde_json::to_writer(&mut body, fact)?;
        body.push(b'\n');
    }
    let tmp = dir.join(format!(".{RECLAIMED_SHARDS_FILE}.tmp"));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(&body)?;
    file.sync_all()?;
    fs::rename(&tmp, dir.join(RECLAIMED_SHARDS_FILE))?;
    Ok(())
}

/// The recorded facts by sequence; empty when nothing was recorded. A line
/// that cannot be parsed is an error, never a shorter history.
pub(crate) fn read_reclaimed_shards(
    dir: &Path,
) -> anyhow::Result<BTreeMap<u64, crate::shard_facts::ShardFact>> {
    let path = dir.join(RECLAIMED_SHARDS_FILE);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let mut facts = BTreeMap::new();
    for line in raw.lines() {
        let fact: crate::shard_facts::ShardFact =
            serde_json::from_str(line).with_context(|| format!("parse {}", path.display()))?;
        facts.insert(fact.seq, fact);
    }
    Ok(facts)
}

/// The sequence numbers of every sealed shard currently in a session's
/// directory — the "prove everything present" set for callers that survey
/// and delete synchronously, where no other writer can race them (tests,
/// repair flows). The reclaim proper captures its set at survey time,
/// before the proof; a caller that wants the reclaim's guarantee under a
/// live writer must capture the set the same way, not with this helper,
/// which reads the directory at deletion time.
pub fn present_shard_seqs(
    stage: &Path,
    machine: &str,
    session_id: &str,
) -> anyhow::Result<BTreeSet<u64>> {
    Ok(
        store::sealed_shard_entries(&store::session_shard_dir(stage, machine, session_id))?
            .into_iter()
            .map(|(seq, _)| seq)
            .collect(),
    )
}

/// W1062: a deterministic seam for the reclaim/collect race fixtures: a
/// hook that runs on the reclaim's own thread just before one proven
/// session's body delete — after the manifest write, inside the apply
/// phase — so a test can let a concurrent pass seal a shard exactly there,
/// in the window between the reclaim's proof and its delete.
#[cfg(test)]
pub(crate) mod tests_support {
    use std::cell::RefCell;

    type Hook = Box<dyn FnMut(&str, &str)>;

    thread_local! {
        static BEFORE_SESSION_DELETE: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(crate) fn set_before_session_delete(hook: Option<Hook>) {
        BEFORE_SESSION_DELETE.with(|slot| *slot.borrow_mut() = hook);
    }

    thread_local! {
        static AFTER_MARK: RefCell<Option<Box<dyn FnMut()>>> = const { RefCell::new(None) };
    }

    pub(crate) fn set_after_mark(hook: Option<Box<dyn FnMut()>>) {
        AFTER_MARK.with(|slot| *slot.borrow_mut() = hook);
    }

    /// Between the attempt-started mark and the proof.
    pub(super) fn after_mark() {
        AFTER_MARK.with(|slot| {
            if let Some(hook) = slot.borrow_mut().as_mut() {
                hook();
            }
        });
    }

    pub(super) fn before_session_delete(machine: &str, session_id: &str) {
        BEFORE_SESSION_DELETE.with(|slot| {
            if let Some(hook) = slot.borrow_mut().as_mut() {
                hook(machine, session_id);
            }
        });
    }
}

#[cfg(test)]
#[path = "stagereclaim_narrow_delete_tests.rs"]
mod narrow_delete_tests;

#[cfg(test)]
#[path = "stagereclaim_locked_tests.rs"]
mod locked_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn session_dir(stage: &Path, machine: &str, session: &str) -> PathBuf {
        store::session_shard_dir(stage, machine, session)
    }

    fn shard_count(stage: &Path, machine: &str, session: &str) -> usize {
        store::sealed_shard_entries(&session_dir(stage, machine, session))
            .unwrap()
            .len()
    }

    fn write_session(stage: &Path, machine: &str, session: &str, nshards: u64) {
        for seq in 1..=nshards {
            let lines: Vec<String> = (0..4)
                .map(|i| format!("{{\"seq\":{seq},\"i\":{i}}}"))
                .collect();
            store::write_sealed_shard(store::StageWriter::Collect, stage, machine, session, &lines)
                .unwrap();
        }
    }

    /// The set of every sealed shard present right now — how a synchronous
    /// test fixture states "the survey saw all of them".
    fn present(stage: &Path, machine: &str, session: &str) -> BTreeSet<u64> {
        present_shard_seqs(stage, machine, session).unwrap()
    }

    /// Reclaim keeps the session directory and its `shard-seq` counter.
    #[test]
    fn reclaim_session_body_removes_shards_but_keeps_counter() {
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path();
        let machine = "m-unit";
        let session = "s-unit";
        write_session(stage, machine, session, 3);
        assert_eq!(shard_count(stage, machine, session), 3);
        let seq_file = store::shard_seq_file(stage, machine, session);
        assert!(seq_file.is_file(), "counter must exist before the reclaim");

        let removed =
            reclaim_session_body(stage, machine, session, &present(stage, machine, session))
                .unwrap();
        assert_eq!(removed, 3);
        assert_eq!(shard_count(stage, machine, session), 0, "body gone");
        assert!(seq_file.is_file(), "counter must survive the reclaim");
        assert!(
            session_dir(stage, machine, session).is_dir(),
            "session dir must stay (it holds the counter)"
        );
        assert!(
            !session_dir(stage, machine, session)
                .join(crate::shard_facts::FILE_NAME)
                .is_file(),
            "the shard-facts digest records must leave with the body they describe"
        );
        drop(dir);
    }

    /// Reclaiming an already-reclaimed session is a no-op (idempotent re-run).
    #[test]
    fn reclaim_session_body_is_idempotent() {
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path();
        let machine = "m-unit";
        let session = "s-unit";
        write_session(stage, machine, session, 2);
        let removed =
            reclaim_session_body(stage, machine, session, &present(stage, machine, session))
                .unwrap();
        assert_eq!(removed, 2);
        let removed_again =
            reclaim_session_body(stage, machine, session, &present(stage, machine, session))
                .unwrap();
        assert_eq!(removed_again, 0);
        drop(dir);
    }

    /// A session with only a `shard-seq` counter (already reclaimed) is not a
    /// candidate: it has no body to reclaim.
    #[test]
    fn reclaim_stage_skips_sessions_without_a_body() {
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path();
        let machine = "m-unit";
        let session = "s-unit";
        write_session(stage, machine, session, 1);
        // Drop the body directly; the counter remains.
        reclaim_session_body(stage, machine, session, &present(stage, machine, session)).unwrap();
        let report = reclaim_stage(stage, &[], false, None).unwrap();
        assert!(report.candidates.is_empty());
        drop(dir);
    }

    /// W1062: the delete touches only the shards the proof enumerated. A
    /// shard sealed after the survey survives it, and so do the body-tier
    /// sidecars of the session that still holds a body; the run that proves
    /// the survivor then takes it and the sidecars too.
    #[test]
    fn reclaim_session_body_deletes_only_the_proven_sequences() {
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path();
        let machine = "m-unit";
        let session = "s-unit";
        // The survey state: two shards, sealed and counted.
        write_session(stage, machine, session, 2);
        let proven = present(stage, machine, session);
        assert_eq!(
            proven.iter().copied().collect::<Vec<u64>>(),
            vec![1, 2],
            "fixture: the survey enumerated the first two shards"
        );
        // A raw sidecar is body-tier content and must leave with the body:
        // seed one so the test sees it, not only assume it exists.
        let sidecar_dir = session_dir(stage, machine, session);
        fs::write(sidecar_dir.join("extra-meta.000000000001"), b"raw fixture").unwrap();

        // The concurrent writer: one more shard after the survey.
        write_session(stage, machine, session, 3);

        let removed = reclaim_session_body(stage, machine, session, &proven).unwrap();
        assert_eq!(removed, 2, "only the proven pair was removed");
        let left: Vec<u64> = {
            let mut seqs: Vec<u64> = store::sealed_shard_entries(&sidecar_dir)
                .unwrap()
                .into_iter()
                .map(|(seq, _)| seq)
                .collect();
            seqs.sort_unstable();
            seqs
        };
        assert_eq!(left, vec![3], "the post-survey shard must survive");
        assert!(
            store::shard_seq_file(stage, machine, session).is_file(),
            "the counter must survive"
        );
        assert!(
            sidecar_dir.join(crate::shard_facts::FILE_NAME).is_file(),
            "the digest record stays while its body is on stage"
        );
        assert!(
            sidecar_dir.join("extra-meta.000000000001").is_file(),
            "a raw sidecar stays while its session holds a body"
        );

        // The next run proves the survivor by its own survey, and with it
        // the sidecars leave — the full-body delete is unchanged.
        let survivor = present(stage, machine, session);
        let removed = reclaim_session_body(stage, machine, session, &survivor).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(shard_count(stage, machine, session), 0, "body gone");
        assert!(
            !sidecar_dir.join(crate::shard_facts::FILE_NAME).is_file(),
            "the digest record leaves with the last shard"
        );
        assert!(
            !sidecar_dir.join("extra-meta.000000000001").is_file(),
            "the raw sidecar leaves with the last shard"
        );
        drop(dir);
    }

    /// `refresh_manifest` must not clobber an already-reclaimed session's stored
    /// summary with the zero triple its absent body would derive.
    #[test]
    fn refresh_manifest_preserves_reclaimed_rows() {
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path();
        let machine = "m-unit";

        // Session A: still has a body (1 shard).
        write_session(stage, machine, "s-a", 1);
        // Session B: was already reclaimed; store its original summary.
        write_session(stage, machine, "s-b", 2);
        reclaim_session_body(stage, machine, "s-b", &present(stage, machine, "s-b")).unwrap();
        let stored = manifest::generate_manifest(stage, machine).unwrap();
        assert_eq!(stored.len(), 1, "only s-a still has a body");
        let original_b = manifest::SessionManifest {
            session_id: "s-b".into(),
            machine: machine.into(),
            shard_count: 2,
            concat_bytes: 0,
            concat_sha256: "b".repeat(64),
            shard_identities: Vec::new(),
            sealed_at_unix: 1,
            captured_start: None,
        };
        manifest::write_manifest(stage, machine, &[original_b.clone()]).unwrap();

        // Refreshing from the current body must keep s-b's stored row.
        let fresh = manifest::generate_manifest(stage, machine).unwrap();
        refresh_manifest(stage, machine, &fresh).unwrap();
        let rows = match manifest::read_manifest(stage, machine).unwrap() {
            manifest::ManifestFileState::Loaded(rows) => rows,
            other => panic!("expected Loaded, got {other:?}"),
        };
        let mut by_id: BTreeMap<String, manifest::SessionManifest> = rows
            .into_iter()
            .map(|r| (r.session_id.clone(), r))
            .collect();
        let b = by_id.remove("s-b").expect("s-b row must survive refresh");
        assert_eq!(
            b.shard_count, 2,
            "reclaimed session keeps its stored shard count"
        );
        assert_eq!(b.concat_sha256, "b".repeat(64));
        let a = by_id.remove("s-a").expect("s-a row must be derived fresh");
        assert_eq!(a.shard_count, 1);
        drop(dir);
    }

    #[test]
    fn refresh_manifest_carries_a_stored_captured_start_into_a_fresh_row_without_one() {
        // ADR-054 D4: the capture-time start is written beside the sealed
        // shards, so a regeneration carries it into the fresh row. When the
        // stage-side record is missing (deleted by its owner), the *stored*
        // row's value survives the refresh — a fresh row with no field
        // never erases it, and absent still means unknown.
        let dir = tempfile::TempDir::new().unwrap();
        let stage = dir.path();
        let machine = "m-unit";
        write_session(stage, machine, "s-a", 1);
        let stored_start = manifest::CapturedStart {
            time: "2026-10-05T18:07:03.513Z".into(),
            source: crate::codebuff::START_SOURCE_CHAT_DIRECTORY_NAME.into(),
        };
        let original = manifest::SessionManifest {
            session_id: "s-a".into(),
            machine: machine.into(),
            shard_count: 1,
            concat_bytes: 10,
            concat_sha256: "a".repeat(64),
            shard_identities: Vec::new(),
            sealed_at_unix: 1,
            captured_start: Some(stored_start.clone()),
        };
        manifest::write_manifest(stage, machine, &[original]).unwrap();

        // A fresh derivation whose session directory lost the stage-side
        // record (so the fresh row carries no field).
        let fresh = vec![manifest::SessionManifest {
            session_id: "s-a".into(),
            machine: machine.into(),
            shard_count: 1,
            concat_bytes: 10,
            concat_sha256: "a".repeat(64),
            shard_identities: Vec::new(),
            sealed_at_unix: 2,
            captured_start: None,
        }];
        refresh_manifest(stage, machine, &fresh).unwrap();
        let rows = match manifest::read_manifest(stage, machine).unwrap() {
            manifest::ManifestFileState::Loaded(rows) => rows,
            other => panic!("expected Loaded, got {other:?}"),
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].captured_start,
            Some(stored_start),
            "the stored fact survives a regeneration that could not re-read it"
        );
        assert_eq!(rows[0].sealed_at_unix, 2, "bookkeeping still refreshes");

        // And a fresh row that *does* carry a field is the one that wins:
        // the stage-side record is the fact's source, not the stored row.
        let fresh_start = manifest::CapturedStart {
            time: "2026-10-05T19:00:00.001Z".into(),
            source: crate::codebuff::START_SOURCE_CHAT_DIRECTORY_NAME.into(),
        };
        let fresh = vec![manifest::SessionManifest {
            session_id: "s-a".into(),
            machine: machine.into(),
            shard_count: 1,
            concat_bytes: 10,
            concat_sha256: "a".repeat(64),
            shard_identities: Vec::new(),
            sealed_at_unix: 3,
            captured_start: Some(fresh_start.clone()),
        }];
        refresh_manifest(stage, machine, &fresh).unwrap();
        let rows = match manifest::read_manifest(stage, machine).unwrap() {
            manifest::ManifestFileState::Loaded(rows) => rows,
            other => panic!("expected Loaded, got {other:?}"),
        };
        assert_eq!(rows[0].captured_start, Some(fresh_start));
        drop(dir);
    }
}
