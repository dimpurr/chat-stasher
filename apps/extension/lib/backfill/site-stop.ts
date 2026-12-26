/**
 * One stop per platform and install, shared by everything that asks a site: every
 * history ledger, list, Dot message, call transcript and extra page read
 * (ADR-014: on a limit or a changed interface, stop and show it).
 *
 * The record is kept in storage, so a restart does not forget it. One success
 * clears it; how often the site limited us today is kept in the daily budget. Live capture of what the user opens never asks here: it sends no
 * request of its own.
 */
import type { HttpPort, HttpResponse } from './engine';
import type { BackfillStore } from './store';
import { inPlatformOrder, updateDaily } from './daily-budget';
import { dayKeyOf, parseRetryAfterMs } from './types';

export const SITE_STOP_PREFIX = 'cs_site_stop_v1:';
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
/** First wait after a 429 or a 401; doubles with each one in a row. */
export const SITE_LIMIT_BASE_MS = 15 * MINUTE;
export const SITE_WAIT_MAX_MS = 12 * HOUR;
/** A human check is never retried more often than this. */
export const SITE_PERSON_WAIT_MS = 6 * HOUR;
/** This many failures in a row, of any kind, open the breaker. */
export const SITE_BREAKER_FAILURES = 3;
export const SITE_BREAKER_BASE_MS = 30 * MINUTE;
/** While the one probe request is out, nobody else asks. */
export const SITE_PROBE_HOLD_MS = 5 * MINUTE;
/** A Retry-After longer than this is read as this. */
const RETRY_AFTER_MAX_MS = 30 * 24 * HOUR;

export type SiteStopWhy = 'rate-limited' | 'login-refused' | 'needs-a-person' | 'failures';

export interface SiteRecord {
  /** 429s, 401s and failures in a row; times the breaker has opened. */
  rate?: number;
  login?: number;
  fails?: number;
  opens?: number;
  person?: true;
  /** No request before this; and why. */
  until?: number;
  why?: SiteStopWhy;
  /** A probe is out; `until` is only its hold. */
  probing?: true;
}

export interface SiteStop { why: SiteStopWhy; until: number }

/** `null` = nothing was stored before, which is also what a success leaves. */
type Stored = SiteRecord | null;

export class SiteStopped extends Error {
  constructor(readonly stop: SiteStop) {
    super('site-stopped');
  }
}

const keyOf = (platform: string): string => `${SITE_STOP_PREFIX}${platform}`;

const recordOf = (raw: unknown): Stored => (
  raw && typeof raw === 'object' && !Array.isArray(raw) ? raw as SiteRecord : null);

const stopOf = (record: Stored, now: number): SiteStop | null => (
  record?.why && typeof record.until === 'number' && record.until > now
    ? { why: record.why, until: record.until } : null);

async function load(store: BackfillStore, platform: string): Promise<Stored> {
  return recordOf(await store.load(keyOf(platform)));
}

function change<T>(store: BackfillStore, platform: string, task: () => Promise<T>): Promise<T> {
  return inPlatformOrder(`${platform}:site`, task);
}

/** `null` is written, not removed: it reads the same and needs one operation fewer. */
async function put(store: BackfillStore, platform: string, record: Stored): Promise<void> {
  await store.save(keyOf(platform), record);
}

/** The stop in force now, or null. */
export async function siteStop(store: BackfillStore | null | undefined, platform: string, now: number): Promise<SiteStop | null> {
  return store ? stopOf(await load(store, platform), now) : null;
}

/** Anything held since the last success: a fault, a stop or a probe. */
export async function siteTroubled(store: BackfillStore, platform: string): Promise<boolean> {
  return await load(store, platform) !== null;
}

/**
 * Ask before sending. After a stop has run out, the first asker is the probe: the
 * others are held until its outcome is known.
 */
export function claimSite(
  store: BackfillStore, platform: string, now: number,
): Promise<{ stop: SiteStop } | { stop: null; before: Stored }> {
  return change(store, platform, async () => {
    const before = await load(store, platform);
    const stop = stopOf(before, now);
    if (stop) return { stop };
    if (before?.why) await put(store, platform, { ...before, until: now + SITE_PROBE_HOLD_MS, probing: true });
    return { stop: null, before };
  });
}

/** The request never left, or its answer says nothing: as if not asked. */
export function releaseSite(store: BackfillStore, platform: string, before: Stored): Promise<void> {
  return change(store, platform, () => put(store, platform, before));
}

export function siteSucceeded(store: BackfillStore, platform: string): Promise<void> {
  return change(store, platform, async () => {
    if (await load(store, platform) !== null) await put(store, platform, null);
  });
}

export type SiteFault =
  | { kind: 'rate'; retryAfter?: string | null }
  | { kind: 'login' }
  | { kind: 'person' }
  | { kind: 'failure' };

const doubled = (base: number, count: number): number => Math.min(base * 2 ** (count - 1), SITE_WAIT_MAX_MS);

function apply(held: Stored, fault: SiteFault, now: number): SiteRecord {
  const record: SiteRecord = { ...held };
  // A probe's hold is not a stop: what it meets decides anew.
  if (record.probing) {
    delete record.probing;
    record.until = now;
  }
  const stopped = stopOf(record, now);
  const extend = (why: SiteStopWhy, until: number): void => {
    if (record.until !== undefined && record.until >= until && stopOf(record, now)) return;
    record.why = why;
    record.until = until;
  };
  if (fault.kind === 'rate') {
    // A second report of the same stop is not a second 429 in a row.
    if (stopped?.why !== 'rate-limited') record.rate = (record.rate ?? 0) + 1;
    const asked = parseRetryAfterMs(fault.retryAfter ?? undefined, now, RETRY_AFTER_MAX_MS) ?? 0;
    const own = stopped?.why === 'rate-limited' ? 0 : doubled(SITE_LIMIT_BASE_MS, record.rate!);
    extend('rate-limited', now + Math.max(asked, own));
  } else if (fault.kind === 'login') {
    if (stopped?.why !== 'login-refused') {
      record.login = (record.login ?? 0) + 1;
      extend('login-refused', now + doubled(SITE_LIMIT_BASE_MS, record.login));
    }
  } else if (fault.kind === 'person') {
    record.person = true;
    extend('needs-a-person', now + SITE_PERSON_WAIT_MS);
  } else {
    record.fails = (record.fails ?? 0) + 1;
    if (!stopped && (record.fails >= SITE_BREAKER_FAILURES || record.why !== undefined)) {
      record.opens = (record.opens ?? 0) + 1;
      extend('failures', now + doubled(SITE_BREAKER_BASE_MS, record.opens));
    }
  }
  // Until a success, a site that wanted a person is not asked sooner than that.
  if (record.person && (record.until ?? 0) < now + SITE_PERSON_WAIT_MS && !stopped) {
    record.why = 'needs-a-person';
    record.until = now + SITE_PERSON_WAIT_MS;
  }
  return record;
}

export function siteFailed(store: BackfillStore, platform: string, fault: SiteFault, now: number): Promise<void> {
  return change(store, platform, async () => {
    const held = await load(store, platform);
    const next = apply(held, fault, now);
    await put(store, platform, next);
    if ((next.rate ?? 0) > (held?.rate ?? 0)) {
      await updateDaily(store, platform, dayKeyOf(now), (day) => { day.limits = (day.limits ?? 0) + 1; });
    }
    const stop = stopOf(next, now);
    if (stop) console.info(`[chat-stasher] requests to ${platform} stopped: ${stop.why}`);
  });
}

const CHALLENGE = /cf[-_]chl|challenge-platform|cf-mitigated|just a moment|turnstile|captcha|arkose|verify you are (?:a )?human/i;

/** A check meant for a person, where an API answer was due. */
export function isChallenge(status: number, body: string): boolean {
  const html = /^\s*</.test(body);
  if (status >= 200 && status < 300) return html;
  if (status === 403) return html || CHALLENGE.test(body.slice(0, 20_000));
  return (status === 429 || status === 503) && html && CHALLENGE.test(body.slice(0, 20_000));
}

/**
 * What one answer means for the platform. `neutral` = an ordinary answer about one
 * thing (gone, or still being saved) that is neither a fault nor proof of health.
 */
export type SiteVerdict = SiteFault | { kind: 'ok' } | { kind: 'neutral' };

export function judgeAnswer(url: string, status: number, body: string, retryAfter?: string | null): SiteVerdict {
  if (isChallenge(status, body)) return { kind: 'person' };
  if (status === 429) return { kind: 'rate', retryAfter };
  if (status === 401) return { kind: 'login' };
  if (status >= 200 && status < 300) return { kind: 'ok' };
  // The transcript route answers 503 while it is still saving a call.
  if (status === 404 || status === 409 || status === 410 || (status === 503 && url.endsWith('/transcript'))) {
    return { kind: 'neutral' };
  }
  return { kind: 'failure' };
}

/** Errors thrown before a request leaves this browser. */
function neverSent(message: string): boolean {
  return ['chatgpt-account-header-unavailable', 'org-unresolved', 'org-ambiguous', 'scope-mismatch'].includes(message)
    || (message.startsWith('refused') && !message.includes('response'));
}

export interface SiteGuard {
  stopped(): Promise<boolean>;
  /** The last answer was a 2xx that could not be understood: a failure after all. */
  bad(): Promise<void>;
}

/** Every request through the returned port obeys and feeds the platform's stop. */
export function guardSite(port: HttpPort, store: BackfillStore, platform: string, now: () => number): HttpPort {
  if (port.site) return port;
  /** What was held before the last success, so that `bad` can undo it. */
  let undo: { before: Stored } | null = null;
  const through = async <T extends HttpResponse>(
    send: () => Promise<T>, judge: (res: T) => SiteVerdict,
  ): Promise<T> => {
    undo = null;
    const claim = await claimSite(store, platform, now());
    if (claim.stop) throw new SiteStopped(claim.stop);
    let res: T;
    try {
      res = await send();
    } catch (error) {
      if (neverSent((error as Error).message)) await releaseSite(store, platform, claim.before);
      else await siteFailed(store, platform, { kind: 'failure' }, now());
      throw error;
    }
    const verdict = judge(res);
    if (verdict.kind === 'ok') {
      await siteSucceeded(store, platform);
      undo = { before: claim.before };
    } else if (verdict.kind === 'neutral') {
      await releaseSite(store, platform, claim.before);
    } else {
      await siteFailed(store, platform, verdict, now());
      // A challenge is no answer about this conversation or this account: nobody
      // downstream is to judge it.
      if (verdict.kind === 'person') throw new SiteStopped((await siteStop(store, platform, now()))!);
    }
    return res;
  };
  const guarded: HttpPort = (url, init) => through(
    () => (init === undefined ? port(url) : port(url, init)),
    (res) => judgeAnswer(url, res.status, res.text, res.retryAfter),
  );
  if (port.dotFile) {
    guarded.dotFile = (url) => through(() => port.dotFile!(url), (res) => {
      if (res.challenge) return { kind: 'person' };
      // The bytes come from another host: a failure there is a failure all the same.
      if (res.file?.kind === 'failed' && res.file.status !== 404) {
        return res.file.status === 429 ? { kind: 'rate' } : { kind: 'failure' };
      }
      return judgeAnswer(url, res.status, res.text, res.retryAfter);
    });
  }
  guarded.site = {
    stopped: async () => (await siteStop(store, platform, now())) !== null,
    bad: async () => {
      if (!undo) return;
      const { before } = undo;
      undo = null;
      await releaseSite(store, platform, before);
      await siteFailed(store, platform, { kind: 'failure' }, now());
    },
  };
  // The identity reads can themselves ask the site (the session): not while stopped.
  if (port.chatgptAccountIdentity) {
    guarded.chatgptAccountIdentity = async () => (
      await guarded.site!.stopped() ? null : port.chatgptAccountIdentity!());
  }
  if (port.chatgptWorkspace) guarded.chatgptWorkspace = () => port.chatgptWorkspace!();
  if (port.claudeAccountIdentity) guarded.claudeAccountIdentity = (url) => port.claudeAccountIdentity!(url);
  return guarded;
}

const WORDS: Record<SiteStopWhy, string> = {
  'rate-limited': 'rate limited', 'login-refused': 'login refused',
  'needs-a-person': 'needs a person', failures: 'repeated failures',
};

export interface PlatformStop extends SiteStop { platform: string }

/** The stops in force among these storage entries. */
export function siteStops(entries: ReadonlyArray<readonly [string, unknown]>, now: number): PlatformStop[] {
  return entries.flatMap(([key, value]) => {
    const stop = key.startsWith(SITE_STOP_PREFIX) ? stopOf(recordOf(value), now) : null;
    return stop ? [{ platform: key.slice(SITE_STOP_PREFIX.length), ...stop }] : [];
  });
}

interface StatusRow {
  platform: string;
  captured_by_this_browser: number;
  pending: number;
  paused_reason: string | null;
}

/** Every row of a stopped platform (its Dot rows included) says so, with the next try. */
export function withSiteStops<T extends StatusRow>(rows: T[], stops: readonly PlatformStop[]): Array<T | StatusRow> {
  const out: Array<T | StatusRow> = [...rows];
  for (const { platform, why, until } of stops) {
    const reason = `stopped: ${WORDS[why]}; next try ${new Date(until).toISOString()}`;
    const mine = out.filter((row) => row.platform === platform || row.platform.startsWith(`${platform}-`));
    for (const row of mine) row.paused_reason = reason;
    if (mine.length === 0) out.push({ platform, captured_by_this_browser: 0, pending: 0, paused_reason: reason });
  }
  return out;
}

/**
 * One request that is not made through an HttpPort (the organization question):
 * claim, ask, and record what came of it. `null` = stopped, nothing was asked.
 */
export async function askSite<T>(
  store: BackfillStore | null | undefined, platform: string, now: () => number,
  ask: () => Promise<T>, outcome: (answer: T) => SiteVerdict | null,
): Promise<T | null> {
  if (!store) return ask();
  const claim = await claimSite(store, platform, now());
  if (claim.stop) return null;
  let answer: T;
  try {
    answer = await ask();
  } catch (error) {
    if (neverSent((error as Error).message)) await releaseSite(store, platform, claim.before);
    else await siteFailed(store, platform, { kind: 'failure' }, now());
    throw error;
  }
  const verdict = outcome(answer);
  if (verdict === null || verdict.kind === 'neutral') await releaseSite(store, platform, claim.before);
  else await applyVerdict(store, platform, verdict, now());
  return answer;
}

export async function applyVerdict(store: BackfillStore, platform: string, verdict: SiteVerdict, now: number): Promise<void> {
  if (verdict.kind === 'ok') await siteSucceeded(store, platform);
  else if (verdict.kind !== 'neutral') await siteFailed(store, platform, verdict, now);
}

export type PageReply =
  | { ok: true; status: number; text: string; retryAfter?: string }
  | { ok: false; error: string };

/**
 * A request the page side makes on its own (not the user's): none while the
 * platform is stopped, and its answer counts like any other.
 */
export async function guardedPageRead<T extends PageReply>(
  held: () => Promise<boolean>, report: (verdict: SiteVerdict) => void,
  url: string, read: () => Promise<T>,
): Promise<T | { ok: false; error: 'site-stopped' }> {
  if (await held()) return { ok: false, error: 'site-stopped' };
  const reply = await read();
  if (reply.ok) report(judgeAnswer(url, reply.status, reply.text, reply.retryAfter));
  else if (!neverSent(reply.error)) report({ kind: 'failure' });
  return reply;
}

export const SITE_ANSWER_MESSAGE = 'cs-site-answer';

/** A verdict as it arrives from a content script; anything else is dropped. */
export function siteVerdictFrom(value: unknown): SiteVerdict | null {
  const v = value as { kind?: unknown; retryAfter?: unknown } | null | undefined;
  if (v?.kind === 'ok' || v?.kind === 'login' || v?.kind === 'person' || v?.kind === 'failure') return { kind: v.kind };
  if (v?.kind === 'rate') return { kind: 'rate', ...(typeof v.retryAfter === 'string' ? { retryAfter: v.retryAfter } : {}) };
  return null;
}
