/**
 * ChatGPT Dots: an always-on agent whose main conversation lives in a messaging
 * room, outside `/backend-api/conversations`.
 *
 * Shapes measured 2026-12-24 in a logged-in session:
 *  · `GET /backend-api/tbo?limit=10&include_room_preview=true` lists the Dots
 *    (`items`, `cursor`). The name of the cursor's query key is NOT measured (the
 *    account had one Dot); a cursor that repeats stops the listing.
 *  · `GET /backend-api/messaging/rooms/<room>` carries `members` and, on the room
 *    itself, `aeon_id`. A measured member has no `aeon_id`; a reference
 *    implementation reads one there. `identifyDot` holds the rule.
 *  · `GET …/messages?limit=32[&before=<id>]`: newest page first, oldest first
 *    inside a page, `before` exclusive, `prev_cursor` null even when more exist,
 *    so only an empty page ends the walk.
 *
 * What is stored: one archive session per room, `dot-<room id>` under the
 * `chatgpt` platform, so it can never be taken for an ordinary conversation id.
 * Each delivery holds only new or changed messages, with a revision number.
 * Nothing already stored is removed, and absence is never read as deletion.
 *
 * Voice calls: a message carries a call card; the transcript has a route of its
 * own, `GET /backend-api/tbo/<dot>/voice/calls/<call>/transcript` (lib/backfill/dot-calls.ts).
 *
 * Activity topics, scheduled tasks and room files (lib/backfill/dot-assets.ts)
 * are read only when the messages and transcripts have nothing due.
 */
import type { CapturedFetch } from '../contract';
import { sha256Hex } from '../native-host';
import type { BackfillStore } from './store';

export const DOT_LIST_PATH = '/backend-api/tbo';
export const DOT_ROOMS_PATH = '/backend-api/messaging/rooms/';
export const DOT_PAGE_SIZE = 32;
export const DOT_LIST_LIMIT = 10;
export const DOT_TOPICS_LIMIT = 100;
export const DOT_CURSOR_MAX = 512;
export const DOT_STATE_PREFIX = 'cs_dot_v1:';
/** Set while the account identity is not known, so that nothing is asked and it shows. */
export const DOT_WAITING_KEY = 'cs_dot_waiting_v1';
/** How often each room is checked for new messages. */
export const DOT_CHECK_INTERVAL_MS = 60 * 60_000;
/** How often the Dot list is read once its rooms are known: a new Dot or a new name shows within this. */
export const DOT_LIST_INTERVAL_MS = 6 * 60 * 60_000;
/** How often a room is walked again in full, to see old edits. */
export const DOT_REWALK_INTERVAL_MS = 7 * 24 * 60 * 60_000;
/** Room and message requests one run may spend. */
export const DOT_REQUESTS_PER_RUN = 3;
const DOT_MAX_LIST_PAGES = 20;
const DOT_MAX_RETRY_MS = 24 * 60 * 60_000;
const SAFE_ID = /^(?!\.\.?$)[A-Za-z0-9_.~-]{1,128}$/;

export function dotListUrl(origin: string, cursor: string | null): string {
  const next = cursor === null ? '' : `&cursor=${encodeURIComponent(cursor)}`;
  return `${origin}${DOT_LIST_PATH}?limit=${DOT_LIST_LIMIT}&include_room_preview=true${next}`;
}
export function dotRoomUrl(origin: string, roomId: string): string {
  return `${origin}${DOT_ROOMS_PATH}${encodeURIComponent(roomId)}`;
}
export function dotTranscriptUrl(origin: string, dotId: string, callId: string): string {
  return `${origin}${DOT_LIST_PATH}/${encodeURIComponent(dotId)}/voice/calls/${encodeURIComponent(callId)}/transcript`;
}
export function dotTopicsUrl(origin: string, dotId: string, cursor: string | null): string {
  const next = cursor === null ? '' : `&cursor=${encodeURIComponent(cursor)}`;
  return `${origin}${DOT_LIST_PATH}/${encodeURIComponent(dotId)}/activity/topics?limit=${DOT_TOPICS_LIMIT}${next}`;
}
export function dotTopicItemsUrl(origin: string, dotId: string, topicId: string): string {
  return `${origin}${DOT_LIST_PATH}/${encodeURIComponent(dotId)}/activity/topics/${encodeURIComponent(topicId)}/items`;
}
export function dotTasksUrl(origin: string, dotId: string): string {
  return `${origin}${DOT_LIST_PATH}/${encodeURIComponent(dotId)}/automations`;
}
export function dotFileUrl(origin: string, roomId: string, fileId: string): string {
  return `${dotRoomUrl(origin, roomId)}/files/${encodeURIComponent(fileId)}`;
}
export function dotMessagesUrl(origin: string, roomId: string, before: string | null): string {
  const next = before === null ? '' : `&before=${encodeURIComponent(before)}`;
  return `${dotRoomUrl(origin, roomId)}/messages?limit=${DOT_PAGE_SIZE}${next}`;
}

type DotRoute = { kind: 'list' } | { kind: 'room'; roomId: string } | { kind: 'messages'; roomId: string }
  | { kind: 'transcript'; dotId: string; callId: string } | { kind: 'topics'; dotId: string }
  | { kind: 'items'; dotId: string; topicId: string } | { kind: 'tasks'; dotId: string }
  | { kind: 'file'; roomId: string; fileId: string };

/** Ids that can go into a request path as one segment. */
export const isDotId = (id: string): boolean => SAFE_ID.test(id);

function dotRoute(pathname: string): DotRoute | null {
  if (pathname === DOT_LIST_PATH) return { kind: 'list' };
  if (pathname.startsWith(`${DOT_LIST_PATH}/`)) {
    const [dotId = '', ...tail] = pathname.slice(DOT_LIST_PATH.length + 1).split('/');
    if (!isDotId(dotId)) return null;
    const [a, b, c = '', d, ...more] = tail;
    if (more.length > 0) return null;
    if (a === 'voice' && b === 'calls' && d === 'transcript') {
      return isDotId(c) ? { kind: 'transcript', dotId, callId: c } : null;
    }
    if (a === 'automations' && tail.length === 1) return { kind: 'tasks', dotId };
    if (a !== 'activity' || b !== 'topics') return null;
    if (tail.length === 2) return { kind: 'topics', dotId };
    return d === 'items' && isDotId(c) ? { kind: 'items', dotId, topicId: c } : null;
  }
  if (!pathname.startsWith(DOT_ROOMS_PATH)) return null;
  const [roomId, tail, fileId, ...rest] = pathname.slice(DOT_ROOMS_PATH.length).split('/');
  if (!roomId || !SAFE_ID.test(roomId) || rest.length > 0) return null;
  if (tail === 'files') return fileId && isDotId(fileId) ? { kind: 'file', roomId, fileId } : null;
  if (fileId !== undefined) return null;
  if (tail === undefined) return { kind: 'room', roomId };
  return tail === 'messages' ? { kind: 'messages', roomId } : null;
}

export function isDotPath(pathname: string): boolean {
  return dotRoute(pathname) !== null;
}

/** A topic, task or file request: the part of the job that waits for everything else. */
export function isDotAssetPath(pathname: string): boolean {
  const kind = dotRoute(pathname)?.kind;
  return kind === 'topics' || kind === 'items' || kind === 'tasks' || kind === 'file';
}

/** Which request budget a Dot path draws on. */
export function dotSegment(pathname: string): 'enumerate' | 'detail' {
  return pathname === DOT_LIST_PATH ? 'enumerate' : 'detail';
}

/** Exactly the URLs the builders above produce; the only method is GET. */
export function isDotRequestUrl(url: string, origin: string): boolean {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return false;
  }
  const route = u.origin === origin ? dotRoute(u.pathname) : null;
  if (route === null) return false;
  const cursor = u.searchParams.get('cursor');
  const usable = cursor === null || cursor.length <= DOT_CURSOR_MAX;
  switch (route.kind) {
    case 'list': return usable && url === dotListUrl(origin, cursor);
    case 'topics': return usable && url === dotTopicsUrl(origin, route.dotId, cursor);
    case 'items': return url === dotTopicItemsUrl(origin, route.dotId, route.topicId);
    case 'tasks': return url === dotTasksUrl(origin, route.dotId);
    case 'file': return url === dotFileUrl(origin, route.roomId, route.fileId);
    case 'room': return url === dotRoomUrl(origin, route.roomId);
    case 'transcript': return url === dotTranscriptUrl(origin, route.dotId, route.callId);
    case 'messages': {
      const before = u.searchParams.get('before');
      return url === dotMessagesUrl(origin, route.roomId, before) && (before === null || SAFE_ID.test(before));
    }
  }
}

/** The file route: read only by the narrow file operation, never handed to the worker as text. */
export function isDotFileUrl(url: string, origin: string): boolean {
  return isDotRequestUrl(url, origin) && dotRoute(new URL(url).pathname)?.kind === 'file';
}

interface Walk { before: string | null }

export interface DotRoomState {
  dotId: string;
  title: string;
  /**
   * The room's members as received, minus URLs, with each account id replaced by
   * its hash (`ref`); the raw id is not stored.
   */
  members?: DotMember[];
  /** The room's own `aeon_id`. */
  roomAeonId?: string;
  /** Hash of the Dot list row's `owner_account_user_id`. */
  owner?: string;
  /** The room block last delivered, hashed. */
  sentRoom?: string;
  /** Newest message id below which nothing is missing. */
  newest?: string;
  /** Backward position of the first walk. */
  back: string | null;
  reachedStart: boolean;
  /** An increment in progress, from the top down to `newest`. */
  catchUp?: Walk & { head?: string; found?: true };
  /** A full re-walk in progress. */
  rewalk?: Walk;
  walkedAt?: number;
  checkedAt?: number;
  servedAt?: number;
  /** Creation times of the oldest and newest message stored, epoch seconds. */
  first?: number;
  last?: number;
  sentTitle?: string;
  /** message id -> [content hash, revision]. */
  seen: Record<string, [string, number]>;
  /** No longer in the Dot list: kept, not asked for new messages. */
  unlisted?: true;
  failed?: DotFailure;
  /** call id -> what is known about its transcript. Absent in state written before calls. */
  calls?: Record<string, DotCall>;
  /** Stored before calls or files were noted: walk once more to find them. */
  rescan?: true;
  /** file id -> what is known about it. Absent in state written before files. */
  files?: Record<string, DotFile>;
}

export interface DotFile {
  /** Messages that carry it. */
  messages: string[];
  name?: string;
  media_type?: string;
  /** Absent = not read yet. Every other value has its one record in the archive. */
  phase?: 'stored' | 'too_large' | 'not_available';
  /** Answers that meant "not there". */
  gone?: number;
  next?: number;
  failed?: DotFailure;
}

export interface DotTopic {
  /** The list row's change marker, and the marker of the items last read. */
  marker: string;
  got?: string;
  /** When the items were last read. */
  at?: number;
  /** The last record delivered. */
  revision?: number;
  hash?: string;
  /** The items did not fit one page. */
  more?: true;
  next?: number;
  failed?: DotFailure;
}

export interface DotActivity {
  topics: Record<string, DotTopic>;
  /** task id -> the last record delivered. */
  tasks: Record<string, { hash: string; revision: number }>;
  topicsAt?: number;
  /** A topic list walk in progress. */
  topicsCursor?: string;
  topicsPages?: number;
  topicsNext?: number;
  topicsFailed?: DotFailure;
  tasksAt?: number;
  /** The task list said there is more than the page read. */
  tasksMore?: true;
  tasksNext?: number;
  tasksFailed?: DotFailure;
}

export type DotAssetKind = 'topic' | 'task' | 'file';

export interface DotAssets {
  /** By Dot id. */
  dots: Record<string, DotActivity>;
  /** A 403: that kind only is paused. */
  blocked?: Partial<Record<DotAssetKind, DotFailure & { retryAt: number }>>;
}

export interface DotCall {
  /** The message that carries the card. */
  card: string;
  /** The card's own fields, as received. No decision reads `card_status`. */
  ended_at?: string;
  duration_ms?: number;
  outcome?: string;
  card_status?: string;
  /**
   * Absent = waiting for a transcript. `ready` = stored, one later check owed;
   * `done` = checked; `unavailable` and `unfinished` are the named end states of
   * a transcript the site never gave.
   */
  phase?: 'ready' | 'done' | 'unavailable' | 'unfinished';
  /** Not asked again before this time; absent = never asked. */
  next?: number;
  /** Answers so far that meant "not yet", "not there", and unfinished later checks. */
  pending?: number;
  gone?: number;
  checks?: number;
  /** The last record delivered: its revision and the hash of status and entries. */
  revision?: number;
  hash?: string;
  /** A `ready` transcript is in the archive. */
  stored?: true;
  failed?: DotFailure;
}

export type DotMember = Json & { ref: string };
export type DotSenderRule = 'member-aeon_id' | 'not-the-owner' | 'unidentified';

/**
 * Which member is the Dot, only when there is one answer. Names are never
 * compared, and the member `role` field is not used: its values are unmeasured.
 *  1. exactly one member carries an `aeon_id`;
 *  2. a room of two, exactly one of which is the Dot's owner: the other one.
 */
export function identifyDot(members: DotMember[], owner: string | undefined): { ref?: string; rule: DotSenderRule } {
  const marked = members.filter((m) => m.aeon_id);
  if (marked.length === 1) return { ref: marked[0]!.ref, rule: 'member-aeon_id' };
  const others = members.filter((m) => m.ref !== owner);
  if (members.length === 2 && others.length === 1) return { ref: others[0]!.ref, rule: 'not-the-owner' };
  return { rule: 'unidentified' };
}

export interface DotFailure { at: number; count: number; why: string }

export interface DotState {
  v: 1;
  listedAt?: number;
  listFailed?: DotFailure;
  /** Dot requests keep their own pace anchor, daily count and pause (lib/backfill/dot-run.ts). */
  lastAt?: number;
  /** Written by earlier builds; read once into the platform's daily counter. */
  today?: { day: string; count: number; cap?: number };
  blocked?: DotFailure & { retryAt: number };
  /** A 403 on a transcript: transcripts only are paused. */
  callsBlocked?: DotFailure & { retryAt: number };
  /** Topics and tasks. Absent in state written before them. */
  assets?: DotAssets;
  rooms: Record<string, DotRoomState>;
}

export interface DotSummary {
  /** Rooms walked to their start at least once. */
  captured: number;
  /** Rooms not walked to the start yet. */
  pending: number;
  paused: string | null;
  /** Voice call transcripts; absent when no call is known. */
  calls?: DotCallCounts;
  /** Topics, tasks and files; absent when none is known. */
  assets?: DotAssetCounts;
}

export interface DotAssetCounts {
  stored: number;
  waiting: number;
  /** Files too large or not on the site: recorded as such, without their bytes. */
  unavailable: number;
  paused: string | null;
}

export interface DotCallCounts {
  stored: number;
  waiting: number;
  unavailable: number;
  paused: string | null;
}

function callCounts(state: DotState): DotCallCounts | undefined {
  const calls = Object.values(state.rooms).flatMap((room) => Object.values(room.calls ?? {}));
  if (calls.length === 0) return undefined;
  const stored = calls.filter((call) => call.stored).length;
  const unavailable = calls.filter((call) => !call.stored
    && (call.phase === 'unavailable' || call.phase === 'unfinished')).length;
  const paused = state.callsBlocked?.why ?? calls.find((call) => call.failed)?.failed?.why ?? null;
  return { stored, waiting: calls.length - stored - unavailable, unavailable, paused: paused?.slice(0, 120) ?? null };
}

function assetCounts(state: DotState): DotAssetCounts | undefined {
  const files = Object.values(state.rooms).flatMap((room) => Object.values(room.files ?? {}));
  const dots = Object.values(state.assets?.dots ?? {});
  const topics = dots.flatMap((dot) => Object.values(dot.topics));
  const stored = topics.filter((topic) => topic.revision !== undefined).length
    + dots.reduce((sum, dot) => sum + Object.keys(dot.tasks).length, 0)
    + files.filter((file) => file.phase === 'stored').length;
  const waiting = topics.filter((topic) => topic.got !== topic.marker).length
    + files.filter((file) => file.phase === undefined).length;
  const unavailable = files.filter((file) => file.phase === 'too_large' || file.phase === 'not_available').length;
  const why = Object.values(state.assets?.blocked ?? {})[0]?.why
    ?? [...dots.flatMap((dot) => [dot.topicsFailed, dot.tasksFailed]), ...topics.map((t) => t.failed),
      ...files.map((file) => file.failed)].find(Boolean)?.why
    ?? (dots.some((dot) => dot.tasksMore) ? 'the site has more scheduled tasks than the one page stored' : undefined)
    ?? (topics.some((topic) => topic.more) ? 'a topic has more items than the one page stored' : undefined);
  if (stored + waiting + unavailable === 0 && why === undefined) return undefined;
  return { stored, waiting, unavailable, paused: why?.slice(0, 120) ?? null };
}

/**
 * What the status report and the popup say about one account's Dots. `null` only
 * when there is nothing to say: never run, or a list that answered with no Dot. A
 * list that failed is a paused reason, not "no Dot".
 */
export function dotSummary(raw: unknown): DotSummary | null {
  if (raw === undefined || raw === null) return null;
  if (!isState(raw)) return { captured: 0, pending: 0, paused: 'the stored Dot positions are unreadable' };
  const rooms = Object.values(raw.rooms);
  const paused = raw.blocked?.why ?? raw.listFailed?.why ?? rooms.find((room) => room.failed)?.failed?.why ?? null;
  if (rooms.length === 0 && paused === null) return null;
  const captured = rooms.filter((room) => room.walkedAt !== undefined).length;
  const calls = callCounts(raw);
  const assets = assetCounts(raw);
  return {
    captured, pending: rooms.length - captured, paused: paused?.slice(0, 120) ?? null,
    ...(calls ? { calls } : {}), ...(assets ? { assets } : {}),
  };
}

const waiting = (raw: unknown): DotSummary | null => (raw === undefined || raw === null ? null
  : { captured: 0, pending: 0, paused: 'waiting: the ChatGPT account is not known yet' });

/** Every account's Dot summary among these storage entries, plus the wait for an identity. */
export function dotSummaries(entries: ReadonlyArray<readonly [string, unknown]>): DotSummary | null {
  return mergeDotSummaries(entries.map(([key, value]) => (key.startsWith(DOT_STATE_PREFIX) ? dotSummary(value)
    : key === DOT_WAITING_KEY ? waiting(value) : null)));
}

export function mergeDotSummaries(all: ReadonlyArray<DotSummary | null>): DotSummary | null {
  return all.reduce<DotSummary | null>((sum, next) => (next === null ? sum : sum === null ? { ...next } : {
    captured: sum.captured + next.captured,
    pending: sum.pending + next.pending,
    paused: sum.paused ?? next.paused,
    ...(sum.calls || next.calls ? { calls: addCounts(sum.calls, next.calls) } : {}),
    ...(sum.assets || next.assets ? { assets: addCounts(sum.assets, next.assets) } : {}),
  }), null);
}

function addCounts(a: DotCallCounts | undefined, b: DotCallCounts | undefined): DotCallCounts {
  return {
    stored: (a?.stored ?? 0) + (b?.stored ?? 0),
    waiting: (a?.waiting ?? 0) + (b?.waiting ?? 0),
    unavailable: (a?.unavailable ?? 0) + (b?.unavailable ?? 0),
    paused: a?.paused ?? b?.paused ?? null,
  };
}

export interface DotStatusRow {
  /** Rooms; transcripts and the other assets in rows of their own (the host accepts no new keys). */
  platform: 'chatgpt-dot' | 'chatgpt-dot-calls' | 'chatgpt-dot-assets';
  captured_by_this_browser: number;
  pending: number;
  paused_reason: string | null;
  account_fingerprint?: string;
}

/** A room not read for this long is said to be so; it is due every hour. */
export const DOT_UNREAD_MS = 3 * DOT_CHECK_INTERVAL_MS;

/** "not read since …" for the listed room that has waited longest, or null. */
function unread(value: unknown, now: number): string | null {
  const rooms = Object.values((value as { rooms?: Record<string, DotRoomState> } | null)?.rooms ?? {});
  const oldest = Math.min(...rooms.filter((room) => !room.unlisted && room.checkedAt !== undefined).map((room) => room.checkedAt!));
  return now - oldest >= DOT_UNREAD_MS ? `not read since ${new Date(oldest).toISOString()}` : null;
}

/**
 * The `chatgpt-dot` rows of `chat-stasher/ext-status@1`: a platform row of their
 * own, with only the keys every host already accepts. One per account.
 */
export async function dotStatusRows(
  keys: readonly string[],
  load: (key: string) => Promise<unknown>,
  now: number,
): Promise<DotStatusRow[]> {
  const rows: DotStatusRow[] = [];
  for (const key of keys) {
    if (!key.startsWith(DOT_STATE_PREFIX) && key !== DOT_WAITING_KEY) continue;
    const value = await load(key);
    const summary = dotSummaries([[key, value]]);
    if (!summary) continue;
    const fingerprint = /([0-9a-f]{64})$/.exec(key)?.[1];
    rows.push({
      platform: 'chatgpt-dot',
      captured_by_this_browser: summary.captured,
      pending: summary.pending,
      paused_reason: summary.paused ?? (key === DOT_WAITING_KEY ? null : unread(value, now)),
      ...(fingerprint ? { account_fingerprint: fingerprint } : {}),
    });
    const extra = (platform: 'chatgpt-dot-calls' | 'chatgpt-dot-assets', counts: DotCallCounts | undefined, gone: string): void => {
      if (!counts) return;
      rows.push({
        platform,
        captured_by_this_browser: counts.stored,
        pending: counts.waiting,
        paused_reason: counts.paused ?? (counts.unavailable > 0 ? `${counts.unavailable} ${gone}` : null),
        ...(fingerprint ? { account_fingerprint: fingerprint } : {}),
      });
    };
    extra('chatgpt-dot-calls', summary.calls, 'transcripts not available on the site');
    extra('chatgpt-dot-assets', summary.assets, 'files too large or not available on the site');
  }
  return rows;
}

export type DotReply =
  | { kind: 'ok'; text: string }
  | { kind: 'failed'; why: string; status?: number }
  /** The run cannot make requests any more; the caller has its own answer. */
  | { kind: 'end' };

export type Delivery = 'stored' | 'unreachable' | 'refused';

/** What the page side made of one file. It never carries the download link. */
export type DotFileBytes =
  | { kind: 'stored'; data: string; bytes: number; name?: string; media_type?: string }
  | { kind: 'too_large'; bytes: number | null; name?: string; media_type?: string }
  /** The download did not complete. `status` when the storage host answered. */
  | { kind: 'failed'; status?: number }
  /** The metadata is not the measured shape, or its link is not on the allowed host. */
  | { kind: 'unreadable' };

export type DotFileReply =
  | { kind: 'ok'; file: DotFileBytes }
  | { kind: 'failed'; why: string; status?: number }
  | { kind: 'end' };

export interface DotSyncEnv {
  origin: string;
  scope: string;
  workspace: string;
  store: BackfillStore;
  now(): number;
  /** `fresh` = a request for something not stored yet, which the daily cap serves first. */
  get(url: string, sessionId: string, fresh: boolean): Promise<DotReply>;
  /** The file operation: its record and, when it fits, its bytes. Absent = this transport has none. */
  file?(url: string): Promise<DotFileReply>;
  /** The last answer could not be understood (the platform's breaker counts it). */
  bad(): Promise<void>;
  /** Anything but 'stored' moves nothing. */
  deliver(captured: CapturedFetch): Promise<Delivery>;
}

export type Json = Record<string, unknown>;
export const isObject = (v: unknown): v is Json => !!v && typeof v === 'object' && !Array.isArray(v);
export const text = (v: unknown): string | undefined => (typeof v === 'string' && v.length > 0 ? v : undefined);

export function parse(body: string): Json | null {
  try {
    const value: unknown = JSON.parse(body);
    return isObject(value) ? value : null;
  } catch {
    return null;
  }
}

const isState = (raw: unknown): raw is DotState => isObject(raw) && raw.v === 1 && isObject(raw.rooms);

export const hashOf = async (value: string): Promise<string> => (await sha256Hex(value))?.slice(0, 16) ?? value;

function retryDue(failed: DotFailure | undefined, now: number): boolean {
  return !failed || now - failed.at >= Math.min(DOT_CHECK_INTERVAL_MS * 2 ** (failed.count - 1), DOT_MAX_RETRY_MS);
}

export function failure(previous: DotFailure | undefined, why: string, now: number): DotFailure {
  console.warn(`[chat-stasher] a Dot request did not complete: ${why}; it is tried again later`);
  return { at: now, count: (previous?.count ?? 0) + 1, why };
}

function spoken(ms: number): string {
  const total = Math.round(ms / 1000);
  const [h, m, s] = [Math.floor(total / 3600), Math.floor(total / 60) % 60, total % 60];
  return [h ? `${h} h` : '', h || m ? `${m} min` : '', `${s} s`].filter(Boolean).join(' ');
}

/**
 * A message in the form its hash was first taken from. Call cards were stored
 * with other words and fewer fields; hashing that form keeps every stored card
 * the same message.
 */
function hashedForm(message: Json): Json {
  const content = (message.content as Json[]).map((part) => {
    if (!isObject(part.call)) return part;
    const { ended_at: _ended, transcript_status: _status, ...call } = part.call;
    return { type: part.type, text: '[call: its audio and transcript are not archived]', call };
  });
  return { ...message, content };
}

/** One room file, by id, with every message seen carrying it. */
function noteFile(room: DotRoomState, messageId: string, item: Json): void {
  const id = text(item.file_id);
  if (!id) return;
  const known = (room.files ??= {})[id] ??= { messages: [] };
  if (!known.messages.includes(messageId)) known.messages.push(messageId);
  const file = isObject(item.file) ? item.file : {};
  const name = text(file.name) ?? text(item.name);
  const media = text(file.mime_type) ?? text(item.mime_type);
  if (name) known.name = name;
  if (media) known.media_type = media;
}

/** Every call card and file of a stored page. */
function noteCards(room: DotRoomState, items: Json[]): void {
  const calls = room.calls ??= {};
  for (const message of items) {
    const content = isObject(message.content) ? message.content : {};
    for (const item of Array.isArray(content.attachments) ? content.attachments : []) {
      if (isObject(item) && item.type === 'file') noteFile(room, String(message.id), item);
      if (!isObject(item) || item.type !== 'call') continue;
      const id = text(item.call_id);
      if (!id) continue;
      const call = calls[id] ??= { card: String(message.id) };
      const ended = text(item.ended_at);
      if (ended) call.ended_at = ended;
      if (typeof item.duration_ms === 'number') call.duration_ms = item.duration_ms;
      const outcome = text(item.outcome);
      if (outcome) call.outcome = outcome;
      const status = text(item.transcript_status);
      if (status) call.card_status = status;
    }
  }
}

/**
 * One attachment as stored: names and ids only. No URL field is ever copied, and
 * what the archive does not hold is written down as a gap.
 */
function attachmentPart(raw: unknown): Json {
  const item = isObject(raw) ? raw : {};
  const type = text(item.type) ?? 'unknown';
  const file = isObject(item.file) ? item.file : {};
  if (type === 'file') {
    const name = text(file.name) ?? text(item.name);
    const media = text(file.mime_type) ?? text(item.mime_type);
    return {
      type: 'file',
      ...(text(item.file_id) ? { file_id: item.file_id } : {}),
      ...(name ? { name } : {}),
      ...(media ? { media_type: media } : {}),
    };
  }
  if (type === 'thread') {
    return { type: 'text', text: '[gap: a linked thread is not archived]', ...(text(item.thread_id) ? { thread_id: item.thread_id } : {}) };
  }
  if (type === 'call') {
    return {
      type: 'text',
      text: typeof item.duration_ms === 'number' ? `[voice call] ${spoken(item.duration_ms)}` : '[voice call]',
      call: {
        ...(text(item.call_id) ? { call_id: item.call_id } : {}),
        ...(typeof item.duration_ms === 'number' ? { duration_ms: item.duration_ms } : {}),
        ...(text(item.outcome) ? { outcome: item.outcome } : {}),
        ...(text(item.ended_at) ? { ended_at: item.ended_at } : {}),
        ...(text(item.transcript_status) ? { transcript_status: item.transcript_status } : {}),
      },
    };
  }
  return { type: 'text', text: `[gap: an attachment of type ${type.replace(/[^a-z0-9_-]/gi, '').slice(0, 32)} is not archived]` };
}

/** Who sent it is added at delivery: the site's `role` says `user` for the Dot too. */
function normalize(message: Json, senderRef: string): Json {
  const content = isObject(message.content) ? message.content : {};
  const attachments = Array.isArray(content.attachments) ? content.attachments : [];
  const body = text(content.text) ?? (attachments.length === 0 ? text(message.preview) : undefined);
  const parts: Json[] = [
    ...(body ? [{ type: 'text', text: body }] : []),
    ...attachments.map(attachmentPart),
  ];
  if (parts.length === 0) {
    parts.push({ type: 'text', text: message.deleted_at ? '[deleted on the site]' : '[gap: no readable content]' });
  }
  const reply = isObject(message.reply_to) ? text(message.reply_to.id) : text(message.reply_to);
  return {
    id: message.id,
    sender_ref: senderRef,
    ...(text(message.role) ? { site_role: message.role } : {}),
    timestamp: message.created_at,
    ...(message.deleted_at ? { deleted_at: message.deleted_at } : {}),
    ...(reply ? { reply_to: reply } : {}),
    content: parts,
  };
}

/** `null` = something is stored there that this build cannot read: it is left alone. */
export async function loadDotState(store: BackfillStore, key: string): Promise<DotState | null> {
  const raw = await store.load(key);
  if (raw !== undefined && raw !== null && !isState(raw)) {
    console.warn('[chat-stasher] the stored Dot positions are unreadable; Dots are left alone and nothing is overwritten');
    return null;
  }
  return (raw as DotState | null | undefined) ?? { v: 1, rooms: {} };
}

export async function runDotSync(env: DotSyncEnv, state: DotState): Promise<void> {
  const key = `${DOT_STATE_PREFIX}${env.scope}`;
  const save = (): Promise<void> => env.store.save(key, state);
  // State from before calls or files were noted holds hashes only: find them by one more walk.
  for (const room of Object.values(state.rooms)) {
    if (room.calls && room.files) continue;
    room.calls ??= {};
    room.files ??= {};
    if (Object.keys(room.seen).length === 0) continue;
    room.rescan = true;
    delete room.rewalk;
    await save();
  }

  const listed = Object.values(state.rooms).filter((room) => !room.unlisted);
  // No room yet, or one that stopped answering: the list may say why, so it is read hourly.
  const listEvery = listed.length > 0 && listed.every((room) => !room.failed)
    ? DOT_LIST_INTERVAL_MS : DOT_CHECK_INTERVAL_MS;
  if (state.listedAt === undefined || env.now() - state.listedAt >= listEvery) {
    if (retryDue(state.listFailed, env.now()) && await listDots(env, state, save) === 'end') return;
  }

  let budget = DOT_REQUESTS_PER_RUN;
  const due = Object.entries(state.rooms)
    .sort(([, a], [, b]) => (a.servedAt ?? 0) - (b.servedAt ?? 0));
  for (const [roomId, room] of due) {
    if (budget <= 0) return;
    if (!retryDue(room.failed, env.now())) continue;
    let fetchedMembers = false;
    while (budget > 0) {
      const walk = nextWalk(room, env.now());
      if (walk === null) break;
      if (!room.members) {
        budget -= 1;
        fetchedMembers = true;
        const outcome = await readMembers(env, roomId, room);
        if (outcome === 'end') return;
        await save();
        if (outcome === 'failed') break;
        continue;
      }
      budget -= 1;
      room.servedAt = env.now();
      const position = walk === 'back' ? room.back : room[walk]!.before;
      const url = dotMessagesUrl(env.origin, roomId, position);
      const reply = await env.get(url, `dot-${roomId}`, walk === 'catchUp');
      if (reply.kind === 'end') return;
      if (reply.kind === 'failed') {
        room.failed = failure(room.failed, reply.why, env.now());
        await save();
        break;
      }
      const items = parse(reply.text)?.items;
      if (!Array.isArray(items) || !items.every((m): m is Json => isObject(m) && !!text(m.id))
        || (items.length > 0 && items[0]!.id === position)) {
        await env.bad();
        room.failed = failure(room.failed, 'the message page has an unknown shape or did not advance', env.now());
        await save();
        break;
      }
      const refs = await Promise.all(items.map((m) => hashOf(String(m.account_user_id ?? ''))));
      // Someone the stored member list does not name: read the members once more.
      if (!fetchedMembers && refs.some((ref) => !room.members!.some((m) => m.ref === ref))) {
        delete room.members;
        continue;
      }
      const outcome = await commit(env, roomId, room, url, items.map((m, k) => normalize(m, refs[k]!)));
      if (outcome === 'unreachable') return;
      if (outcome === 'refused') {
        room.failed = failure(room.failed, 'the page was refused by the archive', env.now());
        await save();
        break;
      }
      noteCards(room, items);
      advance(room, walk, items, env.now());
      delete room.failed;
      await save();
    }
  }
}

/** The piece of walking this room is owed now, moving it into place if it is new. */
function nextWalk(room: DotRoomState, now: number): 'catchUp' | 'back' | 'rewalk' | null {
  if (room.catchUp) return 'catchUp';
  const stale = room.checkedAt === undefined || now - room.checkedAt >= DOT_CHECK_INTERVAL_MS;
  if (!room.unlisted && stale) {
    if (room.newest !== undefined) {
      room.catchUp = { before: null };
      return 'catchUp';
    }
    // Nothing stored yet (an empty Dot): look from the top again.
    if (room.reachedStart) {
      room.reachedStart = false;
      room.back = null;
    }
  }
  if (!room.reachedStart) return 'back';
  if (!room.unlisted && room.walkedAt !== undefined
    && (room.rescan || (!room.rewalk && now - room.walkedAt >= DOT_REWALK_INTERVAL_MS))) {
    delete room.rescan;
    room.rewalk = { before: null };
    delete room.members;
  }
  return room.rewalk ? 'rewalk' : null;
}

/** Called only after the page is committed. */
function advance(room: DotRoomState, walk: 'catchUp' | 'back' | 'rewalk', items: Json[], now: number): void {
  const oldest = items[0]?.id as string | undefined;
  const newest = items.at(-1)?.id as string | undefined;
  if (walk === 'back') {
    if (oldest === undefined) {
      room.reachedStart = true;
      room.walkedAt = now;
      room.checkedAt ??= now;
      return;
    }
    if (room.back === null) {
      room.newest = newest;
      room.checkedAt = now;
    }
    room.back = oldest;
    return;
  }
  if (walk === 'rewalk') {
    if (oldest === undefined) {
      delete room.rewalk;
      room.walkedAt = now;
    } else {
      room.rewalk = { before: oldest };
    }
    return;
  }
  const catchUp = room.catchUp!;
  const head = catchUp.before === null ? newest : catchUp.head;
  // Done after one page beyond the last committed id, or at the start of the room.
  if (oldest === undefined || catchUp.found) {
    room.newest = head ?? room.newest;
    room.checkedAt = now;
    delete room.catchUp;
    return;
  }
  const found = items.some((m) => m.id === room.newest);
  room.catchUp = { before: oldest, ...(head ? { head } : {}), ...(found ? { found: true as const } : {}) };
}

/** Delivers what is new or changed in one page, and remembers it only if that worked. */
async function commit(
  env: DotSyncEnv, roomId: string, room: DotRoomState, url: string, messages: Json[],
): Promise<Delivery> {
  const members = room.members ?? [];
  const dot = identifyDot(members, room.owner);
  const roleOf = (ref: unknown): 'user' | 'assistant' | 'unknown' => (
    dot.ref === undefined || !members.some((m) => m.ref === ref) ? 'unknown'
      : ref === dot.ref ? 'assistant' : 'user');
  const roomBlock = {
    ...(room.roomAeonId ? { aeon_id: room.roomAeonId } : {}),
    sender_rule: dot.rule,
    members: members.map((m) => (m.ref === dot.ref ? { ...m, is_dot: true } : m)),
  };
  const roomHash = await hashOf(JSON.stringify(roomBlock));
  const changed: Json[] = [];
  const hashes: Record<string, [string, number]> = {};
  for (const message of messages) {
    const id = String(message.id);
    const hash = await hashOf(JSON.stringify(hashedForm(message)));
    const before = room.seen[id];
    if (before?.[0] === hash) continue;
    const revision = (before?.[1] ?? 0) + 1;
    hashes[id] = [hash, revision];
    // `role` is not part of the hash: identifying the sender later stores nothing twice.
    changed.push({ ...message, role: roleOf(message.sender_ref), revision });
  }
  const renamed = room.sentTitle !== undefined && room.sentTitle !== room.title;
  const roomChanged = room.sentRoom !== undefined && room.sentRoom !== roomHash;
  if (changed.length === 0 && !renamed && !roomChanged) return 'stored';

  const times = changed.map((m) => Date.parse(String(m.timestamp)) / 1000).filter(Number.isFinite);
  const first = Math.min(...times, room.first ?? Infinity);
  const last = Math.max(...times, room.last ?? -Infinity);
  // Deterministic on purpose: a page delivered again after a lost save is the same bytes.
  const body = JSON.stringify({
    schema: 'chat-stasher/dot-delta@1',
    title: room.title,
    ...(Number.isFinite(first) ? { create_time: first } : {}),
    ...(Number.isFinite(last) ? { update_time: last } : {}),
    dot: { id: room.dotId, title: room.title, room_id: roomId, room: roomBlock },
    messages: changed,
  });
  const saved = await env.deliver({
    url,
    method: 'GET',
    status: 200,
    text: body,
    pageUrl: `${env.origin}/dots/${encodeURIComponent(room.dotId)}`,
    capturedAt: env.now(),
    sessionId: `dot-${roomId}`,
    provenance: { workspace: env.workspace, project: 'unknown', archived: false },
  });
  if (saved !== 'stored') return saved;
  Object.assign(room.seen, hashes);
  room.sentTitle = room.title;
  room.sentRoom = roomHash;
  if (Number.isFinite(first)) room.first = first;
  if (Number.isFinite(last)) room.last = last;
  return 'stored';
}

async function readMembers(env: DotSyncEnv, roomId: string, room: DotRoomState): Promise<'ok' | 'failed' | 'end'> {
  const reply = await env.get(dotRoomUrl(env.origin, roomId), `dot-${roomId}`, true);
  if (reply.kind === 'end') return 'end';
  if (reply.kind === 'failed') {
    room.failed = failure(room.failed, reply.why, env.now());
    return 'failed';
  }
  const body = parse(reply.text);
  if (!body || !Array.isArray(body.members)) {
    await env.bad();
    room.failed = failure(room.failed, 'the room has an unknown shape', env.now());
    return 'failed';
  }
  const members: DotMember[] = [];
  for (const member of body.members) {
    if (!isObject(member) || !text(member.account_user_id)) continue;
    const kept = Object.entries(member).filter(([key, value]) => key !== 'account_user_id'
      && !/url/i.test(key) && !(typeof value === 'string' && value.includes('://'))
      && (value === null || typeof value !== 'object'));
    members.push({ ref: await hashOf(member.account_user_id as string), ...Object.fromEntries(kept) });
  }
  room.members = members;
  const aeon = text(body.aeon_id);
  if (aeon) room.roomAeonId = aeon;
  return 'ok';
}

async function listDots(env: DotSyncEnv, state: DotState, save: () => Promise<void>): Promise<'ok' | 'end'> {
  const listed = new Set<string>();
  const cursors = new Set<string>();
  let cursor: string | null = null;
  const fail = async (why: string): Promise<'ok'> => {
    state.listFailed = failure(state.listFailed, why, env.now());
    await save();
    return 'ok';
  };
  for (let page = 0; page < DOT_MAX_LIST_PAGES; page += 1) {
    const reply = await env.get(dotListUrl(env.origin, cursor), 'dot-list', true);
    if (reply.kind === 'end') return 'end';
    if (reply.kind === 'failed') return fail(reply.why);
    const body = parse(reply.text);
    if (!body || !Array.isArray(body.items)) {
      await env.bad();
      return fail('the Dot list has an unknown shape');
    }
    for (const item of body.items) {
      if (!isObject(item) || !text(item.id)) return fail('a Dot list row has no id');
      const roomId = text(item.messaging_room_id);
      if (!roomId) continue;
      if (!SAFE_ID.test(roomId)) return fail('a Dot room id is not usable in a request or a file name');
      listed.add(roomId);
      const room = state.rooms[roomId] ??= {
        dotId: item.id as string, title: '', back: null, reachedStart: false, seen: {}, calls: {}, files: {},
      };
      room.title = text(item.display_name) ?? room.title;
      const owner = text(item.owner_account_user_id);
      if (owner) room.owner = await hashOf(owner);
      delete room.unlisted;
    }
    const next: string | undefined = text(body.cursor);
    if (next === undefined) {
      for (const [roomId, room] of Object.entries(state.rooms)) {
        if (listed.has(roomId)) continue;
        room.unlisted = true;
        // Nothing new comes from a Dot that is gone; if it returns, a new check starts at the top.
        delete room.catchUp;
      }
      state.listedAt = env.now();
      delete state.listFailed;
      await save();
      return 'ok';
    }
    if (cursors.has(next)) return fail('the Dot list cursor repeated');
    cursors.add(next);
    cursor = next;
    await save();
  }
  return fail('the Dot list did not end');
}
