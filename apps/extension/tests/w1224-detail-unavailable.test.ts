/**
 * A conversation the site no longer serves (2026-12-24).
 *
 * A body request answering 404 or 410 used to halt the whole platform as
 * `shape-changed`, for ever. It now skips that conversation, and after a second
 * such answer on a later day records it as "not available on the site": still
 * owed, never counted as archived, asked again at a slow rate.
 * All ids and bodies are synthetic.
 */
import { describe, expect, it } from 'vitest';
import { runBackfill, type HttpResponse } from '../lib/backfill/engine';
import { memoryStore } from '../lib/backfill/store';
import { DEEPSEEK_LIST_PATH } from '../lib/backfill/enumerate';
import { formatProgress, countsOf } from '../lib/backfill/progress';
import type { Clock } from '../lib/backfill/pace';

const ORIGIN = 'https://chat.deepseek.com';
const HOUR = 60 * 60_000;
const DAY = 24 * HOUR;
const ids = (n: number) => Array.from({ length: n }, (_, i) => `ds-${String(i + 1).padStart(4, '0')}`);

const listBody = (all: string[]) => JSON.stringify({
  code: 0,
  data: { biz_code: 0, biz_data: { has_more: false, chat_sessions: all.map((id, i) => ({ id, pinned: false, updated_at: 1_755_000_000 - i })) } },
});
const detailBody = (id: string) => JSON.stringify({
  code: 0,
  data: {
    biz_code: 0,
    biz_data: {
      chat_session: { id, current_message_id: 1 },
      chat_messages: [{ message_id: 1, parent_id: null, role: 'USER', content: 'synthetic' }],
    },
  },
});

function scenario(all: string[], status: (id: string) => number | null, listStatus = 200) {
  let t = Date.parse('2026-12-24T01:00:00.000Z');
  const clock: Clock = { now: () => t, async sleep(ms: number) { t += ms; } };
  const asked: string[] = [];
  const http = async (url: string): Promise<HttpResponse> => {
    const u = new URL(url);
    if (u.pathname === DEEPSEEK_LIST_PATH) return { status: listStatus, text: listStatus === 200 ? listBody(all) : '{}' };
    const id = u.searchParams.get('chat_session_id')!;
    asked.push(id);
    const code = status(id);
    return code === null ? { status: 200, text: detailBody(id) } : { status: code, text: '{}' };
  };
  const store = memoryStore();
  const tick = async (after = HOUR) => {
    t += after;
    return runBackfill({
      platform: 'deepseek', origin: ORIGIN, scope: 'acct', store, http, clock,
      sink: async (captured) => ({ saved: true, sessionId: captured.sessionId }),
    });
  };
  return { tick, asked };
}

describe('a conversation the site no longer serves', () => {
  it.each([404, 410])('a %s does not stop the others and is not asked again the same day', async (code) => {
    const all = ids(3);
    const s = scenario(all, (id) => (id === all[0] ? code : null));
    let report = await s.tick();
    for (let i = 0; i < 3; i += 1) report = await s.tick();
    expect(report.halted).toBeNull();
    expect(s.asked).toEqual(all);
    expect(report.state.archived).toEqual([all[1], all[2]]);
    expect(report.state.pending).toEqual([all[0]]);
    expect(report.state.unavailable?.[all[0]!]?.confirmed).toBeUndefined();
  });

  it('a second answer on a later day records the state, counted and never archived', async () => {
    const all = ids(2);
    const s = scenario(all, (id) => (id === all[0] ? 404 : null));
    await s.tick();
    await s.tick();
    let report = await s.tick(DAY);
    expect(report.state.unavailable?.[all[0]!]).toMatchObject({ status: 404, confirmed: true });
    expect(report.state.pending).toEqual([all[0]]);
    expect(report.state.archived).toEqual([all[1]]);
    expect(formatProgress(countsOf(report.state))).toContain('1 not available on the site');
    const before = s.asked.length;
    report = await s.tick(DAY);
    expect(s.asked.length).toBe(before);
    expect(report.halted).toBeNull();
  });

  it('it is tried again after a month, and leaves the state when the site answers', async () => {
    const all = ids(1);
    let gone = true;
    const s = scenario(all, () => (gone ? 404 : null));
    await s.tick();
    await s.tick(DAY);
    gone = false;
    const report = await s.tick(31 * DAY);
    expect(report.state.archived).toEqual(all);
    expect(report.state.pending).toEqual([]);
    expect(report.state.unavailable).toBeUndefined();
  });

  it('many in a row with nothing served still stops: the route itself may have moved', async () => {
    const all = ids(30);
    const s = scenario(all, () => 404);
    let report = await s.tick();
    for (let i = 0; i < 30; i += 1) report = await s.tick();
    expect(report.halted?.reason).toBe('shape-changed');
    expect(s.asked).toHaveLength(20);
    expect(report.state.pending).toHaveLength(30);
  });

  it('any other unexpected 4xx keeps the stop', async () => {
    const all = ids(2);
    const s = scenario(all, () => 400);
    const report = await s.tick();
    expect(report.halted?.reason).toBe('shape-changed');
    expect(s.asked).toEqual([all[0]]);
  });

  it('a list answering 404 keeps the stop', async () => {
    const s = scenario(ids(2), () => null, 404);
    const report = await s.tick();
    expect(report.halted?.reason).toBe('shape-changed');
    expect(s.asked).toEqual([]);
  });
});
