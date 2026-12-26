/**
 * One daily counter and one pace per platform, for this install.
 *
 * A platform can have several ledgers (two ChatGPT accounts' worth of history,
 * say) and jobs beside them (Dots). The promise is one daily cap per install, so
 * the count, the drawn cap and the moment of the last request live here, not in
 * any one ledger. A ledger's own `detailToday` is only its share.
 */
import { BACKFILL_STATE_VERSION, isHeader } from './types';
import type { BackfillStore } from './store';

export const DAILY_BUDGET_PREFIX = 'cs_daily_v1:';
const DOT_PREFIX = 'cs_dot_v1:';
/**
 * Requests kept back for a Dot for every hour left in the day: two message pages
 * an hour, the Dot list four times a day, and about ten call transcripts.
 */
export const DOT_RESERVE_PER_HOUR = 2.6;
const HOUR_MS = 60 * 60_000;
const DAY_MS = 24 * HOUR_MS;

export interface DailyBudget {
  day: string;
  /** Requests for content counted against the cap today, by every ledger and Dot. */
  count: number;
  /** The cap drawn for the day; the chosen speed's own ceiling also applies. */
  cap?: number;
  /** How many of them were Dot requests for new messages. */
  dots: number;
  /** This account has a Dot, so room is kept for it. */
  hasDots?: true;
  /** Who asked last and when, so that two askers keep the gap one would. */
  last?: { owner: string; at: number };
}

const queues = new Map<string, Promise<unknown>>();

/** Run `task` after every earlier one for this platform has finished. */
export function inPlatformOrder<T>(platform: string, task: () => Promise<T>): Promise<T> {
  const next = (queues.get(platform) ?? Promise.resolve()).then(task, task);
  queues.set(platform, next.catch(() => undefined));
  return next;
}

const stored = (value: unknown): DailyBudget | null => (
  value && typeof value === 'object' && typeof (value as DailyBudget).day === 'string'
    && Number.isFinite((value as DailyBudget).count) ? value as DailyBudget : null);

/**
 * Today's budget. When none has been written for today, it starts from what the
 * ledgers and Dot records already counted today, so nothing is reset.
 */
export async function readDaily(store: BackfillStore, platform: string, day: string): Promise<DailyBudget> {
  const record = stored(await store.load(`${DAILY_BUDGET_PREFIX}${platform}`));
  if (record?.day === day) return record;
  let count = 0;
  let cap: number | undefined;
  let hasDots = record?.hasDots === true;
  const add = (today: { day?: unknown; count?: unknown; cap?: unknown } | undefined): void => {
    if (today?.day !== day || typeof today.count !== 'number') return;
    count += today.count;
    if (typeof today.cap === 'number') cap = Math.min(today.cap, cap ?? today.cap);
  };
  const ledgers = `cs_backfill_v${BACKFILL_STATE_VERSION}:${platform}:`;
  // An embedder that cannot list its storage has no other records to add up (the
  // same fallback the scope migration takes); the browser can.
  const keys = await store.keys().catch(() => [] as string[]);
  for (const key of keys) {
    if (key.startsWith(ledgers)) {
      const header = await store.load(key);
      if (isHeader(header)) add(header.detailToday);
    } else if (platform === 'chatgpt' && key.startsWith(DOT_PREFIX)) {
      const dot = await store.load(key) as { today?: Parameters<typeof add>[0]; rooms?: object } | null;
      add(dot?.today);
      if (dot?.rooms && Object.keys(dot.rooms).length > 0) hasDots = true;
    }
  }
  return {
    day, count, dots: 0,
    ...(cap === undefined ? {} : { cap }),
    ...(hasDots ? { hasDots: true as const } : {}),
    ...(record?.last ? { last: record.last } : {}),
  };
}

export function updateDaily(
  store: BackfillStore, platform: string, day: string, change: (budget: DailyBudget) => void,
): Promise<DailyBudget> {
  return inPlatformOrder(`${platform}:write`, async () => {
    const budget = await readDaily(store, platform, day);
    change(budget);
    await store.save(`${DAILY_BUDGET_PREFIX}${platform}`, budget);
    return budget;
  });
}

/**
 * How much of `cap` everything but a Dot's new messages and transcripts must leave
 * unused at `now`. It follows the time left in the day (`dayKeyOf`, a UTC day), not
 * what Dot already used: a busy morning must not leave the evening unread. It is at
 * most half the cap, and it runs out with the day, so the whole cap can be used.
 */
export function dailyReserve(budget: DailyBudget, cap: number, now: number): number {
  if (!budget.hasDots) return 0;
  const hoursLeft = (DAY_MS - (now % DAY_MS)) / HOUR_MS;
  return Math.min(Math.floor(cap / 2), Math.ceil(hoursLeft * DOT_RESERVE_PER_HOUR));
}

export interface SharedPace {
  /** Run one gate at a time for this platform. */
  serial<T>(task: () => Promise<T>): Promise<T>;
  /** The last request of anyone else, or null. */
  otherAt(): Promise<number | null>;
  stamp(at: number): Promise<void>;
}

export function sharedPace(store: BackfillStore, platform: string, owner: string, day: () => string): SharedPace {
  return {
    serial: (task) => inPlatformOrder(`${platform}:pace`, task),
    async otherAt() {
      const last = stored(await store.load(`${DAILY_BUDGET_PREFIX}${platform}`))?.last;
      return last && last.owner !== owner ? last.at : null;
    },
    async stamp(at) {
      await updateDaily(store, platform, day(), (budget) => { budget.last = { owner, at }; });
    },
  };
}
