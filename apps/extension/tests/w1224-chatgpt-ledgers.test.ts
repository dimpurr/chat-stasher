/**
 * Which ledger belongs to whom (2026-12-24: the signed-in account had none, and a
 * ledger no account could match was retried as `scope-mismatch`). Synthetic only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { IDBFactory } from 'fake-indexeddb';
import { withI18n } from './i18n-harness';
import { createSyntheticHost, type SyntheticHost } from './synthetic-native-host';
import { tabHttpPort } from '../lib/backfill/tab-port';
import { browserLocalStore } from '../lib/backfill/store';
import { fingerprintedChatGptScope } from '../lib/backfill/chatgpt-workspace';
import { ACCOUNT_FINGERPRINT_DOMAIN, fingerprintAccountId, loadOrCreateAccountSalt } from '../lib/account-fingerprint';
import { initialState, headerOf, stateKey } from '../lib/backfill/types';
import { openLedger } from '../lib/backfill/ledger';
import { BACKFILL_TARGETS_KEY } from '../lib/backfill/alarm';

const store: Record<string, unknown> = {};
let host: SyntheticHost;
const reports: any[] = [];
const fakeBrowser: any = {
  runtime: {
    id: 'mock-extension-id',
    onStartup: { addListener() {} },
    onMessage: { addListener() {} },
    sendNativeMessage: (h: string, m: any) => {
      if (m.type === 'status') reports.push(m.status);
      return host.sendNativeMessage(h, m);
    },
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
const ORIGIN = 'https://chatgpt.com';
const OLD = '11111111-0000-0000-0000-000000000001';
const DONE = '11111111-0000-0000-0000-000000000002';
const NEW = '11111111-0000-0000-0000-000000000003';

function page() {
  const bodies: string[] = [];
  const port = tabHttpPort(1, async (_id, msg) => {
    const m = msg as { type?: string; url?: string };
    if (m.type === 'cs-backfill-chatgpt-workspace') return { ok: true, workspace: 'acct-me', observed: true };
    const url = new URL(m.url!);
    const reply = (body: unknown) => ({ ok: true, status: 200, text: JSON.stringify(body), chatgptAccountIdHeader: 'acct-me' });
    if (url.pathname === '/backend-api/tbo') return reply({ items: [], cursor: null });
    if (url.pathname === '/backend-api/conversations') {
      const items = url.searchParams.get('offset') === '0' && !url.searchParams.has('is_archived')
        ? [OLD, DONE, NEW].map((id) => ({ id })) : [];
      return reply({ items, total: items.length });
    }
    if (url.pathname.startsWith('/backend-api/gizmos/')) return reply({ items: [], cursor: null });
    bodies.push(url.pathname.split('/').at(-1)!);
    return reply({ mapping: { n: { id: 'n', message: { content: { parts: ['x'] } } } }, current_node: 'n' });
  }, 5_000, browserLocalStore());
  return { port, bodies };
}

const scopeOf = async (raw: string) => {
  const salt = await loadOrCreateAccountSalt(browserLocalStore());
  if (!salt || salt === 'unreadable') throw new Error('no salt');
  return fingerprintedChatGptScope((await fingerprintAccountId(salt, ACCOUNT_FINGERPRINT_DOMAIN, 'chatgpt', raw))!);
};
const target = (scope: string) => ({ platform: 'chatgpt', origin: ORIGIN, scope, at: now });

/** `default` owns one pending and one archived id; `other` is a ledger that cannot be run. */
async function seed(other: string) {
  const opened = await openLedger(browserLocalStore()!, 'chatgpt', 'default');
  if (!opened.ok) throw new Error('fixture ledger');
  opened.state.pending = [OLD];
  opened.state.archived = [DONE];
  opened.state.enumCursor = { offset: 2, complete: true };
  await opened.ledger.save(opened.state);
  const stuck = initialState('chatgpt', other);
  stuck.halted = { reason: 'scope-mismatch', at: now, detail: 'synthetic', attempts: 5, retryAt: now };
  store[stateKey('chatgpt', other)] = headerOf(stuck);
  store[BACKFILL_TARGETS_KEY] = [target(other), target('default')];
}

beforeEach(async () => {
  for (const k of Object.keys(store)) delete store[k];
  reports.length = 0;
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

const targets = () => (store[BACKFILL_TARGETS_KEY] as Array<{ scope: string }>).map((t) => t.scope);
async function ticks(mod: any, n: number) {
  for (let i = 0; i < n; i += 1) {
    now += 5 * 60_000;
    await mod.runAlarmTick();
  }
}

describe.each([
  ['the placeholder turned into a hash', '!workspace-unresolved'],
  ['another account', 'acct-someone-else'],
])('a stuck ledger for %s', (name, raw) => {
  it('is not run, not rewritten and not a failure; this account gets its own, with no body twice', async () => {
    const other = await scopeOf(raw);
    await seed(other);
    const before = JSON.stringify(store[stateKey('chatgpt', other)]);
    const p = page();
    const mod = await boot(p.port);
    await ticks(mod, 8);

    const mine = await scopeOf('acct-me');
    expect(targets()).toContain(mine);
    expect(JSON.stringify(store[stateKey('chatgpt', other)])).toBe(before);
    // `default` fetches what it owes; the new ledger only what neither knows.
    expect([...p.bodies].sort()).toEqual([OLD, NEW]);

    const rows = reports.at(-1).platforms.filter((r: any) => r.platform === 'chatgpt');
    expect(rows.map((r: any) => r.paused_reason)).not.toContain('scope-mismatch');
    const placeholder = raw.startsWith('!');
    expect(rows.some((r: any) => r.paused_reason === 'this account is not logged in')).toBe(!placeholder);
    expect(targets().includes(other)).toBe(!placeholder);
  });
});

describe('a platform seen but not collected has a status row', () => {
  it('says why, whether it is a target or only a page that was seen', async () => {
    store['cs_hook_v1:https://gemini.google.com'] = {
      origin: 'https://gemini.google.com', platform: 'gemini', at: now,
      reasons: [{ reason: 'hook-was-replaced', at: now, since: now }],
    };
    store['cs_live_capture_v1:grok'] = { platform: 'grok', at: now, count: 1 };
    const mod = await boot(null);
    await mod.runAlarmTick();
    expect(reports.at(-1).platforms.map((r: any) => [r.platform, r.paused_reason]).sort()).toEqual([
      ['gemini', 'seen, but not a history backfill target: open a conversation there'],
      ['grok', 'seen, but not a history backfill target: open a conversation there'],
    ]);
  });
});
