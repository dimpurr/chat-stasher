import {
  extractIdentity,
  extractSessionId,
  SCHEMA,
  pathSafeSessionId,
  sessionIdFromUrl,
  findPlatformForUrl,
  getPlatformByOrigin,
  HOOK_STATUS_MESSAGE,
  CHATGPT_WORKSPACE_OBSERVED_MESSAGE,
  isHookStatusMessage,
  PLATFORMS,
  type CapturedFetch,
  type InboxBundle,
} from '../lib/contract';
import { accountFingerprintFor, coordinationIdFromCapture } from '../lib/account-fingerprint';
import {
  acquireSharedLease,
  backfillLeaseKey,
  type SharedLeaseState,
} from '../lib/backfill/shared-lease';
import {
  accountLeaseForScope,
  agreesWithLease,
  identityOf,
  planHoldsAccountLease,
  suspensionFor,
} from '../lib/backfill/account-lease';
import { attachInstallIdentityToConsole, getInstallIdentity, rekeyInstallIdentity, setProfileLabel } from '../lib/install-identity';
import { refreshBadge } from '../lib/badge';
import { browserLocalSnapshot, browserLocalStore, type BackfillStore } from '../lib/backfill/store';
import {
  HOOK_DECLINE_NOT_A_PLATFORM_ORIGIN,
  HOOK_DECLINE_UNREADABLE_MESSAGE,
  recordHookDecline,
  recordHookStatus,
  HOOK_STATUS_KEY_PREFIX,
} from '../lib/hook-status';
import { coordinate, deliver, has, identityState, isItemRejected, isValidDeliverName, otherInstalls, reportInstallStatus } from '../lib/native-host';
import { readCoverageInputs } from '../lib/coverage-read';
import { buildCoverage } from '../lib/coverage';
import { recordLiveCapture, LIVE_CAPTURE_KEY_PREFIX } from '../lib/live-capture';
import {
  captureFingerprint,
  contentFingerprint,
  deliveryFingerprint,
  isUnchangedCapture,
  rememberDeliveredQuietly,
} from '../lib/recapture';
import {
  drainOutbox,
  enqueue,
  getEntry,
  loadConnectDelivery,
  outboxApiPresent,
  recordConnectDelivery,
  summary as outboxSummary,
  type EnqueueResult,
} from '../lib/outbox';
import { OUTBOX_ALARM_NAME, syncOutboxAlarmFromRead } from '../lib/outbox-alarm';
import {
  HOST_UNAVAILABLE,
  checkHost,
  loadHostPause,
  loadHostStatus,
  setHostPause,
  type HostStatusRecord,
} from '../lib/host-status';
import { HELLO_PROBE_TIMEOUT_MS } from '../lib/native-host';
import {
  BACKFILL_ENABLED_KEY,
  isBackfillEnabled,
  productionOutboxNearFull,
  tickBackfill,
  tickBlockReason,
  type TickResult,
} from '../lib/backfill/schedule';
import { markScopeRetried, recordBackfillHalt, type AccountObservation, type BackfillOptions, type HttpPort, type HttpResponse } from '../lib/backfill/engine';
import { openLedger, unreadableStateRefusal, type LedgerRefusal } from '../lib/backfill/ledger';
import {
  armBackfillTick,
  BACKFILL_ALARM_NAME,
  BACKFILL_SAFETY_ALARM_NAME,
  findUnreadableState,
  forgetTarget,
  isBackfillChainArmed,
  loadTargets,
  loadTickCursor,
  migrateLegacyScopes,
  rememberOrganizationScopedTarget,
  rememberTarget,
  saveLastTick,
  saveTickCursor,
  SWEEP_NOT_CONCLUDED,
  syncBackfillAlarm,
  tickWalkOrder,
  type AlarmsApi,
  type BackfillTarget,
  type TabSweepNotConcluded,
  type TabSweepTrace,
  type TickSchedule,
} from '../lib/backfill/alarm';
import { systemRandom, type RandomFn } from '../lib/backfill/random';
// 🔴 W31 · The scope a scoped plan's requests carry is read out of the page's own
//    captured URL, and the plan table is asked whether this platform is one of them.
import { backfillCapabilityOf, backfillPlanFor, canBackfillDetail } from '../lib/backfill/enumerate';
// 🔴 W76b · `DEFAULT_PACE` is the pace the run would be given when no test seam
//    overrides it, and the daily-cap skip has to compare against the very number
//    the engine would (`tickIdleReason`).
import { DEFAULT_PACE } from '../lib/backfill/pace';
import { readSpeedPlan, SPEED_PLANS, type SpeedPreset } from '../lib/backfill/speed';
import { daySlowPlan, daySlowTriggeredBy, isPlatformDaySlowed, recordPlatformRateLimit } from '../lib/backfill/day-slow';
import { bakedBuildStamp, runningBuildId } from '../lib/extension-build';
import { isClaudeOrgId, orgFromRequestUrl, type OrgResolution } from '../lib/backfill/claude-org';
import { isFingerprintedChatGptScope, chatGptUnresolvedScope, chatGptWorkspaceScope, fingerprintedChatGptScope, isChatGptFingerprint, isChatGptScope, isDefaultChatGptScope, isUnresolvedChatGptScope } from '../lib/backfill/chatgpt-workspace';
import { dotStatusRows, isDotAssetPath } from '../lib/backfill/dot';
import { systemClock } from '../lib/backfill/pace';
import { runDotJob } from '../lib/backfill/dot-run';
import {
  applyVerdict, askSite, guardSite, SITE_ANSWER_MESSAGE, siteStop, siteStops, siteVerdictFrom, withSiteStops,
  type SiteVerdict,
} from '../lib/backfill/site-stop';
import { historyHold, readDaily, withLimitsToday, type HistoryHold } from '../lib/backfill/daily-budget';
import { ledgerStanding, noteChatGptAccount, readChatGptAccounts } from '../lib/backfill/chatgpt-account-ledgers';
import { migrateChatGptWorkspaceScopes } from '../lib/backfill/chatgpt-scope-migration';
import { coordinationSegmentForRequest } from '../lib/backfill/coordination';
import { accountSuspensionHolds, dayKeyOf, haltClassOf, haltStillApplies, isHaltRetry, isHeader, parseRetryAfterMs, readAccountLease, readAccountSuspension, stateKey, type AccountIdentity, type AccountSuspension, type HaltReason } from '../lib/backfill/types';
import {
  BACKFILL_PING_MESSAGE,
  askTabForClaudeOrg,
  isTabHello,
  peekLiveTab,
  pickLiveTab,
  rememberTab,
  sweepUnregisteredTabs,
  tabHttpPort,
  fingerprintChatGptIdentityAtWorkerBoundary,
  type TabSend,
  type TabSweepReport,
} from '../lib/backfill/tab-port';
import {
  POPUP_START_BACKFILL_MESSAGE,
  POPUP_STATUS_MESSAGE,
  POPUP_INSTALL_LABEL_MESSAGE,
  POPUP_OTHER_INSTALLS_MESSAGE,
  POPUP_REQUEST_IDENTITY_MESSAGE,
  POPUP_REKEY_IDENTITY_MESSAGE,
  POPUP_SAVE_INSTALL_LABEL_MESSAGE,
  POPUP_SYNC_ALARM_MESSAGE,
  type BackfillRuntimeStatus,
} from '../lib/popup-view';
import { initUiLocale } from '../lib/i18n';
/**
 * The outcome of one live-leg capture.
 *
 * 🔴 W2 · **The only value that counts as "it was stored" is `saved:true`, and
 *    it only appears when a matching ack arrived.** Queued-but-not-yet-confirmed
 *    is a separate, distinguishable outcome (`status:'queued'`) — neither a
 *    success nor a failure — and the badge counts it as "waiting".
 */
export interface HandledResult {
  /**
   * 🔴 true if and only if this payload received a matching `ack` (§1), or — with
   * status 'unchanged' — an identical copy (volatile fields aside, lib/recapture.ts)
   * already did, so it was not sent again.
   */
  saved: boolean;
  /** Five mutually exclusive outcomes, every one of which has to be sayable. */
  status: 'delivered' | 'unchanged' | 'queued' | 'rejected' | 'refused';
  reason?: string;
  /** The `nack` kind when it was rejected (§6.3). */
  kind?: string;
  /**
   * 🔴 C20: the identity that was **actually used to name** this on the way to
   * disk. The root cause was "the same identity expressed twice" — the debt key
   * came from the list API's items[].id, the file name came from "scrape it out
   * of the URL with a regex again", and nothing checked the two against each
   * other in between. Reporting this field faithfully is what lets the backfill
   * leg reconcile on the spot (see sinkVerdict in engine.ts).
   * undefined when saved:false (nothing was ever named).
   */
  sessionId?: string;
  /** This payload's name on this machine's host (§6.2's `name`, i.e. the shard's source_file). */
  finalName?: string;
  bytes?: number;
  /**
   * 🔴 There is only one channel now. The field is kept so that "there is no
   * degraded channel" is explicitly visible in the type: the `downloads` value,
   * and the whole automatic-download channel behind it, have been removed.
   */
  channel?: 'native-messaging';
}

/**
 * Build the inbox JSON document.
 * WHY raw-first: the parsed envelope is best-effort; if our field guesses are
 * wrong the CLI can re-derive structure from `raw.text` instead of losing data.
 *
 * 🔴 W128 step 1 · `async` since it carries the account fingerprint: the salt it is
 *    keyed with lives in `storage.local`, and reading it is async. The session id is
 *    resolved first and passed to both the identity axis and the fingerprint, so
 *    the C21 guard ("a per-session id is never an account id") is applied to one
 *    value rather than two derivations of it.
 */
async function buildBundle(captured: CapturedFetch, store: BackfillStore | null): Promise<InboxBundle> {
  const parsed = { hasJson: false, keys: [] as string[] };
  try {
    const obj = JSON.parse(captured.text);
    if (obj && typeof obj === 'object') {
      parsed.hasJson = true;
      parsed.keys = Object.keys(obj);
    }
  } catch { /* not JSON */ }
  const sessionId = resolveCaptureSessionId(captured) ?? 'unknown';
  const platform = findPlatformForUrl(captured.url) ?? (captured.pageUrl ? findPlatformForUrl(captured.pageUrl) : null);
  const install = await getInstallIdentity();
  // 🔴 W213 · The content fingerprint, embedded in the bundle itself. `deliver`
  //    carries the same value at message level, but the §8 export file holds the
  //    payload and nothing else — one line is the exact payload bytes, so the
  //    fingerprint has to travel *inside* the bundle or an export → `ingest`
  //    round trip loses it, and `has` can then never answer for an imported
  //    bundle (the W203 audit's "Export import dedupe", P1). The host never
  //    re-derives a fingerprint (§6.6: opaque, JS stringify semantics), so the
  //    only copy that can survive the manual channel is this one.
  //
  //    The formula is the one shared derivation (`lib/recapture.ts`
  //    `contentFingerprint` over this same platform and raw body), so the
  //    embedded field, `deliveryFingerprint`'s message-level value, and what
  //    the host records on the sealed shard are one value with one
  //    derivation. `null` (no volatile-field table for this platform, a body
  //    that is not a JSON object) omits the key: "we have no fingerprint" is
  //    never spelled as a value (invariant 1), and those conversations keep
  //    being answerable by exact bytes only, exactly as before.
  const fingerprint = await contentFingerprint(platform?.id ?? 'deepseek', captured.text);
  // 🔴 W128 step 1 · The irreversible account fingerprint. It never throws and
  //    never guesses: when no id is visible it is `{kind:'unknown', reason}`,
  //    which is a value on the bundle rather than an absent field.
  // 🔴 W299 · Computed **before** the transient-header delete below, because this is the
  //    one and only consumer of `chatgptAccountIdHeader` (see `CapturedFetch`).
  const account = await accountFingerprintFor(
    captured,
    store,
    sessionId === 'unknown' ? null : sessionId,
  );
  // 🔴 W299 · **The one exit for the transient ChatGPT account header.**
  //
  //    The fingerprint above is its only consumer; it turns the value into a per-install
  //    HMAC. Everything after this point either writes durably (the outbox payload, an
  //    export) or leaves the extension (the native-host `deliver`), and the header is a raw
  //    page-visible account identifier, so it is deleted here rather than left for each
  //    later layer to remember to skip. Deleting it the instant its one consumer has run
  //    makes "the raw value cannot be persisted or forwarded" a property of the object's
  //    lifetime, not of a review of every writer. `coordinationIdFromCapture` refuses the
  //    header source as well, so the guarantee does not rest on this line alone.
  delete captured.chatgptAccountIdHeader;
  delete captured.chatgptAccountIdHeaderPresent;
  // 🔴 W337 · The only durable Claude identity is the accountFingerprintFor
  //    result above. Drop both the raw id and lookup metadata at the same
  //    boundary, before a bundle, export, outbox entry or host message exists.
  delete captured.claudeAccountId;
  delete captured.claudeAccountIdSource;
  delete captured.claudeAccountUnknownReason;
  return {
    schema: SCHEMA,
    ...install,
    profile_label: install.profile_label ?? 'Unnamed profile',
    platform: platform?.id ?? 'deepseek',
    sessionId,
    // ADR-002: the dedupe axis is the ACCOUNT. `sessionId` guard keeps a
    // per-session id from ever being mistaken for the stable account id.
    identity: extractIdentity(captured.text, sessionId === 'unknown' ? null : sessionId),
    account,
    ...(fingerprint === null ? {} : { fingerprint }),
    ...(captured.provenance ? { provenance: captured.provenance } : {}),
    ...(captured.provenanceSupplement ? { provenanceSupplement: captured.provenanceSupplement } : {}),
    // 🔴 W984 · The conversation-level metadata the enumeration read (title /
    //    starred / createTime / modifyTime on grok). Present only on a capture
    //    the backfill leg produced for a conversation its enumeration named
    //    metadata for; a live-leg capture never carries one — the list route is
    //    outside the platform row's pathHints — and both legs' older bundles
    //    stay byte-identical, because absence keeps copying to absence here.
    ...(captured.listing ? { listing: captured.listing } : {}),
    url: captured.url,
    method: captured.method,
    status: captured.status,
    capturedAt: new Date(captured.capturedAt).toISOString(),
    parsed,
    raw: {
      text: captured.text,
      bytes: new TextEncoder().encode(captured.text).length,
    },
  };
}

/**
 * 🔴 C21 · **The one place on this path that decides "whose conversation is this" —
 *    and, as of W519, the answer is the URL's.**
 *
 * The order is not a preference, it is the root-cause fix itself:
 *  1. `captured.sessionId` — the authoritative value carried down from upstream
 *     when it **already knows** the identity (backfill leg: debt key = the list
 *     API's items[].id, see lib/backfill/engine.ts). When it is present we
 *     **never derive again** — the second expression dies right here.
 *  2. Only without it do we fall back to lib/contract.ts's `sessionIdFromUrl`, the
 *     row's own registered URL rule.
 *
 * 🔴 W519 · **Why branch 2 is the URL rule and not `extractSessionId`.** The body
 *    fallback used to sit here, and on Perplexity it let a response envelope name
 *    the file: the route's own id is in the path (`/rest/thread/<slug-or-uuid>`,
 *    and the page URL carries the same slug the backfill list gives that thread),
 *    so a body value was never evidence of *which* conversation arrived — only a
 *    claim by the body. Perplexity's content envelope may carry identifiers for
 *    other purposes, and reading one as the thread id files a conversation under a
 *    name the route never claimed. 🔴 HONESTY: whether it carries one of those
 *    keys was never measured (the row is `from-source`); this is a precaution
 *    against a wrong file name, and the refusal is reported, never silent.
 *
 *    The refusal is **not** "the capture has no identity" — it is "the body does
 *    not get to choose the name". `claimedSessionId` below is what keeps that
 *    distinction from costing the C21 guard its witness.
 *
 * A payload from a page can never take branch 1: lib/contract.ts's
 * isCapturedFetchShape **rejects on sight** any page payload carrying a sessionId.
 */
export function resolveCaptureSessionId(captured: CapturedFetch): string | null {
  if (captured.sessionId !== undefined) return captured.sessionId;
  return sessionIdFromUrl(captured.url, captured.pageUrl);
}

/**
 * 🔴 W519 · **What this payload claims to be — deliberately not the name above.**
 *
 * C21's guard is "a value that IS the session id is not an account id"
 * (`lib/account-fingerprint.ts`'s `accountIdFromCapture`, and `extractIdentity`).
 * Its witness has to be whatever this capture says it is, **including the body**:
 * if a body carries one string under both `session_id` and `user_id`, that string
 * is the conversation's own id and must be refused as an account id. Passing the
 * *name* instead would hand that guard `null` on exactly the captures where the
 * body is the only witness, and the per-conversation string would then be read as
 * an account id — the mis-attribution this guard exists to prevent, reintroduced
 * through the naming refusal that was meant to prevent a different one.
 *
 * So the two values are kept apart on purpose: `resolveCaptureSessionId` names the
 * file and may refuse, this one witnesses identity and must not.
 */
export function claimedSessionId(captured: CapturedFetch): string | null {
  if (captured.sessionId !== undefined) return captured.sessionId;
  return extractSessionId(captured.url, captured.text, captured.pageUrl);
}

export async function handleCaptured(captured: CapturedFetch): Promise<HandledResult> {
  // One store for the whole path: the bundle's account fingerprint, the recapture
  // fingerprint and the arrival row all read `storage.local`, and the store is
  // memoised per area anyway (lib/backfill/store.ts's W33 note) — asking once keeps
  // it obvious that they share one area.
  const recaptureStore = browserLocalStore();
  const prepared = await preparePayload(captured, recaptureStore);
  if (!prepared.ok) {
    return { saved: false, status: 'refused', reason: prepared.reason };
  }
  const { name, payload, bytes, sessionId } = prepared;

  // Unchanged since its last acknowledged delivery ⇒ do not append another
  // identical copy (lib/recapture.ts). Only platforms with known volatile fields
  // get a fingerprint; everything else is always delivered.
  // 🔴 W50 · `{ platform, fingerprint }` is derived by one function shared with the
  //    backfill leg (lib/recapture.ts), so "which platform is this capture" has one
  //    answer on both legs. See the note below on why that matters.
  const derived = await captureFingerprint(captured);
  const platformId = derived.platform;

  /**
   * 🔴 W69 · **The one place a live capture is written down as an arrival.**
   *
   * It is called from exactly the two returns below that answer `saved: true`,
   * because that is what this function's own contract above says the word means —
   * a capture that was queued, rejected or refused is not an arrival, and a record
   * that counted one would make "a conversation from this platform reached the
   * archive" true of a conversation that did not.
   *
   * 🔴 `Date.now()`, not `captured.capturedAt`: the row answers "when did this
   *    extension last manage to store one", and that is our clock. The page's
   *    stamp is the page's.
   *
   * 🔴 `await`ed rather than fired and forgotten. This handler's own answer is the
   *    only thing keeping the message channel open under MV3; a write left running
   *    behind it can be lost when the worker is reclaimed at the reply, and the
   *    row this task exists to make trustworthy would then be missing exactly the
   *    arrival that ended the worker. `recordLiveCapture` is best-effort and never
   *    throws, so a store that cannot be written costs this capture nothing.
   *
   * 🔴 `platformId` is the same value the recapture fingerprint above is built
   *    from, deliberately: "which platform is this capture" is one question with
   *    one answer, and a second derivation of it here is how two expressions of
   *    one fact drift apart (the failure C21 removed from the identity path).
   *    `null` writes nothing — a row keyed by a guess is worse than no row.
   *
   * 🔴 W69b · `newlyStored` is the caller's answer, and it is the *caller's*
   *    because only the caller knows which of the two returns it is reaching: the
   *    row's count is "captures on record as stored", and an unchanged capture was
   *    not stored a second time. See `LiveCaptureRecord.count`.
   */
  const recordArrival = async (newlyStored: boolean): Promise<void> => {
    await recordLiveCapture(recaptureStore, { platform: platformId, at: Date.now(), newlyStored });
  };

  if (await isUnchangedCapture(
    recaptureStore,
    name,
    derived,
    { platform: prepared.platform, sessionId },
    (query) => has(query).then((answer) => answer.ok && answer.held),
  )) {
    // 🔴 W69 · This **is** an arrival. The page produced a capture and the archive
    //    already held exactly this copy, so nothing was sent again — but the whole
    //    path from the page to here demonstrably worked. Recording only fresh acks
    //    would freeze the row on a page that re-sends an unchanged conversation on
    //    every view (measured on ChatGPT: lib/recapture.ts's header), and the row
    //    would then read as stale while captures kept arriving.
    // 🔴 W69b · It moves the row's time and **not** its count: nothing was newly
    //    stored, and the count is what the popup says was stored. Counting the
    //    re-send made four views of one acked conversation read as four stored
    //    (R69 §2). See `LiveCaptureRecord.count`.
    await recordArrival(false);
    return {
      saved: true,
      status: 'unchanged',
      finalName: name,
      bytes,
      sessionId,
      channel: 'native-messaging',
    };
  }

  // 🔴 ADR-025 §10 · **write-ahead**: get it into the outbox first, and only
  //    then attempt any delivery. If the SW is killed between these two lines,
  //    the conversation is still waiting on disk and the next drain sends it.
  const queued: EnqueueResult = await enqueue(name, payload, {}, prepared.accountId);
  if (!queued.accepted || !queued.sha256) {
    // Cannot get it into the outbox ⇒ do not deliver. Something delivered that
    // the outbox does not know about is precisely what write-ahead exists to
    // prevent; better to report an honest refusal than to quietly drop a layer
    // of protection.
    return {
      saved: false,
      status: 'refused',
      reason: queued.reason ?? 'outbox-unavailable',
      finalName: name,
      bytes,
      sessionId,
    };
  }

  // Try one drain right after enqueueing (the second of task 5's two occasions;
  // the first is the alarm heartbeat).
  const drained = await drainSafely();
  // 🔴 EXT-12b · This drain empties the spool as surely as the popup's does, so it
  //    is one of the moments the "delivered N" notice can be earned. Evidence-gated
  //    ("was the helper away?" — see `noteConnectDelivery`): a backlog that only
  //    exists because the helper was away is the story the notice tells, and an
  //    ordinary first capture is not that story.
  await noteConnectDelivery(browserLocalStore(), drained);
  await syncOutboxAlarmSafely();

  const lookup = await getEntry(queued.sha256);
  await refreshBadgeSafely();

  if (!lookup.ok) {
    // 🔴 "Could not read it" is neither "delivered" nor "not delivered". This
    //    item really is in the outbox, but we cannot say what state it is in —
    //    so say we cannot, and never guess it into saved.
    return {
      saved: false,
      status: 'queued',
      reason: 'outbox-unavailable',
      finalName: name,
      bytes,
      sessionId,
    };
  }
  if (lookup.entry === null) {
    // 🔴 Only a matching ack deletes an entry (§1), so "not found" = this one really was stored.
    // 🔴 And only now may the fingerprint be written down (lib/recapture.ts): a copy
    //    that was merely queued proves nothing, and skipping it next time on that
    //    basis would lose a conversation that was never stored. Failing to record
    //    it is not a delivery failure — the cost of a missing record is one extra
    //    copy, so the ack's outcome must not be touched by it.
    // 🔴 W50c · **What is written down is the fingerprint and nothing else.** W50b
    //    also recorded the stage and machine the host reported, so a record could
    //    answer "stored, and *there*". That answer is now the host's, about its own
    //    stage, and a remembered copy of it could only be stale — an archive replaced
    //    at the same path is exactly the case that fooled it. The record's one job is
    //    to say "asking the host about this capture is worth a round trip".
    await rememberDeliveredQuietly(recaptureStore, name, derived);
    // 🔴 W69 · The other arrival: the host acknowledged this conversation, so it
    //    is on disk. Recorded here, after the fingerprint write above and before
    //    the answer — see `recordArrival`.
    // 🔴 W69b · `true`: this one was newly stored, so it moves the count as well
    //    as the time.
    await recordArrival(true);
    return {
      saved: true,
      status: 'delivered',
      finalName: name,
      bytes,
      sessionId,
      channel: 'native-messaging',
    };
  }
  const entry = lookup.entry;
  if (entry.state === 'rejected') {
    return {
      saved: false,
      status: 'rejected',
      reason: entry.lastError ?? 'host rejected this delivery',
      kind: entry.rejectKind,
      finalName: name,
      bytes,
      sessionId,
    };
  }
  return {
    saved: false,
    status: 'queued',
    reason: entry.lastError ?? (drained.stoppedBy === 'outbox-unavailable'
      ? 'outbox-unavailable'
      : 'not acknowledged yet (queued in the outbox)'),
    finalName: name,
    bytes,
    sessionId,
  };
}

/**
 * The single construction point for names and payloads. The live leg and the backfill
 * leg **share** it, so the on-disk logic does not fork.
 *
 * 🔴 W50c · `platform` is returned as well, and it is the same value the bundle just
 *    got, for the reason the identity below is one derivation and not two: §6.6's
 *    `has` names the conversation it is asking about, and the host turns that name
 *    into a stage directory. Sending a platform derived anywhere but here could name
 *    a different directory than the delivery writes into — and since a miss is
 *    answered `held: false`, the only symptom would be an extra copy, silently.
 */
export type PreparedPayload =
  | {
    ok: true;
    name: string;
    payload: string;
    bytes: number;
    sessionId: string;
    platform: string;
    accountId?: string;
  }
  | { ok: false; reason: string };

async function preparePayload(
  captured: CapturedFetch,
  store: BackfillStore | null,
): Promise<PreparedPayload> {
  const sessionId = resolveCaptureSessionId(captured);
  if (cancelledIdLike(sessionId)) {
    // Per-session naming is the inbox contract; a session-less capture has no
    // stable file name and is dropped rather than polluting the inbox.
    return { ok: false, reason: 'no-session-id (skipped in report only)' };
  }

  const bundle = await buildBundle(captured, store);
  // 🔴 W239 · This is the id the host coordinates under — a **namespace** — and it is not
  //    the same question as the bundle's `account` field, which is an attribution claim.
  //    For an organization-scoped plan the two answers differ on purpose: the host needs
  //    the organization (it is what every request addresses, and D1's budget is per
  //    namespace), while the bundle must not call it an account. See
  //    `coordinationIdFromCapture` for why the split is the change rather than a detail.
  const accountId = coordinationIdFromCapture(captured, bundle.sessionId) ?? undefined;
  // 🔴 C21 · Naming is an **identity mapping**, not "replace unsafe characters":
  //    sanitizePathSegment is many-to-one ('a b' and 'a/b' collide), and the old
  //    download path overwrote ⇒ two different conversations could erase each
  //    other. If a safe name cannot be produced, stop on the spot and leave a
  //    trace; never force one through.
  const named = pathSafeSessionId(bundle.sessionId);
  if (named === null) {
    return { ok: false, reason: 'session id is not usable as a file name (refused, not collapsed)' };
  }
  const name = `${bundle.platform}-${named}.json`;
  // §6.2's name rule. Our builder only ever produces legal names anyway; this is
  // the defensive final gate: refuse on the spot rather than send a name the
  // host would certainly nack.
  if (!isValidDeliverName(name)) {
    return { ok: false, reason: `refused to build a deliver name outside §6.2: ${named.length} chars` };
  }
  const payload = JSON.stringify(bundle);
  return {
    ok: true,
    name,
    payload,
    bytes: new TextEncoder().encode(payload).byteLength,
    sessionId: bundle.sessionId,
    platform: bundle.platform,
    ...(accountId ? { accountId } : {}),
  };
}

/** Drain: it must never be allowed to take the "user's current conversation" path down with it. */
async function drainSafely(): Promise<Awaited<ReturnType<typeof drainOutbox>>> {
  try {
    return await drainOutbox();
  } catch (err) {
    console.warn('[chat-stasher] outbox drain failed', (err as Error).message);
    return { attempted: 0, delivered: 0, deliveredRetried: 0, rejected: 0, waiting: 0, stoppedBy: 'outbox-unavailable' };
  }
}

/**
 * §10: keep the outbox's own retry timer while it holds pending items, and clear
 * it once it is empty. Independent of the backfill switch. Never throws into a
 * delivery path.
 */
async function syncOutboxAlarmSafely(): Promise<void> {
  try {
    await syncOutboxAlarmFromRead(alarmsApi(), outboxApiPresent(), outboxSummary);
  } catch (err) {
    console.warn('[chat-stasher] outbox alarm sync failed', (err as Error).message);
  }
}

/**
 * The badge is decorative: an error in it must not affect any real path.
 * 🔴 But it **has to be awaited**: without that, the caller only gets "the badge
 *    is about to be repainted", while the badge says exactly "how many items the
 *    outbox is holding" — and that number must be in step with this result.
 */
async function refreshBadgeSafely(): Promise<void> {
  try {
    await refreshBadge();
  } catch (err) {
    console.warn('[chat-stasher] badge update failed', (err as Error).message);
  }
}

/**
 * 🔴 W2 · **The backfill leg's exit. It does not go through the outbox.** (§10)
 *
 * Reason: this conversation still exists on the platform, and the debt set is
 * where it belongs — queueing a payload would make the same conversation exist
 * once in the "debt" ledger and once in the "outbox" ledger.
 *
 * Three outcomes, none of which may be confused with another:
 *  · a matching ack ⇒ saved:true, and the engine clears the debt;
 *  · item-scope, non-retryable nack (§6.3, `isItemRejected`) ⇒ saved:false (judged dead):
 *    the engine records a failure and moves on to the next item;
 *  · everything else (timeout, host missing, host-scope nack such as `config`) ⇒ retryLater:
 *    the debt stays untouched and this leg pauses until a `hello` succeeds.
 */
export async function deliverBackfillItem(captured: CapturedFetch): Promise<{
  saved: boolean;
  reason?: string;
  sessionId?: string;
  retryLater?: boolean;
}> {
  const prepared = await preparePayload(captured, browserLocalStore());
  if (!prepared.ok) return { saved: false, reason: prepared.reason };

  /**
   * 🔴 W50 · **The same unchanged-since-delivery guard the live leg uses.**
   *
   * Same measured reason (lib/recapture.ts's header: ChatGPT re-sends the whole
   * conversation on every view, two copies differing only in `safe_urls`), reached
   * on this leg by a **relist** — a re-enumeration after a ledger loss re-names
   * conversations that are already archived and fetches each body a second time
   * (W45's prognosis text in `lib/backfill/ledger.ts:723-725` says so in as many
   * words). The second body **fetch** is unavoidable: both the file name and the
   * fingerprint can only be computed from the body. The second **copy** is not.
   *
   * 🔴 A match is answered `saved: true`, and that is the honest answer, not a
   *    convenience — 🔴 W50c · **but it is the host's answer now, and this leg no
   *    longer supplies one.**
   *
   *    What the host is answering with `held: true` is "a shard in this
   *    conversation's directory of the stage I am writing to carries this
   *    fingerprint" (§6.6). That is the claim the debt ledger needs, because the
   *    engine reads `saved: true` as "settle the debt" (engine.ts `sinkVerdict` →
   *    `settleDebt`, into `archived`), which is what the ledger should say: that
   *    conversation is in the archive. The live leg answers `status:'unchanged'` for
   *    the same situation; answering `saved:false` here would send an archived
   *    conversation to the failure list and out of `pending` for good — the
   *    "unknown recorded as a conclusion" failure this project treats as least
   *    acceptable, inverted.
   *
   * 🔴 W50c was asked for because the previous answer was not the host's, and could
   *    not be made safe: a record in extension storage said "we stored this, at this
   *    stage", and an archive replaced or restored at that same path left the record
   *    standing. This leg would then settle a debt for a conversation that had
   *    reached no archive at all — the worst of the two directions. The record is now
   *    only a pre-gate (lib/recapture.ts `isUnchangedCapture`).
   *
   * 🔴 It runs **before** the delivery attempt, so the debt is never touched by a
   *    failed send. The guard contacts the host, and that has a cost worth stating:
   *    a host that is momentarily down can no longer let an unchanged item be
   *    skipped — it falls through, `deliver` reports `retryLater`, and the leg pauses
   *    exactly as it does for any other item. One extra copy once the host returns,
   *    against marking a conversation archived in an archive it never reached. The
   *    question is asked **only** for a name whose body already matched, so a
   *    first-time capture is unaffected.
   *
   * A platform with no volatile-field table (grok, kimi, deepseek), a non-JSON body,
   * an unreadable store, **or any answer other than `held: true`** all yield "not
   * known to be unchanged" ⇒ delivered, so no conversation is ever settled as
   * archived on the strength of a fingerprint we do not have or a question we could
   * not get answered.
   */
  const recaptureStore = browserLocalStore();
  const derived = await captureFingerprint(captured);
  if (await isUnchangedCapture(
    recaptureStore,
    prepared.name,
    derived,
    { platform: prepared.platform, sessionId: prepared.sessionId },
    (query) => has(query).then((answer) => answer.ok && answer.held),
  )) {
    return { saved: true, sessionId: prepared.sessionId };
  }

  // 🔴 W50c · The fingerprint is derived from the payload being sent, by the same
  //    function the outbox drain uses, so both legs put the same value on the shard
  //    (`lib/recapture.ts` `deliveryFingerprint`).
  const result = await deliver(
    prepared.name,
    prepared.payload,
    await deliveryFingerprint(prepared.payload),
    prepared.accountId,
  );
  if (result.delivered) {
    // 🔴 W50 · The record point on this leg is **this leg's own ack**. The live leg's
    //    precondition (`lookup.entry === null`, i.e. a matching ack deleted the
    //    outbox entry) is unsatisfiable here by construction: this leg deliberately
    //    does not go through the outbox (§10, the header of this function), so it
    //    has no entry to observe disappearing. Sharing the *write*
    //    (`rememberDeliveredQuietly`) is what keeps the two legs from drifting;
    //    sharing the *observation* is impossible because the two legs acknowledge
    //    by different mechanisms, and inventing an outbox entry here would put one
    //    conversation in two ledgers.
    // 🔴 W50c · The record says one thing — this fingerprint was delivered — and it
    //    is written at the same point on both legs. W50b's destination argument is
    //    gone here for the same reason it is gone on the live leg (see that call
    //    site): the host answers "where" about its own stage, from §6.6.
    await rememberDeliveredQuietly(recaptureStore, prepared.name, derived);
    return { saved: true, sessionId: prepared.sessionId };
  }
  if (isItemRejected(result)) {
    return {
      saved: false,
      reason: `host rejected the delivery (${result.kind ?? result.reason})`,
      sessionId: prepared.sessionId,
    };
  }
  // 🔴 The exit is unreachable: keep the debt, pause with a trace (§10, "visible reason").
  await setHostPause(browserLocalStore(), {
    reason: HOST_UNAVAILABLE,
    at: Date.now(),
    detail: result.detail ? `${result.reason}: ${result.detail}` : result.reason,
  });
  return { saved: false, reason: HOST_UNAVAILABLE, retryLater: true };
}

/**
 * The one question the popup asks when it opens: "is the host there, and where
 * does it write?"
 * The probe window is short (HELLO_PROBE_TIMEOUT_MS): the popup is UI and must
 * not be hung up on a stuck host; the delivery path still uses the 60 seconds
 * §2 specifies. The conclusion is written to storage.local — writing it down is
 * the only way it is still visible the next time the popup opens.
 */
export async function hostStatusForPopup(): Promise<HostStatusRecord | null> {
  let status: HostStatusRecord | null;
  try {
    status = await checkHost(browserLocalStore(), { timeoutMs: HELLO_PROBE_TIMEOUT_MS });
  } catch (err) {
    console.warn('[chat-stasher] host check failed', (err as Error).message);
    status = await loadHostStatus(browserLocalStore());
  }
  // 🔴 EXT-12 · A `hello` that succeeds means the host (and therefore the CLI that
  //    installs it) is present now. If there is a backlog waiting, deliver it at
  //    once instead of waiting for the 5-minute outbox alarm, and record the
  //    connected drain so the popup can say "delivered N".
  if (status?.ok) {
    void hostConnectedDrain(browserLocalStore());
  }
  return status;
}

/**
 * 🔴 EXT-12 · "The host first connects → drain automatically → show 'delivered N'".
 *
 * Runs whenever a `hello` succeeds and the outbox holds pending work. It sends
 * the backlog immediately (not on the next alarm), and records the first such
 * drain's delivered count (`CONNECT_DELIVERY_KEY`) once — the popup reads that
 * record for the delivered line. A subsequent popup-open drain with nothing
 * pending writes nothing.
 */
export async function hostConnectedDrain(store: BackfillStore | null): Promise<void> {
  if (!outboxApiPresent()) return;
  try {
    const s = await outboxSummary();
    if (s === null || s.pending === 0) return;
  } catch (err) {
    console.warn('[chat-stasher] host-connect drain summary failed', (err as Error).message);
    return;
  }
  const report = await drainSafely();
  markOutboxDrain(report);
  await refreshBadgeSafely();
  await syncOutboxAlarmSafely();
  // 🔴 A `hello` that succeeded is the proof itself here, so this path does not ask
  //    for the pause record — it is the one drain whose evidence *is* a connect.
  await writeConnectDeliveryOnce(store, report.delivered);
}

/**
 * 🔴 EXT-12b · Note a drain that carried a backlog out **when the helper had been
 * away** — from wherever the drain happened: the popup's probe, the capture's own
 * drain, the 5-minute outbox alarm, or the backfill tick's drain.
 *
 * 🔴 EXT-12c · Why the drain is asked, not only the pause record. The sentence the
 *    record fills is "these were waiting here and went to the archive when the
 *    helper connected", so the fact that has to hold is "the helper was away, and
 *    now it is not". Two independent testimonies can establish it, and either
 *    suffices:
 *
 *    · **The outbox's own ledger.** An entry carries a never-reset `attempts`
 *      count that only a real failed delivery writes, and in the extension-only
 *      state the drain itself produces them: every wake tries to send, every
 *      missing helper fails on the entry's own record. A drain that delivers such
 *      an entry is the helper coming back by the queue's own earlier testimony.
 *      The pause record **cannot** serve this state — its only production writer
 *      is the backfill leg (`deliverBackfillItem`, on `host-unavailable`), and
 *      with the backfill switch at its shipped default (off) that leg never runs,
 *      so an extension-only install has no pause record ever to read (W214c
 *      review, finding 1). This is why the report travels whole rather than as a
 *      bare count: `deliveredRetried` is that ledger's voice.
 *
 *    · **The pause record** (lib/host-status.ts, written when a backfill item
 *      found the exit unreachable). Kept for the flows where backfill *is* on,
 *      because there it can be the only testimony: an entry enqueued during a
 *      covered outage can still be delivered on its very first attempt.
 *
 * 🔴 Gated on "away" so the notice stays the extension-only → connected story.
 *    A helper that never went away leaves no failed attempt and no pause on any
 *    entry it delivers, so an ordinary first capture writes nothing — without
 *    that gate every install would carry a permanent "delivered 1" line for its
 *    very first capture, which is not a connect and is not news.
 */
async function noteConnectDelivery(store: BackfillStore | null, report: Awaited<ReturnType<typeof drainOutbox>>): Promise<void> {
  if (report.delivered <= 0) return;
  // Testimony one is self-contained — it is read from the entries themselves and
  // survives a pause record that was already cleared, and a store that will not
  // open cannot erase it.
  if (report.deliveredRetried <= 0) {
    // Testimony two needs the store; unreadable is unknown, and unknown does not
    // license a "delivered after the helper came back" sentence (invariant 1).
    try {
      if ((await loadHostPause(store)) === null) return;
    } catch (err) {
      console.warn('[chat-stasher] connect-delivery pause read failed', (err as Error).message);
      return;
    }
  }
  await writeConnectDeliveryOnce(store, report.delivered);
}

/** The write both callers share: the first delivery on record wins, and zero is not a delivery. */
async function writeConnectDeliveryOnce(store: BackfillStore | null, delivered: number): Promise<void> {
  if (delivered <= 0) return;
  try {
    if ((await loadConnectDelivery(store)) !== null) return;
    await recordConnectDelivery(store, { at: Date.now(), count: delivered });
  } catch (err) {
    console.warn('[chat-stasher] connect-delivery record failed', (err as Error).message);
  }
}

// ---------------------------------------------------------------------------
// C13 → C19 · Wiring the backfill leg
//
// C13 triggered it from the **live leg's onMessage**, because under MV3 the SW is
// normally dead and that message already carries platform/origin/account scope.
// Those reasons still hold, so the kick **stays**. But it has one fatal
// corollary:
// 🔴 a user who installs the extension and never opens that site again will never
//    get a second live capture to kick it, so their history would never finish
//    backfilling.
// ⇒ C19 added a second heartbeat: chrome.alarms (see lib/backfill/alarm.ts; the
//   period and its argument are there). Both heartbeats go through the same
//   tickBackfill, with identical gate ordering.
//   When the alarm wakes, the SW is brand new and knows nothing — so the live
//   leg's kick also records the target into storage (rememberTarget), and the
//   alarm just reads it, without guessing a single thing.
// ---------------------------------------------------------------------------

/**
 * 🔴 The network port used for explicit overrides. null by default.
 * Through C13–C18 this was the **only** injection point, and no production code
 * called it ⇒ the backfill leg always stopped at 'no-http-port'. Since C19 it has
 * degenerated into a test seam: the real production port is built on the spot by
 * resolveHttpPort() from "a live, logged-in platform tab".
 */
let backfillTransport: HttpPort | null = null;
let lastTick: TickResult | null = null;
let pendingTick: Promise<unknown> = Promise.resolve();
let chatGptScopeMigration: Promise<void> | null = null;

/** Share startup and request-path migration so concurrent worker events cannot race it. */
function ensureChatGptWorkspaceScopesMigrated(store: BackfillStore | null): Promise<void> {
  if (!store) return Promise.resolve();
  if (!chatGptScopeMigration) {
    const migration = migrateChatGptWorkspaceScopes(store).finally(() => {
      if (chatGptScopeMigration === migration) chatGptScopeMigration = null;
    });
    chatGptScopeMigration = migration;
  }
  return chatGptScopeMigration;
}
/**
 * Test seam: inject a fake clock / a custom pacing / a deterministic source of
 * randomness so tests do not really sleep 20 seconds and do not have to sample
 * a jittered interval. Always null in production.
 *
 * 🔴 W16 · `random` joined this seam because the jitter is now the *default*:
 *    a test that pins an exact wait (or an exact total clock advance) has to be
 *    able to say what the draw is, and `() => 0` is the boundary that reproduces
 *    the old deterministic numbers exactly.
 */
interface BackfillSeam {
  pace?: BackfillOptions['pace'];
  clock?: BackfillOptions['clock'];
  random?: RandomFn;
  /**
   * 🔴 W113 · **Which speed preset a test wants this tick to run at** (ADR-032 §3).
   *
   * The suite has two kinds of test and they want different things from this seam. The scheduling and
   * end-to-end tests (W76/W86/C17/C19) were written against a specific bodies-per-tick number and count
   * archived rows — for them the preset *is* an input, and naming it here is more honest than the
   * literal they used to carry: an explicit `'standard'` says "this is the rate this test is about",
   * where `[4, 4, 4]` only said "this is the rate today".
   *
   * Tests that do not set it get the shipped default, read from storage, exactly as production does.
   */
  preset?: SpeedPreset;
}
let backfillPaceOverride: BackfillSeam | null = null;

/** The draw source the *runtime* uses for its own decisions (arming the alarm). Production unless a test says otherwise. */
function backfillRandom(): RandomFn {
  return backfillPaceOverride?.random ?? systemRandom;
}

export function configureBackfillTransport(http: HttpPort | null): void {
  backfillTransport = http;
}

export function configureBackfillPace(override: BackfillSeam | null): void {
  backfillPaceOverride = override;
}

const COORDINATION_UNAVAILABLE_KEY = 'cs_ext_coordination_unavailable_v1';

async function rememberCoordinationAvailability(unavailable: boolean): Promise<void> {
  try {
    const store = browserLocalStore();
    if (store) await store.save(COORDINATION_UNAVAILABLE_KEY, unavailable);
  } catch (err) {
    console.warn('[chat-stasher] coordination availability status could not be saved', (err as Error).message);
  }
}

async function pauseForCoordinationFailure(reason: string): Promise<void> {
  await rememberCoordinationAvailability(true);
  await setHostPause(browserLocalStore(), {
    reason: HOST_UNAVAILABLE,
    at: Date.now(),
    detail: `backfill coordination: ${reason}`,
  });
}

type BackfillLease = {
  /** The platform this lease governs — carried so a rate-limit report can name it. */
  platform: string;
  request<T>(segment: 'enumerate' | 'detail', send: () => Promise<T>): Promise<T>;
  rateLimit(status: 403 | 429, retryAfter?: string): Promise<boolean>;
  release(): Promise<void>;
  gentle: boolean;
};
const backfillLeases = new Map<string, SharedLeaseState<BackfillLease>>();

/** The sole gateway for requests made by live, alarm, retry, resume and popup discovery. */
async function acquireBackfillLease(platform: string, accountId?: string): Promise<BackfillLease | null> {
  const comparableAccountId = accountId && accountId !== 'default' && accountId !== UNRESOLVED_SCOPE
    ? accountId
    : undefined;
  const leaseKey = backfillLeaseKey(platform, comparableAccountId);
  return acquireSharedLease(backfillLeases, leaseKey, async (): Promise<BackfillLease | null> => {
    const install = await getInstallIdentity();
    const installId = install.install_id;
    const claim = await coordinate({ mode: 'claim', platform, installId, accountId: comparableAccountId });
    if (!claim.ok) {
      await pauseForCoordinationFailure(claim.reason ?? 'unknown');
      return null;
    }
    await rememberCoordinationAvailability(false);
    if (!claim.granted) return null;
    let held = true;
    return {
      platform,
      gentle: claim.gentle,
      async request<T>(segment: 'enumerate' | 'detail', send: () => Promise<T>): Promise<T> {
        if (!held) throw new Error('backfill lease is not held');
        for (let attempt = 0; attempt < 3; attempt += 1) {
          const token = await coordinate({ mode: 'token', platform, installId, segment, accountId: comparableAccountId });
          if (!token.ok) {
            await pauseForCoordinationFailure(token.reason ?? 'unknown');
            throw new Error(`machine-wide backfill coordination unavailable: ${token.reason ?? 'unknown'}`);
          }
          if (token.granted) return send();
          if (attempt === 2 || token.waitMs <= 0 || token.waitMs > 60_000) break;
          await new Promise((resolve) => setTimeout(resolve, Math.max(250, token.waitMs)));
        }
        throw new Error('machine-wide backfill request budget is waiting');
      },
      async rateLimit(status: 403 | 429, retryAfter?: string): Promise<boolean> {
        if (!held) return false;
        const report = await coordinate({ mode: 'rate_limit', platform, installId, status,
          accountId: comparableAccountId,
          retryAfterMs: parseRetryAfterMs(retryAfter, Date.now(), 30 * 24 * 60 * 60 * 1000) ?? 0 });
        if (report.ok) return true;
        await pauseForCoordinationFailure(report.reason ?? 'rate-limit report failed');
        return false;
      },
      async release(): Promise<void> {
        if (!held) return;
        held = false;
        await coordinate({ mode: 'release', platform, installId, accountId: comparableAccountId });
      },
    };
  });
}

/**
 * 🔴 W296 · **Report a platform refusal in one place, so no path can do half of it.**
 *
 * A 429 has two consequences: this install slows every request to that platform for
 * the rest of the local day (`recordPlatformRateLimit`, day-slow.ts), and the
 * machine-wide arbiter is told so the other installs on this machine back off too
 * (`lease.rateLimit`). The second was reported from three places (the request
 * gateway and both Claude organization-discovery paths) while the first was armed
 * only in the gateway — so a 429 seen by organization discovery armed no brake and
 * requirement (c) was met on every path but that one.
 *
 * The order is deliberate and it is why this is one function rather than two calls
 * scattered at the call sites: the local brake is armed **first**, and its write is
 * wrapped so it cannot fail the run, because the machine-wide report below *can* fail
 * the tick and a coordination outage must never cost the local brake. `tickNow()`
 * rather than `Date.now()` so a test with an injected clock sees its own day boundary.
 *
 * `403` passes through to the arbiter only: it is a credential refusal the engine also
 * classifies `rate-limited`, but the day-long brake is the response to a platform
 * saying "you are over your request budget", which is what 429 means
 * (`daySlowTriggeredBy`).
 */
async function reportPlatformRateLimit(
  lease: BackfillLease,
  status: 403 | 429,
  retryAfter?: string,
): Promise<boolean> {
  if (daySlowTriggeredBy(status)) {
    // The platform's stop first (a port that saw this answer already set it), then the slower day.
    const store = browserLocalStore();
    if (store) await applyVerdict(store, lease.platform, { kind: 'rate', retryAfter }, tickNow());
    try {
      await recordPlatformRateLimit(browserLocalStore(), lease.platform, tickNow());
    } catch (err) {
      console.warn('[chat-stasher] the platform day-slow brake could not be recorded', (err as Error).message);
    }
  }
  return lease.rateLimit(status, retryAfter);
}

/** Share Claude organization-discovery refusals before the last holder releases. */
async function reportClaudeOrganizationRateLimit(lease: BackfillLease, status: 403 | 429, retryAfter?: string): Promise<boolean> {
  const shared = await reportPlatformRateLimit(lease, status, retryAfter);
  if (shared) return true;
  console.warn('[chat-stasher] Claude rate-limit cooldown could not be shared');
  return false;
}

/**
 * 🔴 W113 · **The speed preset this tick runs with** (ADR-032 §3, ADR-033).
 *
 * This is the only production reader of `lib/backfill/speed.ts`, and the *only* thing that turns a stored
 * choice into a rate: everything downstream keeps taking `pace` and `maxDetails` exactly as it did before
 * presets existed, so no engine, alarm or ledger path had to learn about them.
 *
 * 🔴 It is spread **before** `backfillPaceOverride` at every call site, on purpose: the seam is how a test
 *    pins an exact pace, and a preset that out-ranked it would make the shipped rate the one thing the
 *    suite could not hold still. Production never sets the seam, so this ordering is observable only in
 *    tests — which is where it matters.
 *
 * One `storage.local` read per tick. It is not cached in a module variable: the SW is reclaimed between
 * ticks, so a cache would mostly be a stale value, and the read is the same one the switch itself costs.
 *
 * 🔴 W296 · **It is also where the machine-wide `gentle` claim and this install's own rest-of-day brake
 *    are folded in**, and that is deliberate rather than convenient: this is the one place a stored
 *    choice becomes a rate, so a slowdown applied anywhere else could be out-ranked by the preset read
 *    here. The order is `preset → gentle (when the host says another install is also backfilling) →
 *    day-slow`, each step only ever slowing the one before it, and the test seam is still spread *after*
 *    the whole thing at every call site so a test can pin an exact pace.
 *
 * The day-slow read is `readDaySlowUntil`'s (lib/backfill/day-slow.ts): a record that is absent, of
 * another shape, or already expired is no brake, and a store that refuses the read is no brake either —
 * the same answer `readSpeedPreset` gives for a value it cannot read, and for the same reason (this only
 * ever selects between rates we chose ourselves).
 */
async function presetTickOptions(
  store: ReturnType<typeof browserLocalStore>,
  platform: string,
  gentle = false,
): Promise<{ pace: BackfillOptions['pace']; maxDetails: number }> {
  // The seam's preset, when a test named one, is read here rather than at the spread below because the
  // plan has to be resolved to get `maxDetails` out of it — the seam itself carries no `maxDetails`.
  const plan = backfillPaceOverride?.preset
    ? SPEED_PLANS[backfillPaceOverride.preset]
    : await readSpeedPlan(store);
  // The host's machine-wide answer outranks the stored preset but never the seam, exactly as the
  // `gentle && !backfillPaceOverride` spread it replaces did.
  const chosen = gentle && !backfillPaceOverride ? SPEED_PLANS.gentle : plan;
  const slowed = (await isPlatformDaySlowed(store, platform, tickNow())) ? daySlowPlan(chosen) : chosen;
  return { pace: slowed.pace, maxDetails: slowed.tickDetails };
}

/** Run only while the gateway holds this install's machine-wide platform lease. */
async function coordinatedTick(
  platform: string,
  accountId: string | undefined,
  http: HttpPort | undefined,
  run: (http: HttpPort | undefined, gentle: boolean) => Promise<TickResult>,
): Promise<TickResult> {
  if (!http) {
    // No request can be made. Preserve any previous old-host warning until a
    // successful claim proves that backfill is available again.
    return run(undefined, false);
  }
  const lease = await acquireBackfillLease(platform, accountId);
  if (!lease) return { ran: false, reason: 'host-paused', report: null };
  const workspaceScoped = platform === 'chatgpt' && accountId !== undefined
    && isChatGptScope(accountId) && !isUnresolvedChatGptScope(accountId);
  // The stop sits innermost, around the one call that reaches the site.
  const store = browserLocalStore();
  const guarded = store ? guardSite(http, store, platform, tickNow) : http;
  /** One request to the site, under the lease, whatever kind of answer it has. */
  const coordinated = async <T extends HttpResponse>(url: string, send: () => Promise<T>): Promise<T> => {
    if (workspaceScoped && http.chatgptWorkspace) {
      const workspace = await http.chatgptWorkspace();
      if (!workspace.ok || workspace.observed !== true) {
        throw new Error(workspace.reason === 'workspace-ambiguous' ? 'org-ambiguous' : 'org-unresolved');
      }
      if (fingerprintedChatGptScope(workspace.identity.value) !== accountId) throw new Error('scope-mismatch');
    }
    const segment = coordinationSegmentForRequest(platform, url);
    const response = await lease.request(segment, send);
    /**
     * 🔴 W296 · **A 429 seen by any request arms the same brake, from the one report.**
     *
     * This is the gateway, so it is where "every request to that platform" is
     * literally true: the engine sees one run's responses, this sees all of them.
     * `reportPlatformRateLimit` arms the local rest-of-day brake first (and its write
     * cannot fail the tick) and reports to the machine-wide arbiter second (which can,
     * and does, when the host is unreachable).
     */
    if (response.status === 403 || response.status === 429) {
      if (response.status === 403) {
        // 🔴 W303f · 403 is an account refusal the engine must see so it can
        //    persist suspension. Sharing it with other installs is advisory;
        //    an unavailable host cannot replace or block that suspension.
        try {
          if (!(await reportPlatformRateLimit(lease, response.status, response.retryAfter))) {
            console.warn('[chat-stasher] the 403 could not be shared with the native host');
          }
        } catch (err) {
          console.warn('[chat-stasher] the 403 could not be shared with the native host', (err as Error).message);
        }
      } else if (!(await reportPlatformRateLimit(lease, response.status, response.retryAfter))) {
        throw new Error('machine-wide rate-limit coordination unavailable');
      }
    }
    return response;
  };
  const coordinatedHttp: HttpPort = (url, init) => coordinated(url, () => guarded(url, init));
  if (guarded.dotFile) coordinatedHttp.dotFile = (url) => coordinated(url, () => guarded.dotFile!(url));
  // 🔴 W303 · Preserve the pre-enumeration ChatGPT identity capability through
  // the machine-wide request-budget wrapper. The identity is already keyed by
  // tabHttpPort; this forwarding does not carry the raw page value.
  if (platform === 'chatgpt' && http.chatgptAccountIdentity) {
    coordinatedHttp.chatgptAccountIdentity = () => guarded.chatgptAccountIdentity!();
  }
  if (guarded.site) coordinatedHttp.site = guarded.site;
  if (workspaceScoped && http.chatgptWorkspace) {
    coordinatedHttp.chatgptWorkspace = async () => {
      const observed = await http.chatgptWorkspace!();
      if (!observed.ok) return observed;
      return observed;
    };
  }
  try {
    return await run(coordinatedHttp, lease.gentle);
  } finally {
    await lease.release();
  }
}

/** The most recent tick's result (for tests and diagnosis, and for C18's popup). */
export function lastBackfillTick(): TickResult | null {
  return lastTick;
}

function alarmsApi(): AlarmsApi | null {
  return (browser as unknown as { alarms?: AlarmsApi }).alarms ?? null;
}

function tabsApi(): {
  sendMessage: TabSend;
  /**
   * 🔴 W51 · `chrome.tabs.query({})` returns `id` / `discarded` / `frozen` /
   *    `status` **without** the `tabs` permission; only `url` / `title` are
   *    redacted. Missing ⇒ the sweep cannot look, which is `{ looked: false }`,
   *    not "there are no tabs".
   */
  query: (() => Promise<Array<{ id?: number; discarded?: boolean; frozen?: boolean }>>) | null;
} | null {
  const tabs = (browser as unknown as {
    tabs?: {
      sendMessage?: TabSend;
      query?: (info: Record<string, never>) => Promise<Array<{
        id?: number;
        discarded?: boolean;
        frozen?: boolean;
      }>>;
    };
  }).tabs;
  // 🔴 tabs.sendMessage does not need the 'tabs' permission ('tabs' only governs
  //    sensitive fields like url/title), and we only message **our own injected
  //    content script**. The matches need not change a character. `tabs.query`
  //    of `{}` is the same permission story: we never read `url` / `title`.
  if (!tabs || typeof tabs.sendMessage !== 'function') return null;
  return {
    sendMessage: (id, msg) => tabs.sendMessage!(id, msg),
    query: typeof tabs.query === 'function' ? () => tabs.query!({}) : null,
  };
}

/**
 * 🔴 W51 · One unattended recovery pass, used only from the alarm tick.
 *
 * Not called from `resolveHttpPort`: that helper is also the popup's
 * `transportWired` probe, and a sweep there would fan out `BACKFILL_PING_MESSAGE`
 * to every open tab on every failed resolution. The alarm tick is the one
 * place a registered target is about to concede `no-http-port` without a
 * human looking at the page.
 */
async function recoverUnregisteredTabs(): Promise<TabSweepReport> {
  const tabs = tabsApi();
  if (!tabs || tabs.query === null) return { looked: false };
  return sweepUnregisteredTabs(
    browserLocalStore(),
    tabs.query,
    (id) => tabs.sendMessage(id, { type: BACKFILL_PING_MESSAGE }),
  );
}

/**
 * 🔴 W62b · The one place the runtime sweep state becomes the written one.
 *
 * `TabSweepNotConcluded` passes straight through: it is already the written
 * form, and mapping it to anything else here — to `null` above all — is the
 * false "this tick never swept" the provisional trace exists to avoid.
 */
function persistSweep(
  report: TabSweepReport | TabSweepNotConcluded | null,
): TabSweepTrace | null {
  if (report === null) return null;
  if ('sweeping' in report) return report;
  if (!report.looked) return { looked: false };
  return {
    looked: true,
    queried: report.queried,
    pruned: report.pruned,
    pinged: report.pinged,
    registered: report.registered,
    deferred: report.deferred,
    crowded: report.crowded,
  };
}

/**
 * 🔴 **This is where the http port is built in production.**
 *
 * Order: explicit override (tests) → the specified tab → any live same-origin tab
 * in the registry. None at all ⇒ undefined ⇒ tickBackfill answers 'no-http-port'
 * faithfully.
 * 🔴 It never degrades into "the SW fetches it itself" — that would need host
 *    permissions and would move fetching out of the user's logged-in context.
 *    Better not to run this time.
 */
async function resolveHttpPort(origin: string, senderTabId?: number): Promise<HttpPort | undefined> {
  if (backfillTransport) return backfillTransport;
  const tabs = tabsApi();
  if (!tabs) return undefined;
  const store = browserLocalStore();
  // On the live leg's path, the tab that sent the message **is open right now and
  // has just performed a real capture** — it is the most reliable fetch channel,
  // and there is no need to consult the registry again.
  if (senderTabId !== undefined) return tabHttpPort(senderTabId, tabs.sendMessage, undefined, store);
  const live = await pickLiveTab(store, origin, (id) =>
    tabs.sendMessage(id, { type: BACKFILL_PING_MESSAGE }));
  return live ? tabHttpPort(live.tabId, tabs.sendMessage, undefined, store) : undefined;
}

/**
 * C18 · The runtime facts the popup asks background for. All of them are "what is
 * actually true on my side", with no inference.
 * 🔴 transportWired is not a static flag but the result of **a ping taken right
 *    now**: is there a live platform tab that can fetch on our behalf. If there
 *    is not, there is not, and the popup says so plainly.
 */
export async function backfillRuntimeStatus(): Promise<BackfillRuntimeStatus> {
  // 🔴 C33: one ping answers both questions at once (is the channel up / which
  //    platform is it). Asking twice would allow a self-contradictory answer:
  //    "there is a channel, but I cannot say which platform".
  const live = await liveTransport();
  let coordinationUnavailable = false;
  try {
    coordinationUnavailable = (await browserLocalStore()?.load(COORDINATION_UNAVAILABLE_KEY)) === true;
  } catch (err) {
    console.warn('[chat-stasher] coordination availability status could not be read', (err as Error).message);
  }
  return {
    transportWired: live.wired,
    lastTickReason: lastTick?.reason ?? null,
    liveTarget: live.target,
    ...(coordinationUnavailable ? { coordinationUnavailable: true } : {}),
  };
}

/**
 * 🔴 W2 · The "is the host there" question the popup asks.
 *
 * Background asks it rather than the popup probing for itself, for two reasons:
 * the answer lands in storage.local as soon as it is written, so closing and
 * reopening the popup still shows the last conclusion; and this is the only place
 * that touches the host at all — the popup has not one line of network/socket code.
 */
export async function popupHostStatus(): Promise<BackfillRuntimeStatus> {
  const base = await backfillRuntimeStatus();
  return { ...base, nativeHost: await hostStatusForPopup() };
}

/**
 * The fetch channel that is live right now.
 * `wired` is byte-for-byte synonymous with C19's hasLiveTransport; `target` is a
 * fact it brings along: that tab's origin, and the platform that origin maps to
 * in the platform table.
 * 🔴 Under an explicit override (the test seam) target is always null — there is
 *    no tab on that path, and naming a platform would be a lie.
 */
async function liveTransport(): Promise<{
  wired: boolean;
  target: { platform: string; origin: string } | null;
  /**
   * 🔴 W31c · **The tab the channel is live on.** The registration below has to
   * ask *this* page which organization it is using, and it has just proved it is
   * alive — asking a second time (as `pickLiveTab` would) could reach a different
   * tab, or none. `null` under the explicit override, where there is no tab at all.
   */
  tabId: number | null;
}> {
  if (backfillTransport) return { wired: true, target: null, tabId: null };
  const tabs = tabsApi();
  if (!tabs) return { wired: false, target: null, tabId: null };
  const live = await pickLiveTab(browserLocalStore(), null, (id) =>
    tabs.sendMessage(id, { type: BACKFILL_PING_MESSAGE }));
  if (!live) return { wired: false, target: null, tabId: null };
  const row = getPlatformByOrigin(live.origin);
  // The origin is not in the platform table ⇒ we cannot answer "which platform is
  // this" ⇒ say null plainly, never guess one.
  return { wired: true, target: row ? { platform: row.id, origin: live.origin } : null, tabId: live.tabId };
}

/**
 * 🔴 W31c · **The scope a scoped platform's target carries until its page has
 * been asked, and the word this repository already uses for "the account
 * identifier cannot be told".**
 *
 * It is a *registration* value and never a request value: lib/backfill/engine.ts
 * refuses it for a plan whose paths carry the scope, before any request, precisely
 * so that it can sit in the registry as "not known yet" without ever being
 * substituted into a URL.
 */
export const UNRESOLVED_SCOPE = 'default';

/**
 * 🔴 W49 · **Store one organization per scoped-platform row, and drop every
 * row for that platform whose scope is not an organization.**
 *
 * `rememberTarget` dedups by platform+scope, so a leftover conversation title
 * (or the `'default'` sentinel) is a different key from the organization that
 * just became known and is left in the registry. `forgetTarget` is the same
 * key: calling it with the current row's scope cannot see a different one.
 * The alarm then wakes for a scope that names no account.
 *
 * A value that is not an organization id is stored as `UNRESOLVED_SCOPE` — the
 * existing spelling for "the identifier could not be told" — rather than
 * written as if it were one, and only when this platform has no organization
 * row: collapsing a title must not put `'default'` in front of a live
 * organization (the alarm would then halt on the sentinel and never tick the
 * org). Another organization for the same platform is kept: two organizations
 * are two targets. One registry write; dropped non-organization rows lose
 * their local ledger header (the host archive is not touched).
 */
async function rememberScopedTarget(
  store: ReturnType<typeof browserLocalStore>,
  target: BackfillTarget,
): Promise<BackfillTarget[]> {
  if (!backfillPlanFor(target.platform)?.scopeInPath) {
    return await rememberTarget(store, target);
  }
  const scope = isClaudeOrgId(target.scope) ? target.scope : UNRESOLVED_SCOPE;
  return await rememberOrganizationScopedTarget(
    store, { ...target, scope }, isClaudeOrgId,
  );
}

/**
 * 🔴 W199 · **A page-owned observation of which account is signed in, applied to every
 *    scope of that platform.**
 *
 * This is the registry half of W128 step 2, and it is the half that does not depend on
 * two response shapes agreeing: one capture proves which account the browser is signed
 * in to, and every *other* scope of that platform whose lease says something comparable
 * and different is **suspended** — pending queue untouched, nothing captured into it.
 * The observing account's own scope is **lifted** if it was suspended, which is the
 * "start/resume the scope for the new account" clause: the next wake finds it runnable.
 *
 * ## Why this is called from the live leg and not only from a run
 *
 * A run can only prove the account from its own traffic, and only for the scope it is
 * already running. The live leg sees the account the *user* is actually using, which is
 * the only signal that arrives while nothing is running — and it is also the only thing
 * that can lift a suspension, because a suspended scope never runs (that is what
 * suspended means, `tickHoldReason`).
 *
 * ## Three outcomes per scope, and the third is not the second
 *
 *  · **`agrees`** — this scope's own account answered: clear the suspension, and clear an
 *    `account-changed` halt with it (see below). Nothing else is touched;
 *  · **`differs`** — a different account on the same salt: write the suspension;
 *  · **incomparable** — no lease on one side, or two different salts. **Nothing is done
 *    and nothing is written.** This is the case that must never be read as a switch: a
 *    reinstall, a cleared `cs_account_salt_v1`, or a scope that has never had a visible
 *    account all land here, and accusing any of them would invent a switch that did not
 *    happen (step 1's salt rule, and W165's residual R5 for the scan itself).
 *
 * 🔴 **Why the lift also clears the halt.** A suspension is lifted precisely when the
 *    scope's own account is answering again, which is exactly the fact an
 *    `account-changed` halt asserts the absence of. Leaving the halt would keep the popup
 *    saying "stopped — the account changed" for up to the ladder's two hours *after* the
 *    user switched back. So the halt is cleared, and only when it is that reason: any
 *    other record is another component's statement and is left alone. `haltRetried` goes
 *    with it, because a scope with a spent-attempt marker and no halt on disk is read by
 *    `scopeRetryDue` as "do not ask again", i.e. the lift would deadlock the scope it was
 *    meant to free.
 *
 * 🔴 **Cost.** One header read per registered scope of that platform, and a write only
 *    when something actually changed. `scope` and `platform` are the account and the
 *    platform, so an observation is applied to at most `MAX_TARGET_ENTRIES` (8) scopes,
 *    and in production to the one or two a browser profile has.
 *
 * 🔴 **What it never does.** It issues no request, reads no page, and never writes a
 *    record it could not read as a header: a scope whose record does not parse is left
 *    exactly as it was found, which is the rule every other writer here follows.
 */
export async function applyAccountObservation(
  store: BackfillStore | null,
  platform: string,
  observed: AccountIdentity,
  now: number,
): Promise<{ suspended: string[]; lifted: string[]; unwritten: string[] }> {
  /**
   * 🔴 Three lists, and the third is not the second: a scope this pass **could not act on** is
   *    not a scope it found nothing to say about. They are separated because the caller and any
   *    reader have to be able to tell "nothing needed doing" from "we could not look" — the same
   *    rule the whole project follows (CLAUDE.md invariant 1), applied to a report that would
   *    otherwise collapse both into an empty list.
   *
   * 🔴 `unwritten` has exactly two causes and they are deliberately one list, because the
   *    caller's question has one answer ("was this scope acted on?"): the record at that scope
   *    is not one this build can read (so nothing could be decided about it — and its own run
   *    already refuses by name, `state-unreadable`), or the write itself failed. Which of the
   *    two it was is on the scope's own record and in the log line, not in this list.
   */
  const result: { suspended: string[]; lifted: string[]; unwritten: string[] } =
    { suspended: [], lifted: [], unwritten: [] };
  if (!store) return result;
  // 🔴 One gate up front, and it is the plan's own declaration: a platform that does not
  //    hold a lease has no scopes to compare, so a capture on it costs one table read and
  //    nothing else. This is also what keeps ChatGPT and Claude out of this path.
  if (!planHoldsAccountLease(platform)) return result;

  for (const target of await loadTargets(store)) {
    if (target.platform !== platform) continue;
    const raw = await store.load(stateKey(platform, target.scope));
    // 🔴 `null` is "no record yet" and is a value: a scope that has never run has no
    //    lease to compare and is not accused of anything.
    // 🔴 No record at all is "nothing to compare" and is skipped silently — a scope that has
    //    never run has no lease and is never accused of anything. A record that is *there* and
    //    unreadable is a different fact, and it is reported.
    if (raw === null || raw === undefined) continue;
    if (!isHeader(raw)) {
      result.unwritten.push(target.scope);
      continue;
    }
    const lease = readAccountLease(raw.accountLease);
    const suspended = readAccountSuspension(raw.suspended);
    const lift = agreesWithLease(lease, observed);
    const suspend = suspensionFor(lease, observed, now);
    if (!lift && !suspend) continue;
    if (lift && suspended === undefined) continue;
    if (suspend && suspended !== undefined) {
      // Already suspended for this same account change: nothing to write.
      if (suspended.observed?.value === suspend.observed?.value) continue;
    }
    try {
      await patchScopeAccount(store, platform, target.scope, suspend ?? null);
      if (suspend) result.suspended.push(target.scope);
      else result.lifted.push(target.scope);
    } catch (err) {
      // Best-effort, like the registry write above it: a capture's own delivery must not
      // be lost because a suspension could not be recorded. The next capture tries again.
      console.warn('[chat-stasher] account-suspension write failed', (err as Error).message);
    }
  }
  // 🔴 Named, not silent. A scope this pass could not act on leaves no other trace: its record
  //    is untouched, so nothing on disk says a switch was ever observed for it. Only the
  //    platform is logged — a scope is an account identifier and never goes into a log.
  if (result.unwritten.length > 0) {
    console.warn(
      `[chat-stasher] account observation for ${platform}: ${result.unwritten.length} scope(s)`
      + ' could not be read or written, so nothing was decided about them',
    );
  }
  return result;
}

/**
 * Write one scope's account half — the suspension, and (only on a lift) the halt it was
 * standing in for.
 *
 * 🔴 It reads through `openLedger`, so a record this build cannot read is **refused**
 *    rather than overwritten; a refusal is a thrown error the caller logs and moves on
 *    from. And it writes through the ledger's own `save`, which diffs the debt sets: an
 *    account edit never moves an id, so the debt store is not written at all.
 */
async function patchScopeAccount(
  store: BackfillStore,
  platform: string,
  scope: string,
  next: AccountSuspension | null,
): Promise<void> {
  const opened = await openLedger(store, platform, scope);
  if (!opened.ok) {
    throw new Error(`the record at this scope could not be read (${opened.refusal.reason})`);
  }
  const state = opened.state;
  state.suspended = next ?? undefined;
  if (next === null && (state.halted?.reason === 'account-changed' || state.halted?.reason === 'refused-unknown')) {
    state.halted = null;
    state.haltRetried = undefined;
  }
  await opened.ledger.save(state);
}

/**
 * The live leg's observation: one capture, fingerprinted by step 1's own function, fed
 * to the registry half above.
 *
 * 🔴 `accountFingerprintFor` returns `unknown` (with a reason) rather than throwing when
 *    no id is visible, and that case is a **return, not a comparison**: a capture whose
 *    body carried nothing account-shaped says nothing about which account is signed in,
 *    and treating an absence as evidence is the one move this whole task forbids. The
 *    session id handed to the guard is `claimedSessionId`, **not** the file name
 *    `resolveCaptureSessionId` produces — see that function for why the two are kept
 *    apart (W519). The guard is still applied to one value, not two derivations of it.
 */
async function applyAccountObservationForCapture(
  store: BackfillStore | null,
  platform: string,
  captured: CapturedFetch,
): Promise<void> {
  try {
    if (!store || !planHoldsAccountLease(platform)) return;
    const identity = identityOf(
      await accountFingerprintFor(captured, store, claimedSessionId(captured)),
    );
    if (!identity) return;
    await applyAccountObservation(store, platform, identity, Date.now());
  } catch (err) {
    console.warn('[chat-stasher] account observation failed', (err as Error).message);
  }
}

/**
 * The alarm path's observation: a run proved a different account, so that account's
 * scope is started and the sibling pass is applied.
 *
 * 🔴 The new scope is **registered, not resumed with state**: it has no ledger of its
 *    own, so it begins as a fresh scope and its own first run takes its lease and
 *    enumerates it. Nothing from the old scope crosses over — that is the point of
 *    "keep its pending queue untouched".
 *
 * 🔴 Nothing is logged with the id in it. The only trace is the registry row and the
 *    suspension written on the old scope, both of which carry fingerprints.
 */
async function applyRunAccountObservation(
  store: BackfillStore | null,
  target: { platform: string; origin: string },
  report: { accountChangedTo: AccountObservation | null } | null | undefined,
): Promise<void> {
  const changed = report?.accountChangedTo;
  if (!store || !changed) return;
  try {
    await rememberScopedTarget(store, {
      platform: target.platform,
      origin: target.origin,
      scope: changed.id,
      at: Date.now(),
    });
    await applyAccountObservation(store, target.platform, changed.identity, Date.now());
  } catch (err) {
    console.warn('[chat-stasher] account observation failed', (err as Error).message);
  }
}

/**
 * 🔴 W31c · **Who can turn "this page" into an account scope.**
 *
 * The question this answers is not "which platform is this" (the platform table
 * does that) but "this platform needs an account identifier that is not in the
 * page URL — can we get it?". Only one platform can, and only from its own page:
 * claude.ai's organization lives in a cookie and behind a same-origin endpoint,
 * which is why the ask travels over the tab channel (lib/backfill/tab-port.ts).
 *
 * 🔴 It is a **lookup, not a wildcard**: a platform that declares `scopeInPath`
 *    and has no entry here keeps the pre-W31c behaviour (the target is registered
 *    with the unresolved sentinel and the engine halts by name), rather than
 *    having some other platform's resolver run against its page. A second scoped
 *    platform gets its own entry, and this table is where that decision is made.
 */
export type ScopeResolver = (tabId: number | null, origin: string) => Promise<ScopeAnswer>;

/**
 * 🔴 W76c · **What a resolver answered, and the one fact the walk needs about how.**
 *
 * `resolved` is the resolver's own answer, passed back unchanged — this type adds
 * nothing to it. What it adds is `reachedPage`, because *whether the question ever
 * got to a page* is a fact about the channel and not about the account, and only
 * the resolver can report it: `claudeScopeFromTab` is the one that goes looking for
 * the page. W76b left the walk to infer it from a port check taken a moment later,
 * and that inference is wrong exactly when the page dies in between — the walk then
 * read "the page asked the endpoint" as "nothing was issued" and handed the same
 * wake to the platform behind (W76c).
 */
export interface ScopeAnswer {
  /** The resolver's answer, unchanged. */
  resolved: OrgResolution;
  /**
   * 🔴 Whether the question reached a page of that platform at all.
   *
   * `false` means no page was found to ask, so **nothing was issued** on this
   * target's behalf and the tick is not spent on it. `true` means a page was found
   * (and, on the alarm's path, that it answered a liveness ping first) — the
   * question was handed to it, so a request may have gone out on this target and
   * the walk stops there. A one-way report, not an inference: only the resolver
   * knows, and the walk never re-derives it from a later observation.
   */
  reachedPage: boolean;
}

export function scopeResolverFor(platform: string): ScopeResolver | null {
  return platform === 'claude' ? claudeScopeFromTab : null;
}

/**
 * 🔴 W31c · **Ask a live claude.ai page which organization it is using.**
 *
 * `tabId` is the tab the caller already proved alive (registration); `null` means
 * "find one" (the alarm's path, which holds no tab). Either way the question is
 * put to the page and the answer is passed back unchanged — this function decides
 * nothing about organizations.
 *
 * 🔴 Every way of failing here is the resolver's transient `transport-error`
 *    (`askTabForClaudeOrg`), and it is deliberately not "no organization": a
 *    closed tab, a reloaded extension and a wedged renderer are facts about the
 *    channel, and the account is not implicated by any of them.
 */
async function claudeScopeFromTab(tabId: number | null, origin: string): Promise<ScopeAnswer> {
  const tabs = tabsApi();
  if (!tabs) {
    return {
      resolved: { ok: false, halt: 'transport-error', detail: 'the tabs API is not available, so the page cannot be asked' },
      reachedPage: false,
    };
  }
  if (tabId === null) {
    const live = await pickLiveTab(browserLocalStore(), origin, (id) =>
      tabs.sendMessage(id, { type: BACKFILL_PING_MESSAGE }));
    if (!live) {
      return {
        resolved: {
          ok: false,
          halt: 'transport-error',
          detail: 'no open page of that platform answered, so its organization could not be asked for',
        },
        // 🔴 The two paths that concede before a page is ever found. They are the
        //    `transport-error` cases where **nothing was issued**, and they are
        //    reported as such rather than left for the walk to guess at: a channel
        //    that never found a page is the same fact as "no request went out", and
        //    the walk must not spend a tick on it.
        reachedPage: false,
      };
    }
    return { resolved: await askTabForClaudeOrg(live.tabId, tabs.sendMessage), reachedPage: true };
  }
  return {
    resolved: await askTabForClaudeOrg(tabId, tabs.sendMessage),
    reachedPage: true,
  };
}

/**
 * 🔴 W31c · **Is it worth asking the page again yet?**
 *
 * The alarm re-asks a target whose scope is unresolved, because that is the only
 * thing that retries a *transient* resolution failure (see the registration below:
 * the popup's start button is hidden once a target exists, so nothing else will).
 * Two records say "do not spend a question on this yet":
 *
 *  · **a permanent halt for that scope that *this* build wrote**. Its reason is
 *    already the answer the resolver would reach again — several organizations and
 *    no signal, or none at all — and re-asking every tick would turn "stop and wait
 *    for a human" into a slow poll of the account. The remedy the popup names is a
 *    human action (opening a conversation), and that arrives as a real capture,
 *    which registers the organization's own target and clears the path by itself.
 *    🔴 W59 narrowed this from "a permanent halt" to "one this build wrote": a
 *    record stamped with a **different** build is not an answer this build has
 *    heard, and the resolver has changed since — W31's own resolver is the example,
 *    one build can name an organization where an earlier one could only refuse.
 *    That record is re-decided once, by the same rule the engine applies to it, and
 *    a refusal that repeats is written back naming this build;
 *  · **a transient halt whose backoff has not elapsed**. This is the engine's own
 *    rule (engine.ts: a waiting round issues no request and writes nothing), and
 *    re-asking before `retryAt` would both spend the question early and push the
 *    ladder's next rung further out.
 *
 * 🔴 W44 · **A capability-class record is asked a third question, and it is not
 *    "permanent".** "Permanent" in the engine's sense means "waiting does not
 *    change it" — true of `unsupported-platform`, and beside the point: what
 *    changed it was **this build**, and the engine's own expiry check is what
 *    notices. Holding the question back on the strength of such a record would
 *    reproduce the W44 defect one layer up: the plan arrives, the engine would run,
 *    and the question that gives the run a scope is never asked because a record
 *    about a *capability* says the leg is stopped. So the record is asked the same
 *    question the engine asks (`haltStillApplies`), and a record that no longer
 *    applies does not stand in the way.
 *
 * 🔴 W59 · **Both of the first two are now one rule, borrowed rather than copied:**
 *    "does this record still apply" is answered by `haltExpiredBecause` — the
 *    engine's own function — so the layer that decides whether to *ask* and the
 *    layer that decides whether to *run* cannot drift apart. What replaced the
 *    hand-written `haltClassOf(...) === 'permanent'` test is not a looser rule; it
 *    is the same rule the run applies, which is the property R44 already had to fix
 *    once in this function.
 *
 * 🔴 `now` is a parameter rather than a call to `Date.now()` here: this is a
 *    decision about a clock, and a decision about a clock that cannot be handed a
 *    clock cannot be tested at its boundary.
 */
export async function scopeRetryDue(
  store: ReturnType<typeof browserLocalStore>,
  platform: string,
  scope: string,
  now: number,
): Promise<boolean> {
  if (!store) return false;
  const raw = await store.load(stateKey(platform, scope));
  const build = runningBuildId();
  /**
   * 🔴 W59b · **An attempt this build has already spent is not spent again.**
   *
   * Read off the raw record rather than off `isHeader(raw)`, and **checked before the
   * "no record" line below** — that position is the whole point of the field. The case
   * it exists for is a scope with no readable `halted` on disk yet, where
   * `markScopeRetried` has recorded the attempt against a header that carries only the
   * marker. Read after that line, every such scope would answer "ask" and the per-tick
   * `GET /api/organizations` would survive the fix.
   *
   * 🔴 The marker is validated, not cast (`isHaltRetry`): a value of unknown shape at
   *    that key is not an attempt, and reading one as if it were would refuse a
   *    question on the strength of a field nobody wrote — the first invariant, one
   *    layer down from where it usually bites.
   *
   * 🔴 The build comparison is what keeps this one attempt rather than a permanent
   *    refusal: a marker naming another build is that build's attempt, not ours, so it
   *    is asked again exactly as `haltRetrySpent` re-decides another build's record.
   */
  const marker = (raw as { haltRetried?: unknown } | null)?.haltRetried;
  const retriedBy = isHaltRetry(marker) ? marker.build : undefined;
  if (build !== null && retriedBy === build) return false;
  // No record, or one this build cannot read: nothing has been decided, so ask.
  // (An unreadable record already halted the engine by name; asking again is not
  // the thing that would make it worse, and refusing to ask would freeze a target
  // for a reason that is about parsing, not about organizations.)
  if (!isHeader(raw) || raw.halted === null) return true;
  // 🔴 R44 · A halt that no longer applies is not a reason to stay silent: the
  //    whole point of W44 is that such a record stops deciding anything, so the
  //    question it once answered has to be asked again. Returning false here made
  //    this layer a no-op — capability reasons are permanent, so the next line
  //    returned false anyway, and the target stayed frozen exactly as before.
  //
  // 🔴 W59 · And the question is now `haltExpiredBecause`, not a capability-only
  //    test, so this layer stays the same *one* opinion the engine holds: a record
  //    written by a different build is re-decided here too. `runningBuildId()` is
  //    the same function the engine stamps its own records with, which is what keeps
  //    "ask again" (here) and "there is something to ask" (there) from disagreeing —
  //    the failure R44 already met once in this exact line.
  //
  // 🔴 W59b · And it is handed the third fact the engine hands it, from the same
  //    header field: an attempt spent on this scope is spent for the record too, and
  //    two readers of one bound is the rule this file already follows for the expiry.
  const judgement = {
    capability: backfillCapabilityOf(platform),
    build,
    retriedBy,
  };
  if (!haltStillApplies(raw.halted, judgement)) return true;
  if (haltClassOf(raw.halted.reason) === 'permanent') return false;
  return raw.halted.retryAt === undefined || now >= raw.halted.retryAt;
}

/**
 * The clock the alarm's fair-rotation decisions use. A test injects a clock via
 * `configureBackfillPace`, and the hold/backoff checks must see it or a test
 * that advances the injected clock could never leave a backoff. Production falls
 * back to `Date.now()`.
 */
function tickNow(): number {
  return backfillPaceOverride?.clock?.now?.() ?? Date.now();
}

/**
 * 🔴 W76 · **Would this scope's engine run *do work* right now, or is it a pure
 * hold that must not consume a tick?**
 *
 * Design rule 2: a target that returns `no-http-port`, a permanent halt that
 * still holds (not re-decidable at this instant), or a transient halt still
 * inside its backoff must NOT consume the tick — record it and continue to the
 * next target. Only a target that is genuinely runnable (which may then issue a
 * request, a W59 re-decision request, or a retry) consumes it.
 *
 * The "is it runnable" question is the engine's own, borrowed rather than
 * recopied: `scopeRetryDue` answers, from `haltExpiredBecause` + `haltRetrySpent`
 * + the halogen clock, exactly "would this scope's run proceed instead of
 * `finish('halted')` or `finish('waiting-retry')`". When it says no, this helper
 * reads the persisted halt's class back out to choose the reason code the trace
 * carries — the same two words the engine would have reported.
 *
 * Returns the `TickSkipReason` for a hold, or `null` when the run is due and the
 * target is allowed to consume its tick.
 */
async function tickHoldReason(
  store: ReturnType<typeof browserLocalStore>,
  platform: string,
  scope: string,
  now: number,
): Promise<'halted' | 'waiting-retry' | 'account-suspended' | null> {
  /**
   * 🔴 W199 · **An account suspension is a third kind of hold, and it is asked first.**
   *
   * W128 step 2 stops a scope twice over, and the two records say different things. The
   * `account-changed` halt is the ordinary record of what happened and it expires like
   * any transient record; the **suspension** is the statement that the scope must not be
   * served again until its own account is observed. The halt alone is not enough, and the
   * reason is the whole point: a transient halt comes back on its own after its ladder,
   * and coming back here means issuing the same request under the same wrong account —
   * a slow poll of another account's data.
   *
   * It is asked **before `scopeRetryDue`**, and that is deliberate rather than tidiness:
   * the question here is not "is the stop that was written still the current answer"
   * (`scopeRetryDue`'s, and it can legitimately say a scope is due again), it is "may
   * this scope touch the platform at all". A suspended scope with an expired backoff and
   * no `halted` record left — the halt was lost to a failed write, or cleared by a later
   * run's stop — must still be held, and `scopeRetryDue` would answer "due" for it.
   *
   * 🔴 The three answers of `accountSuspensionHolds` are not two, and the third fails
   *    **closed**: a `suspended` value this build cannot read holds the scope and issues
   *    nothing, because the one thing we do know is that a record exists, and fetching
   *    under an account we cannot vouch for is what this mechanism exists to prevent.
   *    That is the opposite choice from the unreadable-*halt* line inside
   *    `scopeRetryDue` (asking again there costs a question and can recover); here
   *    asking again means sending a request, which cannot be taken back.
   */
  const raw = store ? await store.load(stateKey(platform, scope)) : null;
  if (accountSuspensionHolds(raw) !== 'absent') return 'account-suspended';
  // 🔴 `scopeRetryDue` is *the* shared authority: it decides for the resolver
  //    path (asking the page) and here (running the engine). One answer to "is
  //    this scope due", exactly like the W59 note about `haltExpiredBecause`.
  if (await scopeRetryDue(store, platform, scope, now)) return null;
  const halted = raw && typeof raw === 'object' && (raw as { halted?: unknown }).halted
    ? (raw as { halted: { reason: string } }).halted
    : null;
  return halted && haltClassOf(halted.reason as HaltReason) === 'transient'
    ? 'waiting-retry'
    : 'halted';
}

/**
 * 🔴 W76b · **Would this scope's next run issue no request at all?**
 *
 * The sibling of `tickHoldReason`, one step further out. A hold is "the run would
 * stop by name before fetching"; this is "the run would *finish* before fetching" —
 * the run happens, the engine writes what it learned, and not one request goes out.
 * Such a run still consumes the tick unless the walk can tell in advance, and the
 * platforms behind it lose the wake for nothing. Two of the engine's three finishes
 * of that shape are decidable here, **from this scope's stored header alone**, with
 * no debt-store open and no network:
 *
 *  · `daily-cap` — the body quota for today is spent. The engine reaches
 *    `finish('daily-cap')` before the first fetch (`engine.ts:1911`), and both
 *    facts it decides on are on the header: `detailToday` (the stored day, count
 *    and drawn cap) and the plan's `maxPerDay`, which is `pace.detail.maxPerDay`
 *    — the same pace the run would be given, read from the same override.
 *    🔴 The stored cap may only be used when `detailToday.day` is **today**:
 *    on a new day the cap has not been drawn yet, and a run would draw it and
 *    fetch. And the check is `>=`, on the same `min(cap ?? maxPerDay, maxPerDay)`
 *    the engine computes — one arithmetic, two readers, or the skip would fire on
 *    a scope the engine would have fetched for, which is a starvation, not a
 *    saving.
 *  · `hourly-share` / `limited-today` — the same question (`historyHold`), with the
 *    hour's share of the cap or the day's rate limits as the answer.
 *  · `state-unreadable` — what sits at this scope's key is not a record this build
 *    can read, which is `openLedger`'s refusal with the same words, asked through
 *    the **same function** (`unreadableStateRefusal`, W47's one decision): the run
 *    would fetch nothing and would persist no halt, so `scopeRetryDue` keeps
 *    saying "ask" and this scope would spend a slot on every visit, for as long as
 *    the unreadable record sits there.
 *
 * 🔴 **The two no-request finishes this deliberately does not catch, and why.**
 *
 *  · `queue-empty`: the header's `pendingCount` is *not* the authority for "nothing
 *    is owed" — `types.ts:1449-1452` says so in as many words, and `stateFrom`
 *    re-derives the queue from the debt store on every open. A header that is one
 *    persist behind the store is an ordinary state (the debt store is written
 *    first, `ledger.ts:107-111`), so leading with `pendingCount === 0` would let
 *    it report "nothing owed" about a scope with real debts — and because the walk
 *    is the only thing that would ever write a fresher header, that skip could not
 *    end. Knowing it means opening the debt store, which is what starting the run
 *    does. So it is left: that scope spends its slot, and `schedule` says nothing
 *    about it because nothing distinguishes it from an ordinary run that cleared
 *    its per-tick budget of debts.
 *  · The `ledger-mismatch` half of `openLedger`'s refusal: decided from the debt
 *    set (`openHeaderLedger` reads it before judging), so it is not a header fact
 *    either. Left for the same reason.
 *
 * Returns the `TickSkipReason` for an idle turn, or `null` when the run is due and
 * may consume its tick.
 */
async function tickIdleReason(
  store: ReturnType<typeof browserLocalStore>,
  platform: string,
  scope: string,
  now: number,
): Promise<HistoryHold | 'state-unreadable' | null> {
  if (!store) return null;
  const plan = backfillPlanFor(platform);
  // A plan with no body route never reaches the cap check: it either finishes
  // `queue-empty` (nothing owed — not this helper's business) or halts
  // `detail-unsupported`, which is a record a user needs to see. Skipping it as
  // `daily-cap` would suppress that halt for good, so the plan must be one that
  // can fetch bodies at all.
  if (!plan || !canBackfillDetail(plan)) return null;
  const raw = await store.load(stateKey(platform, scope));
  // 🔴 Before `isHeader`: a record that is not a header at all is exactly the
  //    refusal `openLedger` would raise, and it must be reported rather than fall
  //    through to "not a header, therefore no cap".
  if (unreadableStateRefusal(raw, platform, scope) !== null) return 'state-unreadable';
  if (!isHeader(raw)) return null;
  const today = await readDaily(store, platform, dayKeyOf(now));
  if (historyHold(platform, today, null, now)) return 'limited-today';
  const maxPerDay = (backfillPaceOverride?.pace ?? DEFAULT_PACE).detail.maxPerDay;
  if (maxPerDay === null) return null;
  // The list must be finished, or the run would still issue list requests first
  // (`engine.ts:1504-1510`): a capped scope that has pages left to read is not idle.
  if (!raw.enumCursor.complete && raw.enumCursor.truncated === undefined) return null;
  // ChatGPT auxiliary pages do not spend body quota. When no ordinary debt is
  // left (or every remaining debt is already parked as empty), let their own
  // cursors advance before treating the scope as idle. Ordinary pending bodies
  // still make a capped scope skippable so another platform can use this wake.
  if (platform === 'chatgpt') {
    const workspaceScoped = isChatGptScope(scope) && !isUnresolvedChatGptScope(scope)
      && !isDefaultChatGptScope(scope);
    const enumeration = raw.chatgptEnumeration;
    const hasAuxiliaryPage = enumeration === undefined
      || enumeration.archived?.complete !== true
      || (workspaceScoped && (enumeration.projects?.discoveryComplete !== true
        || (enumeration.projects?.entries ?? []).some((entry) => !entry.complete)));
    const parkedCount = raw.parkedEmpty?.length ?? 0;
    const noRunnableDebt = raw.pendingCount === 0
      || (raw.pendingCount > 0 && parkedCount >= raw.pendingCount);
    if (hasAuxiliaryPage && noRunnableDebt) return null;
  }
  return historyHold(platform, today, Math.min(today.cap ?? maxPerDay, maxPerDay), now);
}

/**
 * 🔴 C33 · The registration entry point for **explicit informed consent**: the
 * user pressed "start backfilling this platform" in the popup.
 *
 * Its relationship to kickBackfill: **this is one more registration entry point,
 * not a relaxation of any existing decision.** Nothing in kickBackfill /
 * rememberTab / the alarm's `targets.length` test moved a character — what
 * happens here is exactly the rememberTarget line inside kickBackfill, with the
 * target's source changed from "a real capture" to "the user pressing this".
 * Neither source is invented by us.
 *
 * 🔴 What about scope (the account identifier), for a platform whose requests
 * carry one: **this is where W31c asks the page.**
 *  · Before W31c this function recorded `'default'` for every platform, and the
 *    comment here said the channel "brings back the origin only, no account
 *    information at all". For a scoped platform that was fatal: 'default' is not
 *    an organization, engine.ts refuses it by name before any request, and the
 *    start button therefore halted `org-unresolved` forever. The page **is**
 *    asked now, through `scopeResolverFor` — one question over the same tab
 *    channel, whose answer is the resolver's decision (an organization, or a
 *    named halt), not a guess (lib/backfill/claude-org.ts).
 *  · For a platform with no resolver the old sentence still holds exactly: the
 *    channel brings back the origin only, and 'default' is recorded. That word is
 *    not an invention of this function — it is this repository's existing spelling
 *    for "the account cannot be told" (`backfillTargetFor`'s
 *    `identity.value || 'default'`, lib/popup-view.ts's emptyStateFor,
 *    lib/contract.ts's IdentityLevel 'default').
 *  · A **failed** resolution still registers the target, carrying
 *    `UNRESOLVED_SCOPE`, and writes the named halt down
 *    (`recordBackfillHalt`) so the popup can say which of the four facts it is.
 *    Registering rather than staying silent is what gives the alarm something to
 *    retry a transient failure through: once a target exists this popup's button
 *    is hidden (`canStartBackfillHere`), so nothing else would ever ask again.
 *    The engine then refuses to tick it by name, before any request, so a row
 *    with no organization still fetches nothing.
 *  · The cost (written down honestly, and unchanged from C33): a scoped target
 *    that first registered as unresolved and is later resolved is replaced by one
 *    carrying the real organization (`rememberScopedTarget` in the alarm's path).
 *    The unresolved row is dropped, and that scope's local ledger header
 *    (`cs_backfill_v2:<platform>:<scope>` — halt, cursor, failures) is removed
 *    with it: a run already opened that header before any request, and the
 *    popup walks every header, so leaving it would show an abandoned halt
 *    next to the organization's empty ledger. Nothing is sent to the host
 *    archive under that string (the archive is append-only and is not
 *    touched). A later real capture registers the organization's own target
 *    anyway. The same replacement drops a leftover conversation title: that
 *    string is not an organization, and leaving it would have the alarm wake
 *    for a scope that names no account.
 */
export async function registerBackfillTargetHere(): Promise<
  | { ok: true; target: { platform: string; origin: string; scope: string } }
  | {
    ok: false;
    reason: 'no-store' | 'no-live-transport' | 'origin-not-a-platform'
      | 'org-ambiguous' | 'org-unresolved' | 'transport-error' | 'coordination-unavailable';
  }
> {
  const store = browserLocalStore();
  if (!store) return { ok: false, reason: 'no-store' };
  await ensureChatGptWorkspaceScopesMigrated(store);
  const live = await liveTransport();
  if (!live.wired) return { ok: false, reason: 'no-live-transport' };
  if (!live.target) return { ok: false, reason: 'origin-not-a-platform' };
  const { platform, origin } = live.target;
  if (await siteStop(store, platform, tickNow())) return { ok: false, reason: 'transport-error' };
  let scope = platform === 'chatgpt' ? chatGptUnresolvedScope('workspace-unresolved') : UNRESOLVED_SCOPE;
  if (platform === 'chatgpt') {
    const tabs = tabsApi();
    const pageHttp = live.tabId === null || !tabs ? undefined : tabHttpPort(live.tabId, tabs.sendMessage, undefined, store);
    let resolved: import('../lib/backfill/chatgpt-workspace').ChatGptWorkspaceResolution | undefined;
    try { resolved = await pageHttp?.chatgptWorkspace?.(); } catch { /* unresolved is recorded below */ }
    if (!resolved?.ok || resolved.observed !== true) {
      const reason = resolved?.reason === 'workspace-ambiguous' ? 'org-ambiguous' : 'org-unresolved';
      scope = reason === 'org-ambiguous' ? chatGptUnresolvedScope('workspace-ambiguous') : chatGptUnresolvedScope('workspace-unresolved');
      await recordBackfillHalt(store, {
        platform, scope, reason,
        detail: reason === 'org-ambiguous'
          ? 'ChatGPT workspace identity was ambiguous on the active page; no list request was issued'
          : 'ChatGPT workspace identity was not observed on the active page; no list request was issued',
      });
      await rememberScopedTarget(store, { platform, origin, scope, at: Date.now() });
      return { ok: false, reason };
    }
    scope = fingerprintedChatGptScope(resolved.identity.value);
  }
  const resolver = scopeResolverFor(platform);
  if (resolver) {
    const lease = await acquireBackfillLease(platform);
    if (lease === null) return { ok: false, reason: 'coordination-unavailable' };
    try {
      const asked = await askSite(store, platform, tickNow,
        () => lease.request('enumerate', () => resolver(live.tabId, origin)), organizationVerdict);
      if (asked === null) return { ok: false, reason: 'transport-error' };
      const resolved = asked.resolved;
      if (!resolved.ok && resolved.rateLimitStatus !== undefined) {
        await reportClaudeOrganizationRateLimit(lease, resolved.rateLimitStatus, resolved.retryAfter);
      }
      if (resolved.ok) {
        scope = resolved.org;
      } else {
        await recordBackfillHalt(store, {
          platform, scope, reason: resolved.halt, detail: resolved.detail,
        });
        await rememberScopedTarget(store, { platform, origin, scope, at: Date.now() });
        return { ok: false, reason: resolved.halt };
      }
    } finally {
      await lease.release();
    }
  }
  const target = { platform, origin, scope };
  await rememberScopedTarget(store, { ...target, at: Date.now() });
  return { ok: true, target };
}

/** Wait for the fire-and-forget tick to finish. The backfill leg must never slow the write-down path, so this is the only way to wait. */
export function backfillTickSettled(): Promise<unknown> {
  return pendingTick;
}

/** Derive a backfill target from one real capture. Returns null when it cannot be derived (no guessing). */
export function backfillTargetFor(
  captured: CapturedFetch,
  chatgptWorkspaceFingerprint?: string,
): { platform: string; origin: string; scope: string } | null {
  const row = findPlatformForUrl(captured.url)
    ?? (captured.pageUrl ? findPlatformForUrl(captured.pageUrl) : null);
  if (!row) return null;
  let origin: string | null = null;
  for (const candidate of [captured.pageUrl, captured.url]) {
    if (!candidate) continue;
    try {
      const o = new URL(candidate).origin;
      if (row.origins.includes(o)) { origin = o; break; }
    } catch { /* not a valid URL ⇒ try the next candidate */ }
  }
  if (!origin) return null;
  if (row.id === 'chatgpt') {
    // A workspace key is already an HMAC scope; this pure helper never accepts or
    // returns the page-visible raw header value.
    const safeScope = isChatGptFingerprint(chatgptWorkspaceFingerprint)
      ? fingerprintedChatGptScope(chatgptWorkspaceFingerprint) : chatGptUnresolvedScope('workspace-unresolved');
    return { platform: row.id, origin, scope: safeScope };
  }
  /**
   * 🔴 W31 · **A plan whose paths carry the scope takes it from the page's own
   * request, and only from there.**
   *
   * claude.ai addresses every conversation by organization, and the value is not in
   * the page URL — but it *is* in the URL of the request that produced this
   * capture, because every request the page makes carries it. So for such a plan the
   * scope is read out of that URL (`orgFromRequestUrl`) and **the identity
   * heuristic is not consulted at all**: this is the "the page's own requests win"
   * source of lib/backfill/claude-org.ts, and it is evidence about this page rather
   * than a guess about an account.
   *
   * 🔴 Returning **null** when the URL carries no organization is the point: no
   *    target is registered, so no tick runs, so no list request is sent and no
   *    `'default'` sentinel ever reaches a path. Registering the target with
   *    'default' would be worse than doing nothing — see the engine's refusal of
   *    that word for a scoped plan.
   */
  if (backfillPlanFor(row.id)?.scopeInPath) {
    const scope = orgFromRequestUrl(captured.url);
    // 🔴 W49 · orgFromRequestUrl already refuses a segment that is not an
    //    organization id (a conversation title, the unresolved sentinel). A
    //    null here is "no target", not a title written as if it were one.
    return scope === null ? null : { platform: row.id, origin, scope };
  }
  // The archive-scope key follows ADR-002's account axis; an untellable account
  // is 'default' (consistent with the write-down path).
  const identity = extractIdentity(captured.text, extractSessionId(captured.url, captured.text, captured.pageUrl));
  return { platform: row.id, origin, scope: identity.value || 'default' };
}

/**
 * After the live leg stores one item it kicks the backfill leg. Best-effort
 * throughout: any exception only reaches the log and never affects the write-down
 * of the user's current conversation.
 */
export async function kickBackfill(
  captured: CapturedFetch,
  senderTabId?: number,
): Promise<TickResult | null> {
  const store = browserLocalStore();
  await ensureChatGptWorkspaceScopesMigrated(store);
  let target = backfillTargetFor(captured);
  if (!target) return null;
  let http = await resolveHttpPort(target.origin, senderTabId);
  // The explicit transport override is an in-process test seam, not a browser
  // page. Keep its synthetic account fixtures on their historical isolated key;
  // the shipped tab port below must provide page-observed workspace evidence.
  if (target.platform === 'chatgpt' && backfillTransport && !http?.chatgptWorkspace) {
    const identity = extractIdentity(captured.text, extractSessionId(captured.url, captured.text, captured.pageUrl));
    target = { ...target, scope: identity.value || 'default' };
  }
  if (target.platform === 'chatgpt' && (http?.chatgptWorkspace || !backfillTransport)) {
    let workspace: string | undefined;
    try {
      const observed = await http?.chatgptWorkspace?.();
      if (observed?.ok) workspace = observed.workspace;
      else if (observed?.reason === 'workspace-ambiguous') {
        target = { ...target, scope: chatGptUnresolvedScope('workspace-ambiguous') };
      }
    } catch {
      // The workspace refusal below records that this page supplied no usable evidence.
    }
    if (workspace) {
      target = { ...target, scope: chatGptWorkspaceScope(workspace) ?? target.scope };
    }
  }
  // Useful when the alarm wakes: record this target the user really did use, so
  // there is nothing to guess later. A failed write still lets this tick run —
  // the registry only affects the alarm's path.
  try {
    await rememberScopedTarget(store, { ...target, at: Date.now() });
  } catch (err) {
    console.warn('[chat-stasher] backfill target registry write failed', (err as Error).message);
  }
  /**
   * 🔴 W199 · **The capture is a page-owned observation of the signed-in account, so it
   *    is applied to every scope of that platform before this tick runs.**
   *
   * It runs here rather than inside the engine for two reasons, and both are about
   * ordering: the engine only ever sees one scope, and this has to be able to suspend
   * *sibling* scopes; and it has to happen even when this tick is gated (switch off, no
   * host), because a scope suspended by a switch must not be left runnable just because
   * the wake that noticed it was not allowed to fetch.
   *
   * It is awaited, but it can never affect this capture's own write-down: every failure
   * inside it is caught and logged there, and a store that is missing makes it a no-op.
   * The fingerprint is computed by step 1's own function through `preparePayload`'s path
   * — the same value that goes on the bundle — so the observation and the archived
   * record cannot disagree about which account this capture came from.
   */
  await applyAccountObservationForCapture(store, target.platform, captured);
  const result = await coordinatedTick(target.platform, target.scope, http, async (coordinated, gentle) => tickBackfill({
    ...target,
    store,
    http: coordinated,
    // The archive exit = the backfill leg's own delivery function (**not through
    // the outbox**; see §10 and deliverBackfillItem).
    // 🔴 C20: **the return is mandatory**. This used to be
    //    `{ await handleCaptured(c); }` — the braces swallowed the HandledResult,
    //    so the engine heard no objection and cleared the debt even when nothing
    //    had been stored.
    sink: (c) => deliverBackfillItem(c),
    // W113 · The stored speed preset (ADR-032 §3), the host's machine-wide gentle claim
    // and this install's own rest-of-day brake (W296), then the test seam over all of them.
    ...(await presetTickOptions(store, target.platform, gentle)),
    ...(backfillPaceOverride ?? {}),
  }));
  /**
   * 🔴 W199 · **The run's own discovery, after the live leg's.** The capture already told
   *    the registry which account is signed in; this adds the case the live leg cannot
   *    see — a run whose *responses* proved the account changed, which is how a switch
   *    that produced no capture at all is still noticed (a run against a stored scope,
   *    waking on the alarm, with the user having switched in between).
   */
  await applyRunAccountObservation(store, target, result.report);
  lastTick = result;
  return result;
}

/**
 * 🔴 The alarm's kick. It goes through the **same tickBackfill** as kickBackfill,
 * with identical gate ordering.
 * Its only difference from the live leg: the target is read from the registry in
 * storage rather than taken from a message that just arrived.
 * One alarm clears at most DEFAULT_TICK_DETAILS debts (currently 2); once it runs, it stops.
 *
 * 🔴 W16 · **This function is also where the next tick is armed**, at the very
 *    end, with a fresh draw from `[1, 2]` minutes. The alarm that woke us was a
 *    one-shot and the browser has already removed it, so the line below is the
 *    only thing standing between "the leg is running" and "the leg has silently
 *    stopped" — which is why it runs on *every* exit path, including the ones
 *    that did no work at all, and why it is in a `finally`-style position after
 *    the tick rather than inside the tick's own logic.
 *
 * 🔴 W90 · **The re-arm is a queued switch sync, not a bare `alarms.create`.**
 *    It used to arm the one-shot directly, which made it the one alarm writer
 *    that never read the switch: turning the backfill off while a tick was in
 *    flight let the switch's sync clear both alarms and then the tick's `finally`
 *    re-created `cs-backfill-tick`, so every later `disabled` tick re-armed again
 *    and "off" never stuck. It now enters `alarmSyncQueue` like every other
 *    switch-driven sync and reads the stored switch when it runs, so
 *    off ⇒ nothing is armed and on ⇒ the same jittered one-shot as before.
 */
export async function runAlarmTick(): Promise<TickResult> {
  try {
    return await runAlarmTickBody();
  } finally {
    await rearmBackfillTick();
  }
}

/**
 * Arm the next jittered tick **only if the switch is still on when this runs**.
 *
 * Best-effort: the safety alarm is the guarantee, this is the fast path, and a
 * failure here must never turn a tick that did its work into a thrown error.
 *
 * 🔴 W90 · It goes through `alarmSyncQueue` (via
 *    `rearmBackfillTickThroughQueue`) rather than calling `armBackfillTick`
 *    itself, and reads the stored switch at the moment it runs. That is what puts
 *    the re-arm behind every switch change already queued ahead of it — so an off
 *    committed during the tick is the last decision, not an overwritten one.
 */
async function rearmBackfillTick(): Promise<void> {
  if (!alarmsApi()) return;
  try {
    await rearmBackfillTickThroughQueue();
  } catch (err) {
    console.warn('[chat-stasher] backfill alarm re-arm failed', (err as Error).message);
  }
}

/**
 * 🔴 W90 · Put one re-arm on the same serial chain every switch-driven alarm sync
 * uses, so it is ordered with them and the last decision wins.
 *
 * This is the tick's re-arm and it keeps W16's shape: switch **on** ⇒
 * `armBackfillTick` draws a fresh `[1, 2]`-minute one-shot exactly as it did
 * before; switch **off** ⇒ both alarms are cleared (they already are, by the
 * switch's own sync, so this is a no-op) and none is created. Reading the switch
 * here, when the queued work runs, is the whole fix: the previous bare
 * `alarms.create` never read it and so outlived an off committed mid-tick.
 */
function rearmBackfillTickThroughQueue(): Promise<void> {
  const run = alarmSyncQueue.then(
    () => runBackfillTickRearm(),
    () => runBackfillTickRearm(),
  );
  alarmSyncQueue = run.catch(() => undefined);
  return run;
}

async function runBackfillTickRearm(): Promise<void> {
  const alarms = alarmsApi();
  if (!alarms) return;
  if (!(await isBackfillEnabled(browserLocalStore()))) {
    await syncBackfillAlarm(alarms, false, backfillRandom());
    return;
  }
  await armBackfillTick(alarms, backfillRandom());
}

/**
 * 🔴 W31c · **The scope one alarm tick should run under, asking the page when the
 * registered one is not an organization.**
 *
 * The case this exists for is the target a failed registration left behind (see
 * `registerBackfillTargetHere`): it carries `UNRESOLVED_SCOPE`, so the engine would
 * refuse it by name forever. Asking again here is the **only** retry a transient
 * resolution failure gets — once any target exists, the popup's start button is
 * hidden — and it is also how a permanent one clears without a new capture: the
 * resolver's first source is the page's own requests, so the moment the page shows
 * an organization the next tick picks it up.
 *
 * 🔴 `scopeRetryDue` is asked **before** the question, so a tick that is inside a
 *    backoff (or that is standing on a permanent halt) spends nothing and simply
 *    falls through to the engine, which reports the halt that is already written.
 *
 * 🔴 When the question succeeds, the sentinel row is **replaced**, not joined: a
 *    target whose scope names no account is not a target, and leaving it in the
 *    registry would have the alarm wake for it every tick (`rememberScopedTarget`).
 *    The same replacement applies to a leftover conversation title: that string
 *    is not an organization. Collapsing it must not insert `'default'` in front
 *    of a live organization — the alarm `break`s on the sentinel halt and the
 *    org would starve. If an organization row already exists, this tick runs
 *    under that organization. The dropped row's local ledger header is removed
 *    with it; the host archive is not touched.
 */
/**
 * 🔴 W76b · **What a scope resolution proves about the one request it may spend.**
 *
 * The question is put to the platform's page over the tab channel
 * (`claudeScopeFromTab`), and the page-side resolver (`resolveClaudeOrgOnPage`)
 * calls `fetchOrganizations` — `GET /api/organizations` — **exactly when the page's
 * own requests and the cookie name nothing**. So the answer's shape says which of
 * three facts happened:
 *
 *  · `none`     — nothing was issued on this target's behalf. That is the answer
 *                 from the page or the cookie, the question that was never put
 *                 because nothing needed asking, and — W76c — the question that
 *                 reached no page to be put to (`ScopeAnswer.reachedPage`). The
 *                 walk is free to carry on in all three.
 *  · `proven`   — a request to the platform itself went out. `source: 'endpoint'`
 *                 is the endpoint's answer; `org-ambiguous` and `org-unresolved`
 *                 are read off the endpoint's **body** (the page-side resolver
 *                 asks the endpoint whenever the free sources answer nothing, so it
 *                 can never report the `not-asked` refusal), so both of those are
 *                 also proof that a body came back.
 *  · `possible` — a `transport-error` whose question *did* reach a page: the page
 *                 may have made the request and had it fail (a 5xx on the endpoint,
 *                 the review's own scenario), or the channel may have died between
 *                 the ping that found the page and the message handed to it. Either
 *                 way a request may have gone out, and the walk stops there.
 *                 🔴 W76c · **The ambiguity is resolved at the source, not by a
 *                 later guess.** W76b read this value for both the page-that-failed
 *                 and the channel-that-never-found-a-page, and then separated them
 *                 by asking the port check a moment later. That inference is wrong
 *                 when the page dies in between, and it is unnecessary: the resolver
 *                 already knew which one it was (`ScopeAnswer.reachedPage`), so
 *                 "never found a page" is now `none` — nothing was issued — and the
 *                 walk spends the tick on every `possible` it is given.
 */
type ScopeRequest = 'none' | 'proven' | 'possible';

function scopeRequestSpend(answer: ScopeAnswer): ScopeRequest {
  const { resolved, reachedPage } = answer;
  if (resolved.ok) return resolved.source === 'endpoint' ? 'proven' : 'none';
  if (resolved.halt !== 'transport-error') return 'proven';
  return reachedPage ? 'possible' : 'none';
}

/** What an organization answer says about the site; null = nothing was asked of it. */
function organizationVerdict(answer: ScopeAnswer): SiteVerdict | null {
  const { resolved } = answer;
  if (!resolved.ok && resolved.rateLimitStatus === 429) return { kind: 'rate', retryAfter: resolved.retryAfter };
  if (!resolved.ok && resolved.rateLimitStatus === 403) return { kind: 'failure' };
  const spent = scopeRequestSpend(answer);
  if (spent === 'none') return null;
  return spent === 'possible' ? { kind: 'failure' } : { kind: 'ok' };
}

async function resolveScopeForTick(
  store: ReturnType<typeof browserLocalStore>,
  target: { platform: string; origin: string; scope: string },
  acquireScopeRequest: () => Promise<BackfillLease | null>,
): Promise<{
  scope: string;
  request: ScopeRequest;
  source?: 'observed' | 'cookie' | 'organizations-endpoint';
  coordinationBlocked?: boolean;
}> {
  if (!backfillPlanFor(target.platform)?.scopeInPath) {
    return { scope: target.scope, request: 'none' };
  }
  // 🔴 W49 · Only an organization id is "already resolved". `'default'` is the
  //    sentinel, and a conversation title is the same kind of fact: it names no
  //    account. Treating either as an organization would substitute it into
  //    `/api/organizations/<scope>/…`.
  if (isClaudeOrgId(target.scope)) {
    const prior = store ? await store.load(stateKey(target.platform, target.scope)) : null;
    if (!isHeader(prior) || prior.halted?.reason !== 'scope-mismatch') {
      return { scope: target.scope, request: 'none' };
    }
    // The page refused this stored scope because its active organization changed.
    // Re-enter the existing sentinel resolver so the next tick asks the page and
    // replaces the stale target with the page's answer.
    await forgetTarget(store, target.platform, target.scope);
    target = { ...target, scope: UNRESOLVED_SCOPE };
  }
  // 🔴 W49b · Collapse through the one-write path. If a live organization is
  //    already registered, that path drops the title (and its ledger) *without*
  //    inserting `'default'`, and this tick runs under the organization rather
  //    than halting on the sentinel and `break`ing. A stale snapshot of a title
  //    the live leg already replaced is the same fact: re-inserting `'default'`
  //    in front of the org the capture just registered is the race this stops.
  const next = await rememberScopedTarget(store, {
    platform: target.platform, origin: target.origin, scope: UNRESOLVED_SCOPE, at: Date.now(),
  });
  const existingOrg = next.find(
    (t) => t.platform === target.platform && isClaudeOrgId(t.scope),
  );
  if (existingOrg) return { scope: existingOrg.scope, request: 'none' };
  const resolver = scopeResolverFor(target.platform);
  if (!resolver) return { scope: UNRESOLVED_SCOPE, request: 'none' };
  if (!(await scopeRetryDue(store, target.platform, UNRESOLVED_SCOPE, Date.now()))) {
    return { scope: UNRESOLVED_SCOPE, request: 'none' };
  }
  /**
   * 🔴 W59b · **The attempt is spent before the question is asked, and a stamp that
   *    cannot be written means the question is not asked.**
   *
   * Everything above decides *whether* to ask; this is the one line that bounds how
   * often. The refusal below is written by `recordBackfillHalt` **after** the resolver
   * has run, so if that write throws, storage keeps the older record, `scopeRetryDue`
   * reads it as due again, and the resolver asks the platform again — every tick, for
   * as long as the writes keep failing. That is the `GET /api/organizations` per tick
   * R59 measured on this path, and the fix has to be ordered before the request because
   * nothing after it can undo the request having gone out.
   *
   * `markScopeRetried` returns false when it could not write, and the answer is to fail
   * closed: returning the sentinel here issues nothing, and the leg is no worse off —
   * the engine still stops this scope by name, and the popup still says why.
   */
  const lease = await acquireScopeRequest();
  if (lease === null) {
    return { scope: UNRESOLVED_SCOPE, request: 'none', coordinationBlocked: true };
  }
  if (!(await markScopeRetried(store, {
    platform: target.platform, scope: UNRESOLVED_SCOPE,
  }))) {
    await lease.release();
    return { scope: UNRESOLVED_SCOPE, request: 'none' };
  }
  let answer: ScopeAnswer;
  let rateLimitShared = true;
  try {
    const asked = await askSite(store, target.platform, tickNow,
      () => lease.request('enumerate', () => resolver(null, target.origin)), organizationVerdict);
    if (asked === null) return { scope: UNRESOLVED_SCOPE, request: 'none' };
    answer = asked;
    const resolved = answer.resolved;
    if (!resolved.ok && resolved.rateLimitStatus !== undefined) {
      rateLimitShared = await reportClaudeOrganizationRateLimit(lease, resolved.rateLimitStatus, resolved.retryAfter);
    }
  } finally {
    await lease.release();
  }
  const resolved = answer.resolved;
  if (!resolved.ok) {
    await recordBackfillHalt(store, {
      platform: target.platform, scope: UNRESOLVED_SCOPE, reason: resolved.halt, detail: resolved.detail,
    });
    if (!rateLimitShared) {
      return { scope: UNRESOLVED_SCOPE, request: scopeRequestSpend(answer), coordinationBlocked: true };
    }
    // The engine now finds the halt record and stops by name, issuing nothing.
    return { scope: UNRESOLVED_SCOPE, request: scopeRequestSpend(answer) };
  }
  await rememberScopedTarget(store, {
    platform: target.platform, origin: target.origin, scope: resolved.org, at: Date.now(),
  });
  const source = resolved.source === 'page'
    ? 'observed'
    : resolved.source === 'cookie' ? 'cookie' : 'organizations-endpoint';
  return { scope: resolved.org, request: scopeRequestSpend(answer), source };
}

/**
 * Dots use ChatGPT's own wakes (and wakes that asked no site), so one wake still
 * asks only one site. Only when history has nothing to run for ChatGPT (no
 * target, or every ledger held) and other sites keep the wakes busy do Dots take
 * one, this often.
 */
const DOT_TURN_MS = 10 * 60_000;
const DOT_TURN_KEY = 'cs_dot_turn_v1';
/**
 * A wake taken for Dots that only read topics, tasks or files does not count as
 * the Dots' turn, so messages keep theirs; such wakes are taken this seldom.
 */
const DOT_ASSET_TURN_MS = 60 * 60_000;
const DOT_ASSET_TURN_KEY = 'cs_dot_asset_turn_v1';

/** Whether this wake is the Dots' own, and they used it. */
async function takeDotTurn(
  store: ReturnType<typeof browserLocalStore>,
  targets: readonly { platform: string; scope: string }[],
): Promise<boolean> {
  if (!store) return false;
  for (const { platform, scope } of targets) {
    if (platform === 'chatgpt' && await tickHoldReason(store, platform, scope, tickNow()) === null
      && await tickIdleReason(store, platform, scope, tickNow()) === null) return false;
  }
  const last = (await store.load(DOT_TURN_KEY) as { at?: unknown } | null | undefined)?.at;
  if (typeof last !== 'number') {
    await store.save(DOT_TURN_KEY, { at: tickNow() });
    return false;
  }
  if (tickNow() - last < DOT_TURN_MS) return false;
  const assetsAt = (await store.load(DOT_ASSET_TURN_KEY) as { at?: unknown } | null | undefined)?.at;
  return runDotTick(store, typeof assetsAt !== 'number' || tickNow() - assetsAt >= DOT_ASSET_TURN_MS);
}

/**
 * The Dot job for one alarm wake. It runs when history backfill is switched on,
 * the archive is reachable and a ChatGPT tab is open, whatever state the history
 * ledgers are in. Answers whether it sent a request.
 */
async function runDotTick(store: ReturnType<typeof browserLocalStore>, assets = true): Promise<boolean> {
  let requested = false;
  /** Messages or transcripts were asked for, not only topics, tasks and files. */
  let primary = false;
  try {
    if (!store || !(await isBackfillEnabled(store)) || await isBackfillHostPaused(store)
      || await productionOutboxNearFull()) return false;
    if (await siteStop(store, 'chatgpt', tickNow())) return false;
    for (const origin of PLATFORMS.find((row) => row.id === 'chatgpt')?.origins ?? []) {
      const tabs = tabsApi();
      const live = backfillTransport || !tabs ? null : await peekLiveTab(store, origin, (id) =>
        tabs.sendMessage(id, { type: BACKFILL_PING_MESSAGE }));
      const http = backfillTransport ?? (live && tabs ? tabHttpPort(live.tabId, tabs.sendMessage, undefined, store) : undefined);
      if (!http?.chatgptAccountIdentity) continue;
      const identity = await http.chatgptAccountIdentity().catch(() => null);
      if (identity) await noteChatGptAccount(store, identity, origin, tickNow());
      const run = async (port: HttpPort | undefined, gentle: boolean): Promise<TickResult> => {
        if (!port) return { ran: false, reason: 'no-http-port', report: null };
        const counted: HttpPort = (url, init) => {
          requested = true;
          primary ||= !isDotAssetPath(new URL(url).pathname);
          return port(url, init);
        };
        if (port.dotFile) {
          counted.dotFile = (url) => {
            requested = true;
            return port.dotFile!(url);
          };
        }
        if (port.site) counted.site = port.site;
        await runDotJob({
          origin, store, identity, http: counted, assets,
          clock: backfillPaceOverride?.clock ?? systemClock,
          pace: (backfillPaceOverride?.pace ?? (await presetTickOptions(store, 'chatgpt', gentle)).pace ?? DEFAULT_PACE).detail,
          sink: (captured) => deliverBackfillItem(captured),
        });
        return { ran: true, reason: 'ran', report: null };
      };
      // Without an identity nothing is requested, so no lease is taken.
      if (identity === null) await run(http, false);
      else await coordinatedTick('chatgpt', fingerprintedChatGptScope(identity.value), http, run);
      break;
    }
    if (requested) await store.save(primary ? DOT_TURN_KEY : DOT_ASSET_TURN_KEY, { at: tickNow() });
  } catch (err) {
    console.warn('[chat-stasher] the Dot job did not complete', (err as Error).message);
  }
  return requested;
}

async function runAlarmTickBody(): Promise<TickResult> {
  const store = browserLocalStore();
  try {
    await ensureChatGptWorkspaceScopesMigrated(store);
  } catch {
    return { ran: false, reason: 'no-store', report: null };
  }

  // 🔴 W2 · Every alarm wake sends the outbox first (the first of task 5's two
  //    occasions). It is ordered before the backfill leg: what is sitting in the
  //    spool is the conversation the user was looking at at the time, whereas the
  //    backfill leg is filling in history — get the one in hand out first. The
  //    two legs do not affect each other.
  const drain = await drainSafely();
  markOutboxDrain(drain);
  await syncOutboxAlarmSafely();
  await refreshBadgeSafely();
  // 🔴 EXT-12c · The tick sends the outbox before any gate, so it can be the one
  //    that finally empties a backlog the helper was away for — the backfill alarm
  //    (1–2 min, jittered since W310) can beat the outbox alarm's next 5-minute
  //    period to it. This is wired **before** the gates below on purpose: the gate probe is
  //    a `tickBackfill` call, and with the switch on and a pause on record its
  //    resume `hello` clears the pause in this very tick (`resumeBackfill`) —
  //    after which the pause testimony is gone, while the outbox's own attempts
  //    ledger (what `drain.deliveredRetried` reads) survives the clearing, being
  //    written on the entries themselves.
  await noteConnectDelivery(store, drain);

  const targets = await loadTargets(store);

  // 🔴 W36/W36b · The storage layout moves **here**, before any gate decides
  //    whether this tick may fetch anything, and the sweep scans `storage.local`
  //    rather than the target registry. The migration used to be reachable only
  //    from a run that was about to make a request, so a scope whose ticks were
  //    all blocked (no tab open — the ordinary state of a laptop) never moved at
  //    all; and W36's version walked `loadTargets()`, so a pre-W18 record whose
  //    scope is not registered was visited by nothing even here. See
  //    migrateLegacyScopes.
  // 🔴 W47 · **The other half of the same preflight: a record this build cannot
  //    read is named here, before the gates, because the gates can stop the tick
  //    before anything ever opens the ledger.**
  //
  //    `openLedger`'s refusal is carried into the run's report, and the run only
  //    happens on a tick that got past every gate — switch on, host answering, a
  //    registered target and an open platform page. With the tabs closed, which is
  //    the ordinary state of a laptop, no tick ever reaches it: the trace says
  //    `no-http-port` and the unreadable record is named by nothing. That is
  //    exactly the state the W18 comment forbids reading as "no refusal happened",
  //    and it is why this is looked for in `storage.local` rather than in a run.
  //    See findUnreadableState for what it costs and what it deliberately does not
  //    write.
  //
  //    The two preflights can both find something and the trace has one field, so
  //    the migration's refusal wins and the probe is skipped (`??` short-circuits,
  //    which also makes a tick whose layout has not moved no more expensive than it
  //    was): the migration's refusal is a fact about a record **this build was asked
  //    to move**, while the probe's is about one it merely read.
  const migration = await migrateLegacyScopes(store);
  const preflightRefusal: LedgerRefusal | null =
    migration.refusal ?? await findUnreadableState(store);

  if (targets.length === 0) {
    await runDotTick(store);
    // No targets at all ⇒ the user has never been captured on a supported
    // platform. The gates are still run once, so that the popup's lastTickReason
    // can tell the truth.
    const blocked = await tickBlockReason({
      hasStore: store !== null,
      isEnabled: () => isBackfillEnabled(store),
      isHostPaused: () => isBackfillHostPaused(store),
      // 🔴 EXT-12 · The same near-full probe the engine and the popup use, so this
      //    last-tick record cannot disagree with either about why nothing ran.
      isOutboxNearFull: productionOutboxNearFull,
      // 🔴 C30: both of these are **facts**. This used to hardcode hasHttp to
      //    false and then fall back to 'no-http-port', so "the channel is
      //    perfectly connected, there simply are no targets" was reported as a
      //    broken port — and whoever diagnosed it went off chasing the port,
      //    which was never broken.
      hasHttp: false,
      hasTargets: false,
    });
    await import('../lib/backfill/keep-tab').then((module) => module.keepTabAlarmStep(store));
    lastTick = { ran: false, reason: blocked ?? 'no-targets', report: null };
    await recordAlarmTick(store, lastTick, 0, preflightRefusal, null);
    return lastTick;
  }

  let last: TickResult = { ran: false, reason: 'no-http-port', report: null };
  const schedule: TickSchedule = { served: null, skipped: [] };
  let claudeScopeSource: 'observed' | 'cookie' | 'organizations-endpoint' | undefined;
  /**
   * 🔴 W51 · The recovery sweep runs **at most once per tick**, and only when a
   *    registered target is about to concede `no-http-port`. A tick that already
   *    has a channel, or that was blocked at an earlier gate, leaves this `null`
   *    — that is "never swept", and it must stay distinguishable from a sweep
   *    that looked and found nothing.
   */
  let tabSweep: TabSweepReport | null = null;
  /**
   * 🔴 W76b · **The tick's one exit.**
   *
   * Two places end a tick — the pre-walk gate stop below, and the walk itself —
   * and both have to leave the same two records: the in-memory `lastTick` the
   * popup and `lastTickReason` read, and the persisted trace. Written twice they
   * would drift, and the drift would be silent in whichever copy was not updated,
   * so they are written here once.
   *
   * 🔴 The in-memory probe has to be kept honest on a tick that served nothing: it
   *    reads the module `lastTick`, so it must be told "this tick ran nothing"
   *    (`last`) rather than keep a stale module default. The per-platform truth is
   *    in `schedule.skipped`.
   */
  const conclude = async (): Promise<TickResult> => {
    await import('../lib/backfill/keep-tab').then((module) => module.keepTabAlarmStep(store));
    lastTick = last;
    await recordAlarmTick(store, last, targets.length, preflightRefusal, tabSweep, schedule, claudeScopeSource);
    return last;
  };
  /**
   * 🔴 W76 · **The tick-global gates, asked once, before the walk.**
   *
   * In the base revision the per-target call to `tickBackfill` was also what asked
   * `no-store` / `disabled` / `host-paused` / `already-running`. Those are settled
   * before the port is looked at, and a reason other than `no-http-port` stopped
   * the whole tick — so they were asked on every tick, because the walk's first
   * target was always run or gated. W76's fair rotation broke that: the "no tab"
   * decision moved to `resolveHttpPort`, and the gate probe went with it, so a tick
   * whose every target has a tab and is held never asked them at all — it ran no
   * resume hello, and was recorded as `no-runnable-target` while the switch was
   * off, the host was paused, or another run held the single-flight lock. The
   * rotation must not be able to hide a gate, so the probe is asked here,
   * unconditionally, before the walk: a gate stops the tick *and* its answer is
   * what the trace carries, and only a tick that gets `no-http-port` from it —
   * "with no port, nothing else would stop this kick" — walks the registry.
   *
   * `tickBackfill` with no http port is that probe, and it is the identical call
   * the base revision made (and the one W76 kept, lazily), so the authority for
   * "why will this kick not move" is not recopied here; it is the same function —
   * including the resume `hello` it runs while paused, which is the whole reason
   * the answer must come from it and not from a second reading of the switch.
   *
   * 🔴 The head target's identity is passed and never read: with no port the call
   *    can only answer `already-running` / `no-store` / `disabled` / `host-paused` /
   *    `no-http-port`, all of which are conclusions about the kick rather than
   *    about any one target. Its scope is the raw registry value at that point —
   *    deliberately *not* the resolved one, because resolving is per-target work
   *    and this probe must not spend a request (`resolveScopeForTick`). The
   *    registry is not empty here: the `no-targets` case returned above.
   */
  const head = targets[0]!;
  const gateProbe = await tickBackfill({
    platform: head.platform,
    origin: head.origin,
    scope: head.scope,
    store,
    http: undefined,
    sink: (c) => deliverBackfillItem(c),
    // W113 · Same preset as a real tick would use. This probe can only ever answer a gate reason — it has
    // no port, so the engine is never entered — but passing the preset keeps the two call sites identical,
    // and a future gate that did read the pace would then be reading the right one.
    // W296 · The host has not been asked yet at this point, so there is no `gentle` claim to fold in; the
    // day-slow brake is per platform and is read here like everywhere else.
    ...(await presetTickOptions(store, head.platform)),
    ...(backfillPaceOverride ?? {}),
  });

  if (gateProbe.reason !== 'no-http-port') {
    last = gateProbe;
    return await conclude();
  }

  if (await takeDotTurn(store, targets)) {
    last = { ran: true, reason: 'ran', report: null };
    return await conclude();
  }

  // 🔴 W76 · **The fair rotation.** The tick before this one served some target;
  //    this tick prefers the targets that have waited longest, so a platform that
  //    sits high in `cs_backfill_targets_v1` (it was captured most recently) can
  //    no longer take every tick for itself.
  //
  // 🔴 W86b · **"Waited longest", not "the row after the one I served".** W86's
  //    walk started at the row holding the served target's identity, plus one —
  //    correct about *which* target was served, and still a rule about where that
  //    row currently sits. `rememberTarget` prepends on every live capture, so a
  //    registry churning under the cursor can keep a runnable row out of the "row
  //    after the cursor" slot forever; forgetting the cursor's own row was worse
  //    still, because the walk then restarted at the head. `tickWalkOrder` reads
  //    the cursor's stamps instead and returns the targets least-recently-served
  //    first (never-seen identities join at the back; ties use registry order),
  //    which no reordering can influence. A `null` cursor — no saved schedule, an unreadable
  //    byte, either pre-W86b shape, or nothing pruned — is every target
  //    never-served, i.e. the registry in its own order, which examines every row
  //    and so can never skip a platform.
  const cursor = await loadTickCursor(store);
  const order = tickWalkOrder(targets, cursor);

  for (const idx of order) {
    // 🔴 `noUncheckedIndexedAccess`: `idx` is in `[0, n)` by construction (above),
    //    so a missing row means the registry shrank between the read above and this
    //    step. Skip it rather than throw: a registry that lost a row mid-walk is a
    //    reason to serve nothing, not a reason to lose the whole tick.
    const target = targets[idx];
    if (!target) continue;
    // A stopped platform costs no request, identity reads included, and no turn.
    if (await siteStop(store, target.platform, tickNow())) {
      schedule.skipped.push({ platform: target.platform, reason: 'waiting-retry' });
      continue;
    }
    const scopeResolution = await resolveScopeForTick(store, target, async () => {
      // Claude's organization fallback is a platform request too. Take the same
      // host lease and an enumeration permit before asking the page to issue it.
      return acquireBackfillLease(target.platform, target.scope);
    });
    if (scopeResolution.coordinationBlocked) {
      schedule.skipped.push({ platform: target.platform, reason: 'waiting-retry' });
      last = { ran: false, reason: 'host-paused', report: null };
      break;
    }
    const scope = scopeResolution.scope;
    claudeScopeSource = scopeResolution.source ?? claudeScopeSource;
    /**
     * 🔴 W76b · **Has this target's turn already put a request to the platform?**
     *
     * `resolveScopeForTick` runs first, and its last source asks the platform
     * itself (`GET /api/organizations`), so by the time the walk reaches the port
     * check and the hold check a request may already have gone out **for this
     * target**. Whatever those two checks then decide, that request is this tick's
     * work and the walk stops here — a wake that issued the organization request
     * for one platform *and* a list plus a detail for another would be two sites
     * fetching in one tick, which is the rule the whole walk exists to keep.
     *
     * 🔴 W76c · **A resolution that issued nothing is `none`, and everything else
     *    ends the walk — on every way out of this loop, not only on the two that
     *    were thought of first.** `ScopeRequest` is already the whole answer to
     *    "was anything issued": `none` says no, `proven` and `possible` both say
     *    something may have gone out. So the rule below reads that value and
     *    nothing else — no `pageAnswered` argument, no port check, no re-derivation
     *    of a fact the resolver already reported. W76b applied it at the port exit
     *    and the hold exit and missed the idle skip (`tickIdleReason`), so a proven
     *    organization GET followed by a `daily-cap` or `state-unreadable` skip
     *    handed the same wake to the platform behind. There is now exactly one
     *    `continue` in this loop that does not go through the guard, and it is the
     *    one above the resolution, where there is no request to spend yet.
     *
     * Charge this tick to the target the question was put to, and end the walk.
     *
     * `schedule.served` names it because it *was* served in the sense the rotation
     * cares about — its turn consumed the tick — and the cursor advances past it so
     * the next wake starts at the platform behind it. It is not the same fact as
     * "it ran", which is what `last.ran` and the tick's own `scope-asked` reason
     * say.
     *
     * Returns whether it ended the walk, so a caller reads as
     * `if (await endWalkIfAsked()) break;` — one line at each exit, and no way to
     * reach the `continue` without having asked.
     */
    const endWalkIfAsked = async (): Promise<boolean> => {
      if (scopeResolution.request === 'none') return false;
      await saveTickCursor(store, targets, target.platform, target.scope);
      schedule.served = target.platform;
      last = { ran: false, reason: 'scope-asked', report: null };
      return true;
    };
    // `async` since W113: the preset is read per tick, and a body-less arrow cannot await.
    const tickOne = async (http: Awaited<ReturnType<typeof resolveHttpPort>>): Promise<TickResult> =>
      coordinatedTick(target.platform, target.scope, http, async (coordinated, gentle) => tickBackfill({
        platform: target.platform,
        origin: target.origin,
        scope,
        store,
        http: coordinated,
        // 🔴 C20: the alarm's kick must return too (both heartbeats share one exit,
        //    and one of them reporting while the other does not is not acceptable).
        sink: (c) => deliverBackfillItem(c),
        // W113 · The alarm's path. Read once per tick, the same as the live leg's kick,
        // and folded the same way (preset → host gentle → W296 day-slow), then the seam.
        ...(await presetTickOptions(store, target.platform, gentle)),
        ...(backfillPaceOverride ?? {}),
      }));
    let http = await resolveHttpPort(target.origin);
    if (http === undefined) {
      // 🔴 W76 · A target with no live tab is a **skip**, not a run: it must not
      //    consume the tick, exactly as before. The recovery sweep below still
      //    runs at most once per tick so a closed-unregistered tab can get one
      //    more chance to fetch *this* tick (W51 semantics unchanged).
      //
      // 🔴 The tick-global gates are already answered — `gateProbe`, before the
      //    walk, got `no-http-port` or this tick would have stopped there. They
      //    are not re-asked here: a second call could only reach the same
      //    conclusion about the kick, and it would re-run the resume hello to do
      //    it (W76b).
      if (tabSweep === null) {
        // 🔴 W62 · **Record the migration + gate decision *before* the recovery
        //    sweep, so a no-tab tick is never held open by the sweep's liveness
        //    pings.** The trace that W36/W47's acceptance reads — that the storage
        //    layout moved and the tick was blocked at `no-http-port`, with no
        //    refusal — is knowable the moment `resolveHttpPort` concedes. W51's
        //    sweep then runs to give a closed-unregistered platform tab one more
        //    chance to fetch *this* tick; in the true no-tab case it can only ping
        //    tabs of another origin (there is no `tabs` permission to filter by),
        //    so it cannot change this result, yet each silent unknown tab can cost
        //    `BACKFILL_PING_TIMEOUT_MS` of stall. Writing the trace first means the
        //    migration is reported even while the sweep is still pinging, and the
        //    final write below replaces it with the run's own outcome and the
        //    sweep's counts when a recovery did happen (W47 / W51 semantics).
        //
        // 🔴 W62b · **And the provisional record says it is provisional.** This
        //    write happens before the sweep, so `null` here would be a claim that
        //    this tick never swept — a false statement about a tick that is about
        //    to sweep. It is not a harmless one either: this is the record that
        //    *stays* if the worker is reclaimed mid-sweep, if the sweep throws
        //    after `tabs.query` has already pruned or registered rows, or if the
        //    tick's final save fails. W51's three values are all *conclusions*,
        //    so the fourth fact — "no outcome yet" — is written as
        //    `SWEEP_NOT_CONCLUDED` and rendered as a tick still in flight rather
        //    than as a finished skip (`isSweepNotConcluded`, `lastTickNote`).
        //
        //    Cost, stated: one extra `storage.local` write per sweeping tick. It
        //    is the write W62 already added — W62b only changes *what* it says, it
        //    adds no third write — and it buys the property that no reader can
        //    mistake an interrupted tick for one that decided not to look.
        await recordAlarmTick(
          store, last, targets.length, preflightRefusal, SWEEP_NOT_CONCLUDED, schedule, claudeScopeSource,
        );
        tabSweep = await recoverUnregisteredTabs();
        // Retry this target only by aiming at a row the sweep just registered
        // of *this* origin. Walking pickLiveTab again would re-strike the
        // silent tab this tick already counted (and, if the recovered tab's
        // re-ping failed, spend both TAB_PING_MISSES_BEFORE_FORGET strikes in
        // one wake). Rows the sweep did not touch keep the miss they already
        // took; pickLiveTab's order and two-strike rule are unchanged.
        if (tabSweep.looked) {
          const recoveredId = tabSweep.recovered.find((row) => row.origin === target.origin)?.tabId;
          if (recoveredId !== undefined) {
            http = await resolveHttpPort(target.origin, recoveredId);
          }
        }
      }
      if (http === undefined) {
        await rememberCoordinationAvailability(false);
        schedule.skipped.push({ platform: target.platform, reason: 'no-http-port' });
        // The page this target would have run against is gone — but a `proven` or
        // `possible` resolution means a request did go out earlier in this wake, and
        // a `possible` one is only reachable when the resolver found a page to ask
        // (`ScopeAnswer.reachedPage`), so the page dying *after* that does not undo
        // the question. Either way, nothing else runs this tick.
        if (await endWalkIfAsked()) break;
        continue;
      }
    }
    // A ledger that is not the signed-in account's is not run at all: no request,
    // and no stop written on it.
    if (store && target.platform === 'chatgpt' && isFingerprintedChatGptScope(target.scope)) {
      const identity = await http.chatgptAccountIdentity?.().catch(() => null);
      if (identity) await noteChatGptAccount(store, identity, target.origin, tickNow());
      if (ledgerStanding(target.scope, await readChatGptAccounts(store)) !== 'current') {
        schedule.skipped.push({ platform: target.platform, reason: 'account-suspended' });
        if (await endWalkIfAsked()) break;
        continue;
      }
    }
    // 🔴 W76 · **Only real work consumes this tick.** A target with a live tab
    //    but a permanent halt that still applies, or a transient halt still
    //    inside its backoff, will issue no request at all — `finish('halted')` /
    //    `finish('waiting-retry')` before the first fetch. It is recorded and the
    //    walk continues; it must not eat the slot a runnable platform is owed.
    const hold = await tickHoldReason(store, target.platform, scope, tickNow());
    if (hold !== null) {
      schedule.skipped.push({ platform: target.platform, reason: hold });
      // 🔴 W76b · Unless the scope resolution already asked the platform on this
      //    target's behalf: then this hold is the *end* of the tick, not a reason
      //    to hand it to someone else. A live page answered the port check, so the
      //    question reached one.
      if (await endWalkIfAsked()) break;
      continue;
    }
    // 🔴 W76b · **A run that would fetch nothing does not get the tick either.**
    //    The engine has finishes that write what they learned and issue no request
    //    at all (a spent daily body quota, a record this build cannot read);
    //    `tickIdleReason` decides those two from this scope's stored header, with
    //    no request and no debt-store open, and the walk moves on to a platform
    //    that can actually be served.
    //
    // 🔴 W76c · **Unless the resolution already spent one.** "This run would fetch
    //    nothing" is a statement about the *engine's* next run, and it says nothing
    //    about `GET /api/organizations` having gone out moments ago for the same
    //    target. W76b's idle skip moved to the next target regardless, so a proven
    //    organization request plus the platform behind it's list and detail could
    //    share one wake — the exact overlap the three other exits exist to prevent.
    //    The guard is asked here like anywhere else; when the resolution issued
    //    nothing (`none`) the skip still costs nobody their turn.
    const idle = await tickIdleReason(store, target.platform, scope, tickNow());
    if (idle !== null) {
      schedule.skipped.push({ platform: target.platform, reason: idle });
      if (await endWalkIfAsked()) break;
      continue;
    }
    // Genuinely runnable now: it may issue a request (a normal run, a W59
    // re-decision attempt, or a backoff that has just expired). It serves this
    // tick, the cursor advances past it, and no other platform runs this tick.
    const result = await tickOne(http);
    if (!result.ran) {
      // 🔴 W76 · **The third way a tick ends without serving anyone.** A target
      //    that passed the port and the hold checks still meets the tick-global
      //    gates (`disabled`, `host-paused`, `no-store`, `already-running`), which
      //    are settled before the first request. The base revision stopped the
      //    whole tick here and so does this one: the conclusion is about the kick,
      //    not about this target. Nothing is served, so the cursor does not move.
      last = result;
      break;
    }
    await saveTickCursor(store, targets, target.platform, target.scope);
    schedule.served = target.platform;
    last = result;
    /**
     * 🔴 W199 · **A run that proved the account changed hands the discovery to the
     *    registry.**
     *
     * This is W128 step 2's second half on the alarm's path: the run found that the
     * responses for `target.scope` are being answered by another account, so that
     * account's own scope is started (registered, which makes it wake-able, and its own
     * first run takes its lease and enumerates it) while `target.scope` stays suspended
     * with its pending queue untouched. The engine has already written the suspension and
     * the halt; this is the registry write, which is why it is here and not in the engine.
     *
     * 🔴 Ordered after `saveTickCursor`: the cursor is about *this* target and this run,
     *    and a failure in the registry half must not cost the tick its own bookkeeping.
     */
    await applyRunAccountObservation(store, target, result.report);
    break;
  }
  /**
   * 🔴 W76 · **What the tick says when the fair rotation served nobody.**
   *
   * `last` is still the base revision's `no-http-port` — and that is true only when
   * every target that could not run could not run *for want of a tab*. A walk that
   * found a live tab and then declined to use it, because the target is held by a
   * permanent halt or is still inside a transient backoff, did **not** stop at the
   * port: the channel is fine. Saying otherwise sends whoever reads the trace after
   * a channel that was never broken (and the two outcomes have to stay two, the
   * same rule C30 applied to `no-targets`). The per-platform detail is not lost —
   * `schedule.skipped` names each platform and its reason code in this same record.
   *
   * A gate answer outranks this: `disabled` / `host-paused` are *why* the kick
   * moved nothing, and they are what the base revision reported.
   */
  if (
    schedule.served === null
    && last.reason === 'no-http-port'
    && schedule.skipped.some((skip) => skip.reason !== 'no-http-port')
  ) {
    last = { ran: false, reason: 'no-runnable-target', report: null };
  }
  // This wake asked ChatGPT or no site at all, so Dots may use it too.
  if (schedule.served === null || schedule.served === 'chatgpt') await runDotTick(store);
  return await conclude();
}

/** What the watchdog decided. `idle` is the healthy case and must be the common one. */
export type WatchdogOutcome = 'idle' | 'rearmed' | 'disabled';

/**
 * 🔴 W16 · **The safety net's handler.** It is not a second heartbeat — it is a
 * watchdog, and in the healthy case it does nothing at all.
 *
 * The failure it exists for: the tick alarm is a one-shot, so the chain only
 * continues because the end of each tick arms the next one. A service worker
 * killed inside a tick never reaches that line, and a one-shot alarm that fired
 * is already gone — so without this, nothing would ever wake the leg again.
 *
 * It is deliberately cheap: it reads the switch and asks the browser whether the
 * jittered alarm exists. No storage snapshot, no target lookup, no tab ping, no
 * request. If the chain is armed it returns `idle` and the tick count for the
 * day is exactly what the jittered alarm decided — the cadence stays irregular.
 * If the chain is broken it runs one normal tick, and that tick arms the next
 * one, so a single watchdog fire is enough to restore the whole chain.
 */
export async function runBackfillWatchdog(): Promise<WatchdogOutcome> {
  const store = browserLocalStore();
  // With the switch off there is nothing to watch: no consent, no periodic
  // behaviour, not even a wake-up that reads anything else.
  if (!(await isBackfillEnabled(store))) return 'disabled';
  if (await isBackfillChainArmed(alarmsApi())) return 'idle';
  console.warn(
    '[chat-stasher] backfill watchdog: the jittered tick alarm was not armed'
    + ' (a worker killed before re-arming) — restoring the chain',
  );
  await runAlarmTick();
  return 'rearmed';
}

/** The gate's "are we paused right now" — read-only, no recovery attempt (recovery is tickBackfill's job). */
async function isBackfillHostPaused(store: ReturnType<typeof browserLocalStore>): Promise<boolean> {
  return (await loadHostPause(store)) !== null;
}

/**
 * The conclusion of the most recent outbox drain (in-memory; for tests and
 * diagnosis only).
 * 🔴 Like the backfill leg's lastTick: it is gone once the SW is reclaimed — what
 *    is in the outbox is only ever decided by the outbox itself, and nothing here
 *    carries any truth.
 */
let lastDrain: Awaited<ReturnType<typeof drainOutbox>> | null = null;

/** The drain started by the most recent outbox alarm, so tests can await it. */
let pendingOutboxAlarmDrain: Promise<unknown> | null = null;

export function outboxAlarmSettled(): Promise<unknown> {
  return pendingOutboxAlarmDrain ?? Promise.resolve(null);
}

function markOutboxDrain(report: Awaited<ReturnType<typeof drainOutbox>>): void {
  lastDrain = report;
  if (report.attempted > 0 || report.stoppedBy === 'host-unavailable') {
    console.log(
      `[chat-stasher] outbox drain: attempted ${report.attempted},`
      + ` delivered ${report.delivered}, rejected ${report.rejected}, stopped by ${report.stoppedBy}`,
    );
  }
}

export function lastOutboxDrain(): Awaited<ReturnType<typeof drainOutbox>> | null {
  return lastDrain;
}

/**
 * 🔴 C30 · Write the conclusion of this alarm tick to storage.
 *
 * Why it must be persisted rather than left in the lastTick variable: an MV3 SW
 * is reclaimed as soon as this tick finishes, and when the user opens the popup a
 * while later nothing is left in memory — which is exactly what a real machine
 * showed: the alarm kept waking and kept doing nothing, and nowhere could you find
 * out that it had ever woken.
 * A failed write only warns; leaving a trace must never become a new reason to
 * block this leg.
 */
async function recordAlarmTick(
  store: ReturnType<typeof browserLocalStore>,
  result: TickResult,
  targets: number,
  /**
   * 🔴 W36 · A refusal reached **before** the run could start — the pre-W18
   * migration's preflight (W36b) or a current-layout record this build cannot read
   * (W47, `findUnreadableState`). When the run did happen, its own report is the
   * more precise fact and wins; when the tick was blocked at a gate, this is the
   * only thing that knows why nothing moved — which is exactly the state the first
   * acceptance found (a v1 record, no v2 key, and a trace that said only `ran`).
   */
  preflightRefusal: LedgerRefusal | null = null,
  /**
   * 🔴 W51 · The tab-registry recovery sweep, or `null` when this tick never
   *    swept. Written as `tabSweep` on the trace so a later reader can tell
   *    "we looked and found nothing" from "we never looked".
   *
   * 🔴 W62b · **Or the state that is neither: the sweep has no outcome yet.**
   *    `SWEEP_NOT_CONCLUDED` is passed only by the provisional write, which is
   *    the record of a tick that is still running; it is not one of the three
   *    outcomes and must never stand in for one (see `TabSweepNotConcluded`).
   */
  tabSweep: TabSweepReport | TabSweepNotConcluded | null = null,
  /**
   * 🔴 W76 · **Which platform was served and which were passed over and why.**
   *    Only a tick that actually walked the registry sets it; the no-targets
   *    branch and a tick blocked before the loop leave it `undefined` (the same
   *    "no such record" rule the other optional fields follow).
   */
  schedule?: TickSchedule,
  claudeScopeSource?: 'observed' | 'cookie' | 'organizations-endpoint',
): Promise<void> {
  const halt = result.report?.halted ?? null;
  /**
   * 🔴 W47 · **Every path that writes a trace names how it ended.**
   *
   * `report?.stopped` is the run's own stop; the fallback is the tick's own
   * named outcome, for the paths that never reached a run (blocked at a gate,
   * or already running). Both are existing members of closed sets — `StopReason`
   * in lib/backfill/types.ts, `TickReason` in lib/backfill/schedule.ts — and the
   * field is read as "how this ended, at whichever layer ended it".
   *
   * Why it may not stay null here: the null was the *first* thing a person read
   * on a real machine (`{ran: false, reason: 'no-http-port', stopped: null,
   * halted: null}`) and it says nothing that `reason` does not — but the whole
   * audience of this record is someone asking "why is nothing moving", and the
   * field that answers it falls back to the tick's own answer rather than to a
   * blank. Nothing new is named: `stopped` for a gate-blocked tick is the same
   * value `reason` already carries.
   */
  const stopped = result.report?.stopped ?? result.reason;
  /**
   * 🔴 R47 · The preflight halt is attached **only when no run happened**. It
   *    walks every `cs_backfill_v2:*` key, not the target this tick used, so a
   *    single unreadable record left over from another scope would otherwise
   *    ride along on a tick that ran and archived — and the popup would say
   *    "that tick stopped before it could finish" under a `ran: true` head, for
   *    every tick, until someone removed the stale key by hand.
   */
  const halted = halt?.reason ?? (result.ran ? null : preflightRefusal?.reason) ?? null;
  await saveLastTick(store, {
    at: Date.now(),
    ran: result.ran,
    reason: result.reason,
    targets,
    stopped,
    halted,
    detail: halt?.detail ?? (result.ran ? null : preflightRefusal?.detail) ?? null,
    tabSweep: persistSweep(tabSweep),
    schedule,
    ...(claudeScopeSource ? { claudeScopeSource } : {}),
  });
  if (tabSweep && 'sweeping' in tabSweep && tabSweep.sweeping) return;
  // Status reporting is best-effort and runs only after the tick's durable local trace.
  // Scope labels and conversation identifiers are intentionally omitted; fingerprints
  // are already salted per install and remain incomparable across installs.
  try {
    const identity = await getInstallIdentity();
    const input = await readCoverageInputs(store, Date.now());
    const report = buildCoverage({ ...input, install: { ...identity, profile_label: identity.profile_label ?? 'Unnamed profile' } });
    const grouped = new Map<string, { platform: string; captured_by_this_browser: number; pending: number; paused_reason: string | null; account_fingerprint?: string }>();
    const accounts = store ? await readChatGptAccounts(store) : { current: null, placeholders: new Set<string>() };
    for (const row of report.rows) {
      const standing = row.platform === 'chatgpt' ? ledgerStanding(row.scope, accounts) : 'current';
      if (standing === 'no-account') continue;
      /**
       * 🔴 W239 · **A row's lease is an account lease, or it is nothing.** The row is
       *    built by `buildCoverage`, which refuses to fill this field for a plan whose
       *    scope names an organization — a value this report would otherwise carry off
       *    the machine as `account_fingerprint`, where it is read as an account id, and
       *    two accounts in one organization would arrive at the host as one. That refusal
       *    is the plan's answer, not this loop's: an older build's lease on the stored
       *    header must not be able to decide what this build reports.
       */
      const fingerprint = row.accountLease?.value;
      // Another account's ledger is its own row, and is not a fault of this one.
      const other = standing === 'other-account';
      const key = `${row.platform}\u0000${other ? row.scope : fingerprint ?? ''}`;
      const existing = grouped.get(key) ?? { platform: row.platform, captured_by_this_browser: 0, pending: 0, paused_reason: null, ...(fingerprint ? { account_fingerprint: fingerprint } : {}) };
      if (other) existing.paused_reason = 'this account is not logged in';
      existing.captured_by_this_browser += row.archived;
      existing.pending += row.pending;
      existing.paused_reason ??= row.halt?.reason ?? row.suspended?.reason ?? (row.state === 'halted' ? 'halted' : null);
      grouped.set(key, existing);
    }
    // A registered platform with no ledger yet has no row above, which would read
    // as "nothing there". Say that it has not run; 0 is not a count of its history.
    for (const { platform } of await loadTargets(store)) {
      if (![...grouped.values()].some((row) => row.platform === platform)) {
        grouped.set(platform, { platform, captured_by_this_browser: 0, pending: 0, paused_reason: 'history backfill has not run yet' });
      }
    }
    // A platform can be seen (a live capture, a page's hook report) and still not
    // be a target, so it too needs a row to be told apart from one with nothing.
    const seen = Object.keys(await browserLocalSnapshot() ?? {}).flatMap((key) => (
      key.startsWith(LIVE_CAPTURE_KEY_PREFIX) ? [key.slice(LIVE_CAPTURE_KEY_PREFIX.length)]
        : key.startsWith(HOOK_STATUS_KEY_PREFIX) ? [getPlatformByOrigin(key.slice(HOOK_STATUS_KEY_PREFIX.length))?.id ?? ''] : []));
    for (const platform of seen) {
      if (backfillPlanFor(platform) && ![...grouped.values()].some((row) => row.platform === platform)) {
        grouped.set(platform, { platform, captured_by_this_browser: 0, pending: 0, paused_reason: 'seen, but not a history backfill target: open a conversation there' });
      }
    }
    // Dots are rows of their own, so a stopped Dot is visible beside a healthy ChatGPT.
    const dots = store ? await dotStatusRows(await store.keys(), (key) => store.load(key), tickNow()) : [];
    const snapshot = Object.entries(await browserLocalSnapshot() ?? {});
    const version = (globalThis as { chrome?: { runtime?: { getManifest?: () => { version?: string } } } }).chrome?.runtime?.getManifest?.().version ?? runningBuildId();
    if (typeof version !== 'string' || version.length === 0) throw new Error('extension version unavailable');
    await reportInstallStatus({
      install_id: identity.install_id, browser: identity.browser, profile_label: identity.profile_label,
      extension_version: version, reported_at: new Date().toISOString(),
      platforms: withLimitsToday(withSiteStops([...grouped.values(), ...dots], siteStops(snapshot, tickNow())),
        snapshot, dayKeyOf(tickNow())),
      // W913 (c4) · The tick outcome, written from the same derivations the
      // durable local trace above uses, so the archived record and
      // `cs_last_backfill_tick` are two copies of one fact rather than two
      // accounts that can disagree. `tick_halted: null` is "nothing halted",
      // a positive fact — an extension predating these fields sends none of
      // them, which is the state the host records as unknown.
      tick_ran: result.ran, tick_reason: result.reason, tick_stopped: stopped, tick_halted: halted,
      // W913 (c4) · The build stamp, the same identity a halt record carries
      // (W59b): `extension_version` names the release, this names the build.
      build_stamp: bakedBuildStamp(),
    });
  } catch (err) {
    console.warn('[chat-stasher] install status report failed', (err as Error).message);
  }
}

/**
 * 🔴 R47 · An origin, or nothing. A message that named something which is not a
 * URL named no origin, and the decline record says so rather than storing a path.
 */
function originOf(value: string): string | null {
  try {
    return new URL(value).origin;
  } catch {
    return null;
  }
}

function cancelledIdLike(id: string | null): boolean {
  if (!id) return true;
  return id.length < 8 || id === 'unknown';
}

/**
 * Whatever state the switch is in, the alarm should be in. Every SW wake re-syncs the two.
 *
 * 🔴 W16 · This is the **second half** of "the chain can never stay broken".
 *    Since the tick alarm is a one-shot, it is absent whenever it has fired and
 *    not yet been re-armed — and this function runs on every single service
 *    worker wake (`runtime.onStartup`, every live capture via `kickBackfill`'s
 *    SW being alive, every switch change, and the startup setup below). Each
 *    time it finds the chain missing it arms a fresh draw. So in practice a
 *    broken chain is repaired by the next ordinary wake, long before the
 *    watchdog's one hour is up; the watchdog covers the case where nothing else
 *    wakes the worker at all.
 *
 * 🔴 W82 · **One sync at a time, so the newest decision is the one that is
 *    applied.** There are four callers — `backgroundSetup`, `runtime.onStartup`,
 *    the `storage.onChanged` listener below, and the popup's toggle, which
 *    writes the switch and then asks this context to sync (W87). They used to be
 *    free to overlap, and each acted on the value it had read when its own
 *    `await` came back, so **the first read of the switch could be the last write
 *    to an alarm**. Measured in a real Chromium: a startup read of `false` issued
 *    `alarms.clear` 63 ms later, after the enable had armed both alarms, and
 *    deleted them — the switch said on, nothing was armed, and nothing re-arms
 *    them, so the leg stays silent until some unrelated wake. That is exactly the
 *    "the chain can never stay broken" property W16 is for.
 *
 *    The fix is ordering rather than re-reading, which would only shrink the
 *    window. Every change to the switch is a `storage.local` write, every such
 *    write delivers `storage.onChanged` to this context, and each listener call
 *    is queued here behind whatever is running. So the last sync to run is always
 *    the one the newest switch value scheduled, and it reads that value — the end
 *    state is a function of the last write, whatever the interleaving was. No
 *    timeout, no retry, and no attempt to guess a value.
 *
 *    🔴 The popup is a caller of this queue, not a fifth writer beside it: W82
 *    left it calling `syncBackfillAlarm` in its own realm, and that call was
 *    ordered by nothing — so the popup was still a last writer outside the chain
 *    in both directions. W87 replaced it with `POPUP_SYNC_ALARM_MESSAGE`, which
 *    enters here. **Every writer to these alarms is now this one chain**, and the
 *    argument above covers the popup because the popup no longer has a path that
 *    bypasses it.
 *
 *    It also removes a duplicate the old shape produced on every switch-on: two
 *    syncs both saw "not armed", both drew a delay and both called `create`, so
 *    one of the two random 1-2 minute draws was thrown away and which survived
 *    was decided by arrival order.
 *
 *    🔴 W90 · The re-arm at the end of a tick is one of these callers too.
 *    `rearmBackfillTick` used to arm the one-shot directly, so it was the one
 *    writer outside this chain and the switch did not bind it — an off during an
 *    in-flight tick was overwritten by the tick's own `finally`, and the alarms
 *    came back with the switch off. It now enters this queue through
 *    `rearmBackfillTickThroughQueue` and reads the switch when it runs, so the
 *    off is the last decision. The tick's promise does wait for that queued work;
 *    the older note here that queueing would hold the tick open was the trade W82
 *    chose, and W90 takes the ordering instead.
 *
 *    The trade, stated: a serial queue is head-of-line ordered, so a sync whose
 *    `alarms` call never settles would hold the ones behind it. That is not a new
 *    way for the alarm to stay unarmed — a call that never comes back has not
 *    armed anything either — but it does mean a later sync cannot repair *that*
 *    one. No timeout is put on it: the calls here are IPC to the browser process
 *    and settle unless the process is gone, and if it is gone this queue died
 *    with it.
 */
let alarmSyncQueue: Promise<unknown> = Promise.resolve();

export function syncAlarmWithSwitch(): Promise<string> {
  // The chain carries on past a failed sync, so one failure cannot wedge every
  // later one: the property is "in order", not "only if the previous succeeded".
  const run = alarmSyncQueue.then(
    () => syncAlarmWithSwitchNow(),
    () => syncAlarmWithSwitchNow(),
  );
  alarmSyncQueue = run.catch(() => undefined);
  return run;
}

async function syncAlarmWithSwitchNow(): Promise<string> {
  const enabled = await isBackfillEnabled(browserLocalStore());
  return syncBackfillAlarm(alarmsApi(), enabled, backfillRandom());
}

type StorageChange = { newValue?: unknown };

function addBackfillSwitchListener(): void {
  const storage = (browser as unknown as {
    storage?: {
      onChanged?: {
        addListener(fn: (changes: Record<string, StorageChange>, areaName: string) => void): void;
      };
    };
  }).storage;
  storage?.onChanged?.addListener((changes, areaName) => {
    if (areaName !== 'local' || !(BACKFILL_ENABLED_KEY in changes)) return;
    // storage.onChanged fires after the write is committed. Re-read through the
    // same gate as startup so remove/non-boolean values also fail closed.
    void syncAlarmWithSwitch().catch((err) => {
      console.warn('[chat-stasher] backfill alarm switch sync failed', (err as Error).message);
    });
  });
}

/** The detached async setup started by main(); resolved once it has finished. */
let backgroundSetup: Promise<void> = Promise.resolve();

/** Wait for main()'s async setup (locale, badge, alarms). main() itself stays synchronous. */
export function backgroundSetupSettled(): Promise<void> {
  return backgroundSetup;
}

// 🔴 main() is synchronous and registers every listener before any await: MV3
//    wakes a reclaimed worker with the event itself, and WXT warns that an async
//    main is unsupported. The async setup runs detached at the end.
export default defineBackground(() => {
  browser.runtime.onMessage.addListener(
    (message: { type?: string; payload?: CapturedFetch; profile_label?: string }, sender, sendResponse) => {
      if (message?.type === CHATGPT_WORKSPACE_OBSERVED_MESSAGE) {
        let origin = '';
        try { origin = typeof sender.url === 'string' ? new URL(sender.url).origin : ''; } catch { /* invalid sender URL */ }
        if (!PLATFORMS.some((platform) => platform.id === 'chatgpt' && platform.origins.includes(origin))) {
          sendResponse({ ok: false });
          return true;
        }
        fingerprintChatGptIdentityAtWorkerBoundary(
          (message as { accountId?: unknown }).accountId, browserLocalStore(),
        ).then((identity) => sendResponse(identity ? { ok: true, identity } : { ok: false }))
          .catch(() => sendResponse({ ok: false }));
        return true;
      }
      // A page's own extra read answered: it counts toward the platform's stop.
      if (message?.type === SITE_ANSWER_MESSAGE) {
        let platform: string | undefined;
        try { platform = getPlatformByOrigin(new URL(sender.url ?? '').origin)?.id; } catch { /* invalid sender URL */ }
        const verdict = siteVerdictFrom((message as { verdict?: unknown }).verdict);
        const store = browserLocalStore();
        if (platform && verdict && store) void applyVerdict(store, platform, verdict, tickNow());
        sendResponse({ ok: true });
        return true;
      }
      // C18: the popup asks, when it opens, "is the fetch channel connected".
      // Since C19 that answer requires pinging a tab on the spot ⇒ it is async,
      // and it still returns true.
      // 🔴 W2: the same answer also carries "is the host there" — background asks
      //    the host and writes the conclusion down, and the popup only displays
      //    the facts it was handed (it has not one line of probing code of its own).
      if (message?.type === POPUP_STATUS_MESSAGE) {
        popupHostStatus()
          .then(async (status) => {
            const install = await getInstallIdentity();
            attachInstallIdentityToConsole(install);
            sendResponse({ ...status, install });
          })
          // If it cannot be answered, answer in the most conservative direction;
          // never let the popup show it as "running".
          .catch(() => sendResponse({ transportWired: false, lastTickReason: null, nativeHost: null }));
        return true;
      }
      if (message?.type === POPUP_INSTALL_LABEL_MESSAGE) {
        getInstallIdentity().then((install) => sendResponse({ install })).catch(() => sendResponse({ install: null }));
        return true;
      }
      if (message?.type === POPUP_OTHER_INSTALLS_MESSAGE) {
        getInstallIdentity()
          .then((install) => otherInstalls(install.install_id))
          .then((result) => sendResponse(result.ok ? { count: result.count } : { count: null }))
          .catch(() => sendResponse({ count: null }));
        return true;
      }
      /**
       * 🔴 EXT-13 · The popup asks the host whether this install id is shared.
       *
       * A question, not a report: it writes nothing on the host and changes
       * nothing here. It exists as its own message because the answer has to be
       * available to an install whose backfill is switched off — such an install
       * runs no tick, so it never sends a status report, and a flag that could
       * only ride on one would never reach the popup that has to show the repair.
       *
       * A failed question is answered `ok: false`, never `conflict: false`. The
       * card it gates offers to rotate an identity, and that cannot be undone
       * from the popup — so it may only be shown on evidence, not on silence.
       */
      if (message?.type === POPUP_REQUEST_IDENTITY_MESSAGE) {
        getInstallIdentity()
          .then((install) => identityState(install.install_id))
          .then((result) => sendResponse(result.ok ? { ok: true, conflict: result.conflict } : { ok: false }))
          .catch(() => sendResponse({ ok: false }));
        return true;
      }
      /**
       * 🔴 EXT-13 · The repair, and the only caller of `rekeyInstallIdentity`.
       *
       * Nothing on an automatic path reaches this: the ADR rejects auto-rekey
       * because a restored backup or a renamed profile would then have the tool
       * silently sever the wrong lineage. Reaching here means a person read the
       * card and pressed the button.
       *
       * The reply carries the new identity so the popup can repaint with it —
       * and the popup must repaint from this reply, not from a storage read: the
       * question it asks next is keyed by the install id, and answering it with
       * the pre-rekey id would show the user the conflict they just cleared.
       */
      if (message?.type === POPUP_REKEY_IDENTITY_MESSAGE) {
        rekeyInstallIdentity()
          .then((install) => {
            attachInstallIdentityToConsole(install);
            sendResponse({ ok: true, install });
          })
          .catch(() => sendResponse({ ok: false }));
        return true;
      }
      if (message?.type === POPUP_SAVE_INSTALL_LABEL_MESSAGE && typeof message.profile_label === 'string') {
        setProfileLabel(message.profile_label).then((install) => {
          attachInstallIdentityToConsole(install);
          sendResponse({ ok: true, install });
        })
          .catch(() => sendResponse({ ok: false }));
        return true;
      }
      // C19: a content script checking in. The browser fills the tab id in on
      // `sender` (no 'tabs' permission needed), and once it is in storage the
      // alarm knows who to fetch through when it wakes.
      // 🔴 C33: the kick from the popup's "start backfilling this platform" button.
      //    It answers only **after** the write — an ok has to mean "that row really
      //    is in the registry now", otherwise the popup's immediate repaint reads a
      //    registry that has not landed yet and it looks like nothing happened.
      if (message?.type === POPUP_START_BACKFILL_MESSAGE) {
        registerBackfillTargetHere()
          .then(sendResponse)
          .catch((err: Error) => {
            console.warn('[chat-stasher] backfill start-here failed', err.message);
            sendResponse({ ok: false, reason: 'no-store' });
          });
        return true;
      }
      /**
       * 🔴 W87 · **The popup's toggle asks this context to sync the alarms, and
       *    this context is the only place the sync runs.**
       *
       * `onToggle` used to write the switch and then call `syncBackfillAlarm` in
       * the popup's own realm. `alarmSyncQueue` above orders only the syncs that
       * run *here*, so that call had no ordering relationship with the chain
       * whatsoever — whichever settled last won, and the popup's could settle
       * last in both directions:
       *
       *   · off: the chain (queued by the write's `storage.onChanged`) cleared
       *     both alarms while an earlier popup on-sync was still in flight, and
       *     that sync then re-created them. The switch was off and the alarms
       *     were armed; ticks refuse at the `disabled` gate, so no requests were
       *     made, but the worker kept waking for the rest of the day.
       *   · on: the chain armed both alarms while an earlier popup off-sync was
       *     awaiting `alarms.clear`, and that clear then landed — switch on,
       *     nothing armed, and nothing re-arms it until some unrelated wake.
       *
       * Both are one defect: **a writer outside the queue**. So the popup sends
       * this message instead, and the reply is the outcome of a sync that entered
       * the queue and re-read the stored switch when it ran.
       *
       * The popup's own write is what the `storage.onChanged` listener reacts to,
       * so this message is a second, ordered request rather than the only one.
       * The two are idempotent — a second sync with the switch on observes the
       * first one's alarm and takes the `kept` path — and "on ends armed / off
       * ends cleared" does not depend on which of them arrives first.
       */
      if (message?.type === POPUP_SYNC_ALARM_MESSAGE) {
        syncAlarmWithSwitch()
          .then((result) => sendResponse({ ok: true, result }))
          .catch((err: Error) => {
            console.warn('[chat-stasher] backfill alarm sync requested by the popup failed', err.message);
            sendResponse({ ok: false, reason: 'sync-failed' });
          });
        return true;
      }
      if (isTabHello(message)) {
        const tabId = (sender as { tab?: { id?: number } })?.tab?.id;
        if (typeof tabId !== 'number') {
          sendResponse({ ok: false, error: 'no tab id on sender' });
          return true;
        }
        // 🔴 Answer only **after** the write: an ok has to mean "the alarm can find
        //    you now", otherwise the alarm or status query right behind it reads a
        //    registry that has not landed yet.
        rememberTab(browserLocalStore(), { tabId, origin: message.origin, at: Date.now() })
          .then(() => sendResponse({ ok: true }))
          .catch((err: Error) => {
            console.warn('[chat-stasher] tab registry write failed', err.message);
            sendResponse({ ok: false, error: err.message });
          });
        return true;
      }
      /**
       * 🔴 W47 · **A message that claims to be a hook report and is not one this
       * build can read.**
       *
       * It fell through to the `chat-captured` test below and was dropped there
       * without a word — which is the same silence as a report that never arrived.
       * The condition is deliberately narrower than "any message that failed a
       * guard": only a message that **says** it is a hook report
       * (`type === HOOK_STATUS_MESSAGE`) and then fails that report's own guard is
       * counted here. Every other message type on this listener is somebody else's
       * traffic, and recording those would be recording a fact about a request that
       * was never made.
       */
      if (message?.type === HOOK_STATUS_MESSAGE && !isHookStatusMessage(message)) {
        recordHookDecline(browserLocalStore(), {
          reason: HOOK_DECLINE_UNREADABLE_MESSAGE,
          // Deliberately nothing else: a message this build cannot read is a message
          // whose origin and reason are exactly the parts that did not check out,
          // and writing either into a record a person reads would be inventing it.
          at: Date.now(),
        })
          .then(() => sendResponse({ ok: false, error: 'unreadable hook report' }))
          .catch((err: Error) => {
            console.warn('[chat-stasher] hook decline record write failed', err.message);
            sendResponse({ ok: false, error: 'unreadable hook report' });
          });
        return true;
      }
      if (isHookStatusMessage(message)) {
        /**
         * 🔴 W43 · **A page telling us what it observed about its own hook.**
         *
         * Two checks before a single byte is written, and both are about not
         * trusting the message. The **origin** must be one of the eight in the
         * platform table: the sender is a content script of this extension, but
         * the record this produces is shown to the user, and a record naming an
         * origin the extension does not even inject into would be a sentence about
         * somebody else's page. The **reason** is checked by the guard
         * (`isHookStatusMessage`) against the closed set, because the page world
         * can post anything on its own window and the bridge relays what that
         * guard accepts.
         *
         * 🔴 The reply says only that the write happened; nothing is claimed about
         *    the page. `reason: null` is a top frame whose hook verified, which
         *    clears the origin's record — the one way it is ever cleared
         *    (`lib/hook-status.ts`). A child frame never reaches this branch: the
         *    bridge drops its observation (`entrypoints/dw-bridge.content.ts`).
         *
         * 🔴 W47 · **A refusal here is a fact, and it is written down.** From
         *    outside, "background refused this report" and "nothing ever arrived"
         *    are the same state, and they are two different facts.
         *    `recordHookDecline` writes the refusal down; the page's own record is
         *    still not written, because a record naming an origin this extension
         *    does not inject into would be a sentence about somebody else's page.
         */
        const platform = PLATFORMS.find((row) => row.origins.includes(message.origin));
        if (!platform) {
          recordHookDecline(browserLocalStore(), {
            reason: HOOK_DECLINE_NOT_A_PLATFORM_ORIGIN,
            // 🔴 R47 · `isHookStatusMessage` proves only "a non-empty string". What
            //    is stored and shown must be an origin, so it is normalised here;
            //    a value that is not a URL is recorded as `null`, which the record
            //    already means as "it named no usable origin". The guard itself is
            //    left alone: widening what counts as a valid message is not this
            //    change.
            origin: originOf(message.origin),
            observation: message.reason,
            at: message.observedAt,
          })
            .then(() => sendResponse({ ok: false, error: 'unknown origin' }))
            .catch((err: Error) => {
              console.warn('[chat-stasher] hook decline record write failed', err.message);
              sendResponse({ ok: false, error: 'unknown origin' });
            });
          return true;
        }
        recordHookStatus(browserLocalStore(), {
          origin: message.origin,
          platform: platform.id,
          reason: message.reason,
          at: message.observedAt,
        })
          .then(() => sendResponse({ ok: true }))
          .catch((err: Error) => {
            console.warn('[chat-stasher] hook status write failed', err.message);
            sendResponse({ ok: false, error: err.message });
          });
        return true;
      }
      if (message?.type !== 'chat-captured' || !message.payload) return;
      const payload = message.payload;
      const senderTabId = (sender as { tab?: { id?: number } })?.tab?.id;
      handleCaptured(payload)
        .then((result) => {
          // C13: this live-leg kick also wakes the backfill leg. Fire-and-forget —
          // backfilling is slow work and must never block sendResponse or slow the
          // write-down of the user's current conversation.
          pendingTick = kickBackfill(payload, senderTabId).catch((err) => {
            console.warn('[chat-stasher] backfill tick failed', (err as Error).message);
            return null;
          });
          // Privacy rule: never the conversation content — ids/bytes only.
          if (result.status === 'unchanged') {
            // 🔴 saved:true, but **nothing was acknowledged just now**: this exact
            //    content was acked earlier, so it was not sent again. Saying
            //    "acknowledged" here would report an ack that did not happen.
            console.log(
              `[chat-stasher] unchanged since its last delivery, not sent again`
              + ` — ${result.bytes ?? 0} bytes as ${result.finalName}`,
            );
          } else if (result.saved) {
            console.log(`[chat-stasher] acknowledged ${result.bytes} bytes as ${result.finalName}`);
          } else {
            console.log(
              `[chat-stasher] not delivered yet (${result.status}: ${result.reason ?? 'no reason given'})`
              + ` — ${result.bytes ?? 0} bytes`,
            );
          }
          // 🔴 `ok` is still an alias of `saved`, but the payload now carries a
          //    distinguishable `status`: the caller (the content script) can no
          //    longer be told "no ack but it counts as success".
          sendResponse({ ok: result.saved, ...result });
        })
        .catch((err) => {
          console.error('[chat-stasher] handleCaptured failed', (err as Error).message);
          sendResponse({ ok: false, error: (err as Error).message });
        });
      // MV3: async sendResponse requires returning true to keep the channel open.
      return true;
    },
  );

  // 🔴 C19 · The alarm listener must be registered **synchronously** at the SW's
  //    top level: under MV3 a reclaimed SW is woken by the event itself, and
  //    registering late misses that wake-up.
  const alarms = (browser as unknown as {
    alarms?: AlarmsApi & { onAlarm?: { addListener(fn: (a: { name?: string }) => void): void } };
  }).alarms;
  alarms?.onAlarm?.addListener((alarm) => {
    if (alarm?.name === OUTBOX_ALARM_NAME) {
      // §10: outbox retries do not depend on the backfill switch.
      pendingOutboxAlarmDrain = drainSafely().then(async (report) => {
        markOutboxDrain(report);
        await refreshBadgeSafely();
        await syncOutboxAlarmSafely();
        // 🔴 EXT-12b · The alarm is the retry loop for a spool the helper could not
        //    take. When it is the alarm that finally empties it, this is the wake
        //    the "delivered N" notice exists for — and the only one, if the user
        //    never opens the popup.
        await noteConnectDelivery(browserLocalStore(), report);
        return report;
      });
      return;
    }
    // 🔴 W16 · The watchdog's wake is **not** a tick. It decides for itself
    //    whether the chain is broken; on a healthy leg it returns without doing
    //    anything, so the backfill cadence stays the jittered one and only the
    //    jittered one. It must therefore not be routed through runAlarmTick
    //    unconditionally — that would be a fixed hourly tick, i.e. exactly the
    //    periodic behaviour this change removed.
    if (alarm?.name === BACKFILL_SAFETY_ALARM_NAME) {
      pendingTick = runBackfillWatchdog().catch((err) => {
        console.warn('[chat-stasher] backfill watchdog failed', (err as Error).message);
        return null;
      });
      return;
    }
    if (alarm?.name !== BACKFILL_ALARM_NAME) return;
    pendingTick = runAlarmTick().catch((err) => {
      console.warn('[chat-stasher] backfill alarm tick failed', (err as Error).message);
      return null;
    });
  });

  // Popup changes the persisted switch from another extension context. Keep
  // the alarm lifecycle closed immediately instead of waiting for a later SW
  // wake-up. The listener itself is synchronous, as required by MV3.
  addBackfillSwitchListener();

  // Registered before any await, like every other listener (see the note on main()).
  browser.runtime.onStartup.addListener(() => {
    void refreshBadge();
    void syncAlarmWithSwitch().catch(() => { /* already logged on the path below */ });
    void syncOutboxAlarmSafely();
  });

  backgroundSetup = (async () => {
    try {
      attachInstallIdentityToConsole(await getInstallIdentity());
    } catch (err) {
      console.warn('[chat-stasher] install identity could not be loaded', (err as Error).message);
    }
    // 🔴 Load the language the user chose before anything paints text. The badge
    //    tooltip is set from this worker, so the overlay has to be initialised here
    //    too — otherwise the tooltip would stay in the browser's language while the
    //    popup follows the setting. A failure is only logged: falling back to
    //    browser.i18n is the pre-existing behaviour, not a reason to skip the badge.
    await initUiLocale().catch((err) => {
      console.warn('[chat-stasher] ui locale init failed', (err as Error).message);
    });

    // Migrate old raw ChatGPT workspace scopes on worker startup, even when
    // backfill is switched off; capture and backfill entry points retry on failure.
    try {
      await ensureChatGptWorkspaceScopesMigrated(browserLocalStore());
    } catch (err) {
      console.warn('[chat-stasher] ChatGPT workspace scope migration failed', (err as Error).message);
    }

    // Every SW wake (fresh start AND runtime.onStartup) re-asserts the badge's
    // truth, so a dead-worker leftover badge gets cleared once 5 min pass.
    void refreshBadge();
    // The switch is persistent, so the alarm should be too. Every SW wake re-syncs:
    // on ⇒ make sure an alarm exists; off ⇒ make sure none does — 🔴 with the
    // default (off) this only ever clears, and never creates one out of nowhere.
    await syncAlarmWithSwitch().catch((err) => {
      console.warn('[chat-stasher] backfill alarm sync failed', (err as Error).message);
    });
    // The outbox timer follows the outbox, not the switch (§10).
    await syncOutboxAlarmSafely();

    console.log(
      '[chat-stasher] background ready: captures are queued in the outbox and delivered'
      + ' to the chat-stasher native host; nothing is ever downloaded',
    );
  })();
});
