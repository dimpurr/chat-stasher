/**
 * One stop per platform for everything that asks a site (ADR-014: on a limit or
 * a changed interface, stop and show it). Simulated clock, synthetic bodies.
 */
import { afterEach, describe, expect, it, vi } from 'vitest';
import { runBackfill, type HttpPort, type HttpResponse } from '../lib/backfill/engine';
import { runDotJob } from '../lib/backfill/dot-run';
import { dotStatusRows, type DotState } from '../lib/backfill/dot';
import { memoryStore, type BackfillStore } from '../lib/backfill/store';
import { openLedger } from '../lib/backfill/ledger';
import { withLimitsToday } from '../lib/backfill/daily-budget';
import { dayKeyOf } from '../lib/backfill/types';
import { DEEPSEEK_LIST_PATH } from '../lib/backfill/enumerate';
import { fingerprintedChatGptScope } from '../lib/backfill/chatgpt-workspace';
import { DEFAULT_PACE, type Clock } from '../lib/backfill/pace';
import type { CapturedFetch } from '../lib/contract';
import { popupText, renderPopup, collectSiteStops } from '../lib/popup-view';
import { CHATGPT_TEST_ACCOUNT_IDENTITY, withChatGptLeaseIdentity } from './chatgpt-lease-fixtures';

const ORIGIN = 'https://chatgpt.com';
const MIN = 60_000;
const HOUR = 60 * MIN;
const START = new Date(2026, 11, 24, 10, 0, 0).getTime();
const FP = CHATGPT_TEST_ACCOUNT_IDENTITY.value;
const ACCOUNT = fingerprintedChatGptScope(FP);
const ME = 'user-synthetic-me';
const STOP_KEY = 'cs_site_stop_v1:chatgpt';

type Kind = 'list' | 'body' | 'dot-list' | 'room' | 'messages' | 'transcript' | 'other';
type Fault = { status: number; text?: string; retryAfter?: string } | 'throw';

function kindOf(path: string): Kind {
  if (path === '/backend-api/conversations') return 'list';
  if (path.startsWith('/backend-api/conversation/')) return 'body';
  if (path === '/backend-api/tbo') return 'dot-list';
  if (path.endsWith('/transcript')) return 'transcript';
  if (path.endsWith('/messages')) return 'messages';
  return path.startsWith('/backend-api/messaging/rooms/') ? 'room' : 'other';
}

function world(calls = 1) {
  let t = START;
  const clock: Clock = { now: () => t, async sleep(ms: number) { t += ms; } };
  const asked: Array<{ kind: Kind; at: number }> = [];
  const faults: Partial<Record<Kind, Fault>> = {};
  const store = memoryStore();
  const card = (i: number) => ({
    id: `m${i}`, created_at: '2026-12-10T00:00:00Z', role: 'user', account_user_id: ME,
    content: { text: '', attachments: [{ type: 'call', call_id: `rtc_${i}`, ended_at: '2026-12-10T05:00:00Z', duration_ms: 1000 }] },
  });
  const http = async (url: string): Promise<HttpResponse> => {
    const u = new URL(url);
    const kind = kindOf(u.pathname);
    asked.push({ kind, at: t });
    const fault = faults[kind];
    if (fault === 'throw') throw new Error('synthetic transport failure');
    const reply = (body: unknown): HttpResponse => ({
      status: fault?.status ?? 200,
      text: fault?.text ?? (fault ? '{}' : JSON.stringify(body)),
      ...(fault?.retryAfter ? { retryAfter: fault.retryAfter } : {}),
      chatgptAccountIdentity: CHATGPT_TEST_ACCOUNT_IDENTITY,
    });
    if (kind === 'list') return reply({ items: [], total: 0, limit: 100, offset: 0 });
    if (kind === 'body') {
      const id = u.pathname.split('/').at(-1)!;
      return reply({ conversation_id: id, current_node: 'n', mapping: { n: { id: 'n', message: { content: { parts: ['x'] } } } } });
    }
    if (kind === 'dot-list') {
      return reply({ items: [{ id: 'dot~a', display_name: 'Dot', messaging_room_id: 'room-a', owner_account_user_id: ME }], cursor: null });
    }
    if (kind === 'room') return reply({ members: [{ account_user_id: ME }, { account_user_id: 'bot' }] });
    if (kind === 'messages') return reply({ items: u.searchParams.has('before') ? [] : Array.from({ length: calls }, (_, i) => card(i)) });
    if (kind === 'transcript') return reply({ messages: [], transcript_status: 'ready' });
    if (u.pathname.endsWith('/activity/topics')) return reply({ data: [], next_cursor: null });
    return reply({ items: [], cursor: null });
  };
  const sink = async (c: CapturedFetch) => ({ saved: true, sessionId: c.sessionId });
  const history = (scope: string) => runBackfill({
    platform: 'chatgpt', origin: ORIGIN, scope, store, http: withChatGptLeaseIdentity(http), clock, sink, maxDetails: 1,
  });
  const dot = () => runDotJob({
    origin: ORIGIN, store, identity: CHATGPT_TEST_ACCOUNT_IDENTITY, clock, sink, pace: DEFAULT_PACE.detail,
    http: Object.assign((url: string) => http(url), { chatgptAccountIdentity: async () => CHATGPT_TEST_ACCOUNT_IDENTITY }) as HttpPort,
  });
  const seed = async (scope: string, platform = 'chatgpt') => {
    const opened = await openLedger(store, platform, scope);
    if (!opened.ok) throw new Error('fixture');
    opened.state.pending = Array.from({ length: 30 }, (_, i) => `conv-${scope.slice(-3)}-${i}`);
    opened.state.enumCursor = { offset: 30, complete: true };
    await opened.ledger.save(opened.state);
  };
  const later = (ms: number) => { t += ms; };
  const stop = async () => (await store.load(STOP_KEY)) as { until: number; why: string } | null;
  const everyAsker = async () => {
    await history('default');
    await history(ACCOUNT);
    await history('fresh-scope-that-lists');
    await dot();
  };
  return { clock, asked, faults, store, history, dot, seed, later, stop, everyAsker, now: () => t };
}

async function seeded(calls = 1) {
  const w = world(calls);
  await w.seed('default');
  await w.seed(ACCOUNT);
  return w;
}

describe('a 429 stops every asker of the platform', () => {
  const triggers: Array<[string, Kind, (w: ReturnType<typeof world>) => Promise<unknown>]> = [
    ['the default ledger', 'body', (w) => w.history('default')],
    ['the account ledger', 'body', (w) => w.history(ACCOUNT)],
    ['a history list', 'list', (w) => w.history('fresh-scope-that-lists')],
    ['Dot messages', 'messages', (w) => w.dot()],
    ['a call transcript', 'transcript', (w) => w.dot()],
  ];

  it.each(triggers)('seen by %s', async (_name, kind, trigger) => {
    const w = await seeded();
    w.faults[kind] = { status: 429 };
    await trigger(w);
    expect(w.asked.at(-1)!.kind).toBe(kind);
    expect((await w.stop())!.why).toBe('rate-limited');
    const sent = w.asked.length;
    delete w.faults[kind];
    w.later(14 * MIN);
    await w.everyAsker();
    expect(w.asked).toHaveLength(sent);
    w.later(2 * MIN);
    await w.everyAsker();
    expect(w.asked.length).toBeGreaterThan(sent);
    expect(await w.stop()).toBeNull();
  });

  it('a second one on the same day, after a success in between, leaves history for tomorrow and Dot running', async () => {
    const w = await seeded();
    const limited = async () => {
      w.faults.body = { status: 429 };
      await w.history('default');
      delete w.faults.body;
      w.later(16 * MIN);
    };
    for (let i = 0; i < 3; i += 1) await w.dot();
    w.later(HOUR);
    await limited();
    await w.history('default');
    expect(w.asked.at(-1)!.kind).toBe('body');
    expect(await w.stop()).toBeNull();
    await limited();
    const rows = [{ platform: 'chatgpt', paused_reason: null }, { platform: 'grok', paused_reason: null }];
    const today = [['cs_daily_v1:chatgpt', await w.store.load('cs_daily_v1:chatgpt')]] as const;
    expect(withLimitsToday(rows, today, dayKeyOf(w.now())).map((row) => row.paused_reason))
      .toEqual(['rate limited 2 time(s) today; history goes on tomorrow', null]);
    const sent = w.asked.length;
    for (const scope of ['default', ACCOUNT, 'fresh-scope-that-lists']) {
      expect((await w.history(scope)).stopped).toBe('limited-today');
    }
    expect(w.asked).toHaveLength(sent);
    await w.dot();
    expect(w.asked.slice(sent).map((a) => a.kind)).toContain('messages');
    w.later(24 * HOUR);
    await w.history('default');
    expect(w.asked.at(-1)!.kind).toBe('body');
  });

  it.each([['3600', HOUR], ['60', 15 * MIN], [undefined, 15 * MIN]])(
    'Retry-After %s: the longer of it and 15 min', async (retryAfter, wait) => {
      const w = await seeded();
      w.faults.body = { status: 429, ...(retryAfter ? { retryAfter } : {}) };
      await w.history('default');
      expect((await w.stop())!.until).toBe(w.asked.at(-1)!.at + wait);
    });

  it('doubles with each 429 in a row up to 12 h, and one success starts over', async () => {
    const w = await seeded();
    w.faults['dot-list'] = { status: 429 };
    const waits: number[] = [];
    for (let i = 0; i < 8; i += 1) {
      await w.dot();
      const stop = (await w.stop())!;
      waits.push((stop.until - w.asked.at(-1)!.at) / MIN);
      w.later(stop.until - w.now() + 13 * HOUR);
    }
    expect(waits).toEqual([15, 30, 60, 120, 240, 480, 720, 720]);
    delete w.faults['dot-list'];
    await w.dot();
    expect(await w.stop()).toBeNull();
  });

  it('is kept across a restart', async () => {
    const w = await seeded();
    w.faults.body = { status: 429 };
    await w.history('default');
    const saved = structuredClone(await w.stop());
    vi.resetModules();
    const fresh = await import('../lib/backfill/site-stop');
    const store: BackfillStore = memoryStore();
    await store.save(STOP_KEY, saved);
    expect(await fresh.siteStop(store, 'chatgpt', w.now() + MIN)).toMatchObject({ why: 'rate-limited' });
    const port = fresh.guardSite(async () => { throw new Error('must not be sent'); }, store, 'chatgpt', () => w.now() + MIN);
    await expect(port(`${ORIGIN}/backend-api/conversations`)).rejects.toThrow('site-stopped');
  });

  it('leaves the other platforms alone', async () => {
    const w = await seeded();
    w.faults.body = { status: 429 };
    await w.history('default');
    let asked = 0;
    await runBackfill({
      platform: 'deepseek', origin: 'https://chat.deepseek.com', scope: 'd', store: w.store, clock: w.clock,
      http: async (url) => {
        asked += 1;
        expect(new URL(url).pathname).toBe(DEEPSEEK_LIST_PATH);
        return { status: 200, text: JSON.stringify({ code: 0, data: { biz_code: 0, biz_data: { has_more: false, chat_sessions: [] } } }) };
      },
    });
    expect(asked).toBe(1);
  });

  it('Dot’s own pause doubles too', async () => {
    const w = await seeded();
    w.faults['dot-list'] = { status: 429 };
    const pauses: number[] = [];
    for (let i = 0; i < 3; i += 1) {
      await w.dot();
      const state = (await w.store.load(`cs_dot_v1:${ACCOUNT}`)) as DotState;
      pauses.push((state.blocked!.retryAt - state.blocked!.at) / MIN);
      w.later(13 * HOUR);
    }
    expect(pauses).toEqual([15, 30, 60]);
  });
});

describe('a 401 makes every asker of the account wait', () => {
  it.each<[Kind]>([['body'], ['transcript'], ['messages']])('seen on %s', async (kind) => {
    const w = await seeded();
    w.faults[kind] = { status: 401 };
    await (kind === 'body' ? w.history('default') : w.dot());
    expect((await w.stop())!).toMatchObject({ why: 'login-refused', until: w.asked.at(-1)!.at + 15 * MIN });
    const sent = w.asked.length;
    w.later(14 * MIN);
    await w.everyAsker();
    expect(w.asked).toHaveLength(sent);
  });
});

describe('a check meant for a person', () => {
  const pages: Array<[string, Fault]> = [
    ['an HTML page instead of JSON', { status: 200, text: '<!DOCTYPE html><title>Just a moment...</title>' }],
    ['a 403 with a challenge marker', { status: 403, text: '{"detail":"cf-chl required"}' }],
  ];

  it.each(pages)('%s: the platform stops, asked again no sooner than 6 h', async (_name, fault) => {
    const w = await seeded();
    w.faults.body = fault;
    w.faults.list = fault;
    w.faults['dot-list'] = fault;
    const from = w.now();
    for (; w.now() < from + 48 * HOUR; w.later(10 * MIN)) await w.everyAsker();
    const gaps = w.asked.slice(1).map((a, i) => a.at - w.asked[i]!.at);
    expect(Math.min(...gaps)).toBeGreaterThanOrEqual(6 * HOUR);
    expect(w.asked.length).toBeLessThanOrEqual(8);
    expect((await w.stop())!.why).toBe('needs-a-person');
    // Nothing was judged: the ledger carries no halt and no suspension.
    const ledger = await openLedger(w.store, 'chatgpt', 'default');
    expect(ledger.ok && ledger.state.halted).toBeFalsy();
    expect(ledger.ok && ledger.state.suspended).toBeFalsy();
    w.faults.body = undefined;
    w.faults.list = undefined;
    w.faults['dot-list'] = undefined;
    w.later(6 * HOUR);
    await w.history('default');
    expect(await w.stop()).toBeNull();
  });
});

describe('the circuit breaker', () => {
  it.each<[string, Fault]>([
    ['5xx', { status: 500 }],
    ['a transport error', 'throw'],
    ['422', { status: 422 }],
    ['an unknown shape', { status: 200, text: '{"surprise":true}' }],
  ])('3 failures in a row (%s) open it for 30 min', async (_name, fault) => {
    const w = await seeded();
    w.faults['dot-list'] = fault;
    for (let i = 0; i < 3; i += 1) {
      expect(await w.stop().then((s) => s?.why)).toBeUndefined();
      await w.dot();
      if (i < 2) w.later(13 * HOUR);
    }
    expect((await w.stop())!).toMatchObject({ why: 'failures', until: w.asked.at(-1)!.at + 30 * MIN });
    const sent = w.asked.length;
    w.later(29 * MIN);
    await w.everyAsker();
    expect(w.asked).toHaveLength(sent);
  });

  it('counts across askers: 28 calls do not fail one by one', async () => {
    const w = await seeded(28);
    w.faults.transcript = { status: 500 };
    for (let i = 0; i < 6; i += 1) await w.dot();
    expect(w.asked.filter((a) => a.kind === 'transcript')).toHaveLength(3);
  });

  it('sends one probe; a failed probe doubles the wait, a good one closes it', async () => {
    const w = await seeded(28);
    w.faults.transcript = { status: 500 };
    for (let i = 0; i < 3; i += 1) await w.dot();
    const transcripts = () => w.asked.filter((a) => a.kind === 'transcript');
    const waits: number[] = [];
    for (let round = 0; round < 3; round += 1) {
      const stop = (await w.stop())!;
      w.later(stop.until - w.now() + MIN);
      const sent = w.asked.length;
      w.faults.body = { status: 500 };
      await w.everyAsker();
      expect(w.asked.length - sent).toBe(1);
      waits.push(((await w.stop())!.until - w.asked.at(-1)!.at) / MIN);
    }
    expect(waits).toEqual([60, 120, 240]);
    delete w.faults.transcript;
    delete w.faults.body;
    w.later((await w.stop())!.until - w.now() + MIN);
    const before = transcripts().length;
    await w.history('default');
    expect(await w.stop()).toBeNull();
    await w.dot();
    expect(transcripts().length).toBeGreaterThan(before);
  });

  it('an ordinary answer about one thing is not a failure', async () => {
    const w = await seeded(9);
    w.faults.transcript = { status: 404 };
    for (let i = 0; i < 4; i += 1) await w.dot();
    expect(w.asked.filter((a) => a.kind === 'transcript')).toHaveLength(9);
    expect(await w.stop()).toBeNull();
  });
});

describe('what a person sees', () => {
  it('the status rows and the popup give the reason and the next try', async () => {
    const w = await seeded();
    w.faults.transcript = { status: 429 };
    await w.dot();
    const until = (await w.stop())!.until;
    const { siteStops, withSiteStops } = await import('../lib/backfill/site-stop');
    const snapshot = { [STOP_KEY]: await w.stop() };
    const rows = withSiteStops(
      await dotStatusRows([`cs_dot_v1:${ACCOUNT}`], (key) => w.store.load(key), w.now()),
      siteStops(Object.entries(snapshot), w.now()),
    );
    expect(rows.map((r) => r.platform)).toEqual(['chatgpt-dot', 'chatgpt-dot-calls']);
    const reason = `stopped: rate limited; next try ${new Date(until).toISOString()}`;
    expect(rows.every((r) => r.paused_reason === reason && reason.length <= 120)).toBe(true);
    expect(withSiteStops([], siteStops(Object.entries(snapshot), w.now()))[0]).toMatchObject({ platform: 'chatgpt', paused_reason: reason });
    const text = popupText(renderPopup({
      enabled: true, block: null, state: null, target: null, failures: { entries: [], dropped: 0 }, now: w.now(),
      siteStops: collectSiteStops(snapshot, w.now()),
    }));
    expect(text).toContain('chatgpt: requests stopped (rate limited), next try');
    expect(text).toContain(new Date(until).toLocaleString());
    expect(collectSiteStops(snapshot, until)).toEqual([]);
  });
});

describe('a read the page side makes on its own', () => {
  it('is not made while stopped, and reports what it met', async () => {
    const { guardedPageRead } = await import('../lib/backfill/site-stop');
    const read = vi.fn(async () => ({ ok: true as const, status: 429, text: '{}', retryAfter: '7200' }));
    const reports: unknown[] = [];
    expect(await guardedPageRead(async () => true, (v) => reports.push(v), `${ORIGIN}/x`, read))
      .toEqual({ ok: false, error: 'site-stopped' });
    expect(read).not.toHaveBeenCalled();
    await guardedPageRead(async () => false, (v) => reports.push(v), `${ORIGIN}/x`, read);
    expect(reports).toEqual([{ kind: 'rate', retryAfter: '7200' }]);
  });

  const ORG = '11111111-2222-4333-8444-555555555555';
  const CONV = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee';

  async function claudeBridge(stored: Record<string, unknown>, status = 200) {
    vi.useFakeTimers();
    vi.stubGlobal('defineContentScript', (config: unknown) => config);
    const listeners: Array<(event: unknown) => void> = [];
    const gets: string[] = [];
    const sent: any[] = [];
    const location = { origin: 'https://claude.ai', pathname: `/chat/${CONV}`, href: `https://claude.ai/chat/${CONV}` };
    const fetchImpl = async (input: unknown) => {
      gets.push(String(input));
      return new Response(JSON.stringify({ chat_messages: [] }), { status });
    };
    const win = {
      location, fetch: fetchImpl, postMessage() {}, removeEventListener() {},
      addEventListener(name: string, fn: (event: unknown) => void) { if (name === 'message') listeners.push(fn); },
    };
    vi.stubGlobal('window', win);
    vi.stubGlobal('fetch', fetchImpl);
    vi.stubGlobal('document', {
      cookie: `lastActiveOrg=${ORG}`, documentElement: { appendChild() {} },
      createElement: () => ({ textContent: '', remove() {} }), visibilityState: 'visible', addEventListener() {},
    });
    const { withI18n } = await import('./i18n-harness');
    const api = withI18n({
      runtime: { id: 'mock', onMessage: { addListener() {} }, async sendMessage(m: unknown) { sent.push(m); } },
      storage: {
        local: {
          async get(defaults: Record<string, unknown>) {
            return Object.fromEntries(Object.entries(defaults).map(([k, v]) => [k, k in stored ? stored[k] : v]));
          },
          async set() {}, async remove() {},
        },
      },
    });
    vi.stubGlobal('browser', api);
    vi.stubGlobal('chrome', api);
    vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    vi.resetModules();
    const mod = await import('../entrypoints/dw-bridge.content');
    (mod.default as { main(): void }).main();
    for (const fn of listeners) fn({ source: win, origin: 'https://claude.ai', data: { type: '__chat_stasher_claude_rpc__', action: false } });
    await vi.advanceTimersByTimeAsync(60_000);
    return { reads: gets.filter((u) => u.includes('/chat_conversations/')), sent };
  }

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it('Claude’s own live read obeys its platform’s stop', async () => {
    const stored = { 'cs_site_stop_v1:claude': { why: 'rate-limited', until: Date.now() + HOUR, rate: 1 } };
    expect((await claudeBridge(stored)).reads).toEqual([]);
  });

  it('and tells the worker about a 429 it met', async () => {
    const b = await claudeBridge({}, 429);
    expect(b.reads).toHaveLength(1);
    expect(b.sent).toContainEqual({ type: 'cs-site-answer', verdict: { kind: 'rate', retryAfter: undefined } });
  });
});
