/**
 * ChatGPT Dots (2026-12-24): discovery, the backward walk, increments, identity
 * and the request allowlist. Every id and body is synthetic, in the measured shapes.
 */
import { describe, expect, it } from 'vitest';
import type { HttpResponse } from '../lib/backfill/engine';
import { runDotJob } from '../lib/backfill/dot-run';
import type { DotState } from '../lib/backfill/dot';
import { memoryStore } from '../lib/backfill/store';
import { checkBackfillRequest } from '../lib/backfill/tab-port';
import { coordinationSegmentForRequest } from '../lib/backfill/coordination';
import { needsChatgptAccountHeader, needsChatgptBearer } from '../lib/platform-auth';
import { CHATGPT_LIST_PATH } from '../lib/backfill/enumerate';
import { fingerprintedChatGptScope } from '../lib/backfill/chatgpt-workspace';
import type { AccountIdentity } from '../lib/backfill/types';
import type { CapturedFetch } from '../lib/contract';
import { DEFAULT_PACE, type Clock } from '../lib/backfill/pace';

const ORIGIN = 'https://chatgpt.com';
const HOUR = 60 * 60_000;
const DAY = 24 * HOUR;
const FP = 'a'.repeat(64);
const SCOPE = fingerprintedChatGptScope(FP);
const IDENTITY = { value: FP, saltId: 'salt-synthetic', source: 'request-header-chatgpt-account-id' } as AccountIdentity;
const ME = 'user-synthetic-me';
const BOT = 'user-synthetic-dot';
const T0 = Date.parse('2026-12-10T00:00:00.000Z');

interface Msg {
  id: string; created_at: string; updated_at: string; role: string; account_user_id: string;
  content: { text: string; attachments: unknown[] }; message_metadata: unknown; reactions: unknown[];
  reply_to: null; deleted_at: string | null; inspector_url: string; request_id: string; preview: string;
}

function message(room: string, n: number, over: Partial<Msg> = {}): Msg {
  const at = new Date(T0 + n * 60_000).toISOString();
  return {
    id: `${room}-m${String(n).padStart(4, '0')}`,
    created_at: at,
    updated_at: new Date(T0 + n * 60_000 + 500).toISOString(),
    // Measured: the site says `user` for both sides.
    role: 'user',
    account_user_id: n % 2 === 0 ? BOT : ME,
    content: { text: `text ${n}`, attachments: [] },
    message_metadata: { turn_trigger: null },
    reactions: [], reply_to: null, deleted_at: null,
    inspector_url: 'https://example.invalid/inspect', request_id: 'r', preview: `text ${n}`,
    ...over,
  };
}

interface Room {
  id: string; dotId: string; title: string; messages: Msg[];
  /** Default: the member keys measured in the live room (no `aeon_id` on a member). */
  shape?: 'measured' | 'exporter' | 'three';
  /** The Dot list row's `owner_account_user_id`; null = the row does not carry it. */
  owner?: string | null;
}

/** Measured 2026-12-24: exactly these keys on a member. */
const member = (id: string, name: string) => ({
  role: 'member', account_user_id: id, name, username: null, avatar_url: 'https://signed.invalid/avatar?sig=1',
  color: null, avatar_file_id: null, is_blocked: false, can_message: true, is_following: false,
});

function roomBody(found: Room) {
  const me = member(ME, 'Me Synthetic');
  const bot = member(BOT, found.title);
  if (found.shape === 'exporter') return { id: found.id, members: [me, { ...bot, aeon_id: found.dotId }] };
  const third = found.shape === 'three' ? [member('user-synthetic-guest', 'Guest')] : [];
  // Measured: `aeon_id` is a key of the room.
  return { id: found.id, aeon_id: found.dotId, members: [me, bot, ...third] };
}

const room = (key: string, count: number): Room => ({
  id: `room-${key}`, dotId: `dot~${key}`, title: `Dot ${key}`,
  messages: Array.from({ length: count }, (_, i) => message(`room-${key}`, i + 1)),
});

function world(rooms: Room[]) {
  let t = Date.parse('2026-12-24T01:00:00.000Z');
  const clock: Clock = { now: () => t, async sleep(ms: number) { t += ms; } };
  const asked: string[] = [];
  const delivered: CapturedFetch[] = [];
  const control = {
    respond: null as null | ((url: URL) => HttpResponse | null),
    refuseDelivery: false,
    /** Messages per list page of Dots. */
    listPage: 10,
    onMessages: null as null | (() => void),
  };
  const reply = (status: number, body: unknown): HttpResponse =>
    ({ status, text: JSON.stringify(body), chatgptAccountIdentity: IDENTITY });
  const http = Object.assign(async (url: string, init?: { method?: string }): Promise<HttpResponse> => {
    if (init?.method && init.method !== 'GET') throw new Error(`unexpected ${init.method}`);
    const u = new URL(url);
    if (u.pathname === CHATGPT_LIST_PATH) return reply(200, { items: [], total: 0, limit: 100, offset: 0 });
    if (u.pathname.startsWith('/backend-api/gizmos/')) return reply(200, { items: [], cursor: null });
    asked.push(u.pathname + u.search);
    const forced = control.respond?.(u);
    if (forced) return forced;
    if (u.pathname === '/backend-api/tbo') {
      const from = Number(u.searchParams.get('cursor') ?? 0);
      const items = rooms.slice(from, from + control.listPage).map((r) => ({
        id: r.dotId, display_name: r.title, messaging_room_id: r.id,
        ...(r.owner === null ? {} : { owner_account_user_id: r.owner ?? ME }),
      }));
      const next = from + control.listPage;
      return reply(200, { items, cursor: next < rooms.length ? String(next) : null });
    }
    const match = /^\/backend-api\/messaging\/rooms\/([^/]+)(\/messages)?$/.exec(u.pathname)!;
    const found = rooms.find((r) => r.id === match[1]);
    if (!found) return reply(404, { detail: 'not found' });
    if (!match[2]) return reply(200, roomBody(found));
    const before = u.searchParams.get('before');
    const end = before === null ? found.messages.length : found.messages.findIndex((m) => m.id === before);
    if (u.searchParams.get('limit') !== '32') return reply(422, { detail: 'limit' });
    const items = found.messages.slice(Math.max(0, end - 32), Math.max(0, end));
    control.onMessages?.();
    return reply(200, { items, prev_cursor: null, next_cursor: null });
  }, {
    chatgptAccountIdentity: async () => IDENTITY,
  });
  const store = memoryStore();
  const tick = async (after = 5 * 60_000) => {
    t += after;
    return runDotJob({
      origin: ORIGIN, store, identity: IDENTITY, http, clock, pace: DEFAULT_PACE.detail,
      sink: async (captured) => {
        if (control.refuseDelivery) return { saved: false, reason: 'host-unavailable', retryLater: true };
        delivered.push(captured);
        return { saved: true, sessionId: captured.sessionId };
      },
    });
  };
  const run = async (ticks: number, after?: number) => {
    let report = await tick(after);
    for (let i = 1; i < ticks; i += 1) report = await tick(after);
    return report;
  };
  /** Every delivered message version, in delivery order. */
  const versions = (session?: string) => delivered
    .filter((c) => session === undefined || c.sessionId === session)
    .flatMap((c) => (JSON.parse(c.text) as { messages: Array<Record<string, any>> }).messages);
  const latest = (session?: string) => new Map(versions(session).map((m) => [m.id as string, m]));
  const state = async () => (await store.load(`cs_dot_v1:${SCOPE}`)) as DotState;
  return { tick, run, state, asked, delivered, control, versions, latest };
}

const pages = (asked: string[]) => asked.filter((url) => url.includes('/messages?'));

describe('the backward walk', () => {
  it('reads 32 at a time with an exclusive cursor and ends only at an empty page', async () => {
    const dot = room('a', 82);
    const w = world([dot]);
    await w.run(3);
    expect(pages(w.asked).map((u) => new URL(u, ORIGIN).searchParams.get('before'))).toEqual([
      null, 'room-a-m0051', 'room-a-m0019', 'room-a-m0001',
    ]);
    expect(w.latest().size).toBe(82);
    expect(w.versions()).toHaveLength(82);
    expect(new Set(w.delivered.map((c) => c.sessionId))).toEqual(new Set(['dot-room-a']));
  });

  it('a reload in the middle resumes where it was and stores nothing twice', async () => {
    // Each tick is a fresh run over the same storage: a reload.
    const w = world([room('a', 200)]);
    await w.run(1);
    const first = w.versions().length;
    expect(first).toBeGreaterThan(0);
    expect(first).toBeLessThan(200);
    await w.run(6);
    expect(w.versions()).toHaveLength(200);
    expect(w.latest().size).toBe(200);
  });

  it('messages arriving during the walk are caught up, with no gap and no duplicate', async () => {
    const dot = room('a', 100);
    const w = world([dot]);
    await w.run(1);
    for (let n = 101; n <= 170; n += 1) dot.messages.push(message('room-a', n));
    await w.run(12, 2 * HOUR);
    expect(w.latest().size).toBe(170);
    expect(w.versions()).toHaveLength(170);
  });

  it('a position does not move when the page could not be committed', async () => {
    const w = world([room('a', 40)]);
    w.control.refuseDelivery = true;
    expect(await w.run(2)).toBe('unreachable');
    w.control.refuseDelivery = false;
    await w.run(4);
    expect(w.latest().size).toBe(40);
  });
});

describe('increments', () => {
  it('an unchanged room stores nothing more, though updated_at moves', async () => {
    const dot = room('a', 40);
    const w = world([dot]);
    await w.run(3);
    const stored = w.delivered.length;
    for (const m of dot.messages) m.updated_at = new Date(T0 + DAY).toISOString();
    await w.run(3, 2 * HOUR);
    expect(w.delivered).toHaveLength(stored);
  });

  it('only new messages are appended', async () => {
    const dot = room('a', 40);
    const w = world([dot]);
    await w.run(3);
    dot.messages.push(message('room-a', 41));
    const before = w.delivered.length;
    await w.run(2, 2 * HOUR);
    const added = w.delivered.slice(before).flatMap((c) => JSON.parse(c.text).messages);
    expect(added.map((m: any) => m.id)).toEqual(['room-a-m0041']);
  });

  it('the weekly re-walk finds an old edit and keeps both versions, also when it is undone', async () => {
    const dot = room('a', 82);
    const w = world([dot]);
    await w.run(3);
    dot.messages[2]!.content.text = 'edited';
    await w.run(8, 8 * DAY);
    dot.messages[2]!.content.text = 'text 3';
    await w.run(8, 8 * DAY);
    const all = w.versions().filter((m) => m.id === 'room-a-m0003');
    expect(all.map((m) => [m.revision, m.content[0].text])).toEqual([[1, 'text 3'], [2, 'edited'], [3, 'text 3']]);
    expect(new Set(w.delivered.map((c) => c.text)).size).toBe(w.delivered.length);
    expect(w.versions()).toHaveLength(84);
  });

  it('records deleted_at and removes nothing when a message is absent', async () => {
    const dot = room('a', 40);
    const w = world([dot]);
    await w.run(3);
    dot.messages[39]!.deleted_at = '2026-12-23T00:00:00Z';
    dot.messages.splice(5, 1);
    await w.run(8, 8 * DAY);
    expect(w.latest().get('room-a-m0040')!.deleted_at).toBe('2026-12-23T00:00:00Z');
    expect(w.latest().has('room-a-m0006')).toBe(true);
    expect(w.latest().size).toBe(40);
  });

  it('an empty Dot stores nothing and picks up its first message', async () => {
    const dot = room('a', 0);
    const w = world([dot]);
    await w.run(3);
    expect(w.delivered).toHaveLength(0);
    dot.messages.push(message('room-a', 1));
    await w.run(3, 2 * HOUR);
    expect(w.latest().size).toBe(1);
  });
});

describe('several Dots', () => {
  it('both are archived, each in its own session, across list pages', async () => {
    const w = world([room('a', 3), room('b', 4)]);
    w.control.listPage = 1;
    await w.run(4);
    expect(w.latest('dot-room-a').size).toBe(3);
    expect(w.latest('dot-room-b').size).toBe(4);
  });

  it('a rename is recorded and a deleted Dot keeps what was stored', async () => {
    const rooms = [room('a', 3), room('b', 4)];
    const w = world(rooms);
    await w.run(3);
    rooms[0]!.title = 'Renamed';
    rooms.splice(1, 1);
    await w.run(4, 2 * HOUR);
    expect(w.delivered.some((c) => JSON.parse(c.text).title === 'Renamed')).toBe(true);
    expect(w.latest('dot-room-b').size).toBe(4);
    const b = () => w.asked.filter((u) => u.includes('room-b')).length;
    const asked = b();
    await w.run(3, 2 * HOUR);
    expect(b()).toBe(asked);
  });
});

describe('what a stored message says', () => {
  it('takes the sender from the room members, never from role, and keeps no signed URL', async () => {
    const dot = room('a', 2);
    dot.messages[1]!.content.attachments = [
      { type: 'file', file_id: 'file-1', file: { name: 'n.png', mime_type: 'image/png', download_url: 'https://signed.invalid/x?sig=1' } },
      { type: 'thread', thread_id: 'thread-1' },
    ];
    const w = world([dot]);
    await w.run(3);
    expect([...w.latest().values()].map((m) => m.role)).toEqual(['user', 'assistant']);
    const second = w.latest().get('room-a-m0002')!;
    expect(second.content).toContainEqual({ type: 'file', file_id: 'file-1', name: 'n.png', media_type: 'image/png' });
    expect(second.content.some((part: any) => part.thread_id === 'thread-1' && /gap/.test(part.text))).toBe(true);
    const all = w.delivered.map((c) => c.text).join();
    expect(all).not.toContain('https://');
    expect(all).not.toContain(ME);
    expect(w.delivered[0]!.provenance?.workspace).toContain(FP);
    expect(w.asked.some((u) => u.includes('aeon') || u.includes('read'))).toBe(false);
  });
});

describe('who sent a message', () => {
  const roles = (w: ReturnType<typeof world>) => [...w.latest().values()].map((m) => m.role);
  const roomInfo = (w: ReturnType<typeof world>) => JSON.parse(w.delivered.at(-1)!.text).dot.room;

  it('measured shape: two members, and the one that does not own the Dot is the Dot', async () => {
    const w = world([room('a', 2)]);
    await w.run(3);
    expect(roles(w)).toEqual(['user', 'assistant']);
    expect(roomInfo(w)).toMatchObject({ aeon_id: 'dot~a', sender_rule: 'not-the-owner' });
    expect(roomInfo(w).members.map((m: any) => [m.name, m.is_dot ?? false])).toEqual([['Me Synthetic', false], ['Dot a', true]]);
    expect(roomInfo(w).members[0]).toHaveProperty('can_message', true);
    expect(roomInfo(w).members[0]).not.toHaveProperty('avatar_url');
  });

  it('exporter shape: the member with aeon_id is the Dot', async () => {
    const w = world([{ ...room('a', 2), shape: 'exporter', owner: null }]);
    await w.run(3);
    expect(roles(w)).toEqual(['user', 'assistant']);
    expect(roomInfo(w).sender_rule).toBe('member-aeon_id');
  });

  it.each([
    ['three members', { shape: 'three' as const }],
    ['no owner on the list row', { owner: null }],
    ['an owner that is not a member', { owner: 'user-synthetic-other' }],
  ])('%s: everything is stored, the sender is unknown, no name is matched', async (_name, over) => {
    const w = world([{ ...room('a', 40), ...over }]);
    await w.run(3);
    expect(w.latest().size).toBe(40);
    expect(new Set(roles(w))).toEqual(new Set(['unknown']));
    expect(roomInfo(w).sender_rule).toBe('unidentified');
    const refs = new Set(roomInfo(w).members.map((m: any) => m.ref));
    expect([...w.latest().values()].every((m) => refs.has(m.sender_ref))).toBe(true);
  });

  it('a sender identified later rewrites and duplicates nothing', async () => {
    const dot: Room = { ...room('a', 40), owner: null };
    const w = world([dot]);
    await w.run(3);
    const before = w.delivered.length;
    delete dot.owner;
    await w.run(3, 2 * HOUR);
    expect(w.versions()).toHaveLength(40);
    expect(w.delivered.slice(before)).toHaveLength(1);
    expect(roomInfo(w).sender_rule).toBe('not-the-owner');
  });
});

describe('refusals', () => {
  const failMessages = (status: number) => (u: URL): HttpResponse | null =>
    (u.pathname.endsWith('/messages') ? { status, text: '{}', chatgptAccountIdentity: IDENTITY } : null);

  it('a 429 pauses Dot requests for as long as asked and keeps the position', async () => {
    const w = world([room('a', 40)]);
    w.control.respond = failMessages(429);
    expect(await w.run(1)).toBe('paused');
    expect((await w.state()).blocked?.why).toBe('HTTP 429');
    const asked = w.asked.length;
    await w.run(1, 60_000);
    expect(w.asked).toHaveLength(asked);
    w.control.respond = null;
    await w.run(3, DAY);
    expect(w.latest().size).toBe(40);
  });

  it('a 401 pauses Dot requests and stores nothing', async () => {
    const w = world([room('a', 4)]);
    w.control.respond = failMessages(401);
    expect(await w.run(1)).toBe('paused');
    expect(w.delivered).toHaveLength(0);
  });

  it('a response for another account stores nothing', async () => {
    const w = world([room('a', 4)]);
    w.control.respond = (u) => (u.pathname.endsWith('/messages')
      ? { status: 200, text: JSON.stringify({ items: [] }), chatgptAccountIdentity: { ...IDENTITY, value: 'b'.repeat(64) } }
      : null);
    expect(await w.run(1)).toBe('paused');
    expect(w.delivered).toHaveLength(0);
  });

  it('a 422 on the page size stops that Dot for a while, not the platform', async () => {
    const w = world([room('a', 4)]);
    w.control.respond = failMessages(422);
    expect(await w.run(1)).toBe('ran');
    const asked = pages(w.asked).length;
    await w.run(3);
    expect(pages(w.asked)).toHaveLength(asked);
    w.control.respond = null;
    await w.run(3, 2 * DAY);
    expect(w.latest().size).toBe(4);
  });
});

describe('the request allowlist', () => {
  const allowed = [
    '/backend-api/tbo?limit=10&include_room_preview=true',
    '/backend-api/tbo?limit=10&include_room_preview=true&cursor=abc',
    '/backend-api/messaging/rooms/room-a',
    '/backend-api/messaging/rooms/room-a/messages?limit=32',
    '/backend-api/messaging/rooms/room-a/messages?limit=32&before=room-a-m0001',
  ];
  it.each(allowed)('admits GET %s with the account headers', (path) => {
    expect(checkBackfillRequest({ url: ORIGIN + path }, ORIGIN).ok).toBe(true);
    expect(needsChatgptBearer(ORIGIN + path, ORIGIN)).toBe(true);
    expect(needsChatgptAccountHeader(ORIGIN + path, ORIGIN)).toBe(true);
    expect(() => coordinationSegmentForRequest('chatgpt', ORIGIN + path)).not.toThrow();
  });

  it.each([
    '/backend-api/tbo/dot~a',
    '/backend-api/tbo?limit=100&include_room_preview=true',
    '/backend-api/messaging/rooms/room-a/messages?limit=100',
    '/backend-api/messaging/rooms/room-a/messages?limit=32&after=x',
    '/backend-api/messaging/rooms/room-a/aeon/prepare',
    '/backend-api/messaging/rooms/room-a/read',
    '/backend-api/messaging/rooms/room-a?mark_read=true',
    '/dots/dot~a',
  ])('refuses %s', (path) => {
    expect(checkBackfillRequest({ url: ORIGIN + path }, ORIGIN).ok).toBe(false);
  });

  it('refuses a POST to an allowed path', () => {
    expect(checkBackfillRequest({ url: ORIGIN + allowed[3], method: 'POST', body: '{}', contentType: 'application/json' }, ORIGIN).ok).toBe(false);
  });
});
