/**
 * DeepSeek list paging with the measured `lte_cursor.*` parameters (2026-12-24).
 * Every body here is synthetic, in the measured key shape:
 * data.biz_data.{chat_sessions[{id,title,title_type,model_type,pinned,updated_at}],has_more}.
 */
import { describe, it, expect } from 'vitest';
import { runBackfill, type HttpResponse } from '../lib/backfill/engine';
import { memoryStore } from '../lib/backfill/store';
import { DEEPSEEK_LIST_PATH, parseDeepSeekListPage } from '../lib/backfill/enumerate';
import { isAllowedBackfillUrl } from '../lib/backfill/tab-port';
import type { Clock } from '../lib/backfill/pace';
import { initialState, headerOf, stateKey } from '../lib/backfill/types';

const ORIGIN = 'https://chat.deepseek.com';
const FIRST = `${ORIGIN}${DEEPSEEK_LIST_PATH}?count=100&lte_cursor.pinned=false`;
const next = (pinned: boolean, at: number) =>
  `${ORIGIN}${DEEPSEEK_LIST_PATH}?count=100&lte_cursor.pinned=${pinned}&lte_cursor.updated_at=${at}`;

function clock(): Clock {
  let t = Date.parse('2026-12-24T00:00:00.000Z');
  return { now: () => t, async sleep(ms: number) { t += ms; } };
}

function row(n: number, over: Record<string, unknown> = {}) {
  return {
    id: `ds-${String(n).padStart(4, '0')}-aaaaaaaa`, title: 'synthetic', title_type: 'SYSTEM',
    model_type: 'default', pinned: false, updated_at: 1_754_000_000.5 - n, ...over,
  };
}

const page = (sessions: unknown[], hasMore: boolean) => JSON.stringify({
  code: 0, msg: '', data: { biz_code: 0, biz_msg: '', biz_data: { chat_sessions: sessions, has_more: hasMore } },
});

function backend(pages: string[]) {
  const calls: string[] = [];
  const http = async (url: string): Promise<HttpResponse> => {
    calls.push(url);
    return { status: 200, text: pages[Math.min(calls.length - 1, pages.length - 1)]! };
  };
  return { http, calls };
}

const tick = (store: ReturnType<typeof memoryStore>, http: (u: string) => Promise<HttpResponse>) =>
  runBackfill({
    platform: 'deepseek', origin: ORIGIN, scope: 'acct', store, http, clock: clock(), maxDetails: 0,
  });

describe('DeepSeek lte_cursor paging', () => {
  it('takes the cursor from the last row (updated_at verbatim, pinned); no seq_id needed', () => {
    const parsed = parseDeepSeekListPage(page([row(1), row(2)], true));
    expect(parsed.ok && parsed.page.nextCursor).toBe(`false|${row(2).updated_at}`);
  });

  it('pages with the measured parameters, skips the inclusive overlap, and finishes on has_more=false', async () => {
    const store = memoryStore();
    const be = backend([page([row(1), row(2), row(3)], true), page([row(3), row(4)], false)]);
    await tick(store, be.http);
    const report = await tick(store, be.http);
    expect(be.calls).toEqual([FIRST, next(false, row(3).updated_at)]);
    expect(report.state.pending).toEqual([1, 2, 3, 4].map((n) => row(n).id));
    expect(report.state.enumCursor.offset).toBe(4);
    expect(report.state.enumCursor.complete).toBe(true);
    expect(report.enumTruncated).toBeNull();
    expect(report.state.enumCursor.seen).toBeUndefined();
  });

  it('pinned rows first: listed once, not lost, and the cursor leaves the pinned block', async () => {
    const store = memoryStore();
    // Pinned rows are older than the unpinned ones that follow them.
    const pinned = [row(50, { pinned: true }), row(60, { pinned: true })];
    const be = backend([page([...pinned, row(1), row(2)], true), page([row(2), row(3)], false)]);
    await tick(store, be.http);
    const report = await tick(store, be.http);
    expect(be.calls[1]).toBe(next(false, row(2).updated_at));
    expect(report.state.pending).toEqual([50, 60, 1, 2, 3].map((n) => row(n).id));
    expect(report.state.enumCursor.complete).toBe(true);
  });

  it('a page ending on a pinned row sends pinned=true, and a repeat of it halts instead of looping', async () => {
    const store = memoryStore();
    const rows = [row(1, { pinned: true }), row(2, { pinned: true })];
    const be = backend([page(rows, true)]);
    await tick(store, be.http);
    const report = await tick(store, be.http);
    expect(be.calls[1]).toBe(next(true, row(2).updated_at));
    expect(report.halted?.reason).toBe('shape-changed');
    expect(report.halted?.detail).toContain('has_more');
    expect(report.state.enumCursor.complete).toBe(false);
  });

  it('nothing new while has_more is true is a named halt, never complete (ties filling a page)', async () => {
    const store = memoryStore();
    const tie = { updated_at: 1_754_000_000 };
    const be = backend([page([row(1, tie), row(2, tie)], true), page([row(2, tie), row(1, tie)], true)]);
    await tick(store, be.http);
    const report = await tick(store, be.http);
    expect(report.halted?.reason).toBe('shape-changed');
    expect(report.state.enumCursor.complete).toBe(false);
  });

  it('an empty page with has_more=true is a halt, not the end of the list', async () => {
    const store = memoryStore();
    const report = await tick(store, backend([page([], true)]).http);
    expect(report.halted?.reason).toBe('shape-changed');
    expect(report.state.enumCursor.complete).toBe(false);
  });

  it.each([
    ['halted as cursor-missing', { offset: 100, complete: true, truncated: 'cursor-missing' as const }],
    ['holding a numeric seq_id cursor', { offset: 100, complete: false, cursor: 900 }],
  ])('an old saved cursor %s restarts from the top', async (_name, enumCursor) => {
    const store = memoryStore();
    const state = { ...initialState('deepseek', 'acct'), enumCursor };
    await store.save(stateKey('deepseek', 'acct'), headerOf(state));
    const be = backend([page([row(1)], false)]);
    const report = await tick(store, be.http);
    expect(be.calls).toEqual([FIRST]);
    expect(report.state.enumCursor.complete).toBe(true);
    expect(report.state.enumCursor.truncated).toBeUndefined();
  });

  it('cursor-missing written by this paging does not restart on every tick', async () => {
    const store = memoryStore();
    const be = backend([page([row(1, { pinned: undefined })], true)]);
    await tick(store, be.http);
    const report = await tick(store, be.http);
    expect(be.calls).toEqual([FIRST]);
    expect(report.state.enumCursor.truncated).toBe('cursor-missing');
  });

  it('allows exactly the built list URLs and nothing wider', () => {
    const allowed = (u: string) => isAllowedBackfillUrl(u, ORIGIN);
    const base = `${ORIGIN}${DEEPSEEK_LIST_PATH}`;
    expect(allowed(FIRST)).toBe(true);
    expect(allowed(next(false, 1754286347.994))).toBe(true);
    expect(allowed(next(true, 1738669735))).toBe(true);
    for (const refused of [
      base,
      `${base}?count=100`,
      `${base}?count=100&before_seq_id=997`,
      `${base}?count=500&lte_cursor.pinned=false`,
      `${FIRST}&extra=1`,
      `${FIRST}&lte_cursor.pinned=false`,
      `${base}?count=100&lte_cursor.pinned=maybe`,
      `${base}?count=100&lte_cursor.pinned=true`,
      `${base}?count=100&lte_cursor.pinned=false&lte_cursor.updated_at=abc`,
      `${FIRST}#frag`,
    ]) expect(allowed(refused), refused).toBe(false);
  });
});
