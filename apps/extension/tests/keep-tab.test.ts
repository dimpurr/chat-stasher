import { afterEach, describe, expect, it, vi } from 'vitest';
import type { BackfillStore } from '../lib/backfill/store';
import {
  KEEP_TAB_DELAY_MS,
  KEEP_TAB_KEY,
  KEEP_TAB_ENABLED_KEY,
  keepTabAlarmStep,
  keepTabOnAlarmTick,
  type KeepTabSession,
  type KeepTabTabs,
} from '../lib/backfill/keep-tab';

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

class MemoryStore implements BackfillStore {
  values = new Map<string, unknown>();
  async load(key: string): Promise<unknown> { return this.values.get(key) ?? null; }
  async save(key: string, value: unknown): Promise<void> { this.values.set(key, value); }
  async remove(key: string): Promise<void> { this.values.delete(key); }
  async keys(): Promise<string[]> { return [...this.values.keys()]; }
}

function session(initial: number | null = null): KeepTabSession & { value: number | null } {
  return {
    value: initial,
    async load() { return this.value; },
    async save(id) { this.value = id; },
  };
}

type FakeTabs = KeepTabTabs & {
  creates: number;
  live: Set<number>;
  fail?: Error;
  create(properties: { url: string; pinned: true; active: false }): Promise<{ id?: number }>;
};

function tabApi(): FakeTabs {
  let next = 10;
  const api: FakeTabs = {
    creates: 0,
    live: new Set<number>(),
    async create(properties: { url: string; pinned: true; active: false }) {
      expect(properties).toEqual({ url: 'https://chatgpt.com/', pinned: true, active: false });
      this.creates += 1;
      if (this.fail) throw this.fail;
      const id = next++;
      this.live.add(id);
      return { id };
    },
    async get(id: number) {
      if (!this.live.has(id)) throw new Error('tab not found');
      return { id };
    },
  };
  return api;
}

async function tick(store: MemoryStore, now: number, options: {
  session?: KeepTabSession | null; tabs?: KeepTabTabs | null; live?: boolean;
  history?: boolean; paused?: boolean; stopped?: boolean;
} = {}) {
  return keepTabOnAlarmTick({
    store, session: options.session ?? null, tabs: options.tabs ?? null, now,
    historyEnabled: options.history ?? true, hostPaused: options.paused ?? false,
    siteStopped: options.stopped ?? false, liveChatGptTab: options.live ?? false,
  });
}

async function setup() {
  const store = new MemoryStore();
  await store.save(KEEP_TAB_ENABLED_KEY, true);
  return store;
}

describe('keep-tab alarm recovery', () => {
  // L1: Guards the opt-in and the delayed reopen behavior.
  it('is off by default and waits ten minutes after the tab goes missing', async () => {
    const store = new MemoryStore();
    const tabs = tabApi();
    await tick(store, 1000, { tabs });
    expect(tabs.creates).toBe(0);
    await store.save(KEEP_TAB_ENABLED_KEY, true);
    await tick(store, 1000, { tabs });
    await tick(store, 1000 + KEEP_TAB_DELAY_MS - 1, { tabs });
    expect(tabs.creates).toBe(0);
    await tick(store, 1000 + KEEP_TAB_DELAY_MS, { tabs });
    expect(tabs.creates).toBe(1);
  });

  // L1: A user closing the created tab must not cause repeated opens within six hours.
  it('does not reopen a user-closed tab within six hours', async () => {
    const store = await setup(); const tabs = tabApi(); const run = session();
    await tick(store, 0, { tabs, session: run });
    await tick(store, KEEP_TAB_DELAY_MS, { tabs, session: run });
    tabs.live.delete(run.value!);
    await tick(store, KEEP_TAB_DELAY_MS + 1, { tabs, session: run });
    expect(tabs.creates).toBe(1);
  });

  // L1: An empty browser session permits one restart recovery despite the durable cooldown.
  it('reopens after restart when session storage is empty', async () => {
    const store = await setup(); const tabs = tabApi();
    await tick(store, 0, { tabs, session: session() });
    await tick(store, KEEP_TAB_DELAY_MS, { tabs, session: session() });
    await tick(store, KEEP_TAB_DELAY_MS + 1, { tabs, session: session() });
    expect(tabs.creates).toBe(2);
  });

  // L1: A tab id from this browser run prevents another create while that tab exists.
  it('does not duplicate its own still-open tab', async () => {
    const store = await setup(); const tabs = tabApi(); const run = session();
    await tick(store, 0, { tabs, session: run });
    await tick(store, KEEP_TAB_DELAY_MS, { tabs, session: run });
    await tick(store, KEEP_TAB_DELAY_MS + 1, { tabs, session: run });
    expect(tabs.creates).toBe(1);
  });

  // L1: A session area that fails must not look like a browser restart and open a tab on every tick.
  it('keeps the cooldown when the session area cannot be written or read', async () => {
    for (const broken of [
      { async load() { return null; }, async save() { throw new Error('quota'); } },
      { async load() { throw new Error('unavailable'); }, async save() { throw new Error('unavailable'); } },
    ]) {
      const store = await setup(); const tabs = tabApi();
      for (const at of [0, KEEP_TAB_DELAY_MS, KEEP_TAB_DELAY_MS * 2, KEEP_TAB_DELAY_MS * 3]) {
        await tick(store, at, { tabs, session: broken });
      }
      expect(tabs.creates).toBe(1);
    }
  });

  // L1: One tab that never answers must not hold up the archive round.
  it('finishes when a tab never answers, and still finds a live one beside it', async () => {
    const store = await setup();
    await store.save('cs_backfill_enabled_v1', true);
    vi.useFakeTimers();
    let creates = 0;
    const stub = (live: boolean) => vi.stubGlobal('browser', {
      tabs: {
        async query() { return [{ id: 1 }, { id: 2 }]; },
        sendMessage(id: number) {
          return id === 1 || !live ? new Promise(() => undefined)
            : Promise.resolve({ ok: true, origin: 'https://chatgpt.com' });
        },
        async create() { creates += 1; return { id: 9 }; },
      },
    });
    stub(false);
    const silent = keepTabAlarmStep(store);
    await vi.advanceTimersByTimeAsync(60_000);
    await silent;
    expect((await store.load(KEEP_TAB_KEY) as { missingSince: number | null }).missingSince).not.toBeNull();
    stub(true);
    const found = keepTabAlarmStep(store);
    await vi.advanceTimersByTimeAsync(60_000);
    await found;
    expect((await store.load(KEEP_TAB_KEY) as { missingSince: number | null }).missingSince).toBeNull();
    expect(creates).toBe(0);
  });

  // L1: A missing window does not consume the durable cooldown and is retried next tick.
  it('records no-window and retries on the next tick', async () => {
    const store = await setup(); const tabs = tabApi(); tabs.fail = new Error('no window available');
    const run = session();
    await tick(store, 0, { tabs, session: run });
    await tick(store, KEEP_TAB_DELAY_MS, { tabs, session: run });
    expect((await store.load(KEEP_TAB_KEY) as { lastResult: { result: string } }).lastResult.result).toBe('no-window');
    tabs.fail = undefined;
    await tick(store, KEEP_TAB_DELAY_MS + 1, { tabs, session: run });
    expect(tabs.creates).toBe(2);
  });

  // L1: A non-window create failure is recorded and swallowed.
  it('records a create failure without throwing', async () => {
    const store = await setup(); const tabs = tabApi(); tabs.fail = new Error('permission denied');
    await tick(store, 0, { tabs });
    await expect(tick(store, KEEP_TAB_DELAY_MS, { tabs })).resolves.toBeUndefined();
    expect((await store.load(KEEP_TAB_KEY) as { lastResult: { result: string } }).lastResult.result).toBe('failed');
  });

  // L1: Tick gates remain authoritative and a live ChatGPT tab clears the missing timer.
  it('does nothing while paused, history is off, or site-stopped; a live tab resets missingSince', async () => {
    const store = await setup(); const tabs = tabApi();
    await tick(store, 50, { tabs, paused: true });
    await tick(store, 50, { tabs, history: false });
    await tick(store, 50, { tabs, stopped: true });
    expect(await store.load(KEEP_TAB_KEY)).toBeNull();
    await tick(store, 100, { tabs });
    await tick(store, 200, { tabs, live: true });
    expect((await store.load(KEEP_TAB_KEY) as { missingSince: number | null }).missingSince).toBeNull();
    await tick(store, KEEP_TAB_DELAY_MS + 200, { tabs });
    expect(tabs.creates).toBe(0);
  });

  // L1: The alarm step has no target-list dependency and can run beside other platforms.
  it('can open when other platforms are served or there are no registered targets', async () => {
    const otherPlatform = await setup(); const noTargets = await setup();
    const a = tabApi(); const b = tabApi();
    await tick(otherPlatform, 0, { tabs: a });
    await tick(noTargets, 0, { tabs: b });
    await tick(otherPlatform, KEEP_TAB_DELAY_MS, { tabs: a });
    await tick(noTargets, KEEP_TAB_DELAY_MS, { tabs: b });
    expect(a.creates).toBe(1); expect(b.creates).toBe(1);
  });

  // L1: The alarm hook runs without targets and pings tabs without reading URL or title.
  it('opens with no registered targets, but detects a live unregistered ChatGPT tab', async () => {
    const store = await setup();
    await store.save('cs_backfill_enabled_v1', true);
    let creates = 0;
    const sessionValues: Record<string, unknown> = {};
    vi.useFakeTimers();
    vi.setSystemTime(0);
    const runtime = {
      tabs: {
        async query() { return []; },
        async sendMessage() { return { ok: false }; },
        async create() { creates += 1; return { id: 71 }; },
        async get() { return { id: 71 }; },
      },
      storage: { session: {
        async get(key: string) { return { [key]: sessionValues[key] }; },
        async set(value: Record<string, unknown>) { Object.assign(sessionValues, value); },
      } },
    };
    vi.stubGlobal('browser', runtime);
    await keepTabAlarmStep(store);
    vi.setSystemTime(KEEP_TAB_DELAY_MS);
    await keepTabAlarmStep(store);
    expect(creates).toBe(1);

    const liveStore = await setup();
    await liveStore.save('cs_backfill_enabled_v1', true);
    vi.setSystemTime(KEEP_TAB_DELAY_MS * 2);
    vi.stubGlobal('browser', {
      ...runtime,
      tabs: {
        ...runtime.tabs,
        async query() { return [{ id: 82 }]; },
        async sendMessage() { return { ok: true, origin: 'https://chatgpt.com' }; },
      },
    });
    await keepTabAlarmStep(liveStore);
    vi.setSystemTime(KEEP_TAB_DELAY_MS * 3);
    await keepTabAlarmStep(liveStore);
    expect(creates).toBe(1);
  });
});
