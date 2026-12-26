/**
 * A Dot's activity topics, scheduled tasks and room files (2026-12-25): order
 * and budget, the three records, the signed link staying on the page side, and
 * the failure rules. Driven through the real tab port and page-side handlers.
 * Every id, link and body is synthetic, in the measured shapes.
 */
import { createHash } from 'node:crypto';
import { describe, expect, it, vi } from 'vitest';
import { runDotJob } from '../lib/backfill/dot-run';
import { dotStatusRows, dotSummary, isDotRequestUrl, type DotState } from '../lib/backfill/dot';
import { memoryStore } from '../lib/backfill/store';
import { dailyReserve, type DailyBudget } from '../lib/backfill/daily-budget';
import {
  checkBackfillRequest, handleBackfillMessage, isDotFileRequest, serveDotFile, tabHttpPort,
} from '../lib/backfill/tab-port';
import type { CapturedFetch } from '../lib/contract';
import { DEFAULT_PACE, type Clock, type PacePlan } from '../lib/backfill/pace';
import { popupText, renderPopup } from '../lib/popup-view';

const ORIGIN = 'https://chatgpt.com';
const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;
const ME = 'user-synthetic-me';
const BOT = 'user-synthetic-dot';
const START = Date.parse('2026-12-25T01:00:00.000Z');
const SECRET = 'SYNTHETIC-SIGNATURE';
const LINK = `https://sdmntpsynthetic.oaiusercontent.com/files/blob?sig=${SECRET}`;
const MESSAGE_LINK = 'https://files.invalid/message-copy';
const BYTES = new TextEncoder().encode('synthetic file body');
const MAX = 8 * 1024 * 1024;

const at = (minute: number) => new Date(Date.parse('2026-12-10T00:00:00.000Z') + minute * MIN).toISOString();
const said = (n: number, attachments: unknown[] = []) => ({
  id: `m${n}`, created_at: at(n), role: 'user', account_user_id: n === 2 ? BOT : ME,
  content: { text: `text ${n}`, attachments },
});
const fileCard = (id: string) => ({
  type: 'file', attachment_id: `att-${id}`, file_id: id,
  file: { id, name: `${id}.txt`, mime_type: 'text/plain', download_url: MESSAGE_LINK, status: 'ROOM_PUBLISHED' },
});
const callCard = { type: 'call', call_id: 'rtc_one', ended_at: at(5), duration_ms: 1000 };

const topicOf = (id: string, over: Record<string, unknown> = {}) => ({
  id, title: `title ${id}`, description: 'about', status: 'complete', is_shimmering: true,
  image_url: 'https://img.invalid/x', automation_ids: [], created_at: at(0),
  last_activity_at: at(10), last_meaningful_update_time: at(9), ...over,
});
const itemOf = (id: string, over: Record<string, unknown> = {}) => ({
  id, title: 'item', description: 'done it', status: 'complete', created_at: at(1), updated_at: at(2),
  completed_at: null,
  attachments: [{ type: 'file', file: { name: 'a.png', download_url: MESSAGE_LINK, asset_pointer: 'sediment://x' } }], ...over,
});
const taskOf = (id: string, over: Record<string, unknown> = {}) => ({
  id, title: 'task', prompt: 'do the thing', schedule: 'BEGIN:VEVENT', status: 'active', updated_at: at(1),
  next_run_times: [at(20)], last_run_time: at(3), account_user_id: ME,
  dot_metadata: { purpose: 'p', latest_update: { room_id: 'room-a', message_id: 'm1' } }, ...over,
});

interface World {
  messages?: unknown[];
  topics?: Record<string, unknown>[];
  tasks?: Record<string, unknown>[];
  pace?: PacePlan;
}

function world(given: World = {}) {
  let t = START;
  const clock: Clock = { now: () => t, async sleep(ms: number) { t += ms; } };
  const site = {
    messages: given.messages ?? [said(1), said(2)],
    topics: given.topics ?? [topicOf('topic-1')],
    topicsNext: null as string | null,
    items: [itemOf('item-1')],
    itemsNext: null as string | null,
    tasks: given.tasks ?? [taskOf('task-1')],
    tasksCursor: null as string | null,
    meta: { download_url: LINK, mime_type: 'text/plain', name: 'served.txt' } as Record<string, unknown>,
    download: () => new Response(BYTES),
    /** path suffix or substring -> HTTP status, or a body to answer with. */
    status: {} as Record<string, number>,
    body: {} as Record<string, unknown>,
    /** A path part whose answer goes out without the account header. */
    unproven: null as string | null,
  };
  const asked: Array<{ path: string; tick: number }> = [];
  const downloads: Array<{ url: string; init: RequestInit }> = [];
  const replies: unknown[] = [];
  const delivered: CapturedFetch[] = [];
  let ticks = 0;
  const pick = <T,>(map: Record<string, T>, path: string): T | undefined =>
    Object.entries(map).find(([part]) => path.includes(part))?.[1];
  const answer = (u: URL): unknown => {
    const p = u.pathname;
    if (p === '/backend-api/tbo') {
      return { items: [{ id: 'dot~a', display_name: 'Dot', messaging_room_id: 'room-a', owner_account_user_id: ME }], cursor: null };
    }
    if (p.endsWith('/activity/topics')) return { data: site.topics, next_cursor: u.searchParams.has('cursor') ? null : site.topicsNext };
    if (p.endsWith('/items')) {
      const id = p.split('/').at(-2)!;
      return { topic: { ...site.topics.find((row) => row.id === id), attachments: [] }, data: site.items, next_cursor: site.itemsNext };
    }
    if (p.endsWith('/automations')) return { items: site.tasks, cursor: site.tasksCursor };
    if (p.includes('/files/')) return site.meta;
    if (p.endsWith('/transcript')) return { messages: [], transcript_status: 'ready' };
    if (p.endsWith('/messages')) {
      const before = u.searchParams.get('before');
      return { items: before === null ? site.messages : [] };
    }
    return { members: [{ account_user_id: ME }, { account_user_id: BOT }] };
  };
  const fetchImpl = async (url: string) => {
    const u = new URL(url);
    asked.push({ path: u.pathname, tick: ticks });
    const status = pick(site.status, u.pathname) ?? 200;
    const body = pick(site.body, u.pathname) ?? (status === 200 ? answer(u) : { detail: 'synthetic' });
    return {
      status,
      text: async () => (typeof body === 'string' ? body : JSON.stringify(body)),
      ...(site.unproven && u.pathname.includes(site.unproven) ? {} : { chatgptAccountIdHeader: 'acct-synthetic' }),
    };
  };
  const store = memoryStore();
  const port = tabHttpPort(1, async (_tab, message) => {
    if ((message as { type: string }).type === 'cs-backfill-chatgpt-workspace') {
      return { ok: true, workspace: 'acct-synthetic', observed: true };
    }
    const reply = isDotFileRequest(message)
      ? await serveDotFile(message.url, ORIGIN, fetchImpl, async (url, init) => {
        downloads.push({ url, init });
        return site.download();
      })
      : await handleBackfillMessage(message, ORIGIN, fetchImpl);
    replies.push(structuredClone(reply));
    return reply;
  }, 5_000, store);
  const key = async () => (await store.keys()).find((k) => k.startsWith('cs_dot_v1:'))!;
  let alarm = START;
  const tick = async (after = 5 * MIN) => {
    alarm = Math.max(alarm + after, t);
    t = alarm;
    ticks += 1;
    return runDotJob({
      origin: ORIGIN, store, identity: await port.chatgptAccountIdentity!(), http: port, clock,
      pace: given.pace ?? DEFAULT_PACE.detail,
      sink: async (captured) => {
        delivered.push(captured);
        return { saved: true, sessionId: captured.sessionId };
      },
    });
  };
  const run = async (n: number, after?: number) => { for (let i = 0; i < n; i += 1) await tick(after); };
  /** A span of simulated time, woken every 5 minutes. */
  const elapse = async (span: number) => { for (const until = t + span; t < until;) await tick(); };
  const assets = (kind?: string) => delivered.map((c) => JSON.parse(c.text) as Record<string, any>)
    .filter((b) => b.schema === 'chat-stasher/dot-asset@1' && (kind === undefined || b.kind === kind));
  const assetAsks = (from = 0) => asked.slice(from)
    .filter((a) => /\/(activity\/topics|automations|files)(\/|$)/.test(a.path));
  const state = async () => (await store.load(await key())) as DotState;
  const count = async () => ((await store.load('cs_daily_v1:chatgpt')) as { count: number }).count;
  return { site, store, tick, run, elapse, asked, assets, assetAsks, state, count, key, delivered, downloads, replies, now: () => t };
}

const withAll: World = { messages: [said(1, [fileCard('file-1')]), said(2, [callCard])] };

describe('order and budget', () => {
  it('asks nothing of them while messages or transcripts are due, then at most 2 a run', async () => {
    const w = world(withAll);
    for (let i = 0; i < 30; i += 1) {
      const from = w.asked.length;
      await w.tick();
      const extra = w.assetAsks(from);
      if (extra.length > 0) expect(extra).toHaveLength(w.asked.length - from);
      expect(extra.length).toBeLessThanOrEqual(2);
    }
    expect(w.assets().map((a) => a.kind).sort()).toEqual(['file', 'task', 'topic']);
    expect(w.asked.some((a) => /\/activity\/topics\/[^/]+$/.test(a.path))).toBe(false);
  });

  it('leaves every message and transcript request where it was, also when the new routes fail', async () => {
    const messages = [said(1, [fileCard('file-1')]), said(2, [callCard])];
    const primary = async (status: Record<string, number>, pending: boolean) => {
      const w = world({ messages, topics: ['1', '2', '3', '4'].map((n) => topicOf(`topic-${n}`)) });
      Object.assign(w.site.status, status);
      if (pending) w.site.body['/transcript'] = { messages: [], transcript_status: 'partial' };
      await w.run(600);
      expect(await w.store.load('cs_site_stop_v1:chatgpt') ?? null).toBeNull();
      return w.asked.filter((a) => a.path.endsWith('/messages') || a.path.endsWith('/transcript'))
        .map((a) => [a.path, a.tick]);
    };
    // Answers that are refused before the asset code exists cannot move these.
    const none = await primary({ '/activity/': 404, '/automations': 404, '/files/': 404 }, true);
    expect(await primary({}, true)).toEqual(none);
    expect(await primary({ '/items': 500, '/automations': 500, '/files/': 500 }, true)).toEqual(none);
  });

  it('leaves the cap share held for new messages alone, and reads a file only with room for both requests', async () => {
    const w = world(withAll);
    // Everything is stored well before the next hourly message check.
    await w.run(8);
    const state = await w.state();
    delete state.rooms['room-a']!.files!['file-1']!.phase;
    await w.store.save(await w.key(), state);
    const budget = await w.store.load('cs_daily_v1:chatgpt') as DailyBudget & { cap: number };
    // The share held when the next wake asks. It must be the same through the whole wake.
    const held = () => {
      const [from, to] = [5 * MIN, 8 * MIN].map((later) => dailyReserve(budget, budget.cap, w.now() + later));
      expect(from).toBe(to);
      return from!;
    };
    // Requests an asset may still make before the held share begins.
    const room = async (n: number) => w.store.save('cs_daily_v1:chatgpt',
      { ...budget, count: budget.cap - held() - n });
    const files = () => w.asked.filter((a) => a.path.includes('/files/')).length;
    await room(1);
    await w.tick();
    expect(files()).toBe(1);
    await room(2);
    await w.tick();
    expect(files()).toBe(2);
  });
});

describe('topics', () => {
  it('stores the topic and its items without links, and says when more did not fit', async () => {
    const w = world();
    w.site.itemsNext = 'unmeasured';
    await w.run(8);
    const [record] = w.assets('topic');
    expect(record).toMatchObject({
      asset_id: 'topic-1', revision: 1, items_complete: false,
      topic: { id: 'topic-1', title: 'title topic-1', attachments: [] },
      items: [{ id: 'item-1', description: 'done it', attachments: [{ kind: 'file', name: 'a.png' }] }],
    });
    expect(record!.topic).not.toHaveProperty('is_shimmering');
    expect(record!.topic).not.toHaveProperty('image_url');
    expect(w.delivered.map((c) => c.text).join()).not.toContain(SECRET);
    expect(w.delivered.find((c) => c.text.includes('"topic"'))!.sessionId).toBe('dot-room-a');
    expect((await w.state()).assets!.dots['dot~a']!.topics['topic-1']!.more).toBe(true);
  });

  it('lists every 12 h and reads a topic again only after a move and a day; a new version is a new revision', async () => {
    const w = world();
    await w.run(8);
    const items = () => w.asked.filter((a) => a.path.endsWith('/items')).length;
    const lists = () => w.asked.filter((a) => a.path.endsWith('/activity/topics')).length;
    expect([lists(), items()]).toEqual([1, 1]);
    w.site.topics = [topicOf('topic-1', { last_activity_at: at(30) })];
    await w.elapse(13 * HOUR);
    expect([lists(), items()]).toEqual([2, 1]);
    await w.elapse(13 * HOUR);
    expect(items()).toBe(2);
    // Only times moved: nothing new to store.
    expect(w.assets('topic')).toHaveLength(1);
    w.site.topics = [topicOf('topic-1', { status: 'in_progress', last_activity_at: at(40) })];
    await w.elapse(2 * DAY);
    expect(w.assets('topic').map((a) => a.revision)).toEqual([1, 2]);
  });

  it('follows the list cursor and reads never-stored topics first', async () => {
    const w = world();
    w.site.topicsNext = 'page two&';
    await w.run(10);
    expect(w.asked.filter((a) => a.path.endsWith('/activity/topics'))).toHaveLength(2);
    const dot = (await w.state()).assets!.dots['dot~a']!;
    expect(dot.topicsAt).toBeDefined();
    expect(dot.topicsCursor).toBeUndefined();
    w.site.topics = [topicOf('topic-1', { status: 'in_progress' }), topicOf('topic-new')];
    w.site.topicsNext = null;
    const from = w.asked.length;
    await w.elapse(DAY + HOUR);
    expect(w.asked.slice(from).filter((a) => a.path.endsWith('/items')).map((a) => a.path.split('/').at(-2)))
      .toEqual(['topic-new', 'topic-1']);
  });
});

describe('scheduled tasks', () => {
  it('stores the task as received and ignores what a run changes; a second page shows as a gap', async () => {
    const w = world();
    w.site.tasksCursor = 'unmeasured';
    await w.run(8);
    expect(w.assets('task')[0]).toMatchObject({ asset_id: 'task-1', task: { prompt: 'do the thing', next_run_times: [at(20)] } });
    expect(w.assets('task')[0]!.task).not.toHaveProperty('account_user_id');
    const rows = await dotStatusRows([await w.key()], (k) => w.store.load(k), w.now());
    expect(rows.find((r) => r.platform === 'chatgpt-dot-assets')!.paused_reason).toContain('more scheduled tasks');
    w.site.tasks = [taskOf('task-1', {
      next_run_times: [at(99)], last_run_time: at(98), updated_at: at(98),
      dot_metadata: { purpose: 'p', latest_update: { room_id: 'room-a', message_id: 'm9' } },
    })];
    await w.elapse(DAY + HOUR);
    expect(w.assets('task')).toHaveLength(1);
    w.site.tasks = [taskOf('task-1', { prompt: 'do another thing' })];
    await w.elapse(DAY + HOUR);
    expect(w.assets('task').map((a) => a.revision)).toEqual([1, 2]);
  });
});

describe('room files', () => {
  it('stores the bytes with their hash, and the signed link stays on the page side', async () => {
    const logs: unknown[] = [];
    const spies = (['log', 'info', 'warn', 'error'] as const)
      .map((level) => vi.spyOn(console, level).mockImplementation((...args) => { logs.push(args); }));
    const w = world(withAll);
    await w.run(12);
    spies.forEach((spy) => spy.mockRestore());
    expect(w.assets('file')).toEqual([expect.objectContaining({
      asset_id: 'file-1', revision: 1, status: 'stored', name: 'served.txt', media_type: 'text/plain',
      bytes: BYTES.length, sha256: createHash('sha256').update(BYTES).digest('hex'),
      encoding: 'base64', data: Buffer.from(BYTES).toString('base64'), message_ids: ['m1'],
    })]);
    expect(w.downloads).toEqual([{ url: LINK, init: expect.objectContaining({
      method: 'GET', credentials: 'omit', referrerPolicy: 'no-referrer', redirect: 'error',
    }) }]);
    const everything = JSON.stringify([w.replies.filter((r) => !JSON.stringify(r).includes('"items"')),
      w.delivered, logs, await Promise.all((await w.store.keys()).map((k) => w.store.load(k), w.now()))]);
    expect(everything).not.toContain(SECRET);
    expect(everything).not.toContain('oaiusercontent');
    // Every request made, and the download as one more.
    expect(await w.count()).toBe(w.asked.length + 1);
  });

  it('downloads only over https from a subdomain of the one storage host', async () => {
    for (const link of ['http://a.oaiusercontent.com/x', 'https://oaiusercontent.com/x',
      'https://a.oaiusercontent.com.evil.invalid/x', 'https://evil-oaiusercontent.com/x',
      'https://u:p@a.oaiusercontent.com/x', 'https://a.oaiusercontent.com:8443/x', 'not a url']) {
      const w = world(withAll);
      w.site.meta = { download_url: link };
      await w.run(12);
      expect(w.downloads, link).toEqual([]);
      expect(w.assets('file'), link).toEqual([]);
      expect((await w.state()).rooms['room-a']!.files!['file-1']!.failed!.why).toContain('unknown shape');
    }
  });

  it('records a file over 8 MiB as too large, by Content-Length or while reading, without data', async () => {
    const cases = [
      [() => new Response('x', { headers: { 'content-length': String(MAX + 1) } }), MAX + 1],
      // Cut off at the limit: its length was not measured.
      [() => new Response(new Uint8Array(MAX + 1)), undefined],
    ] as const;
    for (const [download, bytes] of cases) {
      const w = world(withAll);
      w.site.download = download;
      await w.run(12);
      const [record] = w.assets('file');
      expect(record).toMatchObject({ status: 'too_large' });
      expect(record!.bytes).toBe(bytes);
      expect(record).not.toHaveProperty('data');
      expect(record).not.toHaveProperty('sha256');
    }
  });

  it('records not_available only after three daily tries', async () => {
    const w = world(withAll);
    w.site.status['/files/'] = 404;
    await w.run(12);
    await w.elapse(DAY + HOUR);
    expect(w.asked.filter((a) => a.path.includes('/files/'))).toHaveLength(2);
    expect(w.assets('file')).toEqual([]);
    await w.elapse(DAY + HOUR);
    expect(w.asked.filter((a) => a.path.includes('/files/'))).toHaveLength(3);
    expect(w.assets('file')).toEqual([expect.objectContaining({ status: 'not_available', message_ids: ['m1'] })]);
  });

  it('stores and downloads nothing without proof of the account', async () => {
    const w = world(withAll);
    w.site.unproven = '/files/';
    await w.run(10);
    expect(w.downloads).toEqual([]);
    expect(w.assets('file')).toEqual([]);
    expect((await w.state()).blocked!.why).toContain('not proven');
  });

  it('finds the files of state written before them by one more walk, and only one', async () => {
    const w = world(withAll);
    await w.run(3);
    const state = await w.state();
    delete state.rooms['room-a']!.files;
    delete state.assets;
    await w.store.save(await w.key(), state);
    const walks = () => w.asked.filter((a) => a.path.endsWith('/messages')).length;
    const before = walks();
    w.delivered.length = 0;
    await w.run(12, 2 * MIN);
    // The newest page and the empty one before it.
    expect(walks() - before).toBe(2);
    expect((await w.state()).rooms['room-a']!.rescan).toBeUndefined();
    expect(w.assets('file')).toHaveLength(1);
    // No message is stored a second time.
    expect(w.delivered.filter((c) => c.text.includes('dot-delta'))).toHaveLength(0);
  });
});

describe('failures', () => {
  it('pauses only the kind that met a 403, and leaves a topic whose items are gone for 7 days', async () => {
    const w = world(withAll);
    w.site.status['/automations'] = 403;
    w.site.status['/items'] = 404;
    await w.run(30);
    expect(Object.keys((await w.state()).assets!.blocked!)).toEqual(['task']);
    expect(w.assets().map((a) => a.kind)).toEqual(['file']);
    const items = () => w.asked.filter((a) => a.path.endsWith('/items')).length;
    expect(items()).toBe(1);
    delete w.site.status['/items'];
    await w.elapse(5 * DAY);
    expect(items()).toBe(1);
    await w.elapse(3 * DAY);
    expect(w.assets('topic')).toHaveLength(1);
  });

  it('stores nothing from an unknown shape, counts it against the platform and backs off', async () => {
    for (const part of ['/activity/topics', '/items', '/automations']) {
      const w = world();
      w.site.body[part] = { surprise: true };
      const hits = () => w.asked.filter((a) => a.path.endsWith(part)).length;
      while (hits() === 0) await w.tick();
      expect(await w.store.load('cs_site_stop_v1:chatgpt'), part).toMatchObject({ fails: 1 });
      expect(w.assets(part === '/automations' ? 'task' : 'topic')).toEqual([]);
      await w.elapse(50 * MIN);
      expect(hits(), part).toBe(1);
      await w.elapse(2 * HOUR);
      expect(hits(), part).toBe(2);
    }
  });

  it('stops the whole platform on a 429', async () => {
    const w = world();
    w.site.status['/activity/topics'] = 429;
    await w.run(3);
    expect(await w.store.load('cs_site_stop_v1:chatgpt')).toMatchObject({ why: 'rate-limited' });
    const sent = w.asked.length;
    await w.tick(5 * MIN);
    expect(w.asked).toHaveLength(sent);
  });
});

describe('the routes', () => {
  const dot = '/backend-api/tbo/dot~a';
  it('admits exactly the built URLs as GET; the file one never through the text channel', () => {
    for (const path of [`${dot}/activity/topics?limit=100`, `${dot}/activity/topics?limit=100&cursor=a`,
      `${dot}/activity/topics/t/items`, `${dot}/automations`]) {
      expect(checkBackfillRequest({ url: ORIGIN + path }, ORIGIN).ok, path).toBe(true);
      expect(checkBackfillRequest({ url: ORIGIN + path, method: 'POST', body: '{}' }, ORIGIN).ok, path).toBe(false);
    }
    const file = `${ORIGIN}/backend-api/messaging/rooms/r/files/f`;
    expect(isDotRequestUrl(file, ORIGIN)).toBe(true);
    expect(checkBackfillRequest({ url: file }, ORIGIN).ok).toBe(false);
    for (const path of [`${dot}/activity/topics`, `${dot}/activity/topics?limit=25`, `${dot}/activity/topics/t`,
      `${dot}/automations/a`, `${dot}/automations?cursor=a`, `${dot}/passwords`, `${dot}/memories`,
      `${dot}/computers`, `${dot}/channels`, '/backend-api/messaging/rooms/r/files',
      '/backend-api/messaging/rooms/r/files/f?x=1', '/backend-api/messaging/rooms/r/channels']) {
      expect(isDotRequestUrl(ORIGIN + path, ORIGIN), path).toBe(false);
      expect(checkBackfillRequest({ url: ORIGIN + path }, ORIGIN).ok, path).toBe(false);
    }
  });
});

describe('what a person sees', () => {
  it('a status row of its own with the accepted keys, and the popup line', async () => {
    const w = world(withAll);
    await w.run(12);
    const rows = await dotStatusRows([await w.key()], (k) => w.store.load(k), w.now());
    const row = rows.find((r) => r.platform === 'chatgpt-dot-assets')!;
    expect(row).toEqual({
      platform: 'chatgpt-dot-assets', captured_by_this_browser: 3, pending: 0, paused_reason: null,
      account_fingerprint: expect.stringMatching(/^[0-9a-f]{64}$/),
    });
    const text = popupText(renderPopup({
      enabled: true, block: null, state: null, target: null, failures: { entries: [], dropped: 0 }, now: 1,
      dot: dotSummary(await w.state()),
    }));
    expect(text).toContain('topics, tasks and files: 3 stored, 0 waiting, 0 files too large or not available');
  });
});
