/**
 * "machine-wide backfill coordination unavailable: timeout" (seen on Grok
 * 2026-12-24). A slow host start is not an unavailable host, and it is never the
 * fault of the conversation that happened to be next. Synthetic data only.
 */
import { afterEach, describe, expect, it, vi } from 'vitest';
import { coordinate } from '../lib/native-host';
import { runBackfill, type HttpResponse } from '../lib/backfill/engine';
import { memoryStore } from '../lib/backfill/store';
import { DEEPSEEK_LIST_PATH } from '../lib/backfill/enumerate';

const previous = (globalThis as any).chrome;
afterEach(() => {
  (globalThis as any).chrome = previous;
  vi.useRealTimers();
});

/** A host whose first `silent` requests are never answered in time. */
function slowHost(silent: number, after = 0) {
  const sent: any[] = [];
  (globalThis as any).chrome = {
    ...previous,
    runtime: {
      ...previous.runtime,
      sendNativeMessage: (_name: string, message: any, respond: (r: unknown) => void) => {
        sent.push(message);
        if (sent.length <= silent) return;
        setTimeout(() => respond({
          protocol: 1, type: 'coordination', ok: true, request_id: message.request_id,
          granted: true, active_installs: 1, gentle: false, cooldown_until: 0, wait_ms: 0,
        }), after);
      },
    },
  };
  return sent;
}

const token = () => coordinate({ mode: 'token', platform: 'grok', installId: 'synthetic', segment: 'detail' });

describe('a coordination request the host is slow to answer', () => {
  it('waits longer than ten seconds', async () => {
    vi.useFakeTimers();
    slowHost(0, 25_000);
    const answer = token();
    await vi.advanceTimersByTimeAsync(25_000);
    expect((await answer).ok).toBe(true);
  });

  it('is asked once more after a timeout', async () => {
    vi.useFakeTimers();
    const sent = slowHost(1);
    const answer = token();
    await vi.advanceTimersByTimeAsync(120_000);
    expect((await answer).ok).toBe(true);
    expect(sent).toHaveLength(2);
    expect(sent[0].request_id).not.toBe(sent[1].request_id);
  });

  it('and is reported as a timeout after two', async () => {
    vi.useFakeTimers();
    const sent = slowHost(9);
    const answer = token();
    await vi.advanceTimersByTimeAsync(120_000);
    expect(await answer).toMatchObject({ ok: false, reason: 'timeout' });
    expect(sent).toHaveLength(2);
  });
});

describe('coordination trouble is not the conversation’s fault', () => {
  it('the same conversation stays next however often it happens', async () => {
    let t = Date.parse('2026-12-24T00:00:00.000Z');
    const clock = { now: () => t, async sleep(ms: number) { t += ms; } };
    const http = async (url: string): Promise<HttpResponse> => {
      if (new URL(url).pathname === DEEPSEEK_LIST_PATH) {
        return { status: 200, text: JSON.stringify({ code: 0, data: { biz_code: 0, biz_data: {
          has_more: false, chat_sessions: [{ id: 'ds-0001', pinned: false, updated_at: 2 }, { id: 'ds-0002', pinned: false, updated_at: 1 }],
        } } }) };
      }
      throw new Error('machine-wide backfill coordination unavailable: timeout');
    };
    const store = memoryStore();
    let report;
    for (let i = 0; i < 5; i += 1) {
      t += 3 * 60 * 60_000;
      report = await runBackfill({ platform: 'deepseek', origin: 'https://chat.deepseek.com', scope: 'acct', store, http, clock });
    }
    expect(report!.halted?.reason).toBe('transport-error');
    expect(report!.state.deferredDetail ?? []).toEqual([]);
  });
});
