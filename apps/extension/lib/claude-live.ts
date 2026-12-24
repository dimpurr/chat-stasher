/**
 * Claude live capture where the page makes no REST GET.
 *
 * The new claude.ai interface reads a conversation over binary RPC
 * (`/claudeai-rpc/…ConversationService/StreamTimeline`), so the passive hook sees no
 * response it can archive (measured 2026-12-24). The REST detail route still answers,
 * so the bridge reads it for the conversation on screen. Nothing binary is read: the
 * page hook only reports that an RPC was made, and the conversation id comes from
 * the address bar.
 *
 * Politeness rules, all here:
 *  · nothing happens until the page has made such an RPC, so the classic interface
 *    (which the passive hook already covers) is never fetched a second time;
 *  · one read per opened conversation, and none if the page read it itself;
 *  · after a `PerformAction` (the conversation changed) wait for quiet, then re-read
 *    with doubling delays until two reads agree on a reply, at most
 *    `CLAUDE_LIVE_MAX_CHANGE_READS` times;
 *  · HTTP 401, 403 or 429 ends this for the life of the page.
 */

import type { OrgResolution } from './backfill/claude-org';

/** Page → bridge: an RPC was made. Carries one boolean, never a URL or a byte of it. */
export const CLAUDE_RPC_SEEN_MESSAGE = '__chat_stasher_claude_rpc__';

export const CLAUDE_LIVE_POLL_MS = 1_000;
export const CLAUDE_LIVE_OPEN_DELAY_MS = 3_000;
export const CLAUDE_LIVE_QUIET_MS = 15_000;
export const CLAUDE_LIVE_MAX_DELAY_MS = 240_000;
export const CLAUDE_LIVE_MAX_CHANGE_READS = 6;
/** Flipping back and forth between conversations does not re-read one this soon. */
export const CLAUDE_LIVE_REOPEN_MS = 60_000;

const CHAT_PATH =
  /^\/chat\/([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})$/;

export function isClaudeRpcSeenMessage(value: unknown): value is { type: string; action: boolean } {
  if (!value || typeof value !== 'object') return false;
  const record = value as Record<string, unknown>;
  return record.type === CLAUDE_RPC_SEEN_MESSAGE && typeof record.action === 'boolean';
}

export interface ClaudeLiveDeps {
  getPath(): string;
  resolveOrg(): Promise<OrgResolution>;
  detailUrl(org: string, id: string): string;
  fetchDetail(url: string, org: string): Promise<
    { ok: true; status: number; text: string } | { ok: false; error: string }
  >;
  deliver(url: string, status: number, text: string): void;
}

interface Row {
  timer?: ReturnType<typeof setTimeout>;
  /** Set while an episode after a change is being followed; survives navigating away. */
  changed: boolean;
  reads: number;
  openedAt: number;
  fetchedAt?: number;
  pageReadAt?: number;
  /** The message list of the last read, to tell a changed conversation from the same one. */
  seen?: string;
}

export function createClaudeLiveCapture(deps: ClaudeLiveDeps) {
  const rows = new Map<string, Row>();
  let current: string | null = null;
  let lastActionAt = -Infinity;
  let polling: ReturnType<typeof setInterval> | undefined;
  let stopped = false;

  const rowOf = (id: string): Row => {
    let row = rows.get(id);
    if (!row) rows.set(id, row = { changed: false, reads: 0, openedAt: 0 });
    return row;
  };

  const schedule = (id: string, delay: number): void => {
    const row = rowOf(id);
    if (row.timer !== undefined) clearTimeout(row.timer);
    row.timer = setTimeout(() => {
      row.timer = undefined;
      void read(id);
    }, delay);
  };

  const follow = (id: string): void => {
    const row = rowOf(id);
    row.changed = true;
    row.reads = 0;
    schedule(id, CLAUDE_LIVE_QUIET_MS);
  };

  const stop = (why: string): void => {
    stopped = true;
    if (polling !== undefined) clearInterval(polling);
    for (const row of rows.values()) if (row.timer !== undefined) clearTimeout(row.timer);
    // Metadata only: a status, never an id, URL or body.
    console.warn(`[chat-stasher] claude live read stopped until this page is reloaded (${why})`);
  };

  const open = (id: string): void => {
    const row = rowOf(id);
    row.openedAt = Date.now();
    if (Date.now() - lastActionAt < CLAUDE_LIVE_REOPEN_MS) return follow(id);
    if (row.changed) return;
    if (row.fetchedAt !== undefined && Date.now() - row.fetchedAt < CLAUDE_LIVE_REOPEN_MS) return;
    schedule(id, CLAUDE_LIVE_OPEN_DELAY_MS);
  };

  const look = (): void => {
    const id = CHAT_PATH.exec(deps.getPath())?.[1] ?? null;
    if (id === current) return;
    const left = current === null ? undefined : rows.get(current);
    if (left && !left.changed && left.timer !== undefined) {
      clearTimeout(left.timer);
      left.timer = undefined;
    }
    current = id;
    if (id !== null) open(id);
  };

  async function read(id: string): Promise<void> {
    const row = rowOf(id);
    if (stopped) return;
    // The page read it itself around this opening: the passive hook has it.
    if (!row.changed && row.pageReadAt !== undefined
      && row.pageReadAt >= row.openedAt - CLAUDE_LIVE_REOPEN_MS) return;
    // A read that fails ends the episode, so that reopening can read it again.
    const abandon = (why: string): void => {
      if (row.timer === undefined) row.changed = false;
      console.warn(`[chat-stasher] claude conversation not captured: ${why}`);
    };
    const org = await deps.resolveOrg();
    if (stopped) return;
    if (!org.ok) {
      if (org.rateLimitStatus !== undefined) return stop(`HTTP ${org.rateLimitStatus}`);
      return abandon(org.halt);
    }
    const url = deps.detailUrl(org.org, id);
    row.fetchedAt = Date.now();
    const reply = await deps.fetchDetail(url, org.org);
    if (stopped) return;
    if (!reply.ok) return abandon(reply.error);
    if (reply.status === 401 || reply.status === 403 || reply.status === 429) {
      return stop(`HTTP ${reply.status}`);
    }
    if (reply.status < 200 || reply.status > 299) return abandon(`HTTP ${reply.status}`);
    let messages: unknown;
    try {
      messages = (JSON.parse(reply.text) as { chat_messages?: unknown }).chat_messages;
    } catch { /* handled below */ }
    if (!Array.isArray(messages)) return abandon('response has no chat_messages');
    const now = JSON.stringify(messages);
    const same = now === row.seen;
    row.seen = now;
    if (!same) deps.deliver(url, reply.status, reply.text);
    const awaitingReply = (messages.at(-1) as { sender?: unknown } | undefined)?.sender === 'human';
    // A conversation opened while its reply is still being written is followed too.
    if (!row.changed && !awaitingReply) return;
    row.changed = true;
    row.reads += 1;
    // A new send during this read has already scheduled the next one.
    if (row.timer !== undefined) return;
    if ((same && !awaitingReply) || row.reads >= CLAUDE_LIVE_MAX_CHANGE_READS) {
      row.changed = false;
      return;
    }
    schedule(id, Math.min(CLAUDE_LIVE_QUIET_MS * 2 ** row.reads, CLAUDE_LIVE_MAX_DELAY_MS));
  }

  return {
    rpcSeen(action: boolean): void {
      if (stopped) return;
      if (polling === undefined) polling = setInterval(look, CLAUDE_LIVE_POLL_MS);
      if (action) lastActionAt = Date.now();
      const before = current;
      look();
      // `look` already follows a conversation it has just opened.
      if (action && current !== null && current === before) follow(current);
    },
    /** The page's own REST GET of this conversation was captured. */
    pageRead(id: string): void {
      rowOf(id).pageReadAt = Date.now();
    },
  };
}
