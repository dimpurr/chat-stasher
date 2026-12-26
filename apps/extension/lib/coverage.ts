/**
 * ADR-032 · **The coverage model: what the extension knows about its own backfill, per platform and scope.**
 *
 * ADR-028 drew the division of labour and ADR-032 kept it: the CLI's `ui` is the **archive's** truth, and
 * this page shows the **capture's** progress — what has been listed, what has been fetched, what is still
 * owed, why the leg is or is not moving, how fast it is going, and where the conversations sit in time.
 *
 * ## What this module is, and what it deliberately is not
 *
 * It is a **pure function over a snapshot**: every input is passed in, nothing is read here, the clock is
 * passed in, and the output is data. The reading (storage.local, the debt store) belongs to the caller. Two
 * reasons, and both are the same reason this file is testable at all:
 *
 *  · the page and any test must be able to build a report from a fixture without a browser;
 *  · 🔴 **this page must never issue a request to a chat platform.** ADR-032 §1 and the W113 dispatch both
 *    say so. Keeping every read outside this module is what makes "the page only reads our own storage" a
 *    property of the code's shape rather than a promise in a comment — the module has no `fetch`, no
 *    `XMLHttpRequest`, no port, and nothing to reach a network with.
 *
 * ## The rules it inherits, and does not get to relax
 *
 * 1. **An unknown is never recorded as empty** (CLAUDE.md invariant 1). Every one of the fields below can
 *    say "we do not know", and the ones that can are *different fields* from the ones that hold a number —
 *    `countsFromStore` is false when the debt store could not be read, `enumState: 'truncated'` is not
 *    `'complete'`, and a month bucket with no recorded time is `unknownTime`, not a month.
 * 2. 🔴 **A lower bound is never drawn as a total** (ADR-032 §1). While the list is still being read, the
 *    number of rows is `listed` and the state is `in-progress`; the renderer prints `≥`. The percentage
 *    rule W10 put in `progress.ts` is reused rather than restated — this module calls `computeProgress` and
 *    carries its answer, so there is exactly one place that decides whether a `%` may appear.
 * 3. 🔴 **We do not guess a field name to make a row look complete** (the same rule the platform table
 *    follows for request URLs). A conversation whose source never gave us a time is counted under
 *    `unknownTime` with the reason attached; it is never bucketed into a month by inference.
 *
 * ## One thing this module cannot do yet, stated here rather than discovered later
 *
 * ADR-032 §1 wants ChatGPT split by **source** (main list / projects / archived). Those are three list
 * sources inside one account, and nothing in a header records which one an id came from — ADR-031's
 * per-scope source marking is W108 and is still being implemented. So a row here is one
 * **(platform, scope)** pair, which for ChatGPT means one row per *workspace* once W108 lands its scoped
 * keys, and not three rows per workspace. `seeAlso` on the row carries the platform's own note.
 */

import type { AccountIdSource } from './contract';
import { t } from './i18n';
import { planScopeIsOrganization } from './backfill/enumerate';
import { describeFailureReason, droppedOf, failuresOf, type FailureEntry } from './backfill/failures';
import type { DailyBudget } from './backfill/daily-budget';
import { unavailableCount } from './backfill/debts';
import { computeProgress, retryMinutesLeft, type ProgressInput } from './backfill/progress';
import { SPEED_PLANS, presetFrom, type SpeedPreset } from './backfill/speed';
import { haltNote } from './halt-note';
import {
  dayKeyOf,
  haltClassOf,
  readAccountLease,
  readAccountSuspension,
  type AccountLease,
  type AccountSuspension,
  type BackfillHeader,
  type HaltRecord,
  type TotalSource,
} from './backfill/types';
import type { BackfillTickRecord, TickSkipReason } from './backfill/alarm';
import type { DebtTime } from './backfill/debt-store';

/**
 * 🔴 A conversation time, as it is stored on the debt row.
 *
 * The type is the store's own (`lib/backfill/debt-store.ts`) rather than a parallel one, so the two halves
 * of this feature cannot drift about what a time *is*: a value that gains a field there must be read here.
 *
 * W113 records the time the **list response itself** gave for a conversation (`list-update` /
 * `list-create`). It is a real timestamp from the platform, not a file time — ADR-035 refused file mtimes
 * outright and this is not that — but it is *the list's* view of the conversation, which is why the source
 * is carried rather than assumed: a page that said "by conversation time" about a list's `updated_at`
 * would be claiming more than the data supports.
 */
export type CoverageTime = DebtTime;

/** How the list segment stands. `truncated` is not a kind of `complete` — see `EnumTruncation`. */
export type CoverageEnumState = 'complete' | 'in-progress' | 'truncated';

/** The debt store's answer for one (platform, scope), or `null` when it could not be read at all. */
export interface CoverageDebtInput {
  /** Ids still owed, in the store's own FIFO order (see `readDebtSet`). */
  pending: readonly string[];
  /** Ids settled. A conversation here is archived; nothing else may be inferred from it. */
  archived: readonly string[];
  /** Conversation times, by id, for the ids the source gave one for. Ids absent here have no recorded time. */
  times: ReadonlyMap<string, CoverageTime>;
}

/** Everything the model needs about one (platform, scope). */
export interface CoverageScopeInput {
  platform: string;
  scope: string;
  header: BackfillHeader;
  /** `null` = the debt store could not be read. **Not** the same fact as "nothing is owed". */
  debt: CoverageDebtInput | null;
  /** Whether the target registry names this pair. A header with no target is a leftover, not progress. */
  registered: boolean;
  /** What the last wake's walk decided about this scope, when it examined it. `null` = it did not. */
  skippedReason: TickSkipReason | null;
  /** The ledger belongs to an account that is not signed in: held for it, not failing. */
  otherAccount?: true;
}

export interface CoverageInput {
  /** Identity of the browser profile that produced this snapshot. */
  install?: { install_id: string; browser: string; profile_label: string };
  scopes: readonly CoverageScopeInput[];
  /** Each platform's one daily counter; a platform without one falls back to the ledger's share. */
  daily?: Readonly<Record<string, DailyBudget>>;
  /** The explicit switch (`cs_backfill_enabled_v1`). Off by default and off means nothing runs. */
  enabled: boolean;
  /** Whether the archive's local host is currently unreachable (the delivery exit). */
  hostPaused: boolean;
  /** The stored speed preset, unvalidated — `presetFrom` is the only thing allowed to interpret it. */
  presetRaw: unknown;
  /** The last alarm wake's own record, or `null` when none has been written. */
  tick: BackfillTickRecord | null;
  /** Now, passed in so a report is reproducible. */
  now: number;
  /**
   * The month a moment belongs to, as `YYYY-MM`. Injected because a month boundary is a **local** fact for
   * the person reading the page and a test has to be able to pin it; the default is the host's own zone.
   */
  monthKey?: (at: number) => string;
}

/** One month's worth of one row's conversations, split the way ADR-032 §6 asks: archived apart from owed. */
export interface CoverageMonth {
  /** `YYYY-MM`. */
  month: string;
  archived: number;
  pending: number;
}

/** A failure reason and how many conversations it accounts for. */
export interface CoverageFailureGroup {
  reason: string;
  count: number;
}

/**
 * Where this row's numbers came from, because the two sources are not equally good and the page may not
 * present them as if they were.
 */
export interface CoverageCountsSource {
  /**
   * True when `archived`/`pending` are the debt store's own counts (the authority, lib/backfill/ledger.ts).
   * False means they are the header's convenience copy, which is a **weaker fact** and is worded as one by
   * `countsNote` — never presented as if the store had agreed.
   */
  fromStore: boolean;
}

/**
 * The current state of this platform+scope, as one closed set of values.
 *
 * 🔴 These are **not** interchangeable and the order of the tests below decides which is reported, so the
 *    reported one is always the one that actually governs: a leg whose host is unreachable is not also
 *    "in progress", and a leg with a permanent stop is not "waiting for a tab".
 */
export type CoverageState =
  /** The switch is off. Nothing runs, and no other state is worth reporting over this one. */
  | 'off'
  /** The switch is on and the archive's local host is unreachable — the delivery exit is down. */
  | 'host-paused'
  /** A stored stop still applies. `halt` carries it. */
  | 'halted'
  /**
   * 🔴 W199 · The scope is **suspended because its account is not the account answering**,
   * and it will not run again until that account is observed in use.
   *
   * A state of its own rather than `halted`, and the difference is the action: a `halted`
   * row's sentence is about a backoff that elapses by itself, and this one does not elapse.
   * A reader who was told "waiting out a retry" about a scope that is waiting for *them*
   * would wait for a leg that is not coming back.
   */
  | 'account-suspended'
  /** The header exists but the registry does not name it: a leftover from a removed target. */
  | 'unregistered'
  /** Today's drawn body cap is spent. Not a stop — it resumes tomorrow by itself. */
  | 'capped'
  /** Nothing is owed here. A measurement, and only ever said when the store agrees. */
  | 'done'
  /**
   * There is work and nothing is stopping it, but the last wake did not get to this platform — most often
   * because no page of it is open. `skippedReason` says what the walk decided.
   */
  | 'waiting'
  /** There is work, nothing is stopping it, and a wake ran it (or nothing has run yet). */
  | 'in-progress';

export interface CoverageSpeed {
  preset: SpeedPreset;
  /** Bodies this preset allows in one wake. */
  tickDetails: number;
  /** The ceiling in force **today**, drawn when the UTC day rolled over. `null` when the plan has no cap. */
  dayCap: number | null;
  /** True when the header's counter belongs to a different day than `now` — the numbers below are then stale. */
  counterStale: boolean;
  /** Bodies fetched today, from the header's own counter. */
  bodiesToday: number;
  /** Hours of the current UTC day that have passed. */
  hoursToday: number;
  /** Bodies/day measured over today so far; `null` until there is enough of a day and any bodies at all. */
  measuredPerDay: number | null;
  /** Minutes since the last body fetch, or `null` when none has been recorded. */
  minutesSinceLastBody: number | null;
  /**
   * Days to finish at `ratePerDay`. `null` when there is no rate to divide by **or** nothing owed.
   * 🔴 An estimate by construction: it assumes the leg keeps fetching, which nothing guarantees.
   */
  etaDays: number | null;
  /** Which rate `etaDays` used. `measured` is preferred; `cap` is the ceiling, so its ETA is a floor on time. */
  etaBasis: 'measured' | 'cap' | null;
}

export interface CoverageRow {
  platform: string;
  scope: string;
  registered: boolean;
  enumState: CoverageEnumState;
  /** Why the list stopped, when it stopped short of the end. `null` exactly when `enumState !== 'truncated'`. */
  truncation: BackfillHeader['enumCursor']['truncated'] | null;
  listed: number;
  totalKnown: number | null;
  totalSource: TotalSource;
  archived: number;
  pending: number;
  countsSource: CoverageCountsSource;
  /** From `computeProgress` — non-null only when a percentage is allowed to exist at all. */
  percent: number | null;
  /** Catalog key naming why there is no percentage. Non-null exactly when `percent` is null. */
  unknownReasonKey: string | null;
  /** Failures by reason, commonest first. */
  failures: CoverageFailureGroup[];
  failuresTotal: number;
  failuresDropped: number;
  /** Conversations parked because the body came back empty and nothing yet proves the endpoint works. */
  parkedEmpty: number;
  emptyStreak: number;
  /** Owed conversations confirmed "not available on the site"; part of `pending`. */
  unavailable: number;
  /** Months with at least one conversation, ascending. Only months we have a time for. */
  months: CoverageMonth[];
  /**
   * Conversations with **no recorded time**, split archived/pending. Reported as its own bucket, never
   * spread over the months — ADR-032 §6: the part with no time is listed on its own as "time unknown",
 * and is not guessed at.
   */
  unknownTime: { archived: number; pending: number };
  /** How many ids we have a recorded time for, against how many exist. The denominator for `months`. */
  timed: { archived: number; pending: number };
  state: CoverageState;
  /** The stored stop, when there is one. `state === 'halted'` exactly when this is non-null. */
  halt: HaltRecord | null;
  /**
   * 🔴 W199 · **The account this scope's work belongs to**, as this install recorded it —
   * a fingerprint and the mechanism that read it, never an id. `null` means no account has
   * ever been visible for this scope, which is a fact worth showing: a switch cannot be
   * detected here, and the row says so rather than looking like every other row.
   */
  accountLease: AccountLease | null;
  /** 🔴 W199 · Why this scope is not running although nothing else objects. `null` = not suspended. */
  suspended: AccountSuspension | null;
  /** What the last wake's walk decided about this scope, carried through for the renderer. */
  skippedReason: TickSkipReason | null;
  speed: CoverageSpeed;
  /** The last time either segment fetched anything, per the header. */
  lastFetchAt: { enumerate: number | null; detail: number | null };
  /** A re-listing happened here: ids were lost and the list was read again (W45). Survives in the header. */
  relisted: { at: number; recorded: number; held: number } | null;
  /** Whether an unreadable stored record sits at another layout's key for this pair (W36b/W47 preflight). */
  legacyOrphan: boolean;
}

export interface CoverageReport {
  install?: { install_id: string; browser: string; profile_label: string };
  generatedAt: number;
  preset: SpeedPreset;
  enabled: boolean;
  hostPaused: boolean;
  tick: BackfillTickRecord | null;
  rows: CoverageRow[];
  /** Rows grouped by platform, platforms in the order the rows were given. */
  platforms: Array<{ platform: string; rows: CoverageRow[] }>;
}

/** The default month bucketing: the **host's own calendar**, so a conversation at 00:30 on the 1st is in the month the reader is in. */
export function localMonthKey(at: number): string {
  const d = new Date(at);
  const month = String(d.getMonth() + 1).padStart(2, '0');
  return `${d.getFullYear()}-${month}`;
}

/** Hours elapsed in the UTC day `now` falls in. The daily counter is a UTC day (`dayKeyOf`). */
function hoursIntoUtcDay(now: number): number {
  const d = new Date(now);
  return d.getUTCHours() + d.getUTCMinutes() / 60 + d.getUTCSeconds() / 3600;
}

/**
 * How much of a day has to have passed, and how many bodies have to have been fetched, before a measured
 * rate is published.
 *
 * 🔴 Both conditions exist to stop the page from printing a number that is arithmetically fine and
 *    meaningless: one body at 00:05 extrapolates to 288 bodies/day and would make the ETA nonsense. Below
 *    the threshold the row reports **no** measured rate and says so, rather than a rate drawn from noise.
 */
export const MEASURED_RATE_MIN_HOURS = 6;
export const MEASURED_RATE_MIN_BODIES = 5;

function speedOf(
  header: BackfillHeader, presetRaw: unknown, pending: number, now: number, shared?: DailyBudget,
): CoverageSpeed {
  const preset = presetFrom(presetRaw);
  const plan = SPEED_PLANS[preset];
  const planCap = plan.pace.detail.maxPerDay;
  const today = dayKeyOf(now);
  const used = shared ?? header.detailToday;
  const counterStale = used.day !== today;

  // The ceiling actually in force today: the drawn cap, clamped by the plan — the same `min` the engine
  // applies (engine.ts), so the page cannot quote a number the engine would not enforce.
  const dayCap = planCap === null
    ? null
    : Math.min(used.cap ?? planCap, planCap);

  const bodiesToday = counterStale ? 0 : used.count;
  const hoursToday = hoursIntoUtcDay(now);
  const measuredPerDay = !counterStale && hoursToday >= MEASURED_RATE_MIN_HOURS && bodiesToday >= MEASURED_RATE_MIN_BODIES
    ? (bodiesToday / hoursToday) * 24
    : null;

  const lastDetail = header.lastFetchAt?.detail ?? null;
  const minutesSinceLastBody = lastDetail === null ? null : Math.max(0, Math.floor((now - lastDetail) / 60_000));

  // 🔴 Prefer the measurement over the ceiling. The cap is what the engine *may* do; the measured rate is
  //    what it *has done*, and an ETA from the ceiling is a floor on the time taken, not a prediction.
  let etaDays: number | null = null;
  let etaBasis: CoverageSpeed['etaBasis'] = null;
  if (pending > 0) {
    if (measuredPerDay !== null && measuredPerDay > 0) {
      etaDays = pending / measuredPerDay;
      etaBasis = 'measured';
    } else if (dayCap !== null && dayCap > 0) {
      etaDays = pending / dayCap;
      etaBasis = 'cap';
    }
  }

  return {
    preset,
    tickDetails: plan.tickDetails,
    dayCap,
    counterStale,
    bodiesToday,
    hoursToday,
    measuredPerDay,
    minutesSinceLastBody,
    etaDays,
    etaBasis,
  };
}

/** The months a set of ids falls into, plus the ids with no recorded time. */
function monthsOf(
  ids: readonly string[],
  times: ReadonlyMap<string, CoverageTime>,
  monthKey: (at: number) => string,
): { months: Map<string, number>; unknown: number; timed: number } {
  const months = new Map<string, number>();
  let unknown = 0;
  let timed = 0;
  for (const id of ids) {
    const time = times.get(id);
    if (!time) {
      unknown += 1;
      continue;
    }
    timed += 1;
    const key = monthKey(time.at);
    months.set(key, (months.get(key) ?? 0) + 1);
  }
  return { months, unknown, timed };
}

/** Group failures by reason, commonest first, ties broken by reason so a report is reproducible. */
export function groupFailures(entries: readonly FailureEntry[]): CoverageFailureGroup[] {
  const counts = new Map<string, number>();
  for (const entry of entries) counts.set(entry.reason, (counts.get(entry.reason) ?? 0) + 1);
  return [...counts.entries()]
    .map(([reason, count]) => ({ reason, count }))
    .sort((a, b) => (b.count - a.count) || (a.reason < b.reason ? -1 : a.reason > b.reason ? 1 : 0));
}

function enumStateOf(header: BackfillHeader): CoverageEnumState {
  // 🔴 `truncated` is checked first, and that order is the whole point: a truncated cursor may ALSO carry
  //    `complete: true` (Perplexity's inference sets `truncated` while leaving `complete` false; a cursor
  //    that ran out mid-walk sets both). Reading `complete` first would print "listed N" as if N were the
  //    end of the list, which is the one thing ADR-032 §1 forbids.
  if (header.enumCursor.truncated !== undefined) return 'truncated';
  return header.enumCursor.complete ? 'complete' : 'in-progress';
}

function stateOf(input: CoverageScopeInput, enabled: boolean, hostPaused: boolean, speed: CoverageSpeed, now: number): CoverageState {
  const { header, debt, registered } = input;
  if (!enabled) return 'off';
  if (hostPaused) return 'host-paused';
  // 🔴 The stop is checked before the count, and that order is deliberate: a halted scope that happens to
  //    owe nothing right now is still halted, and reporting it as `done` would turn a named stop into a
  //    silent success. `stopStillApplies` is the *engine's* question and is answered by the engine (a halt
  //    that expired or that another build left is not in force); this model reports what the header holds.
  // 🔴 W199 · The suspension is checked **before** the halt, because it is the stronger
  //    fact: a suspended scope normally carries an `account-changed` halt too, and the
  //    halt's sentence would describe a backoff that the suspension is there to say has
  //    stopped being the whole story.
  if (input.otherAccount || readAccountSuspension(header.suspended)) return 'account-suspended';
  if (header.halted) return 'halted';
  /**
   * 🔴 W113b · **The unregistered check is not conditioned on the debt being empty.**
   *
   * A scope the registry does not name is a leftover: the engine has no target to run for it, so no wake
   * will ever fetch what it owes. Testing `pending.length === 0` here let a leftover that *did* owe
   * something fall through to `capped`/`waiting`/`in-progress` — "there is work and nothing is stopping
   * it" — and the row went on to publish a live ETA (`speedNote` reads this state to choose its sentence)
   * for a leg that cannot run. The pending count is still reported, as a count: item 3 asks for the owed
   * number, not for a guess about when it will be fetched.
   *
   * A store that cannot be read is still the other case, below: there the count is unknown, and that is a
   * different fact from "this scope is not registered".
   */
  if (!registered && debt !== null) return 'unregistered';
  if (debt === null) {
    // The store could not be read. We know a header exists; we do not know whether work remains, so the
    // honest state is "there is work we cannot count" rather than either `done` or `in-progress`.
    return 'in-progress';
  }
  if (debt.pending.length === 0) return 'done';
  const today = dayKeyOf(now);
  const cap = speed.dayCap;
  if (cap !== null && !speed.counterStale && speed.bodiesToday >= cap) return 'capped';
  if (input.skippedReason !== null) return 'waiting';
  return 'in-progress';
}

function rowOf(input: CoverageScopeInput, opts: {
  enabled: boolean;
  hostPaused: boolean;
  presetRaw: unknown;
  now: number;
  daily?: CoverageInput['daily'];
  monthKey: (at: number) => string;
}): CoverageRow {
  const { header, debt, platform, scope } = input;
  const fromStore = debt !== null;
  const archived = debt ? debt.archived.length : header.archivedCount;
  const pending = debt ? debt.pending.length : header.pendingCount;
  const times = debt?.times ?? new Map<string, CoverageTime>();

  const archivedMonths = debt ? monthsOf(debt.archived, times, opts.monthKey) : null;
  const pendingMonths = debt ? monthsOf(debt.pending, times, opts.monthKey) : null;
  const monthNames = new Set<string>([
    ...(archivedMonths?.months.keys() ?? []),
    ...(pendingMonths?.months.keys() ?? []),
  ]);
  const months: CoverageMonth[] = [...monthNames].sort().map((month) => ({
    month,
    archived: archivedMonths?.months.get(month) ?? 0,
    pending: pendingMonths?.months.get(month) ?? 0,
  }));

  // 🔴 The percentage comes from `computeProgress` and nowhere else — the four conditions in progress.ts
  //    are the only thing allowed to decide that a `%` may exist, and a second rule here would be a way
  //    around them. Note which counts go in: the store's when it could be read, the header's otherwise.
  const progressInput: ProgressInput = {
    totalKnown: header.totalKnown,
    totalSource: header.totalSource,
    enumCursor: { offset: header.enumCursor.offset },
    pending,
    archived,
    halted: header.halted,
  };
  const progress = computeProgress(progressInput);

  const failures = groupFailures(failuresOf(header));
  const speed = speedOf(header, opts.presetRaw, pending, opts.now, opts.daily?.[platform]);

  return {
    platform,
    scope,
    registered: input.registered,
    enumState: enumStateOf(header),
    truncation: header.enumCursor.truncated ?? null,
    listed: header.enumCursor.offset,
    totalKnown: header.totalKnown,
    totalSource: header.totalSource,
    archived,
    pending,
    countsSource: { fromStore },
    percent: progress.percent,
    unknownReasonKey: progress.unknownReasonKey,
    failures,
    failuresTotal: failures.reduce((n, f) => n + f.count, 0),
    failuresDropped: droppedOf(header),
    parkedEmpty: header.parkedEmpty?.length ?? 0,
    emptyStreak: header.emptyStreak ?? 0,
    unavailable: unavailableCount(header.unavailable),
    months,
    unknownTime: { archived: archivedMonths?.unknown ?? 0, pending: pendingMonths?.unknown ?? 0 },
    timed: { archived: archivedMonths?.timed ?? 0, pending: pendingMonths?.timed ?? 0 },
    state: stateOf(input, opts.enabled, opts.hostPaused, speed, opts.now),
    halt: input.otherAccount ? null : header.halted,
    // 🔴 W199 · Read through the validators, so a record of unknown shape becomes `null`
    //    ("we cannot read one") rather than a half-built lease a comparison would act on.
    //
    // 🔴 W239 · **And read through the plan first, because a row is not allowed to carry
    //    a claim the plan says cannot be an account.** An old header still holds a lease
    //    taken over the organization, and this field is read by more than the sentence
    //    below (`accountNote`, whose organization arm answers from the plan either way):
    //    the install status report forwards `row.accountLease?.value` to the host as
    //    `account_fingerprint` (`entrypoints/background.ts`), which is a value that
    //    outlives the build able to explain it. The plan is asked, never the record, so
    //    what an older build happened to write cannot decide what this build reports —
    //    the same rule, and the same reason, as `accountNote`'s first line.
    accountLease: planScopeIsOrganization(platform) ? null : readAccountLease(header.accountLease) ?? null,
    suspended: readAccountSuspension(header.suspended) ?? null,
    skippedReason: input.skippedReason,
    speed,
    lastFetchAt: {
      enumerate: header.lastFetchAt?.enumerate ?? null,
      detail: header.lastFetchAt?.detail ?? null,
    },
    relisted: header.relisted ?? null,
    legacyOrphan: false,
  };
}

/** Build the report. Pure: same inputs, same output, no reads and no writes. */
export function buildCoverage(input: CoverageInput): CoverageReport {
  const monthKey = input.monthKey ?? localMonthKey;
  const opts = {
    enabled: input.enabled,
    hostPaused: input.hostPaused,
    presetRaw: input.presetRaw,
    now: input.now,
    monthKey,
    daily: input.daily,
  };
  const rows = input.scopes
    .map((scope) => rowOf(scope, opts))
    // Stable, explainable order: platform, then scope. The page groups by platform anyway; this keeps the
    // array itself reproducible, which is what a test can assert.
    .sort((a, b) => (a.platform < b.platform ? -1 : a.platform > b.platform ? 1 : 0)
      || (a.scope < b.scope ? -1 : a.scope > b.scope ? 1 : 0));

  const byPlatform = new Map<string, CoverageRow[]>();
  for (const row of rows) {
    const list = byPlatform.get(row.platform);
    if (list) list.push(row);
    else byPlatform.set(row.platform, [row]);
  }

  return {
    ...(input.install ? { install: input.install } : {}),
    generatedAt: input.now,
    preset: presetFrom(input.presetRaw),
    enabled: input.enabled,
    hostPaused: input.hostPaused,
    tick: input.tick,
    rows,
    platforms: [...byPlatform.entries()].map(([platform, list]) => ({ platform, rows: list })),
  };
}

// ---------------------------------------------------------------------------
// Render-time wording
//
// Every sentence is resolved through `t` at paint time, for the reason popup-view.ts states: the model is
// built once and may be shown in either language, so it may not hold a language. The state sentence reuses
// `haltNote` (lib/halt-note.ts), which is the same function the popup uses — the two must not be able to
// say different things about one record.
// ---------------------------------------------------------------------------

/**
 * One wake's decision about one target, in plain words.
 *
 * 🔴 The values are the **kebab-case** reason codes the tick trace stores, and the catalog keys are camel
 *    case, so a mapping has to exist somewhere. It is a function with an explicit default rather than a
 *    template string, because a template would turn a code this build has never seen into a *missing
 *    catalog entry* — the key `tick.skip.no-new-thing` would simply render as itself, and a reader would
 *    conclude the platform was passed over for that reason. Anything unrecognised is reported as what it
 *    is: a code this build cannot word.
 */
export function describeSkipReason(reason: string | null): string {
  switch (reason) {
    case 'no-http-port':
      return t('tick.skip.noHttpPort');
    case 'halted':
      return t('tick.skip.halted');
    case 'waiting-retry':
      return t('tick.skip.waitingRetry');
    case 'daily-cap':
      return t('tick.skip.dailyCap');
    case 'hourly-share':
      return t('tick.skip.hourlyShare');
    case 'limited-today':
      return t('tick.skip.limitedToday');
    case 'state-unreadable':
      return t('tick.skip.stateUnreadable');
    case 'account-suspended':
      return t('tick.skip.accountSuspended');
    default:
      return t('tick.skip.unknown', { reason: reason ?? t('common.unknownShort') });
  }
}

/**
 * One line of plain words for this row's state, and — when the state is a stop — the same sentence the
 * popup shows for the same record.
 *
 * `null` for the states whose wording belongs to the surrounding layout (`done`, `in-progress`), so a
 * caller that wants to print nothing for the ordinary case can.
 */
export function stateNote(row: CoverageRow, now: number): string | null {
  switch (row.state) {
    case 'off':
      return t('coverage.state.off');
    case 'host-paused':
      return t('coverage.state.hostPaused');
    case 'halted':
      // 🔴 The same sentence as the popup's, from the same function. It is the *action* half of the row:
      //    what the user has to do, in their own language, without a reason code in it.
      return row.halt ? haltNote(row.halt, row.platform, row.pending, now) : t('coverage.state.haltedNoRecord');
    case 'account-suspended':
      // 🔴 W199 · The action half, in the user's own language and without a reason code in
      //    it: the account changed, so this leg is holding this account's place until that
      //    account is used again — and nothing was lost while it waits.
      return t('coverage.state.accountSuspended');
    case 'unregistered':
      return t('coverage.state.unregistered', { platform: row.platform });
    case 'capped':
      return t('coverage.state.capped', { cap: row.speed.dayCap ?? 0 });
    case 'waiting':
      return t('coverage.state.waiting', { why: describeSkipReason(row.skippedReason) });
    case 'done':
      return t('coverage.state.done');
    case 'in-progress':
      return null;
  }
}

/**
 * 🔴 W199 · **Which account this scope's work belongs to, in one sentence.**
 *
 * One of three facts, and the third is why this exists rather than being left out: a scope
 * with **no** recorded account looks exactly like every other row on the page, and the
 * reader has no way to learn that a switch here would go unnoticed. Saying "none recorded"
 * is the difference between an unknown and an absence (CLAUDE.md invariant 1) at the last
 * layer where it can still be told.
 *
 * 🔴 The fingerprint itself is not printed, and that is not only about length: it is a
 *    keyed digest that means nothing to a person, and printing it would invite the reader to
 *    compare two rows' values as though the comparison were meaningful — it is meaningful
 *    only within one install, and `saltId` is what decides that (step 1's rule). What a
 *    person can act on is **which mechanism** read the id, so that is what the sentence
 *    names.
 */
export function accountNote(row: CoverageRow): string {
  // 🔴 W239 · The organization case comes **first**, and it is not a refinement of "none":
  //    it is the one platform where the limit is known in advance and by name. Answering
  //    it with `none` would describe a scope that this build cannot tell apart from any
  //    other as though the extension had merely never looked, and an old header carrying a
  //    lease over the organization would be printed as "the account this scope belongs to"
  //    — the very claim W239 removed, read back off disk. Which platforms these are is
  //    asked of the plan (`ORGANIZATION_SCOPED_PLATFORMS`), not of the record, so the
  //    sentence cannot depend on what an older build happened to write.
  if (planScopeIsOrganization(row.platform)) return t('coverage.account.orgScope');
  if (!row.accountLease) return t('coverage.account.none');
  return t('coverage.account.known', {
    source: t(ACCOUNT_SOURCE_KEY[row.accountLease.source]),
  });
}

/**
 * The mechanisms step 1 records, each in the user's words. Exhaustive over
 * `AccountIdSource` by construction, so a third mechanism cannot be added without a
 * sentence for it — the same rule `describeSkipReason` follows for reason codes, minus the
 * default arm, because `readAccountLease` has already refused a source this build cannot
 * name.
 */
const ACCOUNT_SOURCE_KEY: Record<AccountIdSource, string> = {
  'request-url-organization': 'coverage.account.sourceOrg',
  'response-body-platform-uid': 'coverage.account.sourceBody',
  // 🔴 W299 · Reached only if a *stored lease* names it. No lease can: ChatGPT is not in
  //    `ACCOUNT_LEASE_PLATFORMS`, and this label is written only on a capture's `account`
  //    field, never on a lease. It exists because the record is exhaustive over
  //    `AccountIdSource` by construction — the same rule the note above states — so a
  //    label added to the type without a sentence would not compile.
  'request-header-chatgpt-account-id': 'coverage.account.sourceHeader',
  'response-body-claude-whoami': 'coverage.account.sourceClaudeWhoami',
  'response-body-claude-user-settings': 'coverage.account.sourceClaudeSettings',
};

/**
 * The speed and ETA sentence.
 *
 * 🔴 Three rules it holds, all of them ADR-032 §5 and its "an estimate is explicitly labelled one":
 *  · an ETA is **always** labelled an estimate, and which rate produced it is named — a ceiling-based ETA
 *    is a floor on the time taken, and saying so is the difference between an estimate and a promise;
 *  · no ETA is printed when there is no rate to divide by, and the sentence says which number is missing
 *    instead of showing a dash the reader has to interpret;
 *  · the measured rate is only printed when there is enough of a day behind it (see `MEASURED_RATE_MIN_HOURS`).
 */
export function speedNote(row: CoverageRow, now: number): string {
  const { speed } = row;
  const cap = speed.dayCap === null
    ? t('coverage.speed.noCap')
    : t('coverage.speed.cap', { cap: speed.dayCap, tick: speed.tickDetails });
  const measured = speed.measuredPerDay === null
    ? t('coverage.speed.measuredUnknown', { hours: Math.floor(speed.hoursToday) })
    : t('coverage.speed.measured', { rate: Math.round(speed.measuredPerDay), bodies: speed.bodiesToday, hours: Math.floor(speed.hoursToday) });
  const eta = row.pending === 0
    ? t('coverage.speed.etaNothingOwed')
    // 🔴 W113b · A scope nothing runs for has no estimate to publish: `speedOf` still computes one from the
    //    cap (it knows only the numbers), and printing it here would promise a finish to a leg with no
    //    target in the registry. The sentence says **why** there is none rather than leaving the reader to
    //    compare this row with the ones that do carry an estimate.
    : row.state === 'unregistered'
      ? t('coverage.speed.etaUnregistered', { pending: row.pending })
      : speed.etaDays === null
        ? t('coverage.speed.etaUnknown')
        : speed.etaDays < 1
          // 🔴 Under a day the sentence switches units rather than rounding to "0.0 days", which reads like
          //    "no time at all" instead of "less than a day".
          ? t('coverage.speed.etaHours', {
            hours: Math.max(1, Math.round(speed.etaDays * 24)),
            basis: speed.etaBasis === 'measured' ? t('coverage.speed.basisMeasured') : t('coverage.speed.basisCap'),
            pending: row.pending,
          })
          : t('coverage.speed.eta', {
            days: speed.etaDays < 1.5 ? speed.etaDays.toFixed(1) : String(Math.ceil(speed.etaDays)),
            basis: speed.etaBasis === 'measured' ? t('coverage.speed.basisMeasured') : t('coverage.speed.basisCap'),
            pending: row.pending,
          });
  const idle = speed.minutesSinceLastBody === null
    ? t('coverage.speed.neverFetched')
    : t('coverage.speed.lastBody', { minutes: speed.minutesSinceLastBody });
  return `${cap} · ${measured} · ${eta} · ${idle}`;
}

/**
 * The list's own state, in plain words — and 🔴 the one place the `≥` rule is worded.
 *
 * ADR-032 §1: "listed to the end = N" versus "still listing ≥ N". The distinction is `enumState`, not a
 * guess from the
 * numbers, and the renderer is handed the finished sentence so it cannot print `listed` bare while the
 * list is still being read.
 */
export function enumNote(row: CoverageRow): string {
  switch (row.enumState) {
    case 'complete':
      return t('coverage.enum.complete', { listed: row.listed });
    case 'in-progress':
      return t('coverage.enum.inProgress', { listed: row.listed });
    case 'truncated':
      return t('coverage.enum.truncated', {
        listed: row.listed,
        why: describeTruncation(row.truncation),
      });
  }
}

/**
 * Why enumeration stopped short. Each value is a different fact — "the record has no cursor" is not "the
 * response said nothing about a next page" is not "we inferred the end from an empty page" — and folding
 * them into one sentence would hide which one a user should wait out and which one needs a fix.
 */
export function describeTruncation(kind: string | null | undefined): string {
  switch (kind) {
    case 'cursor-missing':
      return t('coverage.enum.why.cursorMissing');
    case 'has-more-missing':
      return t('coverage.enum.why.hasMoreMissing');
    case 'empty-page-inferred':
      return t('coverage.enum.why.emptyPageInferred');
    case 'short-page-inferred':
      return t('coverage.enum.why.shortPageInferred');
    default:
      return t('coverage.enum.why.unknown', { kind: kind ?? t('common.unknownShort') });
  }
}

/** Where this row's two counts came from, when they are not the debt store's own. `null` when they are. */
export function countsNote(row: CoverageRow): string | null {
  return row.countsSource.fromStore ? null : t('coverage.counts.fromHeader');
}

/** One failure reason in plain words: the reason's own sentence from the catalog the popup already uses. */
export function failureNote(group: CoverageFailureGroup): string {
  return `${describeFailureReason(group.reason)} (${group.reason}) ×${group.count}`;
}

/** The retry moment of a transient stop, or `null` when the stop is not transient. Exported so the page and any test agree. */
export function retryMinutesOf(record: HaltRecord | null, now: number): number | null {
  if (!record) return null;
  if (haltClassOf(record.reason) !== 'transient') return null;
  return retryMinutesLeft(record, now);
}

/** Convenience for a caller that only wants the rows carrying a defect worth a reviewer's eye. */
export function problemRows(report: CoverageReport): CoverageRow[] {
  return report.rows.filter((row) => row.state === 'halted' || row.failuresTotal > 0 || row.unknownTime.pending + row.unknownTime.archived > 0);
}
