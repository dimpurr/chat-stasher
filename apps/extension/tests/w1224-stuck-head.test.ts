/**
 * One conversation must not hold a platform's whole queue (2026-12-24).
 *
 * `transport-error` and `auth-refused` are transient and retried for ever, but the
 * retry asks for the same conversation at the head of the queue. When the failure
 * belongs to that conversation, the site answers and nothing else is ever fetched.
 * All ids and bodies are synthetic.
 */
import { describe, expect, it } from 'vitest';
import { runBackfill, type HttpResponse } from '../lib/backfill/engine';
import { memoryStore } from '../lib/backfill/store';
import { DEEPSEEK_LIST_PATH, GROK_PLAN, MAX_REQUEST_BODY_BYTES } from '../lib/backfill/enumerate';
import { checkBackfillRequest } from '../lib/backfill/tab-port';
import type { Clock } from '../lib/backfill/pace';

const GROK = 'https://grok.com';
const uuid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;

describe('Grok step 2 · a long conversation’s own request is allowed', () => {
  it('admits the body the plan builds for 500 responses', () => {
    const step2 = GROK_PLAN.detailStep2!;
    const skeleton = JSON.stringify({
      responseNodes: Array.from({ length: 500 }, (_, i) => ({ responseId: uuid(i), sender: 'human' })),
    });
    const body = step2.body(uuid(1), skeleton)!;
    expect(body.length).toBeGreaterThan(MAX_REQUEST_BODY_BYTES);
    const verdict = checkBackfillRequest(
      { url: step2.url(GROK, uuid(1)), method: 'POST', body, contentType: step2.contentType }, GROK,
    );
    expect(verdict.ok, verdict.ok ? '' : verdict.detail).toBe(true);
  });
});

const ORIGIN = 'https://chat.deepseek.com';
const IDS = ['ds-0001', 'ds-0002', 'ds-0003'];
const listBody = JSON.stringify({
  code: 0,
  data: { biz_code: 0, biz_data: { has_more: false, chat_sessions: IDS.map((id, i) => ({ id, pinned: false, updated_at: 1_755_000_000 - i })) } },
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

function scenario(failing: (id: string) => 'throw' | number | null) {
  let t = Date.parse('2026-12-24T00:00:00.000Z');
  const clock: Clock = { now: () => t, async sleep(ms: number) { t += ms; } };
  const asked: string[] = [];
  const http = async (url: string): Promise<HttpResponse> => {
    const u = new URL(url);
    if (u.pathname === DEEPSEEK_LIST_PATH) return { status: 200, text: listBody };
    const id = u.searchParams.get('chat_session_id')!;
    asked.push(id);
    const how = failing(id);
    if (how === 'throw') throw new Error('synthetic transport failure');
    return how === null ? { status: 200, text: detailBody(id) } : { status: how, text: '{}' };
  };
  const store = memoryStore();
  const tick = async () => {
    t += 13 * 60 * 60_000;  // past any backoff, the platform breaker's 12 h cap included
    return runBackfill({
      platform: 'deepseek', origin: ORIGIN, scope: 'acct', store, http, clock,
      sink: async (captured) => ({ saved: true, sessionId: captured.sessionId }),
    });
  };
  return { tick, asked };
}

describe('a conversation that keeps failing steps aside', () => {
  it.each([['a transport failure', 'throw' as const], ['a 401', 401]])(
    'after three attempts at %s the others are fetched, and it stays owed', async (_name, how) => {
      const s = scenario((id) => (id === IDS[0] ? how : null));
      for (let i = 0; i < 3; i += 1) await s.tick();
      expect(s.asked).toEqual([IDS[0], IDS[0], IDS[0]]);
      const report = await s.tick();
      expect(s.asked.slice(3, 5)).toEqual([IDS[1], IDS[2]]);
      expect(report.state.pending).toEqual([IDS[0]]);
    });

  it('it is tried again once the rest are done', async () => {
    let broken = true;
    const s = scenario((id) => (id === IDS[0] && broken ? 'throw' : null));
    for (let i = 0; i < 3; i += 1) await s.tick();
    broken = false;
    const report = await s.tick();
    expect(report.state.pending).toEqual([]);
    expect(s.asked.at(-1)).toBe(IDS[0]);
  });

  it('when everything fails, nothing is written off and the backoff still applies', async () => {
    const s = scenario(() => 'throw');
    let report = await s.tick();
    for (let i = 0; i < 12; i += 1) report = await s.tick();
    expect(s.asked).toHaveLength(13);                 // one request per tick
    expect([...report.state.pending].sort()).toEqual(IDS);
    expect(report.halted?.reason).toBe('transport-error');
  });
});
