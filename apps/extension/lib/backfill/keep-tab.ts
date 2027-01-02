import type { BackfillStore } from './store';
import { isBackfillEnabled } from './schedule';
import { loadHostPause } from '../host-status';
import { siteStop } from './site-stop';
import { BACKFILL_PING_MESSAGE, BACKFILL_PING_TIMEOUT_MS, peekLiveTab, withReplyTimeout } from './tab-port';

export const KEEP_TAB_KEY = 'cs_keep_tab_v1';
export const KEEP_TAB_ENABLED_KEY = 'cs_keep_tab_enabled_v1';
export const KEEP_TAB_DELAY_MS = 10 * 60_000;
export const KEEP_TAB_COOLDOWN_MS = 6 * 60 * 60_000;

export type KeepTabResult = 'opened' | 'no-window' | 'failed';
export interface KeepTabState {
  keepTabEnabled?: boolean;
  missingSince?: number | null;
  lastOpenedAt?: number | null;
  lastResult?: { result: KeepTabResult; at: number } | null;
  /** False when the opened tab's id could not be kept: then an empty session proves no restart. */
  tabIdKept?: boolean;
}
export interface KeepTabTabs {
  create(properties: { url: string; pinned: true; active: false }): Promise<{ id?: number }>;
  get?(tabId: number): Promise<unknown>;
}
export interface KeepTabSession {
  load(): Promise<number | null>;
  save(tabId: number): Promise<void>;
}

export async function isKeepTabEnabled(store: BackfillStore | null): Promise<boolean> {
  return !!store && await store.load(KEEP_TAB_ENABLED_KEY) === true;
}

export async function setKeepTabEnabled(store: BackfillStore | null, enabled: boolean): Promise<boolean> {
  if (!store) return false;
  await store.save(KEEP_TAB_ENABLED_KEY, enabled === true);
  return enabled === true;
}

export async function keepTabOnAlarmTick(options: {
  store: BackfillStore | null;
  session: KeepTabSession | null;
  tabs: KeepTabTabs | null;
  now: number;
  historyEnabled: boolean;
  hostPaused: boolean;
  siteStopped: boolean;
  liveChatGptTab: boolean;
}): Promise<void> {
  const { store, session, tabs, now } = options;
  if (!store) return;
  try {
    const raw = await store.load(KEEP_TAB_KEY);
    const state: KeepTabState = raw && typeof raw === 'object' ? raw as KeepTabState : {};
    if (options.liveChatGptTab) {
      await store.save(KEEP_TAB_KEY, { ...state, missingSince: null });
      return;
    }
    if (await store.load(KEEP_TAB_ENABLED_KEY) !== true || !options.historyEnabled
      || options.hostPaused || options.siteStopped) return;

    const missingSince = typeof state.missingSince === 'number' ? state.missingSince : now;
    if (state.missingSince !== missingSince) {
      await store.save(KEEP_TAB_KEY, { ...state, missingSince });
      return;
    }
    if (now - missingSince < KEEP_TAB_DELAY_MS) return;
    if (!tabs) return;

    let sessionReadable = session !== null;
    const openedTabId = await session?.load().catch(() => {
      sessionReadable = false;
      return null;
    }) ?? null;
    if (openedTabId !== null && tabs.get) {
      try {
        await tabs.get(openedTabId);
        return;
      } catch {
        // A session tab id is only meaningful while that browser run is alive.
      }
    }
    // Only a session that was read, is empty, and would have held the last tab's
    // id proves a new browser run. Anything else waits out the cooldown:
    // otherwise a session area that fails would open a tab on every tick.
    const newBrowserRun = sessionReadable && openedTabId === null && state.tabIdKept !== false;
    if (!newBrowserRun && typeof state.lastOpenedAt === 'number'
      && now - state.lastOpenedAt < KEEP_TAB_COOLDOWN_MS) return;

    try {
      const created = await tabs.create({ url: 'https://chatgpt.com/', pinned: true, active: false });
      const tabIdKept = session !== null && typeof created.id === 'number'
        && await session.save(created.id).then(() => true, () => false);
      await store.save(KEEP_TAB_KEY, {
        ...state, missingSince, lastOpenedAt: now, tabIdKept,
        lastResult: { result: 'opened', at: now },
      } satisfies KeepTabState);
    } catch (error) {
      const result: KeepTabResult = /window/i.test(String(error)) ? 'no-window' : 'failed';
      await store.save(KEEP_TAB_KEY, { ...state, missingSince, lastResult: { result, at: now } });
    }
  } catch {
    // This is an optional recovery action; storage and tabs faults cannot stop the alarm.
  }
}

export async function keepTabAlarmStep(store: BackfillStore | null): Promise<void> {
  try {
    const now = Date.now();
    const historyEnabled = await isBackfillEnabled(store);
    const hostPaused = (await loadHostPause(store)) !== null;
    const stopped = await siteStop(store, 'chatgpt', now);
    type RuntimeApi = {
      tabs?: {
        create?: KeepTabTabs['create'];
        get?: KeepTabTabs['get'];
        sendMessage?: (id: number, message: unknown) => Promise<unknown>;
        query?: (filter: Record<string, never>) => Promise<Array<{ id?: number }>>;
      };
      storage?: {
        session?: {
          get(key: string): Promise<Record<string, unknown>>;
          set(value: Record<string, unknown>): Promise<void>;
        };
      };
    };
    const extension = globalThis as unknown as { browser?: RuntimeApi; chrome?: RuntimeApi };
    const api = extension.browser ?? extension.chrome;
    const tabs = api?.tabs;
    const enabled = await isKeepTabEnabled(store);
    let liveChatGptTab = false;
    if (enabled && historyEnabled && !hostPaused && !stopped && tabs?.sendMessage) {
      for (const origin of ['https://chatgpt.com', 'https://chat.openai.com']) {
        if (await peekLiveTab(store, origin, (id) => tabs.sendMessage!(id, { type: BACKFILL_PING_MESSAGE }))) {
          liveChatGptTab = true;
          break;
        }
      }
      if (!liveChatGptTab && tabs.query) {
        // Asked together and each with a deadline: one silent tab must cost this
        // tick one timeout, never the whole round.
        const rows = await tabs.query({});
        const answers = await Promise.all(rows.map(async ({ id }) => {
          if (typeof id !== 'number') return false;
          try {
            const answer = await withReplyTimeout(
              tabs.sendMessage!(id, { type: BACKFILL_PING_MESSAGE }),
              id, BACKFILL_PING_TIMEOUT_MS, 'the keep-tab ping',
            ) as { ok?: unknown; origin?: unknown } | undefined;
            return answer?.ok === true && (answer.origin === 'https://chatgpt.com'
              || answer.origin === 'https://chat.openai.com');
          } catch {
            return false; // this tab did not answer
          }
        }));
        liveChatGptTab = answers.includes(true);
      }
    }
    const area = api?.storage?.session;
    const key = 'cs_keep_tab_opened_id_v1';
    const session: KeepTabSession | null = area ? {
      async load() {
        const raw = (await area.get(key))[key];
        return typeof raw === 'number' ? raw : null;
      },
      async save(tabId) { await area.set({ [key]: tabId }); },
    } : null;
    await keepTabOnAlarmTick({
      store, session, tabs: tabs?.create ? { create: tabs.create.bind(tabs), get: tabs.get?.bind(tabs) } : null,
      now, historyEnabled, hostPaused, siteStopped: stopped !== null, liveChatGptTab,
    });
  } catch (err) {
    console.warn('[chat-stasher] keep-tab alarm step failed', (err as Error).message);
  }
}
