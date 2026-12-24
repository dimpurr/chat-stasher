/**
 * The stored DeepSeek cursor seen live on 2026-12-24 (1000484, 100 listed, a
 * transport-error halt), and a listing whose own URL the page refuses.
 */
import { describe, expect, it } from 'vitest';
import { runBackfill, type HttpResponse } from '../lib/backfill/engine';
import { memoryStore } from '../lib/backfill/store';
import { checkBackfillRequest } from '../lib/backfill/tab-port';
import { initialState, stateKey, headerOf } from '../lib/backfill/types';
import type { Clock } from '../lib/backfill/pace';

const ORIGIN = 'https://chat.deepseek.com';
const listBody = JSON.stringify({
  code: 0, data: { biz_code: 0, biz_data: { has_more: false, chat_sessions: [] } },
});

async function stored(cursor: unknown) {
  const store = memoryStore();
  const state = initialState('deepseek', 'acct');
  state.enumCursor = { offset: 100, complete: false, cursor: cursor as number };
  state.halted = {
    reason: 'transport-error', at: 1, attempts: 3, retryAt: 2,
    detail: 'list cursor=1000484 (enumerated 100): refused: url is not a same-origin backfill endpoint',
  };
  await store.save(stateKey('deepseek', 'acct'), headerOf(state));
  return store;
}

function run(store: ReturnType<typeof memoryStore>, refuse?: (url: string) => boolean) {
  let t = Date.parse('2026-12-24T00:00:00.000Z');
  const clock: Clock = { now: () => t, async sleep(ms: number) { t += ms; } };
  const asked: string[] = [];
  const http = async (url: string): Promise<HttpResponse> => {
    asked.push(url);
    const verdict = checkBackfillRequest({ url }, ORIGIN);
    if (!verdict.ok) throw new Error(verdict.reason);
    if (refuse?.(url)) throw new Error('refused: url is not a same-origin backfill endpoint');
    return { status: 200, text: listBody };
  };
  const tick = () => {
    t += 3 * 60 * 60_000;
    return runBackfill({ platform: 'deepseek', origin: ORIGIN, scope: 'acct', store, http, clock });
  };
  return { tick, asked };
}

const FIRST = `${ORIGIN}/api/v0/chat_session/fetch_page?count=100&lte_cursor.pinned=false`;

describe('a cursor an older build stored', () => {
  it.each([1000484, '1000484'])('%o restarts the listing from the top', async (cursor) => {
    const s = run(await stored(cursor));
    const report = await s.tick();
    expect(s.asked).toEqual([FIRST]);
    expect(report.halted).toBeNull();
  });
});

describe('a list URL the page refuses', () => {
  const lte = 'false|1754286347.994';
  it('restarts the listing once', async () => {
    const store = memoryStore();
    const state = initialState('deepseek', 'acct');
    state.enumCursor = { offset: 100, complete: false, cursor: lte, scheme: 'lte' };
    await store.save(stateKey('deepseek', 'acct'), headerOf(state));
    const s = run(store, (url) => url.includes('updated_at'));
    const report = await s.tick();
    expect(s.asked.at(-1)).toBe(FIRST);
    expect(report.halted).toBeNull();
    expect(report.state.enumCursor.complete).toBe(true);
  });

  it('halts, retryably, if the restart is refused too', async () => {
    const s = run(await stored(1000484), () => true);
    const report = await s.tick();
    expect(report.halted?.reason).toBe('transport-error');
    expect(s.asked).toHaveLength(1);
  });
});
