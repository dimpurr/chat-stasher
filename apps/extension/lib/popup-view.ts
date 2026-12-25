/**
 * C18 · The popup's **pure render layer**.
 *
 * Why it is a file of its own, and why it does not touch the DOM once:
 *  entrypoints/popup/main.ts cannot be run under node, and this task's single
 *  most important criterion — "open but with no port must NEVER be shown as
 *  archiving" — has to be assertable. So *what is displayed* all lives here, and
 *  main.ts only fetches the data and puts it into the DOM.
 *
 * 🔴 Three hard rules:
 *  1. Progress wording **always reuses `formatProgress` from
 *     lib/backfill/progress.ts**. This file must not compute a percentage or
 *     assemble a '%' itself — a second copy would be a way around C11's "no
 *     percentage when the denominator is untrustworthy" rule.
 *  2. "On" and "running" are two different things and must be said on two
 *     separate lines. The switch being on does not mean it is doing anything.
 *  3. No "about N days / N hours left" anywhere. We have no rate model;
 *     inventing one would be a lie.
 *
 * Every user-visible sentence is resolved through `t` (lib/i18n.ts) at render
 * time, so the same model renders in whichever language the popup is set to.
 */

import { currentUiLocale, t, type UiLocale } from './i18n';
import {
  parseDashboardUrl,
  type DashboardResult,
  type StageSummary,
  type TimeState,
  type UndeliveredReason,
} from './native-host';
import { formatProgress, progressOfHeader } from './backfill/progress';
import { dotSummaries, type DotSummary } from './backfill/dot';
import { siteStops, type PlatformStop } from './backfill/site-stop';
import { haltNote } from './halt-note';
import {
  describeFailureReason,
  droppedOf,
  failuresOf,
  MAX_FAILURES,
  type FailureEntry,
} from './backfill/failures';
import {
  BACKFILL_TARGETS_KEY,
  BACKFILL_TICK_DELAY_MAX_MINUTES,
  BACKFILL_TICK_DELAY_MIN_MINUTES,
  isSweepNotConcluded,
  MAX_EVICTED_ENTRIES,
  MAX_TARGET_ENTRIES,
  type BackfillTickRecord,
  type EvictionLog,
  type LegacyMigration,
} from './backfill/alarm';
import {
  BACKFILL_PARTIAL,
  BACKFILL_SUPPORTED_PLATFORMS,
  BACKFILL_UNSUPPORTED,
  BACKFILL_UNSUPPORTED_PLATFORMS,
} from './backfill/enumerate';
import { DAILY_CAP_MAX, DEFAULT_DETAIL_PACE } from './backfill/pace';
import type { TickBlockReason } from './backfill/schedule';
import {
  BACKFILL_STATE_VERSION,
  HALT_BUILD_UNSTAMPED,
  haltClassOf,
  isHeader,
  stateKey,
  type BackfillHeader,
  type BackfillState,
} from './backfill/types';
import type { HostPauseRecord, HostStatusRecord } from './host-status';
import {
  HOOK_DECLINE_NOT_A_PLATFORM_ORIGIN,
  HOOK_DECLINE_UNREADABLE_MESSAGE,
  isHookDecline,
  type HookDecline,
  type HookDeclineRecord,
  type HookStatusRecord,
} from './hook-status';
import {
  captureVerdict,
  currentObservation,
  liveCaptureFor,
  CAPTURE_VERDICT_NOT_WORKING,
  CAPTURE_VERDICT_UNKNOWN,
  CAPTURE_VERDICT_WORKING,
  type CaptureVerdict,
  type LiveCaptureRecord,
} from './live-capture';
import {
  HOOK_REASON_DID_NOT_RUN,
  HOOK_REASON_DID_NOT_TAKE,
  HOOK_REASON_WAS_REPLACED,
  currentReleaseChannel,
  isPlatformActiveInChannel,
  type HookObservation,
  type ReleaseChannel,
} from './contract';
import type { LastExport, OutboxEntry } from './outbox';
import { OUTBOX_CAPACITY_BYTES, OUTBOX_NEAR_FULL_FRACTION } from './outbox';
import * as ui from './ui-strings';

/**
 * Popup ↔ background message types.
 * The constants live here rather than in background.ts: the popup only needs to
 * import one string, and it should not drag the whole background module (with
 * download / badge / engine behind it) into the popup's bundle.
 */
export const POPUP_STATUS_MESSAGE = 'cs-backfill-status';
export const POPUP_INSTALL_LABEL_MESSAGE = 'cs-install-label';
export const POPUP_SAVE_INSTALL_LABEL_MESSAGE = 'cs-save-install-label';
export const POPUP_OTHER_INSTALLS_MESSAGE = 'cs-other-installs';

/**
 * 🔴 C33 · Popup → background: "backfill THIS platform, I am saying so".
 *
 * Why a second registration entry point is needed: backfill targets used to be
 * registered on exactly one occasion, the kickBackfill call that follows a live
 * capture. That limitation was deliberate and this change does not touch it
 * (lib/backfill/alarm.ts:80-87 — when the alarm wakes, the SW is brand new, and
 * it does not guess: it only uses what is already there).
 * But the corollary is: a user who has just installed the extension, has a
 * platform page open and has not yet had a conversation, will **never** start
 * backfilling. ⇒ The fix is not to start guessing, it is to let the user say it
 * **once, explicitly**. The "we do not guess" principle is therefore intact:
 * a target either comes from a real capture or from the user pressing this.
 * Neither is invented by us.
 */
export const POPUP_START_BACKFILL_MESSAGE = 'cs-backfill-start-here';

/**
 * 🔴 W87 · Popup → background: "the switch has just changed; bring the alarms in
 * step with it".
 *
 * The popup does **not** call `syncBackfillAlarm` itself any more. That call put
 * a second alarm writer outside background's `alarmSyncQueue`, with no ordering
 * relationship to the queue at all, so whichever of the two settled last won —
 * and in both directions the popup's own call could be that one. This message
 * puts the popup's request **into** the queue instead: background runs
 * `syncAlarmWithSwitch`, which re-reads the stored switch when the sync actually
 * runs, and the reply the popup gets describes that run.
 *
 * The write is still the authority — the handler reads the stored value, not a
 * value carried in this message, so a failed write falls back and the alarms
 * fall back with it. The message carries no payload for the same reason: there
 * is nothing here for a caller to state that could disagree with storage.
 */
export const POPUP_SYNC_ALARM_MESSAGE = 'cs-backfill-sync-alarm';

/**
 * 🔴 EXT-13 · Popup → background: "is the host holding this install id against
 * me?" and "give this profile a new identity".
 *
 * Two messages rather than one because they are two different kinds of thing:
 * the first is a question that can fail without changing anything, the second
 * is the only action in this extension that rotates an identity. Keeping them
 * apart is what makes "this profile was rekeyed" traceable to a press.
 */
export const POPUP_REQUEST_IDENTITY_MESSAGE = 'cs-request-identity';
export const POPUP_REKEY_IDENTITY_MESSAGE = 'cs-rekey-identity';

/** The runtime facts background hands back to the popup. */
export interface BackfillRuntimeStatus {
  /**
   * 🔴 Whether the fetch channel is actually connected.
   * Under C18 this was always false (no production code injected a port). Since
   * C19 it is the result of background **pinging right now**: is there a live,
   * logged-in platform tab that can fetch on our behalf at this moment. Still a
   * fact, not an inference.
   */
  transportWired: boolean;
  /** The conclusion of the most recent tick; null again once the SW is reclaimed — which is itself the truth. */
  lastTickReason: string | null;
  /**
   * 🔴 C33 · **Which platform / which origin the live channel belongs to right now.**
   * It comes from the same live ping as transportWired (the same pickLiveTab), so
   * "there is a channel but I cannot say which platform" cannot happen.
   * null = no live channel, or the origin is not in the platform table — either
   * way the button must not be shown.
   */
  liveTarget?: { platform: string; origin: string } | null;
  install?: { install_id: string; browser: string; profile_label: string | null };
  /** The last coordination probe found an older or unreachable native host. */
  coordinationUnavailable?: boolean;
  /**
   * 🔴 W2 · The conclusion of the most recent `hello` (§6.1), written to storage
   * by background after it asks. It is **a record of one question and answer**,
   * with a timestamp — what the popup shows is "the answer we got last time",
   * not "our guess right now". null / omitted = never asked.
   */
  nativeHost?: HostStatusRecord | null;
}

export interface PopupModel {
  /** The persisted value of the switch. */
  enabled: boolean;
  /**
   * 🔴 The first of the four gates to block, from lib/backfill/schedule.ts's
   * tickBlockReason — the **same function** the runtime tickBackfill uses.
   * null means all four passed.
   */
  block: TickBlockReason | null;
  /** The debt set. null means storage has no such set yet (it has never run). */
  state: BackfillHeader | null;
  /** The account's Dots; absent or null when there is nothing to say. */
  dot?: DotSummary | null;
  /** Platforms that are asked nothing until a given time. */
  siteStops?: PlatformStop[];
  /** Which platform / which account this progress belongs to. null when it cannot be told. */
  target: { platform: string; scope: string } | null;
  /**
   * 🔴 C20 · The on-disk failure list (**aggregated across every platform/account**).
   * Why aggregate instead of just looking at model.state: the progress row picks
   * a single set to display (the one with the most archived). If failures only
   * looked at that same set, what was lost under another account would vanish
   * from the UI — which is precisely "showing everything as fine".
   */
  failures: FailureSummary;
  /**
   * 🔴 C30 · The trace of the alarm's most recent tick (read from storage, not
   * from memory). null = storage has no such record yet — which is itself the
   * truth (the alarm has not woken once, or the extension was just installed and
   * it is not due), and it is said as-is, never invented.
   */
  lastTick?: BackfillTickRecord | null;
  /**
   * 🔴 W36b · **What the popup's own state load did with the pre-W18 records.**
   *
   * The popup is a place a user's storage layout gets loaded, and until now it
   * was the one place that showed the old layout's absence and moved nothing:
   * a user who opened it in the gap before the next alarm tick, or with
   * the switch off so no alarm fires at all, saw "not started yet" over a
   * `cs_backfill_v1:*` record that was sitting right there. The scan now runs
   * here too, on the same function the tick preflight uses.
   *
   * Omitted ⇒ this call site does not do the scan (the optional-field pattern the
   * other fields here follow, so no existing call site changes a character).
   */
  legacyMigration?: LegacyMigration | null;
  /**
   * 🔴 C33 · The platform/origin the live channel belongs to right now (from
   * BackfillRuntimeStatus). Omitted/null ⇒ no usable channel ⇒ the "start
   * backfilling this platform" button does not appear (pressing it would do
   * nothing).
   */
  liveTarget?: { platform: string; origin: string } | null;
  install?: { install_id: string; browser: string; profile_label: string | null };
  /**
   * 🔴 C33 · How many backfill targets are already in the registry.
   * Omitted ⇒ treat as 0? **No**: omitted is treated as "unknown", which is
   * treated as "there are some", so the button does not appear — existing call
   * sites (including existing tests) need not change a single character, and no
   * extra button appears out of nowhere.
   */
  targetCount?: number;
  /**
   * 🔴 W2 · The facts from the most recent `hello` (§6.1).
   * null / omitted ⇒ never asked ⇒ the wording says "never asked" as-is, never a guess.
   */
  nativeHost?: HostStatusRecord | null;
  /** The last coordination probe found an older or unreachable native host. */
  coordinationUnavailable?: boolean;
  /**
   * 🔴 EXT-13 · What the host answered when asked whether this install id is
   * shared. Three states, and absent is one of them: not asked, or asked and
   * not answered. Only `true` shows the repair card — "we could not find out"
   * must not be drawn as "your profile is duplicated", because the repair
   * rotates an identity and cannot be undone from the popup.
   */
  identityConflict?: boolean;
  /**
   * 🔴 W2 · The outbox as it stands. null = could not be read (IndexedDB
   * unavailable) ⇒ say so as-is. Omitted ⇒ treat as empty: existing call sites
   * (including existing tests) need not change a single character, and an empty
   * outbox genuinely means "not one item is waiting".
   */
  outbox?: PopupOutbox | null;
  /** 🔴 W2 · The record of backfill pausing because the host is unreachable; null = not paused. */
  hostPause?: HostPauseRecord | null;
  /** 🔴 W2 · The most recent export (read from storage.local); null = never exported. */
  lastExport?: LastExport | null;
  /**
   * 🔴 EXT-12 · What background recorded the first time the host came up and the
   * outbox was drained automatically — the "delivered N" notice. Omitted ⇒ not
   * looked; null ⇒ nothing recorded yet. `at` keeps a stale delivery from
   * reading as if it just happened: the sentence names the moment the helper
   * connected, so `deliveredView` renders it rather than dropping it.
   */
  delivered?: { at: number; count: number } | null;
  /**
   * 🔴 W13 · The moment the wording is computed for (`Date.now()` ms), so that
   * "about M minutes" in a transient-retry line is a number that can be asserted.
   * Omitted ⇒ the real clock — the same optional-field pattern as the fields above,
   * so no existing call site changes a character. It is never used to decide
   * *whether* to retry; that decision belongs to the engine's clock alone.
   */
  now?: number;
  /**
   * 🔴 W30 · The host's answer to §6.4's `summary`, as the popup received it.
   *
   * Three states, and the difference between them is the whole point:
   * an *answer* (which may still contain unknown parts, each with its reason), a
   * *failure* (the host missing, older than this extension, or refusing), and
   * *unasked*. Omitted ⇒ unasked, the same optional-field pattern as above, so
   * no existing call site changes a character.
   */
  summary?: SummaryState;
  /**
   * 🔴 W43 · **Every origin whose top frame told us its capture hook is not
   *    working** (`lib/hook-status.ts`), newest first.
   *
   * This is the field that turns "the stage stayed empty" from an ambiguity into
   * a fact: before W43 a page where nothing of ours ran produced exactly what a
   * page where the user opened no conversation produces, and no surface of the
   * extension could tell them apart.
   *
   * Omitted ⇒ this load did not look (the same optional-field pattern as the
   * fields above). An unreadable storage snapshot reads as an empty list here, the
   * same rule `failures` follows: at that point nothing is known about any origin,
   * and the alternative — a note claiming a failure that may not exist — would be
   * worse than the silence it replaces.
   */
  hookStatus?: HookStatusRecord[];
  /**
   * 🔴 W69 · **When a live capture from each platform was last confirmed in the
   *    archive** (`lib/live-capture.ts`), newest first.
   *
   * The field that turns the note above from an observation into evidence. W68
   * measured what a page's hook *is* on the three origins that report
   * `hook-was-replaced` and could not measure whether conversations were still
   * being archived, because no instrument recorded an arrival: the one
   * per-delivery store, `cs_last_delivered_v1`, has no time field at all. What
   * the popup reads here is the row that does.
   *
   * 🔴 W69b · Each row is two facts and the note names both: its `at` is the time
   *    of the last confirmation (an unchanged re-send moves it), and its `count`
   *    is how many captures are on record as **newly stored** (only a delivery
   *    moves it). The count is not a count of arrivals — see
   *    `LiveCaptureRecord.count` for why that distinction had to be made.
   *
   * Omitted ⇒ this load did not look, and an empty list ⇒ there is no row for
   * that platform. **Both mean the same thing and must be worded as it**: "no
   * capture from that platform has been recorded", which is a gap in the record
   * and not a measurement that none arrived. No reader invents a row, and a row
   * that exists is printed as it is — a `count` of 0 in a row is not that absence,
   * and is not rounded up either.
   */
  liveCapture?: LiveCaptureRecord[];
  /**
   * 🔴 W47 · **A report a page sent that background received and did not record,
   *    and why** (`lib/hook-status.ts`'s `HookDeclineRecord`).
   *
   * The other half of the field above, and it exists because the two states were
   * one state: a page whose observation was *declined* left exactly the same thing
   * behind as a page that never sent one — nothing. On the machine W47 is about, a
   * page reported `hook-was-replaced` every 5 seconds and every one of those
   * reports was refused by the origin check; what the user could look at was a
   * blank, so the failure was chased in fourteen wrong directions.
   *
   * Omitted or null ⇒ nothing has been declined (or this build has not looked) —
   * and like `hookStatus`, `null` here must not be worded as anything else.
   */
  hookDecline?: HookDeclineRecord | null;
  /**
   * 🔴 W54b · **The registry's eviction record** (`cs_backfill_evicted_v1`),
   * channel-filtered (`evictionLogOf`, lib/backfill/alarm.ts): one entry for
   * each seat the target registry's eight-row cap has pushed off — platform,
   * scope, reason, when — newest first, with the count of records the
   * receipt's own bound has pushed off before them.
   *
   * Before W54b the eviction had no durable record at all: the writer's local
   * `dropped` array was discarded the moment the call returned, so once the
   * header was removed with the row, nothing observable identified the
   * evicted target or why it left — a silent eviction is the one thing the
   * registry's cap must never perform.
   *
   * Omitted or null ⇒ nothing to name (no record at the key, an unreadable
   * one, or none for a platform this channel serves) — the same
   * optional-field rule as the fields above, so an existing call site needs
   * no edit.
   */
  evictions?: EvictionLog | null;
}

/**
 * 🔴 W30 · What the popup knows about the stage summary.
 *
 * `failed` is not "zero sessions": it is "no answer", and the two must never
 * render as the same sentence. `reason` is the wire-level reason code, kept so
 * the wording can distinguish "the host is not installed" from "the host
 * refused" without re-parsing a sentence.
 */
export type SummaryState =
  | { kind: 'answer'; summary: StageSummary }
  | {
      kind: 'failed';
      reason: UndeliveredReason;
      detail?: string;
      /** True when the installed host predates §6.4 (a `bad-request` nack). */
      olderHost: boolean;
    }
  | { kind: 'unasked' };

/** How the outbox is presented: only the numbers the UI needs, never the payload. */
export interface PopupOutbox {
  pending: number;
  rejected: number;
  bytes: number;
  capacityBytes: number;
  full: boolean;
  /** 🔴 EXT-12 · At or above 80% of capacity (the backfill pause line). */
  nearFull: boolean;
  rejectedKinds: Array<{ kind: string; count: number }>;
  rejectedSamples: Array<{ kind: string; detail: string }>;
}

/** How many rejected entries to list in plain language — beyond that, go read the export file, not the popup. */
export const MAX_REJECTED_SAMPLES = 5;

/**
 * 🔴 Pure: outbox entries → the few numbers and refusal words the popup
 * displays. The render layer never walks the entries, and the payload never
 * comes along: the wording needs counts, kinds and the rejecting nack's own
 * detail sentence — never conversation bytes.
 */
export function summarizeOutbox(
  entries: readonly OutboxEntry[],
  capacityBytes: number = OUTBOX_CAPACITY_BYTES,
): PopupOutbox {
  const rejected = entries.filter((e) => e.state === 'rejected');
  const counts = new Map<string, number>();
  for (const entry of rejected) {
    const kind = entry.rejectKind ?? entry.lastError ?? ui.OUTBOX_KIND_UNKNOWN;
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
  }
  const bytes = entries.reduce((sum, e) => sum + (Number.isFinite(e.bytes) ? e.bytes : 0), 0);
  return {
    pending: entries.filter((e) => e.state === 'pending').length,
    rejected: rejected.length,
    bytes,
    capacityBytes,
    full: bytes >= capacityBytes,
    nearFull: bytes >= capacityBytes * OUTBOX_NEAR_FULL_FRACTION,
    rejectedKinds: [...counts.entries()]
      .map(([kind, count]) => ({ kind, count }))
      .sort((a, b) => (b.count - a.count) || a.kind.localeCompare(b.kind)),
    rejectedSamples: rejected.slice(0, MAX_REJECTED_SAMPLES).map((entry) => ({
      kind: entry.rejectKind ?? ui.OUTBOX_KIND_UNKNOWN,
      // W205c · the rejecting nack's own sentence first — for an
      // install-conflict it is the only place the fix is written down — with
      // the pre-W205c `reason:kind` code as the fallback for entries rejected
      // before the detail was kept. 🔴 Never the payload / URL / conversation body.
      detail: (entry.rejectDetail ?? entry.lastError ?? ui.OUTBOX_DETAIL_MISSING).slice(0, 200),
    })),
  };
}

/** The aggregated failure list. `entries` is already sorted newest first. */
export interface FailureSummary {
  entries: FailureEntry[];
  /** How many earlier failures were dropped for exceeding the cap. 🔴 Never a silent truncation. */
  dropped: number;
}

/** One language choice in the popup's selector. */
export interface LocaleOption {
  value: UiLocale;
  /** Written in its own language, so a user who cannot read the current one can still find theirs. */
  label: string;
}

export interface PopupView {
  /** Line 1: what state the switch itself is in. */
  status: string;
  /** W2: the delivery-channel line. Connected ⇒ stage / machine / host version; not ⇒ a named reason + the fix command. */
  channel: string;
  /** W2: the outbox line (waiting / rejected / capacity). null when the outbox is empty and not full. */
  outbox: string | null;
  /** W2: the backfill-paused line (host unreachable). null when not paused. */
  pause: string | null;
  /** W2: the export button's wording and visibility. */
  exportFile: { label: string; visible: boolean };
  /** W2: the note about the most recent export; "never" when there has not been one. */
  lastExport: string;
  /**
   * 🔴 C20 · Line 2: **when something was not stored, this line must appear.**
   * It is null when there are no failures (that is when "everything is fine" is
   * the truth). Its position before "is it running" is deliberate: a leg running
   * smoothly must not paper over "something was lost".
   */
  failures: string | null;
  /** Line 3: 🔴 whether it is actually running. */
  running: string;
  /** Line 3: which gate it is stuck on and what is missing. null when nothing is. */
  missing: string | null;
  /** Line 4: progress (reuses C11). */
  progress: string;
  /**
   * 🔴 C22 · Line 5: **which platforms can have their history backfilled and
   * which cannot, for now.**
   *
   * Why this line has to exist: a user installs the extension and turns the
   * switch on, and then the platform they actually use does not move a single
   * conversation — to them that is indistinguishable from "it is broken".
   * The live leg supports 5 platforms and the backfill leg only 1; not saying so
   * leaves the user staring at a progress bar that never moves, guessing.
   *
   * 🔴 It is **derived from the same two tables** in lib/backfill/enumerate.ts:
   *    the platform list is not retyped here, so whoever fills in a platform
   *    changes this wording automatically instead of letting it drift.
   */
  coverage: string;
  /**
   * 🔴 W30 · The one summary line: what the host counts in the stage (last
   * `window_hours` and in total, split by harness) and when the last successful
   * push was. An unknown part says so in the line; the reason is in the notes.
   */
  summary: string;
  /**
   * 🔴 W30 · The "Open dashboard" button. Disabled — with the reason stated —
   * when there is no usable answer from the host, because a button that cannot
   * do anything must not look like one that can.
   */
  dashboard: { label: string; enabled: boolean; reason: string | null };
  /** Supplementary notes, possibly empty. */
  notes: string[];
  toggle: { label: string; checked: boolean; disabled: boolean };
  /**
   * 🔴 EXT-12 · The persistent "Only in this browser — not a backup yet" notice.
   * Present (non-null) exactly when the outbox holds undelivered captures and
   * the host is not answering — captures exist only inside this browser.
   */
  onlyInBrowser: { title: string; reason: string } | null;
  /**
   * 🔴 EXT-13 · The identity-conflict repair card, or null.
   *
   * Present only when the host *says* this install id is shared. It is never
   * inferred here: the extension cannot see the other copy, and a card shown on
   * a guess would ask the user to rotate an identity for a reason that does not
   * exist — the one action in this popup that is not reversible from the UI.
   */
  identityRepair: {
    title: string;
    body: string;
    kept: string;
    history: string;
    action: { label: string; visible: boolean };
  } | null;
  /**
   * 🔴 EXT-12 · The onboarding card, present when the extension has never
   * connected (`neverConnected`) and there is content waiting: what this is, why
   * a local helper, the one-line installer, and Export now. The `command` is the
   * exact text the copy button copies.
   */
  firstRun: {
    active: boolean;
    title: string;
    body: string;
    whyHelper: string;
    whatNow: string;
    installLabel: string;
    command: string;
    copy: string;
    copied: string;
    exportNow: string;
  } | null;
  /** 🔴 EXT-12 · The outbox usage bar (bytes vs capacity). `null` when the outbox is not readable. */
  outboxBar: {
    pct: number;
    nearFull: boolean;
    full: boolean;
    caption: string;
    stateLine: string | null;
  } | null;
  /** 🔴 EXT-12 · "Delivered N captures to the archive when the host connected." null when not shown. */
  delivered: string | null;
  /** 🔴 C20 · The "got it / clear the failure list" button. Hidden when there are no failures. */
  clearFailures: { label: string; visible: boolean };
  /**
   * 🔴 C33 · The "start backfilling this platform" button. **Only appears when
   * there IS a usable channel and there are NO targets yet.**
   *  · targets exist ⇒ not shown: its job is already being done, and a permanent
   *    button is just noise;
   *  · no channel ⇒ not shown: pressing it cannot register "a platform that is
   *    live right now", so it would be a lie.
   */
  startBackfill: { label: string; visible: boolean };
  /** The popup's language selector: its label, its choices and the current value. */
  locale: { label: string; options: LocaleOption[]; value: UiLocale };
}

/** The switch row's fixed wording. The switch only means "the user agreed", never "it is running". */
export function toggleLabel(): string {
  return t('popup.toggle.label');
}

/** The clear button's fixed wording. "Got it" rather than "retry" — pressing it re-fetches nothing. */
export function clearFailuresLabel(): string {
  return t('popup.clearFailures.label');
}

/** An empty list. A constant for models, so nobody hand-assembles one. */
export const NO_FAILURES: FailureSummary = { entries: [], dropped: 0 };

/**
 * 🔴 C33 · The fixed wording for that button.
 * "Start backfilling **this** platform" — *this* means the platform the live
 * channel currently belongs to, not "all platforms" and not "all your accounts".
 * Pressing it does exactly one thing: record it as a backfill target.
 */
export function startBackfillLabel(): string {
  return t('popup.startBackfill.label');
}

/**
 * 🔴 The selector's choices, each labelled in its own language. `Auto` follows
 * the browser; the other two are the two shipped catalogs. The labels come
 * from the catalog rather than from literals here so that they read the same no
 * matter which language is active — a user who switched to English by mistake
 * must still be able to find their own language in the list.
 */
export function localeOptions(): LocaleOption[] {
  return [
    { value: 'auto', label: t('popup.locale.auto') },
    { value: 'en', label: t('popup.locale.english') },
    { value: 'zh_CN', label: t('popup.locale.chinese') },
  ];
}

/**
 * 🔴 The criterion for the button appearing, in **exactly one place** (the popup
 * and the tests share it; nobody writes their own). A usable channel AND no
 * backfill targets. Both are required.
 */
export function canStartBackfillHere(model: PopupModel): boolean {
  if (!model.liveTarget) return false;
  // An omitted targetCount ⇒ "we do not know whether there are any" ⇒ treat as
  // there being some ⇒ do not show. Better one button too few.
  return model.targetCount === 0;
}

/**
 * The delivery-channel line.
 * 🔴 Three values, none of which may be confused with another:
 *  · asked last time, host answered ⇒ report stage / machine / version faithfully;
 *  · asked last time, host did not answer ⇒ a named reason + the fix command
 *    (using the stage we knew last);
 *  · never asked ⇒ say "never asked" as-is, never guess a "probably fine".
 */
export function channelLine(model: PopupModel): string {
  const status = model.nativeHost;
  if (!status) return ui.channelNoCheck();
  return status.ok ? ui.channelConnected(status) : ui.channelDisconnected(status);
}

/** The outbox line. Empty and not full ⇒ null (then "nothing to send" is the whole truth and need not take a line). */
export function outboxLine(model: PopupModel): string | null {
  const box = model.outbox;
  if (box === undefined) return null;
  if (box === null) return ui.outboxUnreadable();
  if (box.pending === 0 && box.rejected === 0 && !box.full) return null;
  return ui.outboxLine(box);
}

/** The backfill-paused line. Not paused ⇒ null. */
export function pauseLine(model: PopupModel): string | null {
  const pause = model.hostPause;
  if (!pause) return null;
  return ui.backfillPaused(pause.at, pause.reason, pause.detail);
}

// ---------------------------------------------------------------------------
// 🔴 EXT-12 · Extension-only (no CLI / host known on this machine)
// ---------------------------------------------------------------------------

/**
 * 🔴 EXT-12 · **Is the CLI known to exist on this machine?**
 *
 * This is the only licence the popup ever has to print a `chat-stasher …`
 * command. It is a question about **positive evidence**, because the helper's
 * absence can never be proven: `hello`'s failure reasons are `no-runtime-api`,
 * `timeout`, `send-failed`, `malformed-response` and `nack`
 * (lib/native-host.ts), and none of them distinguishes "no helper is installed"
 * from "a helper is installed and did not answer". What *is* provable is the
 * other direction — a `hello` that succeeded proves a host exists, and the host
 * is installed by the CLI:
 *
 *   · `ok` right now ⇒ it answered just now ⇒ the CLI exists.
 *   · `lastKnownStage != null` ⇒ it answered at some point (host-status.ts:102
 *     writes it on success, :94/:111 carry it across failures) ⇒ the CLI exists.
 *
 * Anything else — including no record at all, which is "we have not looked", not
 * "there is nothing there" — is **not** evidence, so no `chat-stasher …` command
 * may be shown. The one-line installer is shown instead, which is the correct
 * first step for a user who may have no CLI (topology principle 8).
 */
export function cliKnown(model: PopupModel): boolean {
  const host = model.nativeHost;
  if (host === undefined || host === null) return false;
  if (host.ok) return true;
  return host.lastKnownStage != null;
}

/**
 * 🔴 EXT-12 · Has the host **never** answered a `hello` on this machine?
 *
 * The whole "extension-only" distinction hangs on this one predicate: "never
 * connected" (onboarding — the helper was never installed as far as anything
 * here can tell) is a different state from "was connected, now broken" (an
 * alarm). It is exactly the negation of `cliKnown` above, deliberately: the two
 * must never disagree, and the evidence for both is the same single fact.
 *
 * A model with no host record reads as never-connected. That is the honest
 * direction here rather than a default: the popup probes on every open, so "no
 * record" means the probe has not landed (or could not run), and when the popup
 * does not know, it must not assume a CLI the user may not have — it shows the
 * installer, which is a step that is correct either way.
 */
export function neverConnected(model: PopupModel): boolean {
  return !cliKnown(model);
}

/**
 * 🔴 EXT-12 · Are there captures that live **only in this browser**?
 *
 * True when the outbox holds undelivered captures AND the host is not answering
 * right now — i.e. they cannot be handed to the archive, so "not a backup yet"
 * is the honest sentence. An unreadable outbox (IndexedDB absent) is unknown,
 * not "empty", so it does not trigger the notice.
 */
export function extensionOnlyActive(model: PopupModel): boolean {
  const box = model.outbox;
  if (box === undefined || box === null) return false;
  const hasUndelivered = box.pending > 0 || box.rejected > 0;
  if (!hasUndelivered) return false;
  const host = model.nativeHost;
  return host === undefined || host === null || !host.ok;
}

/** 🔴 EXT-12 · The persistent "Only in this browser — not a backup yet" notice, or null. */
export function onlyInBrowserView(model: PopupModel): PopupView['onlyInBrowser'] {
  if (!extensionOnlyActive(model)) return null;
  return {
    title: ui.onlyInBrowserTitle(),
    reason: ui.onlyInBrowserReason(neverConnected(model)),
  };
}

/**
 * 🔴 EXT-13 · The repair card for an install id the host has proved is shared.
 *
 * All three sentences are load-bearing, and each answers a question a user will
 * otherwise have to guess at:
 *
 * · what happened — the profile was copied (or restored) and now two live
 *   copies report under one identity, so neither can be told from the other;
 * · whether anything was lost — nothing was: the host refused the deliveries
 *   rather than filing them under a profile it cannot name, so the captures are
 *   still queued and go out once this profile has an identity of its own;
 * · whether repairing rewrites history — it does not: everything already
 *   archived keeps the identity it was stamped with.
 *
 * `visible` is always true when the card is present: the card *is* the offer,
 * and a card without its button would state a problem with no way to act.
 */
export function identityRepairView(model: PopupModel): PopupView['identityRepair'] {
  if (model.identityConflict !== true) return null;
  return {
    title: ui.identityConflictTitle(),
    body: ui.identityConflictBody(),
    kept: ui.identityConflictKept(),
    history: ui.identityConflictHistory(),
    action: { label: ui.identityRekeyLabel(), visible: true },
  };
}

/**
 * 🔴 EXT-12 · The onboarding card. Present when the extension has never connected
 * and there is content waiting to be saved: it is the first thing a user in this
 * state needs — what this is, why a local helper, how to install it in one line,
 * and the export escape hatch. `command` is the exact text the copy button copies.
 */
export function firstRunView(model: PopupModel): PopupView['firstRun'] {
  if (!neverConnected(model) || !extensionOnlyActive(model)) return null;
  return {
    active: true,
    title: ui.firstRunTitle(),
    body: ui.firstRunBody(),
    whyHelper: ui.firstRunWhyHelper(),
    whatNow: ui.firstRunWhatNow(),
    installLabel: ui.firstRunInstallLabel(),
    command: ui.installerCommand(),
    copy: ui.copyLabel(),
    copied: ui.copiedLabel(),
    exportNow: ui.exportNowLabel(),
  };
}

/** 🔴 EXT-12 · The outbox usage bar, or null when the outbox is unreadable/unknown. */
export function outboxBarView(model: PopupModel): PopupView['outboxBar'] {
  const box = model.outbox;
  if (box === undefined || box === null) return null;
  const hasAnything = box.pending > 0 || box.rejected > 0 || box.full || box.nearFull;
  if (!hasAnything) return null;
  const pct = box.capacityBytes > 0
    ? Math.max(0, Math.min(100, Math.round((box.bytes / box.capacityBytes) * 100)))
    : 0;
  const stateLine = box.full
    ? ui.outboxBarFull()
    : (box.nearFull ? ui.outboxBarNearFull() : null);
  return {
    pct,
    nearFull: box.nearFull && !box.full,
    full: box.full,
    caption: ui.outboxBarLine(box.bytes, box.capacityBytes),
    stateLine,
  };
}

/**
 * 🔴 EXT-12 · "Delivered N…", or null when nothing is on record.
 *
 * 🔴 `at` is rendered, not just carried: the record is written once and never
 *    cleared, so a drain from months ago would otherwise read exactly like one
 *    that just happened. The sentence says *when* the helper connected, which is
 *    what makes a stale delivery honest rather than stale.
 */
export function deliveredView(model: PopupModel): PopupView['delivered'] {
  const rec = model.delivered;
  if (!rec || rec.count <= 0) return null;
  return ui.deliveredNote(rec.count, rec.at);
}

export function exportLine(model: PopupModel): string {
  const rec = model.lastExport;
  return rec ? ui.exportNote(rec) : ui.exportNoHistory();
}

export function renderPopup(model: PopupModel): PopupView {
  const status = statusLine(model);
  const channel = channelLine(model);
  const running = runningLine(model);
  const missing = missingLine(model) || null;
  const progress = progressLine(model) + dotLine(model) + siteStopLine(model);
  const hasFailures = model.failures.entries.length > 0 || model.failures.dropped > 0;
  const box = model.outbox ?? null;
  const hasUndelivered = box !== null && (box.pending > 0 || box.rejected > 0);

  return {
    status,
    channel,
    outbox: outboxLine(model),
    pause: pauseLine(model),
    // "Export undelivered captures": appears only when something has not been
    // delivered — an empty button is pure noise.
    //
    // 🔴 EXT-12 · No extra "and also when the outbox is near-full" clause here.
    //    A spool that is near-full or full is one that has entries in it, so
    //    `hasUndelivered` is already true whenever that clause could fire — it
    //    would have been a second path to the same verdict, and one that reads as
    //    though a full outbox could somehow be empty. The escape hatch a full
    //    outbox needs is this same button, reached by the same condition.
    exportFile: { label: ui.exportButtonLabel(), visible: hasUndelivered },
    lastExport: exportLine(model),
    failures: hasFailures ? failuresLine(model.failures) : null,
    running,
    missing,
    progress,
    coverage: coverageLine(),
    summary: summaryLine(model),
    dashboard: dashboardButton(model),
    notes: notesFor(model),
    clearFailures: { label: clearFailuresLabel(), visible: hasFailures },
    startBackfill: { label: startBackfillLabel(), visible: canStartBackfillHere(model) },
    toggle: {
      label: toggleLabel(),
      checked: model.enabled,
      // 🔴 The switch stays operable while paused: the pause is a problem with
      //    the delivery exit, not "the user may not change their mind". It is
      //    disabled only when storage is unavailable, because then a flip cannot
      //    be saved — and the missing line says why.
      disabled: model.block === 'no-store',
    },
    onlyInBrowser: onlyInBrowserView(model),
    identityRepair: identityRepairView(model),
    firstRun: firstRunView(model),
    outboxBar: outboxBarView(model),
    delivered: deliveredView(model),
    locale: {
      label: t('popup.locale.label'),
      options: localeOptions(),
      value: currentUiLocale(),
    },
  };
}

function statusLine(model: PopupModel): string {
  if (model.block === 'host-paused') return t('popup.status.hostPaused');
  if (model.enabled) return t('popup.status.on');
  return t('popup.status.off');
}

/**
 * 🔴 The most important function in this file.
 * Every branch must let the user see "running / not running", and there must be
 * **no vague third answer**.
 */
function runningLine(model: PopupModel): string {
  switch (model.block) {
    case 'no-store':
      return t('popup.running.noStore');
    case 'disabled':
      return t('popup.running.disabled');
    case 'host-paused':
      // 🔴 W2 · This replaced C12's download-paused: there is now exactly one
      //    reason to pause — this machine's host is unreachable. Not one debt
      //    was moved, and it carries on from the same item once the host answers.
      return t('popup.running.hostPaused');
    case 'outbox-near-full':
      // 🔴 EXT-12 · A congested delivery exit, but not the host being down: the
      //    outbox (the live-capture spool) is near its cap and a healthy host
      //    would be draining it. The non-urgent producer pauses; the urgent one
      //    (live capture) does not.
      return t('popup.running.outboxNearFull');
    case 'no-targets':
      // 🔴 C30 · This and 'no-http-port' are **two different things** and must
      //    be two different sentences: the channel may be perfectly connected
      //    (a platform page is open), but we do not even know "which account,
      //    which platform to start from" — the registry is empty.
      // 🔴 C32 · The last half-sentence is deliberate: this line only says "not
      //    running", and whoever finishes reading it asks "so what do I do" —
      //    the answer is on the very next line, so it points them there rather
      //    than letting them think this is all there is.
      return t('popup.running.noTargets');
    case 'no-http-port':
      // 🔴 This branch is the heart of C18, and C19 did not remove it: switch on
      //    but not one conversation being fetched has to be said as-is. Only the
      //    reason changed — it is now "no platform page is open".
      return t('popup.running.noHttpPort');
    case null:
      // 🔴 All four gates passed = switch on + storage present + not paused +
      //    **there really is a live, logged-in platform tab to fetch through
      //    right now**. The alarm is already running too (created when the
      //    switch was turned on). Only at this point may "archiving" be said.
      // 🔴 W16 · The rate is no longer one number, so it can no longer be
      //    stated as one number. The popup says the *range* the tick gap is
      //    drawn from and the ceiling the daily cap is drawn under, and never a
      //    figure the leg does not actually honour: the old text promised
      //    "every 5 minutes", which was true then and would now be a lie.
      return t('popup.running.active', {
        minMinutes: BACKFILL_TICK_DELAY_MIN_MINUTES,
        maxMinutes: BACKFILL_TICK_DELAY_MAX_MINUTES,
        maxPerDay: DAILY_CAP_MAX,
        minIntervalSeconds: Math.round(DEFAULT_DETAIL_PACE.minIntervalMs / 1000),
      });
  }
}

function missingLine(model: PopupModel): string {
  switch (model.block) {
    case 'no-store':
      return t('popup.missing.noStore');
    case 'no-http-port':
      // 🔴 C19 changed the **reason** this wording gives, because the reason
      //    really changed: there is production injection for the port now, but
      //    it has to borrow an open, logged-in platform page. No page open means
      //    no channel.
      return t('popup.missing.noHttpPort');
    case 'no-targets':
      // 🔴 C32 · This one has to say the whole thing. C30 already got "not
      //    running" right, but the user's next question is "then what do I do to
      //    make it start?" — not answering it makes an honest sentence
      //    indistinguishable from "it is broken".
      //
      //    None of the three may be missing, and tests/c32-coldstart.test.ts
      //    pins each one:
      //      1. THE ACTION — "please wait" does not count;
      //      2. WHY — this is not a system limitation, it is a privacy promise:
      //         we do not guess your account;
      //      3. NO PROMISE WE CANNOT KEEP — we have no rate model, so never
      //         "it will start within a few minutes".
      //
      //    🔴 This is **only wording**. A registration still requires a real
      //    capture first; that is deliberate in alarm.ts:80-87 (when the alarm
      //    wakes the SW is brand new, with no tab and no account, and the only
      //    information that does not have to be invented is the one the live leg
      //    is holding), and nothing here changes it.
      //
      //    🔴 C33 · There is **one more route** now: the user can press the button
      //    and say outright "backfill this platform". So when the button is
      //    present it has to be mentioned — a button sitting on screen while the
      //    text only says "you have to send a message first" would be the UI
      //    arguing with itself. With no button (no channel) that sentence does
      //    not appear at all, so it never points at something that is not there.
      return (canStartBackfillHere(model)
        ? t('popup.missing.noTargets.buttonHint', { button: startBackfillLabel() }) + '\n'
        : '')
        + t('popup.missing.noTargets.body');
    case 'host-paused':
      // 🔴 EXT-12 · Two histories, two sentences, and the choice between them is
      //    whether any evidence says a CLI exists here. With none, naming the
      //    `chat-stasher install-native-host …` command would instruct the user
      //    to run a program that may not be installed — so the never-connected
      //    half points at the one-line installer instead.
      return neverConnected(model)
        ? t('popup.missing.hostPausedNeverConnected')
        : t('popup.missing.hostPaused');
    case 'outbox-near-full':
      return t('popup.missing.outboxNearFull');
    case 'disabled':
    case null:
      return '';
  }
}

/**
 * 🔴 C20 · The failure-list line. Three things must all be said:
 *   1. **how many were not stored** (the number comes from real entries, never an estimate);
 *   2. **no automatic retry** (that is a product decision the user has to know,
 *      or they will assume waiting fixes it);
 *   3. how many earlier entries the cap dropped (say it when it is non-zero —
 *      🔴 never a silent truncation).
 * 🔴 This line **does not guess a cause** (the C12 rule) — the specific reason
 *    codes are listed one by one in the notes below, and each states only the
 *    fact we observed.
 */
function failuresLine(summary: FailureSummary): string {
  const n = summary.entries.length;
  if (summary.dropped > 0) {
    return t('popup.failures.headDropped', { count: n, max: MAX_FAILURES, dropped: summary.dropped });
  }
  return t('popup.failures.head', { count: n });
}

/** Timestamp → a local-time string. A non-finite input is reported as unknown, never invented. */
function stampOf(at: number): string {
  if (!Number.isFinite(at)) return t('common.unknownTimeShort');
  try {
    return new Date(at).toISOString().replace('T', ' ').slice(0, 19) + ' UTC';
  } catch {
    return t('common.unknownTimeShort');
  }
}

function failureNote(summary: FailureSummary): string {
  const lines = [
    t('popup.failureNote.title'),
    ...summary.entries.map(
      (e) => t('popup.failureNote.row', {
        platform: e.platform,
        shortId: e.shortId,
        reason: describeFailureReason(e.reason),
        at: stampOf(e.at),
      }),
    ),
    '',
    t('popup.failureNote.retry'),
    t('popup.failureNote.ledger'),
    t('popup.failureNote.clear'),
  ];
  return lines.join('\n');
}

/**
 * 🔴 W54b · One eviction reason, in words.
 *
 * `'registry-cap'` is the only code this build writes on the eviction record.
 * A code this build does not know comes from a *newer* build and prints as
 * itself, never rounded into a guess — the rule `describeFailureReason` and
 * `describeTickReason` both follow.
 */
export function describeEvictionReason(reason: string): string {
  if (reason === 'registry-cap') return t('popup.notes.evictions.reason.registryCap');
  return t('popup.notes.evictions.reason.other', { reason });
}

/**
 * 🔴 W54b · **The registry's recorded evictions, said out loud.**
 *
 * The popup is the one surface that reads the registry and everything beside
 * it, and until this note it was the one place an eviction was *least*
 * visible: the row is gone from the registry, its header was removed with it
 * (W54), and since W49b the popup hides headers whose scope is not registered
 * — three arrangements of "absent" that together say nothing at all. The
 * eviction record is what turns that absent-shaped silence into a named fact:
 * which target lost its seat, why, and when — a receipt, never a verdict.
 *
 * The note restates the record; it infers nothing. The `dropped` sentence is
 * printed only when the receipt's own bound has pushed records off it, the
 * same never-a-silent-truncation rule the failure list's wording follows.
 */
function evictionNote(log: EvictionLog): string {
  const lines = [
    t('popup.notes.evictions.title', { count: log.entries.length, max: MAX_TARGET_ENTRIES }),
    ...log.entries.map(
      (entry) => t('popup.notes.evictions.row', {
        platform: entry.platform,
        scope: entry.scope,
        reason: describeEvictionReason(entry.reason),
        when: stampOf(entry.at),
      }),
    ),
  ];
  if (log.dropped > 0) {
    lines.push(t('popup.notes.evictions.dropped', {
      count: log.dropped,
      kept: MAX_EVICTED_ENTRIES,
    }));
  }
  return lines.join('\n');
}

/**
 * 🔴 C30 · "Did the alarm ever wake up, and what did that tick do?"
 *
 * Why this section has to exist: the status line describes the gates **right
 * now**, while the user's real question is "what has it been doing for the last
 * few hours". Before C30 that answer existed nowhere — the alarm woke every 5
 * minutes and silently skipped, reporting no error and leaving no trace.
 * 🔴 This only restates the record in storage; it infers nothing.
 */
function lastTickNote(rec: BackfillTickRecord | null): string | null {
  if (!rec) return t('popup.lastTick.none');
  const when = stampOf(rec.at);
  // 🔴 W62b · **A record written before the tick's sweep concluded is not a
  //    verdict on that tick, and it may not be printed as one.**
  //
  // The provisional trace W62 writes carries `ran: false` and the gate's own
  // reason, because at that instant neither has been decided any further — so
  // every sentence below would read it out as a finished skip ("that tick did
  // nothing at all — no-http-port") over a tick that was still running. That is
  // the same shape of error as reading `null` as "never swept": a state that
  // means "not yet" printed as a state that means "no".
  //
  // 🔴 It replaces the head rather than appending to it. The head is not a
  //    weaker fact to lead with; it is the *wrong* fact — `ran: false` here says
  //    "this tick never reached the run", which is true only of the moment the
  //    record was written, and the sentence a person actually needs is that the
  //    tick had not finished when the record was last written.
  //
  // This is the normal case for exactly one tick at a time and it is not an
  // error state: the record is overwritten in the same tick whenever the tick
  // gets to finish, and the tick is only prevented from finishing by the worker
  // being reclaimed, the sweep throwing, or the final write failing. Reaching
  // this line at all is therefore information — it says the last wake did not
  // complete — which is why it is a sentence and not a suppressed blank.
  if (isSweepNotConcluded(rec.tabSweep)) {
    return t('popup.lastTick.unfinished', { when, targets: rec.targets });
  }
  const head = rec.ran
    ? t('popup.lastTick.ran', { when, targets: rec.targets })
    : t('popup.lastTick.skipped', {
      when,
      reason: describeTickReason(rec.reason),
      targets: rec.targets,
    });
  // 🔴 W36b · **"It ran" and "it got anywhere" are different sentences.** A run
  //    that halts on a record it cannot read returns a report like any other, so
  //    `ran: true` used to be the whole story the popup told — and the one thing
  //    the user needed (this leg is stopped, here is why) was in the trace and
  //    printed nowhere. The trace now carries the run's own halt, and this is
  //    where it is read back out.
  if (!rec.halted) return head;
  // 🔴 W45 · One reason reads badly in the generic form, and it is the one that
  //    means "rows are provably gone". `popup.lastTick.halted` says "the tick
  //    stopped before it could finish", which is true but leaves out the only two
  //    facts a user needs: that this was a *loss* rather than a pause, and that the
  //    scope was reset so the list is read again. It gets its own sentence for the
  //    same reason `org-ambiguous` did — a named reason whose wording is the
  //    `other` fallback's is not really named.
  if (rec.halted === 'ledger-mismatch') {
    return `${head}\n${t('popup.lastTick.ledgerMismatch', {
      detail: rec.detail ?? t('common.unknownShort'),
    })}`;
  }
  return `${head}\n${t('popup.lastTick.halted', {
    reason: rec.halted,
    detail: rec.detail ?? t('common.unknownShort'),
  })}`;
}

/** Named outcome → one plain sentence. 🔴 Each one must read differently, or the naming is pointless. */
export function describeTickReason(reason: string): string {
  switch (reason) {
    case 'no-targets':
      return t('tick.reason.noTargets');
    case 'no-http-port':
      return t('tick.reason.noHttpPort');
    case 'no-runnable-target':
      // 🔴 W76 · The registry is not empty and the channel is not the problem: the
      //    walk reached its end without finding a target it was allowed to run.
      return t('tick.reason.noRunnableTarget');
    case 'scope-asked':
      // 🔴 W76b · Nothing ran, and the reason is not that nothing could: the tick
      //    asked a platform which account to read (W31c) and that question was the
      //    whole of its work — no other platform is served on a wake that has
      //    already put a request to one. Named rather than folded into
      //    `noRunnableTarget`, because a reader who is told "none of them could
      //    run" would look in the wrong place for why the wake went where it did.
      return t('tick.reason.scopeAsked');
    case 'disabled':
      return t('tick.reason.disabled');
    case 'no-store':
      return t('tick.reason.noStore');
    case 'host-paused':
      return t('tick.reason.hostPaused');
    case 'outbox-near-full':
      return t('tick.reason.outboxNearFull');
    case 'already-running':
      return t('tick.reason.alreadyRunning');
    case 'ran':
      return t('tick.reason.ran');
    default:
      // 🔴 An unrecognised outcome is reported verbatim; never swallow one we have not seen.
      return t('tick.reason.unknown', { reason });
  }
}

/** Message names may hold no hyphen (Chrome refuses the whole extension). */
const SITE_STOP_WORDS = {
  'rate-limited': 'siteStop.rateLimited',
  'login-refused': 'siteStop.loginRefused',
  'needs-a-person': 'siteStop.needsAPerson',
  failures: 'siteStop.failures',
} as const;

function siteStopLine(model: PopupModel): string {
  return (model.siteStops ?? []).map(({ platform, why, until }) => t('progress.siteStop', {
    platform,
    reason: t(SITE_STOP_WORDS[why]),
    time: new Date(until).toLocaleString(),
  })).join('');
}

function callLine(calls: DotSummary['calls']): string {
  if (!calls) return '';
  const { stored, waiting, unavailable, paused } = calls;
  return t('progress.dotCalls', { stored, waiting, unavailable })
    + (paused === null ? '' : t('progress.dotPaused', { reason: paused }));
}

function assetLine(assets: DotSummary['assets']): string {
  if (!assets) return '';
  const { stored, waiting, unavailable, paused } = assets;
  return t('progress.dotAssets', { stored, waiting, unavailable })
    + (paused === null ? '' : t('progress.dotPaused', { reason: paused }));
}

function dotLine(model: PopupModel): string {
  if (!model.dot) return '';
  const { captured, pending, paused } = model.dot;
  return t('progress.dot', { captured, pending })
    + (paused === null ? '' : t('progress.dotPaused', { reason: paused }))
    + callLine(model.dot.calls) + assetLine(model.dot.assets);
}

function progressLine(model: PopupModel): string {
  // 🔴 The single source of progress wording. This file does no percentage arithmetic.
  if (!model.state) return t('popup.progress.notStarted');
  // 🔴 W13: `now` is passed through so the transient-retry prefix's "about M
  //    minutes" and the note below can never disagree — both are computed from the
  //    same instant, and both are assertable in tests.
  return t('popup.progress.line', { progress: formatProgress(progressOfHeader(model.state), model.now ?? Date.now()) });
}

/**
 * 🔴 C22 · The backfill-coverage line. Three things must all be said:
 *   1. **which platforms can have their history backfilled** (the list comes from BACKFILL_PLANS, not retyped);
 *   2. **which cannot, for now** (the list comes from BACKFILL_UNSUPPORTED);
 *   3. **cannot ≠ broken ≠ no history** — this must be written into the wording,
 *      because "not moving" reads as "broken" by default.
 * 🔴 This line mentions no progress, no time estimate, and contains no percent sign.
 */
export function coverageLine(): string {
  const yes = BACKFILL_SUPPORTED_PLATFORMS.join(', ');
  const no = BACKFILL_UNSUPPORTED_PLATFORMS.join(', ');
  if (no.length === 0) return t('popup.coverage.all', { yes });
  return t('popup.coverage.partial', { yes, no });
}

// ---------------------------------------------------------------------------
// 🔴 W30 · The stage summary and the dashboard button
// ---------------------------------------------------------------------------

/** How many harness names the summary line shows before it says "and N more". */
export const MAX_SUMMARY_HARNESSES = 5;

/**
 * A duration in the largest unit that is still true.
 *
 * 🔴 It never says "0 minutes": under 90 seconds the honest sentence is "just
 *    now". Nothing here estimates a rate or a time-to-completion; this is an
 *    age of something that already happened.
 */
export function agoText(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return t('common.unknownTimeShort');
  if (seconds < 90) return t('popup.summary.agoJustNow');
  const minutes = Math.round(seconds / 60);
  if (minutes < 90) return t('popup.summary.agoMinutes', { count: minutes });
  const hours = Math.round(minutes / 60);
  if (hours < 48) return t('popup.summary.agoHours', { count: hours });
  return t('popup.summary.agoDays', { count: Math.round(hours / 24) });
}

/**
 * When the last successful push was.
 *
 * 🔴 Three outcomes, and they stay three: an age, "unknown" (with the reason in
 *    the notes), or — when the record's timestamp is in the future — the
 *    timestamp itself, because "in 3 hours" is not an age and pretending
 *    otherwise would hide a disagreement between the clock and the record.
 */
export function pushText(push: TimeState, now: number): string {
  if (push.kind === 'unknown') return t('popup.summary.pushUnknown');
  const seconds = Math.round(now / 1000) - push.unix;
  if (seconds < 0) {
    return t('popup.summary.pushFuture', { at: ui.stamp(push.unix * 1000) });
  }
  return t('popup.summary.pushAgo', { ago: agoText(seconds) });
}

/**
 * The harness split of the window's sessions: "deepseek 3, claude-code 9".
 *
 * 🔴 These are the harness ids **verbatim from the host**, never a prettier name
 *    this file invented — the popup has no authority to rename what it was told.
 *    A bucket whose name was unusable is labelled, not dropped.
 * 🔴 A bucket that is unknown is not listed here; the line says the window
 *    itself is unknown and the note says why.
 */
export function harnessBreakdown(summary: StageSummary): string {
  if (summary.last24h.kind !== 'known') return '';
  const rows: Array<{ label: string; count: number }> = [];
  for (const row of summary.byHarness) {
    if (row.last_24h.kind !== 'known' || row.last_24h.count === 0) continue;
    rows.push({ label: row.harness ?? t('popup.summary.noHarness'), count: row.last_24h.count });
  }
  rows.sort((a, b) => b.count - a.count || a.label.localeCompare(b.label));
  const shown = rows.slice(0, MAX_SUMMARY_HARNESSES);
  const list = shown
    .map((row) => t('popup.summary.harnessEntry', { harness: row.label, count: row.count }))
    .join(', ');
  if (rows.length > shown.length) {
    return t('popup.summary.harnessMore', { list, rest: rows.length - shown.length });
  }
  return list;
}

/**
 * The summary line for the "no usable answer" states: never a zero, always the reason.
 *
 * 🔴 EXT-12 · `neverConnected` decides which of the two `hostMissing` sentences
 *    is used. Both describe the same failure, but one may name a
 *    `chat-stasher install-native-host …` command and the other may not, and the
 *    difference is whether anything has ever proved a CLI exists on this machine.
 *    `olderHost` needs no such split and gets none: a host that answered "unknown
 *    message type" is itself proof that a CLI is installed.
 */
function summaryFailureLine(
  state: Exclude<SummaryState, { kind: 'answer' }>,
  neverConnectedHere: boolean,
): string {
  if (state.kind === 'unasked') return t('popup.summary.unasked');
  if (state.olderHost) return t('popup.summary.olderHost');
  if (state.reason === 'no-runtime-api' || state.reason === 'send-failed') {
    return neverConnectedHere
      ? t('popup.summary.hostMissingNeverConnected')
      : t('popup.summary.hostMissing');
  }
  return t('popup.summary.unavailable', { reason: state.detail || state.reason });
}

/**
 * 🔴 W30 · The one summary line.
 *
 * Every part is either a number the host measured or the word for unknown — no
 * part of it is ever filled in with a plausible default, and a part the host
 * could not read never becomes `0`.
 */
export function summaryLine(model: PopupModel): string {
  const state = model.summary;
  if (!state || state.kind !== 'answer') {
    return summaryFailureLine(state ?? { kind: 'unasked' }, neverConnected(model));
  }
  const summary = state.summary;
  // 🔴 The parentheses around the split live in the catalog, in
  //    `popup.summary.recentNamed` — an unknown or empty split must not leave an
  //    empty `()` on screen, and assembling punctuation here would be a second
  //    place the sentence is decided.
  const breakdown = harnessBreakdown(summary);
  const recent =
    summary.last24h.kind !== 'known'
      ? t('popup.summary.recentUnknown', { hours: summary.windowHours })
      : breakdown.length === 0
        ? t('popup.summary.recent', {
            hours: summary.windowHours,
            count: summary.last24h.count,
          })
        : t('popup.summary.recentNamed', {
            hours: summary.windowHours,
            count: summary.last24h.count,
            list: breakdown,
          });
  const total =
    summary.total.kind === 'known'
      ? t('popup.summary.totalNamed', { count: summary.total.count })
      : t('popup.summary.totalUnknown');
  return t('popup.summary.line', {
    recent,
    total,
    push: pushText(summary.lastPush, model.now ?? Date.now()),
  });
}

/** The button's fixed wording. */
export function dashboardLabel(): string {
  return t('popup.dashboard.label');
}

/**
 * 🔴 W30 · Whether the button can be pressed, and — when it cannot — why.
 *
 * The condition is deliberately narrow: the host must have *answered* §6.4. An
 * answer whose counts are partly unknown still means the host is reachable, so
 * the button stays usable; only "no answer" disables it. A disabled button
 * always carries its reason, so it is never a dead control with no explanation.
 */
export function dashboardButton(model: PopupModel): {
  label: string;
  enabled: boolean;
  reason: string | null;
} {
  const label = dashboardLabel();
  const state = model.summary;
  if (!state || state.kind === 'unasked') {
    return { label, enabled: false, reason: t('popup.dashboard.reason.noAnswer') };
  }
  if (state.kind === 'answer') {
    return { label, enabled: true, reason: null };
  }
  if (state.olderHost) {
    return { label, enabled: false, reason: t('popup.dashboard.reason.olderHost') };
  }
  if (state.reason === 'no-runtime-api' || state.reason === 'send-failed') {
    // 🔴 EXT-12 · The dashboard needs the CLI, so with no evidence that one exists
    //    the reason must not name a `chat-stasher …` command (see `cliKnown`); it
    //    points at the one-line installer instead. `olderHost` above keeps its own
    //    sentence either way — that state proves a host is installed.
    return {
      label,
      enabled: false,
      reason: neverConnected(model)
        ? t('popup.dashboard.reason.hostMissingNeverConnected')
        : t('popup.dashboard.reason.hostMissing'),
    };
  }
  return {
    label,
    enabled: false,
    reason: t('popup.dashboard.reason.failed', { detail: state.detail || state.reason }),
  };
}

/** The reasons behind the summary's unknown parts. Empty when there are none. */
function summaryNotes(model: PopupModel): string[] {
  const state = model.summary;
  if (!state || state.kind === 'unasked') return [];
  if (state.kind === 'failed') {
    return [
      state.olderHost
        ? t('popup.summary.olderHostNote')
        : t('popup.summary.failedNote', { detail: state.detail || state.reason }),
    ];
  }
  const summary = state.summary;
  const notes: string[] = [];
  // 🔴 One note per unknown part, each with the host's own reason. A response
  //    that is complete produces none — there is nothing to explain.
  if (summary.total.kind === 'unknown') {
    notes.push(t('popup.summary.noteTotal', { why: summary.total.why }));
  }
  if (summary.last24h.kind === 'unknown') {
    notes.push(t('popup.summary.noteRecent', { why: summary.last24h.why }));
  }
  if (summary.lastPush.kind === 'unknown') {
    notes.push(t('popup.summary.notePush', { why: summary.lastPush.why }));
  }
  return notes;
}

/**
 * 🔴 W30 · Ask the host for a dashboard and open **exactly** what it answered.
 *
 * The rules this function exists to hold:
 *  1. nothing is opened unless the host answered `ok` — a refusal, a timeout, a
 *     missing host or a malformed response opens nothing at all;
 *  2. the URL is checked with [`parseDashboardUrl`] before it is used, so a
 *     response that is not a loopback URL with a token opens nothing;
 *  3. the opener is called at most once, and only with the host's own URL.
 *
 * `ask` and `open` are parameters so this runs under `node` in the test suite:
 * the popup's own wiring cannot be exercised there, and these three rules are
 * exactly what must not depend on the popup being open in a real browser.
 */
export async function openDashboardTab(
  ask: () => Promise<DashboardResult>,
  // `Promise<unknown>` rather than `Promise<void>`: the real opener is
  // `browser.tabs.create`, which resolves with the created tab and has no
  // business being told to throw that away.
  open: (url: string) => void | Promise<unknown>,
): Promise<{ url: string | null; message: string }> {
  let result: DashboardResult;
  try {
    result = await ask();
  } catch (err) {
    return {
      url: null,
      message: t('popup.dashboard.failed', { detail: (err as Error)?.message ?? String(err) }),
    };
  }
  if (!result.ok) {
    if (result.olderHost) return { url: null, message: t('popup.dashboard.reason.olderHost') };
    return {
      url: null,
      message: t('popup.dashboard.failed', { detail: result.detail || result.reason }),
    };
  }
  const url = parseDashboardUrl(result.url);
  if (url === null) return { url: null, message: t('popup.dashboard.refusedUrl') };
  try {
    await open(url);
  } catch (err) {
    return {
      url: null,
      message: t('popup.dashboard.failed', { detail: (err as Error)?.message ?? String(err) }),
    };
  }
  return { url, message: t('popup.dashboard.opened') };
}

/**
 * 🔴 W36b · One sentence per outcome of the pre-W18 sweep, and they must not be
 * the same sentence. "Moved" is a completed repair; "refused" means the old
 * record is still there and still holding the user's ids, which is the fact the
 * first real-Chrome acceptance could not get at.
 */
function legacyMigrationNote(migration: LegacyMigration): string {
  if (migration.moved < migration.found) {
    return t('popup.notes.legacy.refused', {
      found: migration.found,
      moved: migration.moved,
      reason: migration.refusal?.reason ?? t('common.unknownShort'),
      detail: migration.refusal?.detail ?? t('common.unknownShort'),
    });
  }
  return t('popup.notes.legacy.moved', { count: migration.moved });
}

/** What each platform is missing. Goes into the notes for a user who wants a closer look — the main line gives only the conclusion. */
function coverageNote(): string {
  const lines = [t('popup.coverage.noteTitle')];
  // 🔴 C26 · Platforms that "can list conversations but not fetch bodies yet"
  //    belong here too. They are closer to working, but the user-visible outcome
  //    is still **not one conversation backfilled** — so they belong in this
  //    section and must not be written as if the platform were already supported.
  for (const half of BACKFILL_PARTIAL) {
    lines.push(`· ${t(half.userNoteKey)}`);
  }
  for (const gap of BACKFILL_UNSUPPORTED) {
    lines.push(`· ${t(gap.userNoteKey)}`);
  }
  lines.push('');
  lines.push(t('popup.coverage.noteWhy'));
  return lines.join('\n');
}

/**
 * 🔴 W43 · **One reason code → the sentence a person reads.**
 *
 * A total map over the closed set in `lib/contract.ts`, not a lookup with a
 * fallback: a reason this table does not name must fail `tsc` here rather than
 * reaching a user as its own raw code or, worse, as a sentence about a different
 * fact.
 */
const HOOK_REASON_NOTE_KEYS: Record<HookObservation, string> = {
  [HOOK_REASON_DID_NOT_RUN]: 'popup.notes.hook.reason.didNotRun',
  [HOOK_REASON_DID_NOT_TAKE]: 'popup.notes.hook.reason.didNotTake',
  [HOOK_REASON_WAS_REPLACED]: 'popup.notes.hook.reason.wasReplaced',
};

/**
 * 🔴 W69 · **Which verdict, in words.** A total map over the closed set in
 * `lib/live-capture.ts`, not a lookup with a fallback, and for the same reason as
 * `HOOK_REASON_NOTE_KEYS` above: a verdict this table does not name must fail
 * `tsc` here rather than reaching a user as a raw code or, worse, as a sentence
 * about a different fact.
 */
const HOOK_VERDICT_NOTE_KEYS: Record<CaptureVerdict, string> = {
  [CAPTURE_VERDICT_WORKING]: 'popup.notes.hook.verdict.working',
  [CAPTURE_VERDICT_NOT_WORKING]: 'popup.notes.hook.verdict.notWorking',
  [CAPTURE_VERDICT_UNKNOWN]: 'popup.notes.hook.verdict.unknown',
};

/** Brand casing for the IDs users see in hook diagnostics; unknown IDs stay visible. */
const HOOK_PLATFORM_LABELS: Record<string, string> = {
  chatgpt: 'ChatGPT',
  claude: 'Claude',
  deepseek: 'DeepSeek',
  gemini: 'Gemini',
  grok: 'Grok',
  kimi: 'Kimi',
  perplexity: 'Perplexity',
};

function hookPlatformLabel(platform: string): string {
  return Object.prototype.hasOwnProperty.call(HOOK_PLATFORM_LABELS, platform)
    ? HOOK_PLATFORM_LABELS[platform]!
    : platform;
}

/**
 * A diagnostic is allowed to name an origin, never the page URL that carried
 * it. Records written by this extension already hold an origin; trimming again
 * at the render boundary keeps a malformed or older value from exposing a path,
 * query, or fragment in the popup.
 */
function hookDiagnosticOrigin(value: string): string {
  try {
    const parsed = new URL(value);
    if ((parsed.protocol === 'https:' || parsed.protocol === 'http:') && parsed.origin !== 'null') {
      return parsed.origin;
    }
  } catch {
    // A malformed stored origin is not printed as arbitrary diagnostic text.
  }
  return t('common.unknownShort');
}

/**
 * 🔴 W43 · One origin's hook record, as a sentence — and, since W69, together
 * with the one fact that can settle it.
 *
 * Every observation the record holds is named — they are different facts and the
 * one that matters to a reader (did captures happen and then stop, or did nothing
 * ever run?) differs between them — and the time is printed as the stamp it is,
 * because an observation is only true **as of** that moment: a top frame that
 * verifies afterwards clears the record.
 *
 * 🔴 W69 · **And then what that observation is evidence of, which it is not, on
 *    its own.** The sentence used to read "its live-capture hook is not working.
 *    A conversation you open there is not archived." — a claim about archiving
 *    drawn from an identity check. On chatgpt.com, grok.com and www.kimi.com the
 *    wrapper that replaced ours was measured to forward to the value it captured,
 *    which was ours, so that claim was unsupported on all three. So the note now
 *    prints two facts and the verdict they support, and the verdict comes from
 *    `captureVerdict` in one place: an arrival at or after the observation
 *    settles it as working; an observation that says our hook is not in that page
 *    leaves it broken; and an identity change with nothing on record since is
 *    **unknown** — never rounded into either of the other two.
 *
 * The capture fact is always printed, in all three cases, and it says which of
 * two things it is: a row with a time, or the absence of a row. The absence is
 * worded as a gap in the record, because that is what it is — no reader here
 * invents a zero, so reading the absence as "no captures arrived" would be an
 * unknown recorded as empty, which is the invariant this whole file is built on.
 *
 * 🔴 W69b · **The capture sentence names the two fields separately**, because
 *    they are two facts: the time a capture was last confirmed in the archive
 *    (which an unchanged re-send also moves) and how many are on record as newly
 *    stored (which only a delivery moves). The old sentence said "{count} in
 *    total have been stored" over a count of arrivals, so four views of one
 *    acked conversation read as four stored (R69 §2).
 *
 * 🔴 W69b · **The `working` line names when the current observation began.** The
 *    verdict is decided from the record's *current* observation — the latest one
 *    — and a capture is evidence about it if it came at or after the moment that
 *    observation began, not the moment it was last re-sent. The head line above
 *    prints the re-send (that is when the page last said so); this line prints
 *    the beginning, so the claim can be checked against the two times the note
 *    carries. Both come from `currentObservation`, one definition, so the
 *    sentence cannot disagree with the verdict.
 */
function hookStatusNote(record: HookStatusRecord, live: LiveCaptureRecord | null): string {
  const reasons = record.reasons
    .map((row) => t(HOOK_REASON_NOTE_KEYS[row.reason]))
    .join(' · ');
  const capture = live
    ? t('popup.notes.hook.capture.recorded', {
      captureWhen: ui.stamp(live.at),
      count: live.count,
    })
    : t('popup.notes.hook.capture.noneRecorded');
  // A record the readers accept always has at least one reason
  // (`looksLikeHookStatus` rejects an empty one), so `current` is null only for a
  // hand-built record; `record.at` is then the only time it carries, and the
  // verdict for that same record is `unknown` — a sentence that uses no time.
  const current = currentObservation(record.reasons);
  return [
    t('popup.notes.hook.observed', {
      platform: hookPlatformLabel(record.platform),
      origin: hookDiagnosticOrigin(record.origin),
      reasons,
      when: ui.stamp(record.at),
    }),
    capture,
    t(HOOK_VERDICT_NOTE_KEYS[captureVerdict(record, live)], {
      since: ui.stamp(current?.since ?? record.at),
    }),
  ].join('\n');
}

/**
 * 🔴 W47 · **One report a page sent that background did not write down, and why.**
 *
 * The sentence has two jobs and the reason code decides which one it does:
 *
 *  · `not-a-platform-origin` names the origin, which is the only thing a person
 *    needs to open the tab that has the problem — and it says plainly that this is
 *    why nothing was recorded, so the user does not go looking for a record that
 *    was never going to exist;
 *  · `unreadable-message` names no origin, because a report this build could not
 *    read is one whose origin is exactly the part that did not check out. It says
 *    the report arrived and was not understood; inventing the rest would be the
 *    failure it exists to report.
 *
 * `count` is the length of the streak, and it is printed because that is the fact
 * that turns "one odd message" into "this is happening on a timer" — the measured
 * case was one report every 5 seconds over a page whose user could see none of it.
 * An unrecognised reason code prints verbatim rather than being rounded into one of
 * the two above (the same rule `capabilityWords` follows).
 */
function hookDeclineNote(record: HookDeclineRecord): string {
  const when = ui.stamp(record.at);
  const count = record.count;
  // 🔴 R47 · Two different unknowns, kept apart. A code this build does not know
  //    comes from a NEWER build and must print as itself (HookDeclineRecord.reason
  //    says why). But a member added to HOOK_DECLINES in THIS build with no
  //    sentence must not quietly fall through to that same fallback — so the known
  //    set is an exhaustive Record, the pattern HOOK_REASON_NOTE_KEYS already uses,
  //    and a new member fails to compile until someone writes its words.
  if (!isHookDecline(record.reason)) {
    return t('popup.notes.hook.declinedOther', { reason: record.reason, when, count });
  }
  const known: Record<HookDecline, () => string> = {
    [HOOK_DECLINE_NOT_A_PLATFORM_ORIGIN]: () => t('popup.notes.hook.declinedOrigin', {
      origin: record.origin ?? t('common.unknownShort'),
      when,
      count,
    }),
    [HOOK_DECLINE_UNREADABLE_MESSAGE]: () => t('popup.notes.hook.declinedMessage', { when, count }),
  };
  return known[record.reason]();
}

/**
 * 🔴 W44 · **One capability value, in words.**
 *
 * The popup has to name both sides of an expiry — what the record said the build
 * could do, and what this build can do — and a reader who is told "judged against
 * list-only, now full" has been told nothing. So each value becomes the sentence a
 * person would use.
 *
 * 🔴 `unmarked` is a *kind of statement*, not a capability, and it gets words that
 *    say so: the record did not say. It is never rounded into 'none' — "this build
 *    could do nothing" and "this record never said what the build could do" are
 *    different facts, and a reader deciding whether to trust the note needs to know
 *    which one they are looking at.
 * 🔴 An unrecognised value is printed verbatim rather than defaulted: a value this
 *    build does not know is exactly the case where a guess would be invented.
 */
const CAPABILITY_WORDS: Record<string, string> = {
  none: 'popup.capability.none',
  'list-only': 'popup.capability.listOnly',
  full: 'popup.capability.full',
  unmarked: 'popup.capability.unmarked',
};

function capabilityWords(value: string): string {
  const key = CAPABILITY_WORDS[value];
  return key ? t(key) : t('popup.capability.other', { capability: value });
}

/**
 * 🔴 W59 · **A build id in words.** A manifest version is already the right thing
 * to print — it is what chrome://extensions shows — so only the one value that is
 * *not* a build id gets words: `HALT_BUILD_UNSTAMPED`, whose whole meaning is "the
 * record did not say". Printing the bare sentinel would read as a version.
 *
 * 🔴 It is never rounded into "an older build" or "an unknown build": the record
 *    could have been written by a *newer* one (a downgrade, a second profile), and
 *    "the record did not name the build" is the fact, not a guess about which.
 */
const BUILD_UNSTAMPED_WORD = 'popup.build.unstamped';

function buildWords(value: string): string {
  return value === HALT_BUILD_UNSTAMPED ? t(BUILD_UNSTAMPED_WORD) : value;
}

function notesFor(model: PopupModel): string[] {
  const notes: string[] = [];
  // 🔴 Failure details come before every other note. If something was lost, say that first.
  if (model.failures.entries.length > 0) notes.push(failureNote(model.failures));

  if (model.coordinationUnavailable) notes.push(t('popup.notes.coordinationUnavailable'));

  // 🔴 W43 · **Second, and before the tick note, because it outranks it.** A
  //    backfill that has not ticked yet is a wait; a page whose capture hook is
  //    not installed is live capture that will never produce anything, on a page
  //    the user is looking at right now. Saying "waiting" first would bury it.
  // 🔴 W69 · Each record is paired with **its own platform's** arrival row. The
  //    row is read per platform and the record is kept per origin; the two are
  //    joined here and nowhere else, so nothing downstream has to know that a
  //    platform id and an origin name the same site.
  for (const record of model.hookStatus ?? []) {
    notes.push(hookStatusNote(record, liveCaptureFor(model.liveCapture, record.platform)));
  }

  // 🔴 W47 · **And immediately after it, the page whose report was not recorded.**
  //    The two are neighbours on purpose: `hookStatusNote` says "a page told us
  //    its hook is not installed", and this one says "a page told us something and
  //    we did not write it down". Both are about a page the user is looking at,
  //    both outrank the backfill tick note, and until W47 the second one had no
  //    sentence anywhere — the report was received, refused, and forgotten, which
  //    read from outside exactly like a page that never reported anything.
  if (model.hookDecline) notes.push(hookDeclineNote(model.hookDecline));

  const tickNote = lastTickNote(model.lastTick ?? null);
  if (tickNote) notes.push(tickNote);

  // 🔴 W36b · The pre-W18 layout, said out loud at the moment this popup itself
  //    tried to move it. Before this, a user whose storage still held the old
  //    key saw only "Progress: not started yet" beside it — the one place the
  //    old layout was visible was the one place that did not mention it.
  if (model.legacyMigration && model.legacyMigration.found > 0) notes.push(legacyMigrationNote(model.legacyMigration));

  if (model.target) {
    notes.push(t('popup.notes.target', { platform: model.target.platform, scope: model.target.scope }));
  } else if (model.state === null) {
    notes.push(t('popup.notes.noTarget'));
  }

  if (!model.enabled) {
    notes.push(t('popup.notes.whatOpening', {
      minMinutes: BACKFILL_TICK_DELAY_MIN_MINUTES,
      maxMinutes: BACKFILL_TICK_DELAY_MAX_MINUTES,
      maxPerDay: DAILY_CAP_MAX,
    }));
  }

  // 🔴 W113 · The stop, in plain words. The sentences themselves moved into `haltNote` when the coverage
  //    page needed the same six cases; this is the popup's use of that one copy. Behaviour is unchanged —
  //    same guard, same inputs, same order in `notes`.
  if (model.state?.halted) {
    const stop = haltNote(model.state.halted, model.state.platform, model.state.pendingCount, model.now ?? Date.now());
    if (stop) notes.push(stop);
  }


  // 🔴 W44 · **A stop that stopped applying, said out loud.**
  //
  //    When a stored capability-class halt expires, the engine clears it and the
  //    leg starts again — and a cleared record is silence. This note is what a user
  //    sees instead: which judgement stopped applying, what the record said the
  //    build could do, what this build can do, and when the leg started again. It
  //    reads the header (`haltExpired`), which survives the run that wrote it.
  //
  //    🔴 It is NOT the sentence for a stop still in force, and that is the point:
  //      `popup.notes.halted.unsupportedPlatform` says this platform's history
  //      cannot be backfilled yet, which is the opposite of what happened here.
  //      Printing one for the other would be the same defect wearing a different
  //      coat — a leg that starts again for no stated reason reads as a leg that
  //      fixed itself, which is not what happened either.
  if (model.state?.haltExpired) {
    const expired = model.state.haltExpired;
    /**
     * 🔴 W59 · **Two sentences, because there are two facts, and the discriminator
     *    is the record's own `because`.**
     *
     * The capability sentence names a capability on both sides ("it recorded
     * list-only; this build records full"). A build-class expiry has no capability
     * on either side, and printing one would be a sentence about a judgement nobody
     * made — the same defect as printing `unsupported-platform`'s sentence for an
     * account halt, wearing a different coat.
     *
     * 🔴 A record written by W44 has no `because` and lands in the capability branch,
     *    which is exactly the sentence W44 wrote for it: the absent field is read as
     *    "this record predates the second kind", not as a third kind. That is the
     *    same compatibility rule every optional field in this project follows.
     */
    notes.push(expired.because === 'build'
      ? t('popup.notes.haltExpiredBuild', {
        reason: expired.reason,
        when: stampOf(expired.recordedAt),
        // `build` is a version string or the `unstamped` sentinel; words for each,
        // and an unrecognised value is printed rather than defaulted (see buildWords).
        build: buildWords(expired.build),
        currentBuild: buildWords(expired.currentBuild),
        cleared: stampOf(expired.clearedAt),
      })
      : t('popup.notes.haltExpired', {
        reason: expired.reason,
        when: stampOf(expired.recordedAt),
        judgedAgainst: capabilityWords(expired.judgedAgainst),
        capability: capabilityWords(expired.capability),
        cleared: stampOf(expired.clearedAt),
      }));
  }

  // 🔴 W45 · **The durable half of the `ledger-mismatch` refusal.**
  //
  //    The refusal itself is a run's halt record: it is right there in the tick
  //    line above for as long as that tick is the last one, and gone the moment the
  //    scope is re-listed — which is the whole point of the repair and exactly why
  //    the repair cannot be the only trace. This note reads `relisted` off the
  //    header, which survives, and it is the one place a user can find out that a
  //    platform's backfill lost its record of what it had already done and started
  //    reading the list again.
  if (model.state?.relisted) {
    notes.push(t('popup.notes.relisted', {
      recorded: model.state.relisted.recorded,
      held: model.state.relisted.held,
      when: stampOf(model.state.relisted.at),
    }));
  }

  // 🔴 W30 · Why the summary line says "unknown", before the long-term coverage
  //    note: an unreadable count is current state, and the user asked for it.
  notes.push(...summaryNotes(model));

  // 🔴 W54b · The registry's eviction record, right before the coverage note:
  //    like it, a long-term fact rather than the current state, and unlike it
  //    one that only exists when something actually happened. A user whose
  //    organization lost its backfill seat can read here that it lost the
  //    seat, when, and that a capture re-registers it — the alternative was a
  //    registry eight rows long with no one able to say what ever left it.
  if (model.evictions && model.evictions.entries.length > 0) {
    notes.push(evictionNote(model.evictions));
  }

  // 🔴 The coverage note comes last: it is a long-term fact, not the current state.
  if (BACKFILL_UNSUPPORTED.length > 0 || BACKFILL_PARTIAL.length > 0) notes.push(coverageNote());
  return notes;
}

/** Flatten a view into plain text — used both by test assertions and by "paste the whole wording" reports. */
export function popupText(view: PopupView): string {
  const lines = [view.status];
  if (view.channel) lines.push(view.channel);
  // 🔴 W2: the pause line follows the channel line — it is the next consequence
  //    of the channel being broken, and the two sentences must be read together.
  if (view.pause) lines.push(view.pause);
  // 🔴 EXT-12 · The delivered notice and the persistent extension-only state,
  //    right after the channel: they are current-state facts like it, and "the
  //    host is down" and "these captures are not a backup yet" must read together.
  if (view.delivered) lines.push(view.delivered);
  if (view.onlyInBrowser) {
    lines.push(view.onlyInBrowser.title);
    lines.push(view.onlyInBrowser.reason);
  }
  // 🔴 EXT-13 · The repair card sits with the other current-state facts, above
  //    the first-run card: a user who sees "this profile shares its identity" has
  //    to be able to act on it, and it is the one item here that stops the
  //    archive accepting this profile's captures.
  if (view.identityRepair) {
    lines.push(view.identityRepair.title);
    lines.push(view.identityRepair.body);
    lines.push(view.identityRepair.kept);
    lines.push(view.identityRepair.history);
    if (view.identityRepair.action.visible) {
      lines.push(t('popup.buttonTag', { label: view.identityRepair.action.label }));
    }
  }
  if (view.outboxBar) {
    lines.push(view.outboxBar.caption);
    if (view.outboxBar.stateLine) lines.push(view.outboxBar.stateLine);
  }
  if (view.outbox) lines.push(view.outbox);
  // 🔴 EXT-12 · The first-run card is content the user must read, so it appears
  //    in the flattened text, and its two actions (Copy the installer, Export now)
  //    appear as buttons exactly like the others below.
  if (view.firstRun) {
    lines.push(view.firstRun.title);
    lines.push(view.firstRun.body);
    lines.push(view.firstRun.whyHelper);
    lines.push(view.firstRun.whatNow);
    lines.push(`${view.firstRun.installLabel}: ${view.firstRun.command}`);
    lines.push(t('popup.buttonTag', { label: view.firstRun.copy }));
    lines.push(t('popup.buttonTag', { label: view.firstRun.exportNow }));
  }
  lines.push(view.lastExport);
  if (view.failures) lines.push(view.failures);
  lines.push(view.running);
  if (view.missing) lines.push(view.missing);
  // 🔴 C33: a button is a real, pressable thing on screen, so it has to be
  //    visible in the flattened text too — otherwise "did it appear" cannot be
  //    asserted at all.
  if (view.startBackfill.visible) lines.push(t('popup.buttonTag', { label: view.startBackfill.label }));
  if (view.exportFile.visible) lines.push(t('popup.buttonTag', { label: view.exportFile.label }));
  lines.push(view.progress);
  // 🔴 W30: the summary line and its button. The button is always on screen, so
  //    it is always in the flattened text — and when it is disabled its reason
  //    is printed next to it, because a control nobody can use must come with
  //    the explanation rather than a tooltip a text report cannot show.
  lines.push(view.summary);
  lines.push(t('popup.buttonTag', { label: view.dashboard.label }));
  if (view.dashboard.reason) lines.push(view.dashboard.reason);
  lines.push(view.coverage);
  for (const n of view.notes) lines.push('', n);
  return lines.join('\n');
}

// ---------------------------------------------------------------------------
// Pick one debt set out of the full storage.local snapshot.
// The popup does not know which account the user is currently on (that
// information is carried by live-leg messages and nowhere else), so it can only
// list the sets that exist. It shows the one with the most archived — stable,
// explainable, and independent of any insertion order.
// ---------------------------------------------------------------------------

const STATE_KEY_PREFIX = `cs_backfill_v${BACKFILL_STATE_VERSION}:`;

/**
 * 🔴 W18 · What the popup picks out of the snapshot is now the **header**, not the
 *    whole state: the debt ids moved to IndexedDB (lib/backfill/debt-store.ts) and
 *    `storage.local` holds the cursor, the counters and the halt record.
 *
 * The recognition test changed with it, in the strict direction: `pending` and
 * `archived` used to have to be *arrays*, now `pendingCount` and `archivedCount`
 * have to be *numbers*, and an array at either name is an explicit rejection. A
 * v1 record (a whole state, array ids and all) is therefore **not** accepted here
 * — it is the migration's input, and showing its stale numbers as live progress
 * would be exactly the "recording an unknown as known" mistake at the UI layer.
 */
function looksLikeState(value: unknown): value is BackfillHeader {
  if (!isHeader(value)) return false;
  // `isHeader` already refuses a record carrying id arrays; this adds the one
  // thing the popup needs on top of it, which is that the counts are usable
  // numbers rather than NaN/Infinity that would render as "owed NaN".
  return Number.isFinite(value.pendingCount) && Number.isFinite(value.archivedCount);
}

/**
 * 🔴 W49b · Scopes currently in the target registry, or null when the snapshot
 *    has no registry (or an empty one).
 *
 * A title tick opens `cs_backfill_v2:claude:<title>` before any request. Dropping
 * the registry row used to leave that header in place, and these two walkers
 * would show its abandoned halt while the organization's own ledger read empty.
 * When the registry is present, a header whose scope is not a registered target
 * is not progress — it is a leftover. Snapshots without a registry (C18's
 * header-only fixtures) keep the previous "every agreeing header" rule.
 *
 * 🔴 W91b · The registry is filtered by the **release channel** before it is
 *    read: in a stable build an experimental platform's target row is not a
 *    registered scope, so its ledger header is not "live" here and the popup
 *    neither shows it nor clears it. A registry that holds only experimental
 *    rows returns an empty set (not null), so the old "no registry ⇒ show every
 *    agreeing header" fallback cannot resurface those rows. A registry with no
 *    usable row at all still returns null, exactly as before.
 */
function registeredStateKeys(
  snapshot: Record<string, unknown>,
  channel: ReleaseChannel = currentReleaseChannel(),
): Set<string> | null {
  const raw = snapshot[BACKFILL_TARGETS_KEY];
  if (!Array.isArray(raw) || raw.length === 0) return null;
  const keys = new Set<string>();
  let sawValidRow = false;
  for (const row of raw) {
    if (!row || typeof row !== 'object') continue;
    const platform = (row as { platform?: unknown }).platform;
    const scope = (row as { scope?: unknown }).scope;
    if (typeof platform === 'string' && typeof scope === 'string') {
      sawValidRow = true;
      if (isPlatformActiveInChannel(platform, channel)) keys.add(stateKey(platform, scope));
    }
  }
  return sawValidRow ? keys : null;
}

function isLiveBackfillHeader(
  key: string,
  value: unknown,
  registered: Set<string> | null,
  channel: ReleaseChannel,
): value is BackfillHeader {
  if (!looksLikeState(value)) return false;
  if (stateKey(value.platform, value.scope) !== key) return false;
  // 🔴 W91b · A header for a platform this channel does not serve is not live
  //    progress — it belongs to the build that does serve it. This holds even
  //    when the snapshot has no target registry at all, which is why it is a
  //    separate test from `registered` below: without it, clear-failures would
  //    still walk (and overwrite) an experimental ledger on a registry-less
  //    snapshot.
  if (!isPlatformActiveInChannel(value.platform, channel)) return false;
  if (registered && !registered.has(key)) return false;
  return true;
}

export function pickBackfillState(
  snapshot: Record<string, unknown> | null,
  channel: ReleaseChannel = currentReleaseChannel(),
): BackfillHeader | null {
  if (!snapshot) return null;
  const registered = registeredStateKeys(snapshot, channel);
  let best: BackfillHeader | null = null;
  for (const [key, value] of Object.entries(snapshot)) {
    if (!key.startsWith(STATE_KEY_PREFIX)) continue;
    if (!isLiveBackfillHeader(key, value, registered, channel)) continue;
    if (!best || value.archivedCount > best.archivedCount) best = value;
  }
  return best;
}

/** Every valid debt set in the snapshot (those whose key and value agree). Failure aggregation and clearing walk it. */
export function backfillStateEntries(
  snapshot: Record<string, unknown> | null,
  channel: ReleaseChannel = currentReleaseChannel(),
): Array<{ key: string; state: BackfillHeader }> {
  if (!snapshot) return [];
  const registered = registeredStateKeys(snapshot, channel);
  const out: Array<{ key: string; state: BackfillHeader }> = [];
  for (const [key, value] of Object.entries(snapshot)) {
    if (!key.startsWith(STATE_KEY_PREFIX)) continue;
    if (!isLiveBackfillHeader(key, value, registered, channel)) continue;
    out.push({ key, state: value });
  }
  return out;
}


export function collectSiteStops(snapshot: Record<string, unknown> | null, now: number): PlatformStop[] {
  return siteStops(Object.entries(snapshot ?? {}), now);
}

/** Every account's Dots in the snapshot, summed. */
export function collectDots(snapshot: Record<string, unknown> | null): DotSummary | null {
  return dotSummaries(Object.entries(snapshot ?? {}));
}

/**
 * 🔴 C20 · Aggregate the failure lists of **every** platform/account into one.
 * The progress row shows only one set; if failures only looked at that one, what
 * was lost under another account would vanish from the UI — which is exactly
 * "showing a state with failures as if everything were fine".
 * Sort: newest first (the most recent is the most useful for diagnosis).
 *
 * 🔴 W91b · `channel` is forwarded to `backfillStateEntries`, so a stable build
 *    does not fold an experimental platform's leftover failures into the note.
 */
export function collectFailures(
  snapshot: Record<string, unknown> | null,
  channel: ReleaseChannel = currentReleaseChannel(),
): FailureSummary {
  const entries: FailureEntry[] = [];
  let dropped = 0;
  for (const { state } of backfillStateEntries(snapshot, channel)) {
    entries.push(...failuresOf(state));
    dropped += droppedOf(state);
  }
  entries.sort((a, b) => b.at - a.at);
  return { entries, dropped };
}
