/**
 * One daily cap and one pace per platform and install, whatever number of ledgers
 * and jobs ask (README: "Its daily cap is per install"). Synthetic data only.
 */
import { describe, expect, it } from 'vitest';
import { runBackfill, type HttpResponse } from '../lib/backfill/engine';
import { memoryStore, type BackfillStore } from '../lib/backfill/store';
import { DEEPSEEK_LIST_PATH } from '../lib/backfill/enumerate';
import { openLedger } from '../lib/backfill/ledger';
import { idsHeldElsewhere } from '../lib/backfill/chatgpt-account-ledgers';
import { fingerprintedChatGptScope } from '../lib/backfill/chatgpt-workspace';
import { countHistory, dailyReserve, historyHold, readDaily, type DailyBudget } from '../lib/backfill/daily-budget';
import { dayKeyOf, headerOf, initialState, stateKey } from '../lib/backfill/types';
import { buildCoverage, type CoverageInput } from '../lib/coverage';
import { coverageView } from '../lib/coverage-view';
import type { BackfillPace } from '../lib/backfill/pace';

const ORIGIN = 'https://chat.deepseek.com';
const CAP = 6;
const PACE: BackfillPace = {
  enumerate: { minIntervalMs: 2_000, maxPerDay: null },
  detail: { minIntervalMs: 20_000, maxPerDay: CAP, dailyCapBand: { min: CAP, max: CAP } },
};

function world() {
  let t = new Date(2026, 11, 24, 10, 0, 0).getTime();
  const clock = { now: () => t, async sleep(ms: number) { t += ms; } };
  const bodies: Array<{ id: string; at: number }> = [];
  const store = memoryStore();
  const http = async (url: string): Promise<HttpResponse> => {
    const u = new URL(url);
    if (u.pathname === DEEPSEEK_LIST_PATH) {
      return { status: 200, text: JSON.stringify({ code: 0, data: { biz_code: 0, biz_data: { has_more: false, chat_sessions: [] } } }) };
    }
    const id = u.searchParams.get('chat_session_id')!;
    bodies.push({ id, at: t });
    return { status: 200, text: JSON.stringify({ code: 0, data: { biz_code: 0, biz_data: {
      chat_session: { id, current_message_id: 1 },
      chat_messages: [{ message_id: 1, parent_id: null, role: 'USER', content: 'x' }],
    } } }) };
  };
  const run = (scope: string, maxDetails = 2) => runBackfill({
    platform: 'deepseek', origin: ORIGIN, scope, store, http, clock, pace: PACE, maxDetails,
    sink: async (captured) => ({ saved: true, sessionId: captured.sessionId }),
  });
  return { store, clock, bodies, run, later: (ms: number) => { t += ms; }, now: () => t };
}

async function seed(store: BackfillStore, scope: string, today?: { count: number; cap: number; day: string }) {
  const opened = await openLedger(store, 'deepseek', scope);
  if (!opened.ok) throw new Error('fixture');
  opened.state.pending = Array.from({ length: 20 }, (_, i) => `${scope}-${String(i).padStart(3, '0')}`);
  opened.state.enumCursor = { offset: 20, complete: true };
  if (today) opened.state.detailToday = today;
  await opened.ledger.save(opened.state);
}

const DAY = 24 * 60 * 60_000;

describe('one daily cap per platform and install', () => {
  it('two ledgers share it, a restart keeps it, and a new day starts it again', async () => {
    const w = world();
    await seed(w.store, 'a');
    await seed(w.store, 'b');
    for (let i = 0; i < 6; i += 1) {
      await w.run(i % 2 === 0 ? 'a' : 'b');
      w.later(60_000);
    }
    expect(w.bodies).toHaveLength(CAP);
    // Alternating wakes: neither ledger is starved.
    expect(w.bodies.filter((b) => b.id.startsWith('a-'))).toHaveLength(4);
    expect(w.bodies.filter((b) => b.id.startsWith('b-'))).toHaveLength(2);
    expect((await w.run('a')).stopped).toBe('daily-cap');
    w.later(DAY);
    await w.run('b');
    expect(w.bodies).toHaveLength(CAP + 2);
  });

  it('adds up what the ledgers already counted today instead of starting over', async () => {
    const w = world();
    const day = dayKeyOf(w.now());
    await seed(w.store, 'a', { day, count: 3, cap: CAP });
    await seed(w.store, 'b', { day, count: 2, cap: CAP });
    await w.run('a');
    await w.run('b');
    expect(w.bodies).toHaveLength(1);
    expect((await readDaily(w.store, 'deepseek', day)).count).toBe(CAP);
  });

  it('keeps the gap between two requests across ledgers, also when they run at once', async () => {
    const w = world();
    await seed(w.store, 'a');
    await seed(w.store, 'b');
    await Promise.all([w.run('a'), w.run('b')]);
    w.later(1_000);
    await w.run('b', 1);
    const at = w.bodies.map((b) => b.at);
    expect(at).toHaveLength(5);
    for (let i = 1; i < at.length; i += 1) expect(at[i]! - at[i - 1]!).toBeGreaterThanOrEqual(20_000);
  });

  it('holds back room for a Dot for the hours left in the day, whatever it already used', () => {
    const at = (hour: number) => Date.UTC(2026, 11, 26, hour);
    const dot = { day: 'd', count: 0, dots: 0, hasDots: true as const };
    expect(dailyReserve({ day: 'd', count: 0, dots: 0 }, 400, at(0))).toBe(0);
    expect([0, 12, 23].map((hour) => dailyReserve(dot, 171, at(hour)))).toEqual([63, 32, 3]);
    expect(dailyReserve({ ...dot, dots: 90 }, 171, at(12))).toBe(32);
    expect(dailyReserve(dot, 171, at(24) - 1)).toBe(1);
    // Never more than half, so history always moves.
    expect(dailyReserve(dot, 8, at(0))).toBe(4);
  });

  it('spreads ChatGPT history over the day, and still uses the whole cap', () => {
    const HOUR = 60 * 60_000;
    const midnight = Date.UTC(2026, 11, 26);
    const spend = (platform: string, hasDots: boolean) => {
      const budget: DailyBudget = { day: 'd', count: 0, dots: 0, ...(hasDots ? { hasDots: true as const } : {}) };
      return Array.from({ length: 24 }, (_, hour) => {
        let made = 0;
        for (let at = midnight + hour * HOUR; at < midnight + (hour + 1) * HOUR; at += 70_000) {
          if (historyHold(platform, budget, 171, at)) continue;
          countHistory(budget, at);
          made += 1;
        }
        return made;
      });
    };
    const total = (hours: number[]) => hours.reduce((a, b) => a + b, 0);
    const spread = spend('chatgpt', false);
    expect(Math.max(...spread)).toBe(15);
    expect(total(spread)).toBe(171);
    expect(Math.max(...spend('chatgpt', true))).toBe(15);
    expect(total(spend('chatgpt', true))).toBeGreaterThan(165);
    expect(Math.max(...spend('deepseek', false))).toBeGreaterThan(50);
    // A file is two requests, even where an hour's share is one.
    expect(historyHold('chatgpt', { day: 'd', count: 0, dots: 0 }, 6, midnight, 2)).toBeNull();
  });
});

describe('the coverage page', () => {
  it('shows the platform’s cap once, with the shared count', () => {
    const now = new Date(2026, 11, 24, 10, 0, 0).getTime();
    const day = dayKeyOf(now);
    const scope = (name: string) => ({
      platform: 'deepseek', scope: name, registered: true, skippedReason: null,
      header: headerOf({ ...initialState('deepseek', name), detailToday: { day, count: 1, cap: 400 } }),
      debt: { pending: ['x'], archived: [], times: new Map() },
    });
    const report = buildCoverage({
      scopes: [scope('a'), scope('b')], enabled: true, hostPaused: false, presetRaw: undefined, tick: null, now,
      daily: { deepseek: { day, count: 77, cap: 180, dots: 0 } },
    } as CoverageInput);
    expect(report.rows.map((row) => row.speed.bodiesToday)).toEqual([77, 77]);
    const quotas = JSON.stringify(coverageView(report, now)).match(/"line":"[^"]*77[^"]*"/g) ?? [];
    expect(quotas).toHaveLength(1);
  });
});

describe('a conversation held by one ChatGPT ledger is not owed by the other', () => {
  it('also when the older unscoped ledger lists again', async () => {
    const store = memoryStore();
    const digest = 'a'.repeat(64);
    const mine = fingerprintedChatGptScope(digest);
    const account = await openLedger(store, 'chatgpt', mine);
    const legacy = await openLedger(store, 'chatgpt', 'default');
    if (!account.ok || !legacy.ok) throw new Error('fixture');
    account.state.pending = ['held-pending'];
    account.state.archived = ['held-done'];
    await account.ledger.save(account.state);
    legacy.state.accountLease = { value: digest, saltId: 's', source: 'request-header-chatgpt-account-id', at: 1 };
    await legacy.ledger.save(legacy.state);
    expect([...(await idsHeldElsewhere(store, 'default'))!].sort()).toEqual(['held-done', 'held-pending']);
  });
});
