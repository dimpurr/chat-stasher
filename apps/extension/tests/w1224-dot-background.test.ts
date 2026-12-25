/**
 * Dot archiving does not depend on the history ledger (2026-12-24: the workspace
 * ledger was halted and 0 of 82 Dot messages were stored). Driven from the real
 * alarm tick; synthetic host, tab and data.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { IDBFactory } from 'fake-indexeddb';
import { withI18n } from './i18n-harness';
import { createSyntheticHost, type SyntheticHost } from './synthetic-native-host';
import { tabHttpPort } from '../lib/backfill/tab-port';
import { browserLocalStore } from '../lib/backfill/store';

const store: Record<string, unknown> = {};
let host: SyntheticHost;
const fakeBrowser: any = {
  runtime: {
    id: 'mock-extension-id',
    onStartup: { addListener() {} },
    onMessage: { addListener() {} },
    sendNativeMessage: (h: string, m: unknown) => host.sendNativeMessage(h, m),
  },
  storage: {
    local: {
      async get(defaults: Record<string, unknown> | null) {
        if (defaults === null) return { ...store };
        const out: Record<string, unknown> = {};
        for (const k of Object.keys(defaults)) out[k] = k in store ? store[k] : defaults[k];
        return out;
      },
      async set(values: Record<string, unknown>) { Object.assign(store, values); },
      async remove(keys: string | string[]) { for (const k of [keys].flat()) delete store[k]; },
    },
  },
  action: { async setBadgeText() {}, async setBadgeBackgroundColor() {}, async setTitle() {} },
  alarms: { create() {}, async clear() { return false; }, async get() { return undefined; }, onAlarm: { addListener() {} } },
  tabs: { async sendMessage() { throw new Error('injected through the transport seam'); } },
};

let now = 1_700_000_000_000;
const clock = { now: () => now, sleep: async (ms: number) => { now += ms; } };

function page(identified: () => boolean, failing: () => string | null = () => null) {
  const asked: string[] = [];
  const port = tabHttpPort(1, async (_id, msg) => {
    const m = msg as { type?: string; url?: string };
    if (m.type === 'cs-backfill-chatgpt-workspace') {
      return identified()
        ? { ok: true, workspace: 'acct-fixture-1', observed: true }
        : { ok: false, reason: 'workspace-unresolved', observed: false };
    }
    const url = new URL(m.url!);
    asked.push(url.pathname);
    if (m.type === 'cs-backfill-dot-file') {
      return {
        ok: true, status: 200, chatgptAccountIdHeader: 'acct-fixture-1', downloaded: true,
        file: { kind: 'stored', data: 'aGk=', bytes: 2 },
      };
    }
    const reply = (body: unknown) => ({
      ok: true, status: 200, text: JSON.stringify(body), chatgptAccountIdHeader: 'acct-fixture-1',
    });
    const fault = failing();
    if (fault && url.pathname.endsWith(fault)) return { ...reply({}), status: 500 };
    if (url.pathname === '/backend-api/tbo') {
      return reply({ items: [{ id: 'dot~a', display_name: 'Dot', messaging_room_id: 'room-a', owner_account_user_id: 'me' }], cursor: null });
    }
    if (url.pathname === '/backend-api/messaging/rooms/room-a') {
      return reply({ id: 'room-a', members: [{ account_user_id: 'me' }, { account_user_id: 'bot' }] });
    }
    if (url.pathname.endsWith('/messages')) {
      return reply({ items: url.searchParams.has('before') ? [] : [
        { id: 'm1', account_user_id: 'me', role: 'user', created_at: '2026-12-10T00:00:00.000000Z', content: { text: 'hi', attachments: [{ type: 'file', file_id: 'file-1' }] } },
      ] });
    }
    if (url.pathname.endsWith('/activity/topics')) return reply({ data: [], next_cursor: null });
    if (url.pathname.endsWith('/automations')) return reply({ items: [], cursor: null });
    return reply({ items: [], total: 0 });
  }, 5_000, browserLocalStore());
  return { port, asked };
}

beforeEach(async () => {
  for (const k of Object.keys(store)) delete store[k];
  host = createSyntheticHost({ up: true });
  (globalThis as any).indexedDB = new IDBFactory();
  vi.stubGlobal('browser', withI18n(fakeBrowser));
  vi.stubGlobal('chrome', fakeBrowser);
  vi.stubGlobal('defineBackground', (cb: any) => cb);
  vi.resetModules();
  (await import('../lib/backfill/schedule')).resetTickLockForTest();
});
afterEach(() => vi.unstubAllGlobals());

async function boot(port: unknown) {
  const mod: any = await import('../entrypoints/background');
  mod.configureBackfillPace({ clock });
  mod.configureBackfillTransport(port);
  const { setBackfillEnabled } = await import('../lib/backfill/schedule');
  await setBackfillEnabled((await import('../lib/backfill/store')).browserLocalStore(), true);
  return mod;
}

describe('a platform whose history never ran is still in the status report', () => {
  it('has a row that says so, instead of none', async () => {
    const reports: any[] = [];
    const send = host.sendNativeMessage.bind(host);
    host.sendNativeMessage = ((name: string, message: any) => {
      if (message.type === 'status') reports.push(message.status);
      return (send as any)(name, message);
    }) as typeof host.sendNativeMessage;
    const mod = await boot(null);
    const { BACKFILL_TARGETS_KEY } = await import('../lib/backfill/alarm');
    store[BACKFILL_TARGETS_KEY] = [{ platform: 'gemini', origin: 'https://gemini.google.com', scope: 'default', at: now }];
    await mod.runAlarmTick();
    expect(reports.at(-1).platforms).toEqual([
      { platform: 'gemini', captured_by_this_browser: 0, pending: 0, paused_reason: 'history backfill has not run yet' },
    ]);
  });
});

const dotState = () => Object.entries(store).find(([k]) => k.startsWith('cs_dot_v1:'))?.[1] as any;

describe('the alarm tick archives Dots on its own', () => {
  it('with no history target and no ledger at all', async () => {
    const p = page(() => true);
    const mod = await boot(p.port);
    await mod.runAlarmTick();
    expect(Object.keys(store).some((k) => k.startsWith('cs_backfill_v'))).toBe(false);
    expect(dotState().rooms['room-a'].seen).toHaveProperty('m1');
  });

  it('while the ChatGPT history ledger is stopped for good', async () => {
    const p = page(() => true);
    const mod = await boot(p.port);
    const { BACKFILL_TARGETS_KEY } = await import('../lib/backfill/alarm');
    const { initialState, stateKey, headerOf } = await import('../lib/backfill/types');
    const scope = 'chatgpt:fp1:' + 'c'.repeat(64);
    const halted = initialState('chatgpt', scope);
    halted.halted = { reason: 'shape-changed', at: now, detail: 'synthetic' };
    store[stateKey('chatgpt', scope)] = headerOf(halted);
    store[BACKFILL_TARGETS_KEY] = [{ platform: 'chatgpt', origin: 'https://chatgpt.com', scope, at: now }];
    await mod.runAlarmTick();
    now += 11 * 60_000;
    await mod.runAlarmTick();
    expect(dotState().rooms['room-a'].seen).toHaveProperty('m1');
  });

  it('asks nothing while the account is unknown, says so, and recovers', async () => {
    let known = false;
    const p = page(() => known);
    const mod = await boot(p.port);
    await mod.runAlarmTick();
    expect(p.asked).toEqual([]);
    expect(store.cs_dot_waiting_v1).toBeDefined();
    known = true;
    now += 5 * 60_000;
    await mod.runAlarmTick();
    expect(store.cs_dot_waiting_v1 ?? null).toBeNull();
    expect(dotState().rooms['room-a'].seen).toHaveProperty('m1');
  });
});

describe('topics, tasks and files from the alarm tick', () => {
  const file = () => dotState().rooms['room-a'].files['file-1'];

  it('counts a failure once, and reads a file through the lease once nothing else is due', async () => {
    let fault: string | null = '/automations';
    const p = page(() => true, () => fault);
    const mod = await boot(p.port);
    const wake = async () => {
      now += 5 * 60_000;
      await mod.runAlarmTick();
    };
    while (!p.asked.includes('/backend-api/tbo/dot~a/automations')) await wake();
    expect(store['cs_site_stop_v1:chatgpt']).toMatchObject({ fails: 1 });
    fault = null;
    // The next good answer for the messages clears the fault, and the assets go on.
    for (let i = 0; i < 30; i += 1) await wake();
    expect(file().phase).toBe('stored');
    expect(p.asked).toContain('/backend-api/messaging/rooms/room-a/files/file-1');
    expect(p.asked).toContain('/backend-api/tbo/dot~a/automations');
  });

  it('does not count a turn taken only for them as the turn of the messages', async () => {
    const p = page(() => true);
    const mod = await boot(p.port);
    const { BACKFILL_TARGETS_KEY } = await import('../lib/backfill/alarm');
    store[BACKFILL_TARGETS_KEY] = [{ platform: 'gemini', origin: 'https://gemini.google.com', scope: 'default', at: now }];
    let assetOnly = 0;
    for (let i = 0; i < 30; i += 1) {
      now += 5 * 60_000;
      const from = p.asked.length;
      const turn = (store.cs_dot_turn_v1 as { at: number } | undefined)?.at;
      await mod.runAlarmTick();
      const sent = p.asked.slice(from);
      if (sent.length > 0 && sent.every((path) => /activity|automations|files/.test(path))) {
        assetOnly += 1;
        expect((store.cs_dot_turn_v1 as { at: number } | undefined)?.at).toBe(turn);
      }
    }
    expect(assetOnly).toBeGreaterThan(0);
    expect(file().phase).toBe('stored');
  });
});
