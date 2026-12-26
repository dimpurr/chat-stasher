/**
 * Transcripts of a Dot's voice calls (2026-12-24): the route, the record, every
 * status and its retries, and the move from state written before calls. Every
 * id and body is synthetic, in the measured shapes.
 */
import { describe, expect, it } from 'vitest';
import type { HttpResponse } from '../lib/backfill/engine';
import { runDotJob } from '../lib/backfill/dot-run';
import { dotStatusRows, dotSummary, type DotState } from '../lib/backfill/dot';
import { memoryStore } from '../lib/backfill/store';
import { countHistory, historyHold, readDaily, updateDaily } from '../lib/backfill/daily-budget';
import { checkBackfillRequest } from '../lib/backfill/tab-port';
import { coordinationSegmentForRequest } from '../lib/backfill/coordination';
import { needsChatgptAccountHeader, needsChatgptBearer } from '../lib/platform-auth';
import { fingerprintedChatGptScope } from '../lib/backfill/chatgpt-workspace';
import { dayKeyOf, type AccountIdentity } from '../lib/backfill/types';
import type { CapturedFetch } from '../lib/contract';
import { DEFAULT_PACE, type Clock, type PacePlan } from '../lib/backfill/pace';
import { popupText, renderPopup } from '../lib/popup-view';

const ORIGIN = 'https://chatgpt.com';
const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;
const FP = 'a'.repeat(64);
const KEY = `cs_dot_v1:${fingerprintedChatGptScope(FP)}`;
const IDENTITY = { value: FP, saltId: 'salt-synthetic', source: 'request-header-chatgpt-account-id' } as AccountIdentity;
const ME = 'user-synthetic-me';
const BOT = 'user-synthetic-dot';
const START = Date.parse('2026-12-24T01:00:00.000Z');
const OLD_PLACEHOLDER = '[call: its audio and transcript are not archived]';

const iso = (ms: number) => new Date(ms).toISOString();

/** A message carrying a call card, with the card keys measured live. */
function card(n: number, callId: string, over: Record<string, unknown> = {}) {
  return {
    ...said(n, ''),
    content: {
      text: '',
      attachments: [{
        attachment_id: `att-${callId}`, type: 'call', call_id: callId, connected_at: null,
        ended_at: '2026-12-10T05:37:00.000000Z', duration_ms: 203429, outcome: 'ended', transcript_status: 'partial',
        ...over,
      }],
    },
  };
}

function said(n: number, body = `text ${n}`) {
  return {
    id: `room-a-m${String(n).padStart(4, '0')}`,
    created_at: iso(Date.parse('2026-12-10T00:00:00.000Z') + n * MIN),
    role: 'user',
    account_user_id: n === 2 ? BOT : ME,
    content: { text: body, attachments: [] as unknown[] },
    reply_to: null, deleted_at: null as string | null, preview: '',
  };
}

const entry = (n: number, who: string, body = `spoken ${n}`) => ({
  id: `voice-${n}`, created_at: '2026-12-10T05:33:00Z', updated_at: '2026-12-10T05:33:00Z', role: 'user',
  account_user_id: who, content: { text: body, attachments: [] as unknown[] }, reactions: [], reply_to: null,
  deleted_at: null, inspector_url: 'https://example.invalid/inspect', request_id: 'r', preview: body,
});

type Transcript = { status: string; entries?: unknown[] } | { http: number };
const ready = (count = 2): Transcript => ({
  status: 'ready', entries: Array.from({ length: count }, (_, i) => entry(i, i % 2 ? BOT : ME)),
});

function world(messages: any[] = [said(1), said(2), card(3, 'rtc_one')], pace: PacePlan = DEFAULT_PACE.detail) {
  let t = START;
  const clock: Clock = { now: () => t, async sleep(ms: number) { t += ms; } };
  const asked: Array<{ path: string; at: number }> = [];
  const delivered: CapturedFetch[] = [];
  const transcripts: Record<string, Transcript> = {};
  const control = {
    fallback: ready() as Transcript,
    delivery: 'ok' as 'ok' | 'unreachable' | 'refused',
    onTranscript: null as null | ((call: string) => void),
  };
  const reply = (status: number, body: unknown): HttpResponse =>
    ({ status, text: JSON.stringify(body), chatgptAccountIdentity: IDENTITY });
  const http = Object.assign(async (url: string, init?: { method?: string; body?: unknown }): Promise<HttpResponse> => {
    if ((init?.method ?? 'GET') !== 'GET' || init?.body !== undefined) throw new Error('not a bodyless GET');
    const u = new URL(url);
    asked.push({ path: u.pathname, at: t });
    if (u.pathname === '/backend-api/tbo') {
      return reply(200, { items: [{ id: 'dot~a', display_name: 'Dot a', messaging_room_id: 'room-a', owner_account_user_id: ME }], cursor: null });
    }
    const call = /^\/backend-api\/tbo\/dot~a\/voice\/calls\/([^/]+)\/transcript$/.exec(u.pathname)?.[1];
    if (call) {
      const found = transcripts[call] ?? control.fallback;
      control.onTranscript?.(call);
      if ('http' in found) return reply(found.http, { detail: 'synthetic' });
      return reply(200, { messages: found.entries ?? [], transcript_status: found.status });
    }
    if (!u.pathname.endsWith('/messages')) {
      return reply(200, { id: 'room-a', aeon_id: 'dot~a', members: [{ account_user_id: ME, name: 'Me' }, { account_user_id: BOT, name: 'Dot a' }] });
    }
    const before = u.searchParams.get('before');
    const end = before === null ? messages.length : messages.findIndex((m) => m.id === before);
    return reply(200, { items: messages.slice(Math.max(0, end - 32), Math.max(0, end)) });
  }, { chatgptAccountIdentity: async () => IDENTITY });
  const store = memoryStore();
  const tick = async (after = 5 * MIN) => {
    t += after;
    return runDotJob({
      origin: ORIGIN, store, identity: IDENTITY, http, clock, pace,
      sink: async (captured) => {
        if (control.delivery === 'unreachable') return { saved: false, reason: 'host-unavailable', retryLater: true };
        if (control.delivery === 'refused') return { saved: false, reason: 'refused' };
        delivered.push(captured);
        return { saved: true, sessionId: captured.sessionId };
      },
    });
  };
  const run = async (ticks: number, after?: number) => {
    let result = await tick(after);
    for (let i = 1; i < ticks; i += 1) result = await tick(after);
    return result;
  };
  /** Run for a span of simulated time. */
  const elapse = async (span: number, step = 5 * MIN) => {
    for (const until = t + span; t < until;) await tick(step);
  };
  const bodies = () => delivered.map((c) => JSON.parse(c.text) as Record<string, any>);
  const records = (call?: string) => bodies()
    .filter((b) => b.schema === 'chat-stasher/dot-call@1' && (call === undefined || b.call_id === call));
  const transcriptAsks = () => asked.filter((a) => a.path.endsWith('/transcript'));
  const state = async () => (await store.load(KEY)) as DotState;
  const counts = async () => dotSummary(await state())!.calls!;
  return { tick, run, elapse, store, asked, delivered, transcripts, control, messages, bodies, records, transcriptAsks, state, counts, now: () => t };
}

/** The waits between successive requests, in units, rounded down. */
const waits = (asks: Array<{ at: number }>, unit: number) => asks.slice(1).map((a, i) => Math.floor((a.at - asks[i]!.at) / unit));

describe('the transcript route', () => {
  const path = '/backend-api/tbo/dot~a/voice/calls/rtc_u1/transcript';

  it('is admitted as a GET with the account headers', () => {
    expect(checkBackfillRequest({ url: ORIGIN + path }, ORIGIN).ok).toBe(true);
    expect(needsChatgptBearer(ORIGIN + path, ORIGIN)).toBe(true);
    expect(needsChatgptAccountHeader(ORIGIN + path, ORIGIN)).toBe(true);
    expect(coordinationSegmentForRequest('chatgpt', ORIGIN + path)).toBe('detail');
  });

  it.each([
    '/backend-api/tbo/dot~a/voice/calls',
    '/backend-api/tbo/dot~a/voice/calls/rtc_u1',
    '/backend-api/tbo/dot~a/voice/calls/rtc_u1/attach',
    '/backend-api/tbo/dot~a/voice/calls/rtc_u1/stop',
    `${path}?x=1`,
    `${path}/more`,
  ])('refuses %s', (other) => {
    expect(checkBackfillRequest({ url: ORIGIN + other }, ORIGIN).ok).toBe(false);
  });

  it('is never a POST', () => {
    expect(checkBackfillRequest({ url: ORIGIN + path, method: 'POST', body: '{}', contentType: 'application/json' }, ORIGIN).ok).toBe(false);
  });
});

describe('the record', () => {
  it('holds the call, its speakers and the entries in order, with no invented time', async () => {
    const file = entry(2, 'user-synthetic-stranger');
    file.content.attachments = [{ type: 'file', file_id: 'f', download_url: 'https://signed.invalid/x' }];
    const w = world();
    w.transcripts.rtc_one = { status: 'ready', entries: [entry(0, ME), entry(1, BOT), file] };
    await w.run(3);
    const [record] = w.records();
    expect(record).toEqual({
      schema: 'chat-stasher/dot-call@1', call_id: 'rtc_one', card_message_id: 'room-a-m0003',
      started_at: '2026-12-10T05:33:36.571Z', started_at_computed: true,
      ended_at: '2026-12-10T05:37:00.000000Z', duration_ms: 203429, outcome: 'ended',
      transcript_status: 'ready', card_transcript_status: 'partial', revision: 1,
      entries: [
        expect.objectContaining({ id: 'voice-0', index: 0, role: 'user', text: 'spoken 0', attachments: [], deleted_at: null }),
        expect.objectContaining({ id: 'voice-1', index: 1, role: 'assistant' }),
        expect.objectContaining({ id: 'voice-2', index: 2, role: 'unknown', attachments: [{ kind: 'file' }] }),
      ],
    });
    expect(Object.keys(record!.entries[0]).sort()).toEqual(['attachments', 'deleted_at', 'id', 'index', 'role', 'sender_ref', 'text']);
    const sent = w.delivered.find((c) => c.text.includes('dot-call'))!;
    expect(sent.sessionId).toBe('dot-room-a');
    expect(sent.provenance?.workspace).toContain(FP);
    expect(sent.text).not.toContain('https://');
    expect(sent.text).not.toContain(ME);
  });

  it('takes 402 entries in one record', async () => {
    const w = world();
    w.control.fallback = ready(402);
    await w.run(3);
    expect(w.records()).toHaveLength(1);
    expect(w.records()[0]!.entries.map((e: any) => e.index)).toEqual(Array.from({ length: 402 }, (_, i) => i));
  });

  it('a call card says neutrally that it was a voice call, and how long', async () => {
    const w = world();
    await w.run(3);
    const message = w.bodies().flatMap((b) => b.messages ?? []).find((m: any) => m.id === 'room-a-m0003');
    expect(message.content[0].text).toBe('[voice call] 3 min 23 s');
    expect(message.content[0].call).toMatchObject({ call_id: 'rtc_one', ended_at: '2026-12-10T05:37:00.000000Z', transcript_status: 'partial' });
  });
});

describe('which calls are asked', () => {
  const calls = Array.from({ length: 7 }, (_, i) => card(i + 1, `rtc_${i}`, { ended_at: iso(START - (10 - i) * DAY) }));

  it('newest first, at most three a run, each a request gap apart', async () => {
    const w = world(calls);
    await w.run(1);
    expect(w.transcriptAsks().map((a) => a.path.split('/').at(-2))).toEqual(['rtc_6', 'rtc_5', 'rtc_4']);
    await w.run(3);
    expect(w.records()).toHaveLength(7);
    const gaps = w.asked.slice(1).map((a, i) => a.at - w.asked[i]!.at);
    expect(Math.min(...gaps)).toBeGreaterThanOrEqual(20_000);
  });

  it('a reload in the middle carries on and asks nothing twice', async () => {
    // Every tick is a fresh run over the same storage.
    const w = world(calls);
    await w.run(1);
    w.control.delivery = 'unreachable';
    expect(await w.run(1)).toBe('unreachable');
    w.control.delivery = 'ok';
    await w.run(4);
    expect(w.records().map((r) => r.call_id).sort()).toEqual(calls.map((_, i) => `rtc_${i}`));
  });

  it('a record the archive refuses is not counted as stored', async () => {
    const fresh = world();
    fresh.control.onTranscript = () => { fresh.control.delivery = 'refused'; };
    await fresh.run(1);
    expect(await fresh.counts()).toMatchObject({ stored: 0, waiting: 1 });
    fresh.control.onTranscript = null;
    fresh.control.delivery = 'ok';
    await fresh.elapse(3 * HOUR);
    expect(fresh.records()).toHaveLength(1);
    expect(await fresh.counts()).toMatchObject({ stored: 1, waiting: 0 });
  });

  it('a call that appears during a run is fetched', async () => {
    const w = world();
    w.control.onTranscript = () => {
      w.control.onTranscript = null;
      w.messages.push(card(9, 'live_new', { ended_at: iso(START) }));
    };
    await w.run(1);
    await w.elapse(2 * HOUR);
    expect(w.records('live_new')).toHaveLength(1);
    expect(w.records('rtc_one')).toHaveLength(1);
  });

  it('a call still going on is asked only once it has ended', async () => {
    const going = card(3, 'live_on', { ended_at: null, duration_ms: null, outcome: null });
    const w = world([said(1), said(2), going]);
    await w.run(3);
    expect(w.transcriptAsks()).toHaveLength(0);
    expect(await w.counts()).toMatchObject({ waiting: 1 });
    w.messages[2] = card(3, 'live_on');
    await w.elapse(3 * HOUR);
    expect(w.records('live_on')).toHaveLength(1);
  });
});

describe('a transcript that is not ready', () => {
  const notYet: Array<[string, Transcript]> = [
    ['partial', { status: 'partial', entries: [entry(0, ME)] }],
    ['collecting', { status: 'collecting' }],
    ['409', { http: 409 }],
    ['503', { http: 503 }],
  ];

  it.each(notYet)('%s: after 10 min, 1 h, 6 h, daily for 14 days, then a named end', async (_name, answer) => {
    const w = world();
    w.control.fallback = answer;
    await w.run(1);
    await w.elapse(20 * DAY, 10 * MIN);
    const asks = w.transcriptAsks();
    expect(asks).toHaveLength(18);
    expect(waits(asks, 10 * MIN).slice(0, 3)).toEqual([1, 6, 36]);
    expect(waits(asks, DAY).slice(3)).toEqual(Array(14).fill(1));
    expect(await w.counts()).toEqual({ stored: 0, waiting: 0, unavailable: 1, paused: null });
    expect((await w.state()).rooms['room-a']!.calls!.rtc_one!.phase).toBe('unfinished');
    // A version is kept once; "still being saved" is no version.
    expect(w.records()).toHaveLength('http' in answer ? 0 : 1);
  }, 30_000);

  it('partial that becomes ready is a second revision', async () => {
    const w = world();
    w.control.fallback = { status: 'partial', entries: [entry(0, ME)] };
    await w.run(1);
    w.control.fallback = ready();
    await w.elapse(HOUR);
    expect(w.records().map((r) => [r.transcript_status, r.revision, r.entries.length]))
      .toEqual([['partial', 1, 1], ['ready', 2, 2]]);
    expect(await w.counts()).toMatchObject({ stored: 1, waiting: 0 });
  });

  it.each<[string, Transcript, string]>([
    ['unavailable', { status: 'unavailable' }, 'unavailable'],
    ['404', { http: 404 }, 'not_found'],
  ])('%s: daily for 3 days, weekly for 4 weeks, then "not available", never stored', async (_name, answer, status) => {
    const w = world();
    w.control.fallback = answer;
    await w.run(1);
    await w.elapse(45 * DAY, HOUR);
    expect(waits(w.transcriptAsks(), DAY)).toEqual([1, 1, 1, 7, 7, 7, 7]);
    expect(w.records().map((r) => [r.transcript_status, r.entries])).toEqual([[status, []]]);
    expect(await w.counts()).toEqual({ stored: 0, waiting: 0, unavailable: 1, paused: null });
    expect((await w.state()).rooms['room-a']!.calls!.rtc_one!.phase).toBe('unavailable');
  }, 30_000);

  it('a transcript that turns up after "unavailable" is stored', async () => {
    const w = world();
    w.control.fallback = { status: 'unavailable' };
    await w.run(1);
    w.control.fallback = ready();
    await w.elapse(2 * DAY, HOUR);
    expect(w.records().map((r) => r.transcript_status)).toEqual(['unavailable', 'ready']);
  });

  it('an unknown shape is asked again and stores nothing', async () => {
    const w = world();
    w.control.fallback = { status: '' };
    await w.run(1);
    expect(w.records()).toHaveLength(0);
    expect((await w.counts()).paused).toContain('unknown shape');
    w.control.fallback = ready();
    await w.elapse(2 * HOUR);
    expect(w.records()).toHaveLength(1);
  });
});

describe('the one later check', () => {
  it('unchanged: read once after 24 h and never again', async () => {
    const w = world();
    await w.run(1);
    await w.elapse(10 * DAY, HOUR);
    expect(waits(w.transcriptAsks(), DAY)).toEqual([1]);
    expect(w.records()).toHaveLength(1);
  });

  it('changed: a new revision beside the old one', async () => {
    const w = world();
    await w.run(1);
    w.control.fallback = ready(3);
    await w.elapse(10 * DAY, HOUR);
    expect(w.records().map((r) => [r.revision, r.entries.length])).toEqual([[1, 2], [2, 3]]);
    expect(w.transcriptAsks()).toHaveLength(2);
  });

  it('gone at the check: recorded, and the transcript still counts as stored', async () => {
    const w = world();
    await w.run(1);
    w.control.fallback = { http: 404 };
    await w.elapse(10 * DAY, HOUR);
    expect(w.records().map((r) => r.transcript_status)).toEqual(['ready', 'not_found']);
    expect(await w.counts()).toMatchObject({ stored: 1, unavailable: 0 });
  });

  it('a check answered "still being saved" is tried a few times and then left', async () => {
    const w = world();
    await w.run(1);
    w.control.fallback = { http: 409 };
    await w.elapse(10 * DAY, 10 * MIN);
    expect(w.transcriptAsks()).toHaveLength(5);
    expect(await w.counts()).toMatchObject({ stored: 1, waiting: 0 });
  });
});

describe('refusals and limits', () => {
  it('403 pauses transcripts only: messages go on', async () => {
    const w = world();
    w.control.fallback = { http: 403 };
    await w.run(1);
    w.messages.push(said(4));
    await w.run(1, 61 * MIN);
    expect(w.bodies().flatMap((b) => b.messages ?? []).map((m: any) => m.id)).toContain('room-a-m0004');
    expect((await w.counts()).paused).toContain('403');
    expect((await w.state()).blocked).toBeUndefined();
    w.control.fallback = ready();
    await w.elapse(DAY, HOUR);
    expect(w.records()).toHaveLength(1);
    expect((await w.counts()).paused).toBeNull();
  });

  it.each([401, 429])('%i pauses every Dot request', async (status) => {
    const w = world([card(1, 'rtc_a'), card(2, 'rtc_b')]);
    w.control.fallback = { http: status };
    expect(await w.run(1)).toBe('paused');
    expect(w.transcriptAsks()).toHaveLength(1);
    const asked = w.asked.length;
    await w.run(1, MIN);
    expect(w.asked).toHaveLength(asked);
  });

  it('with history taking all it may, the room is still read hourly all day', async () => {
    const cap = 171;
    // 29 stored transcripts fall due for their later check just after midnight, as measured on 2026-12-26.
    const w = world([said(1), said(2), ...Array.from({ length: 29 }, (_, i) => card(i + 3, `rtc_old_${i}`))],
      { ...DEFAULT_PACE.detail, maxPerDay: cap, dailyCapBand: { min: cap, max: cap } });
    const midnight = Date.parse('2026-12-26T00:00:00.000Z');
    await w.elapse(midnight - DAY - w.now() + 2 * HOUR);
    await w.elapse(midnight - w.now());
    const spent = async () => (await readDaily(w.store, 'chatgpt', dayKeyOf(w.now()))).count;
    let history = 0;
    let atMost = 0;
    const from = w.asked.length;
    while (w.now() < midnight + DAY - 10 * MIN) {
      await w.tick(5 * MIN);
      // History asks once a wake for as long as the shared rule lets it.
      await updateDaily(w.store, 'chatgpt', dayKeyOf(w.now()), (budget) => {
        budget.cap ??= cap;
        if (historyHold('chatgpt', budget, budget.cap, w.now()) === null) { countHistory(budget, w.now()); history += 1; }
      });
      if (w.messages.length === 31 && w.now() > midnight + 15 * HOUR) w.messages.push(card(40, 'rtc_new', { ended_at: iso(w.now()) }));
      atMost = Math.max(atMost, await spent());
    }
    const reads = w.asked.slice(from).filter((a) => a.path.endsWith('/messages')).map((a) => a.at);
    // A read is due an hour after the last one and goes out at a wake after that.
    const gaps = [midnight, ...reads.filter((at) => at > midnight), midnight + DAY].map((at, i, all) => at - (all[i - 1] ?? at));
    expect(Math.max(...gaps)).toBeLessThan(75 * MIN);
    expect(w.records('rtc_new')).toHaveLength(1);
    expect(atMost).toBeLessThanOrEqual(cap);
    expect(history).toBeGreaterThan(60);
  });

  it('the platform daily cap stops transcripts too, and the next day continues', async () => {
    const calls = Array.from({ length: 9 }, (_, i) => card(i + 1, `rtc_${i}`));
    const w = world(calls, { minIntervalMs: 20_000, maxPerDay: 8 });
    await w.run(10);
    expect(w.asked.length).toBe(8);
    expect(((await w.store.load('cs_daily_v1:chatgpt')) as { count: number }).count).toBe(8);
    await w.elapse(3 * DAY, HOUR);
    expect(new Set(w.records().map((r) => r.call_id)).size).toBe(9);
  });
});

/**
 * What the build before this one stored for the messages below (captured by
 * running it, not by repeating its rule here): hashes only, no calls.
 */
const OLD_STATE = {
  v: 1,
  rooms: {
    'room-a': {
      dotId: 'dot~a', title: 'Dot a', back: 'room-a-m0001', reachedStart: true,
      seen: {
        'room-a-m0001': ['35ae38ea784f25fc', 1], 'room-a-m0002': ['c2d4eaed2f8726b8', 1],
        'room-a-m0003': ['94158e0302bf44ad', 1], 'room-a-m0004': ['890aed136f44350d', 1],
      },
      owner: 'db1911d3dc3e2fe1',
      members: [{ ref: 'db1911d3dc3e2fe1', name: 'Me' }, { ref: 'ad61006cb2bcbc3f', name: 'Dot a' }],
      roomAeonId: 'dot~a', servedAt: START, sentTitle: 'Dot a', sentRoom: 'a985aa917ca595fa',
      first: 1796860860, last: 1796861040, newest: 'room-a-m0004', checkedAt: START, walkedAt: START,
    },
  },
  lastAt: START, listedAt: START,
};

describe('state written before calls', () => {
  const messages = [said(1), said(2), card(3, 'rtc_old'), card(4, 'live_new')];

  it('finds the cards by one walk, stores no old message again, and fetches them', async () => {
    const w = world(messages);
    await w.store.save(KEY, structuredClone(OLD_STATE));
    await w.run(4);
    expect(w.bodies().filter((b) => b.schema === 'chat-stasher/dot-delta@1')).toEqual([]);
    expect(w.records().map((r) => r.call_id).sort()).toEqual(['live_new', 'rtc_old']);
    expect(w.records()[0]!.ended_at).toBe('2026-12-10T05:37:00.000000Z');
    const asked = w.asked.filter((a) => a.path.endsWith('/messages')).length;
    await w.run(3);
    expect(w.asked.filter((a) => a.path.endsWith('/messages'))).toHaveLength(asked);
    expect(JSON.stringify(await w.state())).not.toContain(OLD_PLACEHOLDER);
  });

  it('a migration interrupted before the walk is not lost', async () => {
    const w = world(messages);
    await w.store.save(KEY, structuredClone(OLD_STATE));
    w.control.delivery = 'unreachable';
    await w.run(1);
    w.control.delivery = 'ok';
    await w.run(5);
    expect(w.records()).toHaveLength(2);
  });
});

describe('what the status report and the popup say', () => {
  it('counts transcripts stored, waiting and not available', async () => {
    const w = world([card(1, 'rtc_a'), card(2, 'rtc_b'), card(3, 'rtc_c')]);
    w.transcripts.rtc_a = ready();
    w.transcripts.rtc_b = { status: 'collecting' };
    w.transcripts.rtc_c = { status: 'unavailable' };
    await w.run(1);
    const load = async (key: string) => w.store.load(key);
    expect(await dotStatusRows([KEY], load, w.now())).toContainEqual({
      platform: 'chatgpt-dot-calls', captured_by_this_browser: 1, pending: 2,
      paused_reason: null, account_fingerprint: FP,
    });
    await w.elapse(45 * DAY, HOUR);
    expect(await dotStatusRows([KEY], load, w.now())).toContainEqual({
      platform: 'chatgpt-dot-calls', captured_by_this_browser: 1, pending: 0,
      paused_reason: '2 transcripts not available on the site', account_fingerprint: FP,
    });
    const text = popupText(renderPopup({
      enabled: true, block: null, state: null, target: null, failures: { entries: [], dropped: 0 }, now: 1,
      dot: dotSummary(await w.state()),
    }));
    expect(text).toContain('call transcripts: 1 stored, 0 waiting, 2 not available');
  }, 30_000);
});
