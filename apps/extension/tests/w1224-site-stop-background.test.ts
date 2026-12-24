/**
 * A wake on a stopped platform sends nothing, identity reads included, and the
 * other platforms still run. Driven from the real alarm tick.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { IDBFactory } from 'fake-indexeddb';
import { withI18n } from './i18n-harness';
import { createSyntheticHost, type SyntheticHost } from './synthetic-native-host';
import { tabHttpPort } from '../lib/backfill/tab-port';
import { browserLocalStore } from '../lib/backfill/store';

const store: Record<string, unknown> = {};
let host: SyntheticHost;
const listeners: Array<(m: unknown, s: unknown, r: (x: unknown) => void) => unknown> = [];
const fakeBrowser: any = {
  runtime: {
    id: 'mock-extension-id',
    onStartup: { addListener() {} },
    onMessage: { addListener(fn: any) { listeners.push(fn); } },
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

let now = 1_800_000_000_000;
const clock = { now: () => now, sleep: async (ms: number) => { now += ms; } };

/** Every message the worker sends to the tab, request or identity read alike. */
function page() {
  const messages: string[] = [];
  const port = tabHttpPort(1, async (_id, msg) => {
    const m = msg as { type?: string; url?: string };
    messages.push(m.type === 'cs-backfill-fetch' ? new URL(m.url!).hostname : String(m.type));
    if (m.type === 'cs-backfill-chatgpt-workspace') return { ok: true, workspace: 'acct-fixture-1', observed: true };
    return { ok: true, status: 200, text: JSON.stringify({ code: 0, data: { biz_code: 0, biz_data: { has_more: false, chat_sessions: [] } } }) };
  }, 5_000, browserLocalStore());
  return { port, messages };
}

beforeEach(async () => {
  for (const k of Object.keys(store)) delete store[k];
  listeners.length = 0;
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

const stopped = () => ({ why: 'rate-limited', until: now + 60 * 60_000, rate: 1 });

describe('a wake on a stopped platform', () => {
  it('sends nothing to ChatGPT, not even an identity read, while another platform runs', async () => {
    const p = page();
    const mod = await boot(p.port);
    const { BACKFILL_TARGETS_KEY } = await import('../lib/backfill/alarm');
    store[BACKFILL_TARGETS_KEY] = [
      { platform: 'chatgpt', origin: 'https://chatgpt.com', scope: 'chatgpt:fp1:' + 'c'.repeat(64), at: now },
      { platform: 'deepseek', origin: 'https://chat.deepseek.com', scope: 'd', at: now },
    ];
    store['cs_site_stop_v1:chatgpt'] = stopped();
    for (let i = 0; i < 3; i += 1) {
      await mod.runAlarmTick();
      now += 2 * 60_000;
    }
    expect([...new Set(p.messages)]).toEqual(['chat.deepseek.com']);
  });

  it('reports the stop in the status row', async () => {
    const reports: any[] = [];
    const send = host.sendNativeMessage.bind(host);
    host.sendNativeMessage = ((name: string, message: any) => {
      if (message.type === 'status') reports.push(message.status);
      return (send as any)(name, message);
    }) as typeof host.sendNativeMessage;
    const mod = await boot(page().port);
    const { BACKFILL_TARGETS_KEY } = await import('../lib/backfill/alarm');
    store[BACKFILL_TARGETS_KEY] = [{ platform: 'chatgpt', origin: 'https://chatgpt.com', scope: 'default', at: now }];
    store['cs_site_stop_v1:chatgpt'] = stopped();
    await mod.runAlarmTick();
    expect(reports.at(-1).platforms[0].paused_reason).toMatch(/^stopped: rate limited; next try /);
  });

  it('takes a page’s own answer only from that platform’s origin', async () => {
    const mod = await boot(page().port);
    await mod.default();
    await mod.backgroundSetupSettled();
    const say = (url: string) => {
      for (const fn of listeners) fn({ type: 'cs-site-answer', verdict: { kind: 'rate' } }, { url }, () => {});
    };
    say('https://example.invalid/x');
    say('https://claude.ai/chat/1');
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(Object.keys(store).filter((k) => k.startsWith('cs_site_stop'))).toEqual(['cs_site_stop_v1:claude']);
  });
});
