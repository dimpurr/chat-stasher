/**
 * Transcripts of a Dot's voice calls. Measured 2026-12-24:
 * `GET /backend-api/tbo/<dot>/voice/calls/<call>/transcript` answers
 * `{messages, transcript_status}` with `partial | collecting | ready |
 * unavailable`, everything in one response. Entries carry no time of their own,
 * so their order is all there is. The status on the call card says `partial`
 * whatever the route says, and decides nothing here.
 *
 * Each fetched version is one delivery, `chat-stasher/dot-call@1`, into the
 * room's session. A later version never replaces a stored one.
 */
import {
  DOT_STATE_PREFIX, dotTranscriptUrl, failure, hashOf, identifyDot, isDotId, isObject, parse, text,
  type DotCall, type DotRoomState, type DotState, type DotSyncEnv, type Json,
} from './dot';

/** Transcript requests one run may spend. */
export const DOT_CALLS_PER_RUN = 3;

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
/** Waits after an answer that means "not yet". After the last one the call is `unfinished`. */
const PENDING_DELAYS = [10 * MINUTE, HOUR, 6 * HOUR, ...Array<number>(14).fill(DAY)];
/** Waits after "unavailable" or 404. After the last one the call is `unavailable`. */
const GONE_DELAYS = [DAY, DAY, DAY, 7 * DAY, 7 * DAY, 7 * DAY, 7 * DAY];
/** A `ready` transcript is read once more after this; if that read gets no answer yet, a few times. */
const CHECK_AFTER = DAY;
const CHECK_RETRIES = [10 * MINUTE, HOUR, 6 * HOUR];

/** `entries: null` = the site is still saving it: there is no version to store. */
interface Answer { status: string; entries: Json[] | null }

interface Due { roomId: string; room: DotRoomState; callId: string; call: DotCall }

/** Calls owed a request now: never asked first, the later check of a stored one last, newest first within each group. */
function due(state: DotState, now: number): Due[] {
  return Object.entries(state.rooms)
    .flatMap(([roomId, room]) => Object.entries(room.calls ?? {})
      .map(([callId, call]) => ({ roomId, room, callId, call })))
    .filter(({ call }) => call.ended_at !== undefined && (call.phase === undefined || call.phase === 'ready')
      && (call.next === undefined || now >= call.next))
    .sort((a, b) => Number(a.call.phase === 'ready') - Number(b.call.phase === 'ready')
      || Number(a.call.next !== undefined) - Number(b.call.next !== undefined)
      || (Date.parse(b.call.ended_at!) || 0) - (Date.parse(a.call.ended_at!) || 0));
}

function backOff(call: DotCall, why: string, now: number): void {
  call.failed = failure(call.failed, why, now);
  call.next = now + Math.min(HOUR * 2 ** (call.failed.count - 1), DAY);
}

export async function runDotCalls(env: DotSyncEnv, state: DotState): Promise<void> {
  if (state.callsBlocked && env.now() < state.callsBlocked.retryAt) return;
  const save = (): Promise<void> => env.store.save(`${DOT_STATE_PREFIX}${env.scope}`, state);
  let budget = DOT_CALLS_PER_RUN;
  for (const { roomId, room, callId, call } of due(state, env.now())) {
    if (budget <= 0) return;
    // Without the member list the speakers cannot be named; the walk reads it again.
    if (!room.members) continue;
    if (!isDotId(callId) || !isDotId(room.dotId)) {
      backOff(call, 'a call id is not usable in a request', env.now());
      await save();
      continue;
    }
    budget -= 1;
    const url = dotTranscriptUrl(env.origin, room.dotId, callId);
    // The later check of a stored transcript waits its turn like history does.
    const reply = await env.get(url, `dot-${roomId}`, call.phase !== 'ready');
    if (reply.kind === 'end') return;
    let answer: Answer | null = null;
    if (reply.kind === 'failed') {
      if (reply.status === 403) {
        const previous = state.callsBlocked;
        const blocked = failure(previous, 'HTTP 403 on a call transcript', env.now());
        state.callsBlocked = { ...blocked, retryAt: env.now() + Math.min(HOUR * 2 ** (blocked.count - 1), DAY) };
        await save();
        return;
      }
      if (reply.status === 404) answer = { status: 'not_found', entries: [] };
      else if (reply.status === 409 || reply.status === 503) answer = { status: 'saving', entries: null };
    } else {
      answer = await readTranscript(room, reply.text);
    }
    if (answer === null) {
      if (reply.kind === 'ok') await env.bad();
      backOff(call, reply.kind === 'failed' ? reply.why : 'a call transcript has an unknown shape', env.now());
      await save();
      continue;
    }
    delete state.callsBlocked;
    if (answer.entries !== null) {
      // `role` is left out of the hash, as for messages.
      const hash = await hashOf(JSON.stringify([answer.status, answer.entries.map(({ role: _role, ...rest }) => rest)]));
      if (hash !== call.hash) {
        const saved = await deliver(env, roomId, room, callId, call, url, answer.status, answer.entries);
        if (saved === 'unreachable') return;
        if (saved === 'refused') {
          backOff(call, 'a call transcript was refused by the archive', env.now());
          await save();
          continue;
        }
        call.hash = hash;
        call.revision = (call.revision ?? 0) + 1;
      }
    }
    delete call.failed;
    schedule(call, answer, env.now());
    await save();
  }
}

/** When this call is asked about again, or how it ended. */
function schedule(call: DotCall, answer: Answer, now: number): void {
  const wait = (delay: number | undefined, end: NonNullable<DotCall['phase']>): void => {
    if (delay === undefined) {
      call.phase = end;
      delete call.next;
    } else {
      call.next = now + delay;
    }
  };
  if (call.phase === 'ready') {
    // The one later check: any version answers it.
    if (answer.entries !== null) return wait(undefined, 'done');
    call.checks = (call.checks ?? 0) + 1;
    return wait(CHECK_RETRIES[call.checks - 1], 'done');
  }
  if (answer.status === 'ready') {
    call.stored = true;
    call.phase = 'ready';
    call.next = now + CHECK_AFTER;
    return;
  }
  if (answer.status === 'unavailable' || answer.status === 'not_found') {
    call.gone = (call.gone ?? 0) + 1;
    return wait(GONE_DELAYS[call.gone - 1], 'unavailable');
  }
  call.pending = (call.pending ?? 0) + 1;
  wait(PENDING_DELAYS[call.pending - 1], 'unfinished');
}

/** `null` = not the measured shape. */
async function readTranscript(room: DotRoomState, body: string): Promise<Answer | null> {
  const parsed = parse(body);
  const status = text(parsed?.transcript_status)?.slice(0, 32);
  const messages = parsed?.messages;
  if (!status || !Array.isArray(messages) || !messages.every((m): m is Json => isObject(m) && !!text(m.id))) return null;
  const members = room.members ?? [];
  const dot = identifyDot(members, room.owner);
  const entries = await Promise.all(messages.map(async (message, index) => {
    const content = isObject(message.content) ? message.content : {};
    const attachments = Array.isArray(content.attachments) ? content.attachments : [];
    const ref = await hashOf(String(message.account_user_id ?? ''));
    return {
      id: message.id,
      index,
      role: dot.ref === undefined || !members.some((m) => m.ref === ref) ? 'unknown'
        : ref === dot.ref ? 'assistant' : 'user',
      sender_ref: ref,
      text: typeof content.text === 'string' ? content.text : null,
      attachments: attachments.map((item) => ({
        kind: (isObject(item) ? text(item.type) ?? 'unknown' : 'unknown').replace(/[^a-z0-9_-]/gi, '').slice(0, 32),
      })),
      deleted_at: message.deleted_at ?? null,
    };
  }));
  return { status, entries };
}

function deliver(
  env: DotSyncEnv, roomId: string, room: DotRoomState, callId: string, call: DotCall,
  url: string, status: string, entries: Json[],
): ReturnType<DotSyncEnv['deliver']> {
  const started = Date.parse(call.ended_at!) - (call.duration_ms ?? Number.NaN);
  const startedAt = Number.isFinite(started) ? new Date(started).toISOString() : null;
  // Deterministic, like a message page: a lost save delivers the same bytes again.
  const body = JSON.stringify({
    schema: 'chat-stasher/dot-call@1',
    call_id: callId,
    card_message_id: call.card,
    started_at: startedAt,
    started_at_computed: startedAt !== null,
    ended_at: call.ended_at,
    duration_ms: call.duration_ms ?? null,
    outcome: call.outcome ?? null,
    transcript_status: status,
    ...(call.card_status ? { card_transcript_status: call.card_status } : {}),
    revision: (call.revision ?? 0) + 1,
    entries,
  });
  return env.deliver({
    url,
    method: 'GET',
    status: 200,
    text: body,
    pageUrl: `${env.origin}/dots/${encodeURIComponent(room.dotId)}`,
    capturedAt: env.now(),
    sessionId: `dot-${roomId}`,
    provenance: { workspace: env.workspace, project: 'unknown', archived: false },
  });
}
