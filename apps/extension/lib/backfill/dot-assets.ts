/**
 * A Dot's activity topics, scheduled tasks and room files. Measured 2026-12-25:
 *  · `GET /backend-api/tbo/<dot>/activity/topics?limit=100[&cursor=]` answers
 *    `{data, next_cursor}`;
 *  · `GET …/activity/topics/<topic>/items` answers `{topic, data, next_cursor}`
 *    (the items' paging parameter is unmeasured, and `…/topics/<topic>` alone is
 *    404, so it is never asked);
 *  · `GET /backend-api/tbo/<dot>/automations` answers `{items, cursor}` (paging
 *    parameter unmeasured);
 *  · `GET /backend-api/messaging/rooms/<room>/files/<file>` answers JSON with a
 *    signed `download_url`. The page side reads it and downloads the bytes; the
 *    link is never handed to the worker (lib/backfill/tab-port.ts).
 *
 * Each fetched version is one delivery, `chat-stasher/dot-asset@1`, into the
 * room's session. A later version never replaces a stored one, and something
 * missing from a later list is not deleted.
 *
 * This runs only in a wake where messages and transcripts had nothing due, spends
 * at most DOT_ASSETS_PER_RUN requests and ends at the first one that fails.
 */
import {
  DOT_CURSOR_MAX, DOT_STATE_PREFIX, dotFileUrl, dotTasksUrl, dotTopicItemsUrl, dotTopicsUrl,
  failure, hashOf, isDotId, isObject, parse, text,
  type DotActivity, type DotAssetKind, type DotAssets, type DotFailure, type DotFile, type DotFileBytes,
  type DotRoomState, type DotState, type DotSyncEnv, type DotTopic, type Json,
} from './dot';

export const DOT_ASSETS_PER_RUN = 2;
/** A file costs two requests: its metadata and its bytes. */
const FILE_COST = 2;
export const DOT_FILE_MAX_BYTES = 8 * 1024 * 1024;

const HOUR = 60 * 60_000;
const DAY = 24 * HOUR;
export const DOT_TOPIC_LIST_INTERVAL_MS = 12 * HOUR;
export const DOT_TASK_LIST_INTERVAL_MS = DAY;
/** A topic's items are read at most this often. */
export const DOT_TOPIC_INTERVAL_MS = DAY;
/** A topic whose items are not there is left this long. */
export const DOT_TOPIC_GONE_MS = 7 * DAY;
/** Daily tries before a file is recorded as not available. */
export const DOT_FILE_GONE_TRIES = 3;
const MAX_LIST_PAGES = 20;

/** `stop` = this run asks nothing more. */
type Outcome = 'on' | 'stop';

interface Run {
  env: DotSyncEnv;
  state: DotState;
  assets: DotAssets;
  left: number;
  save(): Promise<void>;
}

const backOffMs = (failed: DotFailure): number => Math.min(HOUR * 2 ** (failed.count - 1), DAY);

function paused(run: Run, kind: DotAssetKind): boolean {
  const blocked = run.assets.blocked?.[kind];
  return !!blocked && run.env.now() < blocked.retryAt;
}

/** A 403 pauses the one kind that met it. */
function block(run: Run, kind: DotAssetKind): void {
  const now = run.env.now();
  const next = failure(run.assets.blocked?.[kind], `HTTP 403 on a Dot ${kind}`, now);
  (run.assets.blocked ??= {})[kind] = { ...next, retryAt: now + backOffMs(next) };
}

function unblock(run: Run, kind: DotAssetKind): void {
  delete run.assets.blocked?.[kind];
}

export async function runDotAssets(env: DotSyncEnv, state: DotState): Promise<void> {
  // Each listed Dot, with the room its records go to.
  const dots = new Map<string, string>();
  for (const [roomId, room] of Object.entries(state.rooms)) {
    if (!room.unlisted && isDotId(room.dotId) && !dots.has(room.dotId)) dots.set(room.dotId, roomId);
  }
  if (dots.size === 0) return;
  const run: Run = {
    env,
    state,
    assets: state.assets ??= { dots: {} },
    left: DOT_ASSETS_PER_RUN,
    save: () => env.store.save(`${DOT_STATE_PREFIX}${env.scope}`, state),
  };
  const activity = (dotId: string): DotActivity => run.assets.dots[dotId] ??= { topics: {}, tasks: {} };
  for (const [dotId] of dots) {
    if (await listTopics(run, dotId, activity(dotId)) === 'stop') return;
  }
  for (const [dotId, roomId] of dots) {
    if (await readTasks(run, dotId, roomId, activity(dotId)) === 'stop') return;
  }
  if (await readFiles(run) === 'stop') return;
  await readTopics(run, dots);
}

async function listTopics(run: Run, dotId: string, dot: DotActivity): Promise<Outcome> {
  const { env } = run;
  while (run.left > 0) {
    const now = env.now();
    const due = dot.topicsCursor !== undefined || dot.topicsAt === undefined
      || now - dot.topicsAt >= DOT_TOPIC_LIST_INTERVAL_MS;
    if (!due || paused(run, 'topic') || now < (dot.topicsNext ?? 0)) return 'on';
    const cursor = dot.topicsCursor ?? null;
    run.left -= 1;
    const reply = await env.get(dotTopicsUrl(env.origin, dotId, cursor), 'dot-list', false);
    if (reply.kind === 'end') return 'stop';
    const fail = async (why: string): Promise<Outcome> => {
      dot.topicsFailed = failure(dot.topicsFailed, why, env.now());
      dot.topicsNext = env.now() + backOffMs(dot.topicsFailed);
      delete dot.topicsCursor;
      delete dot.topicsPages;
      await run.save();
      return 'stop';
    };
    if (reply.kind === 'failed') {
      if (reply.status !== 403) return fail(reply.why);
      block(run, 'topic');
      await run.save();
      return 'stop';
    }
    const body = parse(reply.text);
    const rows = body?.data;
    const next = body?.next_cursor;
    if (!Array.isArray(rows) || !rows.every((row): row is Json => isObject(row) && !!text(row.id))
      || !(next === null || next === undefined || (typeof next === 'string' && next.length <= DOT_CURSOR_MAX))) {
      await env.bad();
      return fail('the topic list has an unknown shape');
    }
    const pages = (dot.topicsPages ?? 0) + 1;
    if (next && (next === cursor || pages >= MAX_LIST_PAGES)) return fail('the topic list did not end');
    for (const row of rows) {
      const id = row.id as string;
      if (!isDotId(id)) continue;
      const marker = JSON.stringify([row.last_activity_at, row.last_meaningful_update_time, row.status]);
      (dot.topics[id] ??= { marker }).marker = marker;
    }
    unblock(run, 'topic');
    delete dot.topicsFailed;
    delete dot.topicsNext;
    if (next) {
      dot.topicsCursor = next;
      dot.topicsPages = pages;
    } else {
      delete dot.topicsCursor;
      delete dot.topicsPages;
      dot.topicsAt = env.now();
    }
    await run.save();
  }
  return 'stop';
}

/**
 * The stored form of what the site sent: no URL field at any depth, no account
 * id, and attachments reduced to their names and kinds.
 */
function stored(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(stored);
  if (!isObject(value)) return value;
  return Object.fromEntries(Object.entries(value)
    .filter(([key]) => !/url$|^asset_pointer$|(account|user)_(user_)?id$/i.test(key))
    .map(([key, held]) => [key, key === 'attachments' && Array.isArray(held) ? held.map(namedOnly) : stored(held)]));
}

function namedOnly(raw: unknown): Json {
  const item = isObject(raw) ? raw : {};
  const file = isObject(item.file) ? item.file : {};
  const name = text(file.name) ?? text(item.name);
  return {
    kind: (text(item.type) ?? text(item.kind) ?? 'unknown').replace(/[^a-z0-9_-]/gi, '').slice(0, 32),
    ...(name ? { name } : {}),
  };
}

/** Key order is not the site's promise, so it is not part of a version. */
function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, held) => (isObject(held)
    ? Object.fromEntries(Object.keys(held).sort().map((key) => [key, held[key]])) : held));
}

const without = (value: Json, keys: readonly string[]): Json =>
  Object.fromEntries(Object.entries(value).filter(([key]) => !keys.includes(key)));

async function deliver(
  run: Run, dotId: string, roomId: string, url: string, record: Json,
): ReturnType<DotSyncEnv['deliver']> {
  const { env } = run;
  const { kind, asset_id, revision, ...fields } = record;
  return env.deliver({
    url,
    method: 'GET',
    status: 200,
    // Deterministic, like a message page: a lost save delivers the same bytes again.
    text: JSON.stringify({
      schema: 'chat-stasher/dot-asset@1', kind, asset_id, dot_id_ref: await hashOf(dotId), revision, ...fields,
    }),
    pageUrl: `${env.origin}/dots/${encodeURIComponent(dotId)}`,
    capturedAt: env.now(),
    sessionId: `dot-${roomId}`,
    provenance: { workspace: env.workspace, project: 'unknown', archived: false },
  });
}

async function readTasks(run: Run, dotId: string, roomId: string, dot: DotActivity): Promise<Outcome> {
  const { env } = run;
  if (run.left <= 0) return 'stop';
  const now = env.now();
  if (paused(run, 'task') || now < (dot.tasksNext ?? 0)
    || (dot.tasksAt !== undefined && now - dot.tasksAt < DOT_TASK_LIST_INTERVAL_MS)) return 'on';
  const url = dotTasksUrl(env.origin, dotId);
  run.left -= 1;
  const reply = await env.get(url, `dot-${roomId}`, false);
  if (reply.kind === 'end') return 'stop';
  const fail = async (why: string): Promise<Outcome> => {
    dot.tasksFailed = failure(dot.tasksFailed, why, env.now());
    dot.tasksNext = env.now() + backOffMs(dot.tasksFailed);
    await run.save();
    return 'stop';
  };
  if (reply.kind === 'failed') {
    if (reply.status !== 403) return fail(reply.why);
    block(run, 'task');
    await run.save();
    return 'stop';
  }
  const body = parse(reply.text);
  const items = body?.items;
  if (!Array.isArray(items) || !items.every((item): item is Json => isObject(item) && !!text(item.id))) {
    await env.bad();
    return fail('the scheduled task list has an unknown shape');
  }
  for (const item of items) {
    const id = item.id as string;
    const task = stored(item) as Json;
    const dotMeta = isObject(task.dot_metadata) ? without(task.dot_metadata, ['latest_update']) : task.dot_metadata;
    const hash = await hashOf(canonical({
      ...without(task, ['next_run_times', 'last_run_time', 'updated_at']),
      ...(dotMeta === undefined ? {} : { dot_metadata: dotMeta }),
    }));
    const before = dot.tasks[id];
    if (before?.hash === hash) continue;
    const revision = (before?.revision ?? 0) + 1;
    const saved = await deliver(run, dotId, roomId, url, { kind: 'task', asset_id: id, revision, task });
    if (saved === 'unreachable') return 'stop';
    if (saved === 'refused') return fail('a scheduled task was refused by the archive');
    dot.tasks[id] = { hash, revision };
    await run.save();
  }
  unblock(run, 'task');
  delete dot.tasksFailed;
  delete dot.tasksNext;
  if (body!.cursor === null || body!.cursor === undefined) delete dot.tasksMore;
  else dot.tasksMore = true;
  dot.tasksAt = env.now();
  await run.save();
  return 'on';
}

async function readTopics(run: Run, dots: ReadonlyMap<string, string>): Promise<void> {
  const { env } = run;
  const now = env.now();
  const due = [...dots].flatMap(([dotId, roomId]) => Object.entries(run.assets.dots[dotId]?.topics ?? {})
    .filter(([, topic]) => topic.got !== topic.marker && now >= (topic.next ?? 0)
      && (topic.at === undefined || now - topic.at >= DOT_TOPIC_INTERVAL_MS))
    .map(([topicId, topic]) => ({ dotId, roomId, topicId, topic })))
    .sort((a, b) => Number(a.topic.revision !== undefined) - Number(b.topic.revision !== undefined));
  for (const { dotId, roomId, topicId, topic } of due) {
    if (run.left <= 0 || paused(run, 'topic')) return;
    if (await readTopic(run, dotId, roomId, topicId, topic) === 'stop') return;
  }
}

async function readTopic(
  run: Run, dotId: string, roomId: string, topicId: string, held: DotTopic,
): Promise<Outcome> {
  const { env } = run;
  const url = dotTopicItemsUrl(env.origin, dotId, topicId);
  run.left -= 1;
  const reply = await env.get(url, `dot-${roomId}`, false);
  if (reply.kind === 'end') return 'stop';
  const fail = async (why: string): Promise<Outcome> => {
    held.failed = failure(held.failed, why, env.now());
    held.next = env.now() + backOffMs(held.failed);
    await run.save();
    return 'stop';
  };
  if (reply.kind === 'failed') {
    if (reply.status === 404) {
      delete held.failed;
      held.next = env.now() + DOT_TOPIC_GONE_MS;
    } else if (reply.status === 403) {
      block(run, 'topic');
    } else {
      return fail(reply.why);
    }
    await run.save();
    return 'stop';
  }
  const body = parse(reply.text);
  const rows = body?.data;
  if (!isObject(body?.topic) || !Array.isArray(rows) || !rows.every(isObject)) {
    await env.bad();
    return fail('a topic has an unknown shape');
  }
  const topic = without(stored(body.topic) as Json, ['is_shimmering']);
  const items = rows.map((row) => stored(row) as Json);
  const complete = body.next_cursor === null || body.next_cursor === undefined;
  const hash = await hashOf(canonical({
    topic: without(topic, ['last_activity_at', 'last_meaningful_update_time']),
    items: items.map((item) => without(item, ['updated_at'])),
    complete,
  }));
  if (held.hash !== hash) {
    const revision = (held.revision ?? 0) + 1;
    const saved = await deliver(run, dotId, roomId, url,
      { kind: 'topic', asset_id: topicId, revision, topic, items, items_complete: complete });
    if (saved === 'unreachable') return 'stop';
    if (saved === 'refused') return fail('a topic was refused by the archive');
    held.hash = hash;
    held.revision = revision;
  }
  held.got = held.marker;
  held.at = env.now();
  delete held.failed;
  delete held.next;
  if (complete) delete held.more;
  else held.more = true;
  unblock(run, 'topic');
  await run.save();
  return 'on';
}

async function readFiles(run: Run): Promise<Outcome> {
  const { env } = run;
  if (!env.file) return 'on';
  for (const [roomId, room] of Object.entries(run.state.rooms)) {
    for (const [fileId, file] of Object.entries(room.files ?? {})) {
      if (file.phase !== undefined || env.now() < (file.next ?? 0)) continue;
      // Left for the next run rather than split over two.
      if (run.left < FILE_COST || paused(run, 'file')) return 'on';
      if (!isDotId(fileId)) continue;
      run.left -= FILE_COST;
      if (await readFile(run, roomId, room, fileId, file) === 'stop') return 'stop';
    }
  }
  return 'on';
}

/** The bytes as the page side encoded them, or null when they are not what it said. */
function decode(file: Extract<DotFileBytes, { kind: 'stored' }>): Uint8Array<ArrayBuffer> | null {
  try {
    const binary = atob(file.data);
    if (binary.length !== file.bytes || binary.length > DOT_FILE_MAX_BYTES) return null;
    return Uint8Array.from(binary, (char) => char.charCodeAt(0));
  } catch {
    return null;
  }
}

const hex = (digest: ArrayBuffer): string =>
  Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, '0')).join('');

async function readFile(
  run: Run, roomId: string, room: DotRoomState, fileId: string, file: DotFile,
): Promise<Outcome> {
  const { env } = run;
  const url = dotFileUrl(env.origin, roomId, fileId);
  const reply = await env.file!(url);
  if (reply.kind === 'end') return 'stop';
  const fail = async (why: string): Promise<Outcome> => {
    file.failed = failure(file.failed, why, env.now());
    file.next = env.now() + backOffMs(file.failed);
    await run.save();
    return 'stop';
  };
  const record = async (status: NonNullable<DotFile['phase']>, fields: Json): Promise<Outcome> => {
    const name = text(fields.name) ?? file.name;
    const media = text(fields.media_type) ?? file.media_type;
    const saved = await deliver(run, room.dotId, roomId, url, {
      kind: 'file', asset_id: fileId, revision: 1,
      ...without(fields, ['name', 'media_type']),
      ...(name ? { name } : {}),
      ...(media ? { media_type: media } : {}),
      status,
      message_ids: file.messages,
    });
    if (saved === 'unreachable') return 'stop';
    if (saved === 'refused') return fail('a room file was refused by the archive');
    file.phase = status;
    delete file.failed;
    delete file.next;
    delete file.gone;
    unblock(run, 'file');
    await run.save();
    return 'on';
  };
  const notThere = async (): Promise<Outcome> => {
    file.gone = (file.gone ?? 0) + 1;
    file.next = env.now() + DAY;
    // The record itself may not be delivered: then it is asked again tomorrow.
    if (file.gone >= DOT_FILE_GONE_TRIES) await record('not_available', {});
    else await run.save();
    return 'stop';
  };

  if (reply.kind === 'failed') {
    if (reply.status === 404) return notThere();
    if (reply.status !== 403) return fail(reply.why);
    block(run, 'file');
    await run.save();
    return 'stop';
  }
  const got = reply.file;
  if (got.kind === 'failed') {
    if (got.status === 404) return notThere();
    return fail(got.status === undefined ? 'a room file download did not complete'
      : `HTTP ${got.status} on a room file download`);
  }
  if (got.kind === 'unreadable') {
    await env.bad();
    return fail('a room file answer has an unknown shape');
  }
  const names = { name: got.name, media_type: got.media_type };
  if (got.kind === 'too_large') {
    return record('too_large', { ...names, ...(got.bytes === null ? {} : { bytes: got.bytes }) });
  }
  const bytes = decode(got);
  if (bytes === null) return fail('a room file arrived damaged');
  return record('stored', {
    ...names,
    bytes: bytes.length,
    sha256: hex(await crypto.subtle.digest('SHA-256', bytes)),
    encoding: 'base64',
    data: got.data,
  });
}
