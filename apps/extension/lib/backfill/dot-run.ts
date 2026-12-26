/**
 * One wake's worth of Dot archiving (lib/backfill/dot.ts holds what is read and
 * stored). It needs the login, the account identity and pacing, and nothing from
 * the history ledger, so a halted or unfinished history leg does not stop it.
 */
import type { CapturedFetch } from '../contract';
import { fingerprintedChatGptScope, fingerprintedChatGptWorkspace, chatGptWorkspaceScope } from './chatgpt-workspace';
import {
  DOT_STATE_PREFIX,
  DOT_WAITING_KEY,
  loadDotState,
  runDotSync,
  type Delivery,
  type DotFileReply,
  type DotReply,
  type DotSyncEnv,
} from './dot';
import { runDotAssets } from './dot-assets';
import { runDotCalls } from './dot-calls';
import type { DotFileResponse, HttpPort, HttpResponse, SinkOutcome } from './engine';
import { guardSite, SITE_LIMIT_BASE_MS, SITE_WAIT_MAX_MS, siteTroubled, SiteStopped } from './site-stop';
import { countHistory, historyHold, sharedPace, updateDaily } from './daily-budget';
import { drawDailyCap, Pacer, type Clock, type PacePlan } from './pace';
import { systemRandom, type RandomFn } from './random';
import type { BackfillStore } from './store';
import { dayKeyOf, parseRetryAfterMs, type AccountIdentity } from './types';

/** How long an unproven account pauses Dot requests the first time. */
export const DOT_UNPROVEN_PAUSE_MS = 30 * 60_000;

export interface DotJob {
  origin: string;
  store: BackfillStore;
  /** null = the account is not known: nothing is requested. */
  identity: AccountIdentity | null;
  http: HttpPort;
  clock: Clock;
  pace: PacePlan;
  random?: RandomFn;
  sink(captured: CapturedFetch): Promise<SinkOutcome | void>;
  /** false = messages and transcripts only in this run. */
  assets?: boolean;
}

export type DotJobResult = 'ran' | 'waiting-identity' | 'paused' | 'unreachable';

/** Errors the page side throws before a request leaves, when it cannot say whose it is. */
const IDENTITY_MISS = new Set(['chatgpt-account-header-unavailable', 'org-unresolved', 'org-ambiguous', 'scope-mismatch']);

export async function runDotJob(job: DotJob): Promise<DotJobResult> {
  const { store, identity, clock } = job;
  const wait = async (): Promise<DotJobResult> => {
    await store.save(DOT_WAITING_KEY, { at: clock.now() });
    return 'waiting-identity';
  };
  if (identity === null) return wait();
  if (await store.load(DOT_WAITING_KEY)) await store.remove(DOT_WAITING_KEY);

  const scope = fingerprintedChatGptScope(identity.value);
  const key = `${DOT_STATE_PREFIX}${scope}`;
  const state = await loadDotState(store, key);
  if (state === null) return 'paused';
  if (state.blocked && clock.now() < state.blocked.retryAt) return 'paused';
  const http = guardSite(job.http, store, 'chatgpt', () => clock.now());
  if (await http.site!.stopped()) return 'paused';

  const pacer = new Pacer(job.pace, clock, 'detail', state.lastAt ?? null, job.random ?? systemRandom,
    sharedPace(store, 'chatgpt', 'dot', () => dayKeyOf(clock.now())));
  let result: DotJobResult = 'ran';
  /** `base` doubles with each pause in a row, up to the cap; a longer `asked` wins. */
  const block = async (why: string, base: number, asked = 0): Promise<{ kind: 'end' }> => {
    const count = (state.blocked?.count ?? 0) + 1;
    const pauseMs = Math.max(asked, Math.min(base * 2 ** (count - 1), SITE_WAIT_MAX_MS));
    state.blocked = { at: clock.now(), count, why, retryAt: clock.now() + pauseMs };
    await store.save(key, state);
    console.warn(`[chat-stasher] Dot requests paused: ${why}`);
    result = 'paused';
    return { kind: 'end' };
  };

  /**
   * One request under every rule of this job. `cost` = how many requests the
   * cap must have room for (a file is two: its metadata, then its bytes).
   */
  const ask = async <T extends HttpResponse>(
    send: () => Promise<T>, fresh: boolean, cost: number,
  ): Promise<{ kind: 'res'; res: T } | { kind: 'failed'; why: string; status?: number } | { kind: 'end' }> => {
    // Once paused, waiting or cut off from the archive, this run asks nothing more.
    if (result !== 'ran') return { kind: 'end' };
    // Dot requests are counted on the platform's one daily counter.
    const day = dayKeyOf(clock.now());
    const hasDots = Object.keys(state.rooms).length > 0;
    const today = await updateDaily(store, 'chatgpt', day, (budget) => {
      budget.cap ??= drawDailyCap(job.pace.maxPerDay, job.random ?? systemRandom, job.pace.dailyCapBand) ?? undefined;
      if (hasDots) budget.hasDots = true;
    });
    if (job.pace.maxPerDay !== null) {
      const cap = Math.min(today.cap ?? job.pace.maxPerDay, job.pace.maxPerDay);
      if (today.count + cost - 1 >= cap) return { kind: 'end' };
      if (!fresh && historyHold('chatgpt', today, cap, clock.now(), cost)) return { kind: 'end' };
    } else if (!fresh && historyHold('chatgpt', today, null, clock.now())) {
      return { kind: 'end' };
    }
    await pacer.gate();
    state.lastAt = pacer.lastAt ?? undefined;
    await updateDaily(store, 'chatgpt', day, (budget) => {
      if (fresh) {
        budget.count += 1;
        budget.dots += 1;
      } else {
        countHistory(budget, clock.now());
      }
    });
    await store.save(key, state);
    let res: T;
    try {
      res = await send();
    } catch (error) {
      if (error instanceof SiteStopped) {
        result = 'paused';
        return { kind: 'end' };
      }
      if (IDENTITY_MISS.has((error as Error).message)) {
        result = await wait();
        return { kind: 'end' };
      }
      return { kind: 'failed', why: 'transport-error' };
    }
    // The download behind a file is a request of its own.
    if ((res as DotFileResponse).downloaded) {
      await updateDaily(store, 'chatgpt', day, (budget) => { countHistory(budget, clock.now()); });
    }
    // A 403 here may only mean that this account has no access to Dots.
    if (res.status === 403) return { kind: 'failed', why: 'HTTP 403', status: 403 };
    if (res.status === 401) return block('HTTP 401: the login was refused', SITE_LIMIT_BASE_MS);
    // Nothing is stored unless the request is proven to have gone out as this account.
    const sent = res.chatgptAccountIdentity;
    if (!sent || sent.value !== identity.value || sent.saltId !== identity.saltId) {
      return block('the response was not proven to be for this account', DOT_UNPROVEN_PAUSE_MS);
    }
    if (res.status === 429) {
      return block('HTTP 429', SITE_LIMIT_BASE_MS, parseRetryAfterMs(res.retryAfter, clock.now()) ?? 0);
    }
    if (res.status < 200 || res.status > 299) return { kind: 'failed', why: `HTTP ${res.status}`, status: res.status };
    delete state.blocked;
    return { kind: 'res', res };
  };

  /** Requests made or wanted so far: the assets wait for a run with none before them. */
  let wanted = 0;
  const get = async (url: string, _sessionId: string, fresh: boolean): Promise<DotReply> => {
    wanted += 1;
    const reply = await ask(() => http(url, { method: 'GET' }), fresh, 1);
    return reply.kind === 'res' ? { kind: 'ok', text: reply.res.text } : reply;
  };
  const file = async (url: string): Promise<DotFileReply> => {
    const reply = await ask(() => http.dotFile!(url), false, 2);
    if (reply.kind !== 'res') return reply;
    return { kind: 'ok', file: reply.res.file ?? { kind: 'unreadable' } };
  };

  const env: DotSyncEnv = {
    origin: job.origin,
    scope,
    workspace: chatGptWorkspaceScope(fingerprintedChatGptWorkspace(identity.value))!,
    store,
    now: () => clock.now(),
    get,
    ...(http.dotFile ? { file } : {}),
    bad: () => http.site!.bad(),
    deliver: async (captured): Promise<Delivery> => {
      const outcome = await job.sink(captured);
      if (!outcome || (outcome.retryLater !== true && outcome.saved === true
        && (outcome.sessionId === undefined || outcome.sessionId === captured.sessionId))) return 'stored';
      console.warn(`[chat-stasher] a Dot page was not stored: ${outcome.reason ?? 'not saved'}`);
      if (outcome.retryLater !== true) return 'refused';
      result = 'unreachable';
      return 'unreachable';
    },
  };
  await runDotSync(env, state);
  await runDotCalls(env, state);
  // Topics, tasks and files never compete: only a run with nothing else to ask,
  // and only while the platform has no unresolved fault, so that they are never
  // the probe after a stop or the second failure in a row.
  if (job.assets !== false && result === 'ran' && wanted === 0 && !(await siteTroubled(store, 'chatgpt'))) {
    await runDotAssets(env, state);
  }
  return result;
}
