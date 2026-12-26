/**
 * A Dot that stops must be visible: in the status report the host stores, and in
 * the popup. No Dot on the account shows nothing. Synthetic data only.
 */
import { describe, expect, it } from 'vitest';
import { DOT_STATE_PREFIX, dotStatusRows, dotSummary, type DotState } from '../lib/backfill/dot';
import { popupText, renderPopup, type PopupModel } from '../lib/popup-view';

const room = (over: Record<string, unknown> = {}) => ({
  dotId: 'dot~a', title: 'Dot', back: null, reachedStart: false, seen: {}, ...over,
});
const stopped = (why: string): DotState => ({
  v: 1,
  rooms: { 'room-a': room({ walkedAt: 1 }), 'room-b': room({ failed: { at: 1, count: 1, why } }) },
});

const model = (over: Partial<PopupModel> = {}): PopupModel => ({
  enabled: true, block: null, state: null, target: null, failures: { entries: [], dropped: 0 }, now: 1, ...over,
});

describe('the status row', () => {
  it.each(['HTTP 403', 'the message page has an unknown shape or did not advance'])(
    'a Dot stopped by %s is reported with its reason', async (why) => {
      const key = `${DOT_STATE_PREFIX}chatgpt:fp1:${'f'.repeat(64)}`;
      const rows = await dotStatusRows([key, 'cs_backfill_v2:grok:g'], async (k) => (k === key ? stopped(why) : undefined), 1);
      expect(rows).toEqual([{
        platform: 'chatgpt-dot', captured_by_this_browser: 1, pending: 1, paused_reason: why,
        account_fingerprint: 'f'.repeat(64),
      }]);
    });

  it('a list that failed is reported, not read as no Dot', () => {
    const summary = dotSummary({ v: 1, rooms: {}, listFailed: { at: 1, count: 1, why: 'HTTP 403' } });
    expect(summary).toEqual({ captured: 0, pending: 0, paused: 'HTTP 403' });
  });

  it('waiting for the account is reported', async () => {
    const rows = await dotStatusRows(['cs_dot_waiting_v1'], async () => ({ at: 1 }), 1);
    expect(rows[0]?.paused_reason).toContain('waiting');
  });

  it('a room not read for three hours says since when, and a reason it already has comes first', async () => {
    const HOUR = 60 * 60_000;
    const at = Date.UTC(2026, 11, 26, 3, 14);
    const key = `${DOT_STATE_PREFIX}s`;
    const reason = async (rooms: Record<string, unknown>, now: number) => (
      (await dotStatusRows([key], async () => ({ v: 1, rooms }), now))[0]?.paused_reason);
    const read = room({ checkedAt: at, walkedAt: 1 });
    expect(await reason({ a: read }, at + 3 * HOUR - 1)).toBeNull();
    expect(await reason({ a: read, b: room({ checkedAt: at + HOUR, walkedAt: 1 }) }, at + 3 * HOUR))
      .toBe('not read since 2026-12-26T03:14:00.000Z');
    expect(await reason({ a: room({ checkedAt: at, unlisted: true }) }, at + 9 * HOUR)).toBeNull();
    expect(await reason({ a: room({ checkedAt: at, failed: { at, count: 1, why: 'HTTP 403' } }) }, at + 9 * HOUR)).toBe('HTTP 403');
  });

  it('unreadable stored positions are reported', () => {
    expect(dotSummary({ v: 9 })?.paused).toContain('unreadable');
  });

  it.each([undefined, null, { v: 1, rooms: {}, listedAt: 1 }])('no Dot (%o) is nothing at all', async (raw) => {
    expect(dotSummary(raw)).toBeNull();
    expect(await dotStatusRows([`${DOT_STATE_PREFIX}s`], async () => raw, 1)).toEqual([]);
  });
});

describe('the popup', () => {
  it('shows the same counts and reason', () => {
    const text = popupText(renderPopup(model({ dot: { captured: 1, pending: 1, paused: 'HTTP 403' } })));
    expect(text).toContain('Dots: 1 captured, 1 not finished');
    expect(text).toContain('paused: HTTP 403');
  });

  it('says nothing about Dots when there is none', () => {
    expect(popupText(renderPopup(model()))).not.toContain('Dots');
  });
});
