/**
 * Shared contracts between the three must be one file with no imports,
 * because the MAIN-world script is bundled without extension APIs.
 */

/** Message names used by the page-world hook and the isolated bridge. */
export const CAPTURE_MESSAGE = '__chat_stasher_capture__';
/** Metadata-only page signal: the request workspace header observed by this page. */
export const CHATGPT_WORKSPACE_OBSERVED_MESSAGE = '__chat_stasher_chatgpt_workspace_observed__';
export const MAIN_READY_MESSAGE = '__chat_stasher_main_ready__';
export const MAIN_PROBE_MESSAGE = '__chat_stasher_main_probe__';
/**
 * 🔴 W43 · **The page world saying "I could not install the capture hook", or
 *    "the wrapper I installed is no longer in effect".**
 *
 * Why this is a name and not a `console.warn`: until W43 the only report of a
 * missing hook was a line in the page's console, which no user reads and no part
 * of the extension can show. A page where the hook never ran therefore produced
 * an empty stage, and an empty stage is what a user who opened no conversations
 * produces as well (CLAUDE.md invariant 1 — an unknown must never be recorded as
 * empty). This message is the hook's own observation travelling to the side of
 * the extension that can write it down; `lib/hook-status.ts` holds the closed set
 * of reasons, and the bridge relays them to background under `'hook-report'`.
 *
 * 🔴 Deliberately a distinct name from MAIN_READY_MESSAGE, which is the *positive*
 *    answer to a probe. A page can answer a probe and still be unable to capture
 *    on one transport (the partial-install case), so "ready" and "fully working"
 *    are two facts and must not share a channel.
 */
export const HOOK_REPORT_MESSAGE = '__chat_stasher_hook_report__';

/**
 * 🔴 W29 · **Gemini's bootstrap tokens, pulled from the page world when a request
 * needs them.**
 *
 * Why a pull message instead of reading them ourselves: the tokens live in the
 * page's `WIZ_global_data`, and a content script runs in its own JS context where
 * a page global is not visible at all. The MAIN-world hook is the only code we
 * run that can see it, so it is the code that answers this.
 *
 * 🔴 What crosses, and what that costs, stated plainly: the reply carries the
 *    same values that sit in `window.WIZ_global_data`, and **every script on that
 *    page can already read them directly**. So this channel discloses nothing to
 *    the page that the page does not already hold — that is the whole argument for
 *    it existing, and it is why it is a channel and not a hole.
 * 🔴 Neither message is a capture: nothing from them is stored, logged, or sent to
 *    the native host, the request is answered only on the origin whose own row
 *    needs it, and the values are attached to one request each
 *    (lib/platform-auth.ts, `createGeminiAuthorizedFetch`).
 */
export const GEMINI_TOKENS_REQUEST_MESSAGE = '__chat_stasher_gemini_tokens_request__';
export const GEMINI_TOKENS_REPLY_MESSAGE = '__chat_stasher_gemini_tokens_reply__';

/**
 * The page's bootstrap blob and the three values read out of it.
 *
 * 🔴 Names, not values: nothing from those slots is ever written into source,
 *    storage, a log or a message to the native host.
 */
export const GEMINI_WIZ_GLOBAL_DATA_KEY = 'WIZ_global_data';
export const GEMINI_AT_KEY = 'SNlM0e';
export const GEMINI_BL_KEY = 'cfb2h';
export const GEMINI_SESSION_ID_KEY = 'FdrFJe';

/** The one origin whose page the token pull above is answered on. Same closed set as the platform row. */
export const GEMINI_ORIGIN = 'https://gemini.google.com';

/**
 * The three values, named exactly as the page's own blob names them so that
 * "where did this come from" is answerable without a second lookup.
 *
 * Every one of them may be null: absent, or present with a type this code will
 * not use. `null` is not "empty" — it means the request goes out without that
 * value and the platform's own answer is what the caller sees.
 */
export interface GeminiBootstrapTokens {
  /** `WIZ_global_data.SNlM0e` — the XSRF token the request's `at` field carries. */
  at: string | null;
  /** `WIZ_global_data.cfb2h` — the backend release label the `bl` query parameter carries. */
  bl: string | null;
  /** `WIZ_global_data.FdrFJe` — the front-end session id the `f.sid` query parameter carries. */
  fSid: string | null;
}

/** The reply as the ISOLATED side reads it: a recognisable shape, or nothing usable. */
export function isGeminiTokensReply(value: unknown): value is { type: string } & GeminiBootstrapTokens {
  if (!isRecord(value)) return false;
  if (value.type !== GEMINI_TOKENS_REPLY_MESSAGE) return false;
  for (const key of ['at', 'bl', 'fSid']) {
    const field = value[key];
    if (field !== null && typeof field !== 'string') return false;
  }
  return true;
}

/** Shared page-world marker: both injection paths consult the same state. */
export const PAGE_HOOK_VERSION = 'v1';
export const PAGE_HOOK_STATE_KEY = '__chat_stasher_fetch_hook_state__';
export const PAGE_HOOK_FETCH_MARKER = '__chat_stasher_fetch_hook_marker__';

/**
 * 🔴 W43 · **The reasons a page can report its own capture hook as not working.**
 *
 * Declared in this module — the one thing the MAIN-world script can share with
 * the extension side — because all three worlds need the same vocabulary: the
 * hook (page world) is the only party that can see a patch refused or replaced,
 * the bridge (isolated) is the only party that can see a probe go unanswered, and
 * background is the only party that can write the observation down. The type, the
 * merge and the storage record live in `lib/hook-status.ts`; the wording lives in
 * `lib/ui-strings.ts`.
 *
 * 🔴 Every member states an **observation**, never a cause, and the three are
 *    three different facts that must not be merged: "nothing of ours ran",
 *    "ours ran and could not take effect", and "ours ran, took effect, and is
 *    gone" are different things to tell a reader, and only the last one means
 *    captures already exist for this page.
 */
export const HOOK_REASON_DID_NOT_RUN = 'hook-did-not-run';
export const HOOK_REASON_DID_NOT_TAKE = 'hook-did-not-take';
export const HOOK_REASON_WAS_REPLACED = 'hook-was-replaced';

export const HOOK_OBSERVATIONS = [
  HOOK_REASON_DID_NOT_RUN,
  HOOK_REASON_DID_NOT_TAKE,
  HOOK_REASON_WAS_REPLACED,
] as const;

export type HookObservation = (typeof HOOK_OBSERVATIONS)[number];

export function isHookObservation(value: unknown): value is HookObservation {
  return typeof value === 'string' && (HOOK_OBSERVATIONS as readonly string[]).includes(value);
}

/**
 * 🔴 W43 · The page world's hook report, validated where it arrives.
 *
 * A page can post anything on its own window, so the reason is checked against
 * the closed set here instead of being trusted and forwarded: the bridge writes
 * what this guard accepts into a record a person reads.
 */
export function isHookReportMessage(
  value: unknown,
): value is { type: string; reason: HookObservation } {
  return isRecord(value) && value.type === HOOK_REPORT_MESSAGE && isHookObservation(value.reason);
}

/**
 * 🔴 W43 · **Bridge → background: what this page just learned about its own hook.**
 *
 * The one message by which a page's hook state reaches the place that can write
 * it down. It carries an origin and a reason code and nothing else — no URL path,
 * no conversation id, no body, no token — because what it produces is a record a
 * person reads (`lib/hook-status.ts`) and because a capture that was lost must
 * not be made worse by a report about it.
 *
 * 🔴 **`reason: null` is not an absence, it is the positive fact.** A top frame
 *    whose probe was answered echoed a token this side invented, which is the
 *    proof that the hook is installed and in effect *there*; that top frame is how
 *    an older record for the same origin gets cleared. A nullable field would be a
 *    poor way to say that if the two cases were "something" and "nothing" — they
 *    are two observations, and the guard below accepts exactly those two.
 *
 * 🔴 One record per origin, last word wins — but only among the observations
 *    that are allowed to speak for the origin. A frame's observation is a
 *    statement about that frame; only the top frame speaks for the origin
 *    (`entrypoints/dw-bridge.content.ts`), so the record holds the newest top-frame
 *    word and a healthy child frame cannot withdraw a failure the main document
 *    wrote down. The record keeps the time so a reader can see how current it is.
 */
export const HOOK_STATUS_MESSAGE = 'cs-hook-status';

export interface HookStatusMessage {
  type: string;
  /** The origin of the page that observed it. Checked against the platform table on arrival. */
  origin: string;
  /** The observation, or `null` for "the hook verified on this page". */
  reason: HookObservation | null;
  observedAt: number;
}

export function isHookStatusMessage(value: unknown): value is HookStatusMessage {
  if (!isRecord(value)) return false;
  if (value.type !== HOOK_STATUS_MESSAGE) return false;
  if (typeof value.origin !== 'string' || value.origin.length === 0) return false;
  if (typeof value.observedAt !== 'number' || !Number.isFinite(value.observedAt)) return false;
  return value.reason === null || isHookObservation(value.reason);
}

/** Capability wait: short enough to precede normal app traffic, no browser sniffing. */
export const MAIN_FALLBACK_TIMEOUT_MS = 100;

/**
 * 🔴 W43c · **How long the installed hook may go without asking whether it is
 * still the page's own transport.**
 *
 * The install-time read-back and the probe answer are two observations, and both
 * happen within the first moments of a document's life. Everything after them
 * was unobserved until this: a page that takes `window.fetch` or
 * `XMLHttpRequest.prototype` back *after* the handshake was never asked again,
 * so the hook's last word stayed "whole" while the page's capture path was gone
 * — measured on 2026-09-19 (build 0.1.0.11) as `fetchNative=false`,
 * `xhrNative=true` and **no** `cs_hook_v1:*` record anywhere.
 *
 * So the question is asked again, on a plain page timer (and when the document
 * becomes visible, or comes back from the back/forward cache, which are the
 * moments a reader is actually looking at the tab). The value is a compromise
 * between two costs:
 *
 *  · **What a shorter value costs** — the check itself is two property reads and
 *    two identity comparisons, but a *deviation* makes it post a report, and a
 *    report becomes a `runtime.sendMessage` and a `storage.local` write. A
 *    healthy page never reports, so the volume is bounded by the broken pages,
 *    which are the rare case this exists for. A hidden tab's timers are
 *    throttled by the browser — this repository has not measured that cadence,
 *    so do not read a number into it — which makes a backgrounded page cost less
 *    than the interval below, not more.
 *  · **What a longer value costs** — the window in which a half-installed page
 *    is still silent, which is the whole defect.
 *
 * The bridge uses the same value as its floor for relaying a *repeated* report
 * from one page (`entrypoints/dw-bridge.content.ts`), so the honest cadence and
 * the bound on a page that spams the report itself cannot drift apart.
 */
export const HOOK_SELF_CHECK_INTERVAL_MS = 5_000;

/** Open string: adding a platform must not require a type/logic edit. */
export type PlatformId = string;
export type CaptureConfidence = 'from-source' | 'unverified';

/**
 * 🔴 W91 · Extension release channels and platform channels.
 *
 * Build channels:
 *  - 'stable': Store/release channel (default for `pnpm build`, release zip).
 *  - 'dev': Developer/preview channel (`pnpm dev`, `pnpm build:dev`, e2e).
 *
 * Platform channels:
 *  - 'stable': Platform is fully proven and enabled in stable builds.
 *  - 'experimental': Platform is under active development or shelved, disabled in stable builds.
 */
export type ReleaseChannel = 'stable' | 'dev';
export type PlatformChannel = 'stable' | 'experimental';

declare const __CS_RELEASE_CHANNEL__: string | undefined;

/**
 * 🔴 W91 · The extension's baked or environment release channel.
 *
 * Priority:
 * 1. Bundled constant `__CS_RELEASE_CHANNEL__` injected by Vite at build time.
 * 2. `process.env.CS_RELEASE_CHANNEL` if running under Node/Vitest/scripts.
 * 3. Defaults to 'stable' for production safety (least privilege).
 */
export function currentReleaseChannel(): ReleaseChannel {
  if (typeof __CS_RELEASE_CHANNEL__ === 'string' && __CS_RELEASE_CHANNEL__ === 'dev') {
    return 'dev';
  }
  if (typeof __CS_RELEASE_CHANNEL__ === 'string' && __CS_RELEASE_CHANNEL__ === 'stable') {
    return 'stable';
  }
  if (typeof process !== 'undefined' && process.env?.CS_RELEASE_CHANNEL === 'dev') {
    return 'dev';
  }
  return 'stable';
}

export interface ResponseShape {
  encoding: 'json' | 'text';
  /** Every listed path must be present for JSON responses. */
  requiredPaths?: readonly string[];
  /** Every listed path must resolve to an array for JSON responses. */
  requiredArrayPaths?: readonly string[];
  /** At least one listed path must be present for JSON responses. */
  requiredAnyPaths?: readonly string[];
  /** Every listed marker must be present for text responses. */
  requiredTextIncludes?: readonly string[];
}

/**
 * Where the maintainers' attention is, stated per row of the support tables.
 * Editorial: it is written by hand and never derived from capture behaviour.
 */
export type DevPriority = 'high' | 'normal' | 'low';

/**
 * 🔴 One recorded end-to-end verification of this platform.
 *
 * Record it only from dated evidence: a real conversation was captured on a
 * real machine and archived end to end on the date named here. This is a
 * different fact from `credibility` (which says where the capture ROUTES were
 * read from, never that a conversation was archived), and the two must not be
 * migrated into each other: the public tables show the date only when a human
 * ran the whole pipeline and wrote down when.
 */
export interface PlatformVerification {
  /** The ISO day (YYYY-MM-DD) of the recorded end-to-end run. */
  date: string;
  /** The build the verification ran on, when the record names one. */
  version?: string;
  /** What the recorded run established, for the reader of the tables. */
  scope: string;
}

/** Data-only description of one capturable platform. */
export interface ChatPlatform {
  id: PlatformId;
  /** Exact page/API origins. Never <all_urls>. */
  origins: readonly string[];
  pathHints: readonly string[];
  methods: readonly string[];
  status: { min: number; max: number };
  responseShape: ResponseShape;
  /** Optional JSON paths that identify a stream snapshot's turn and completion state. */
  streamTurnIdPaths?: readonly string[];
  /** A snapshot is archived only when one configured path is `true` or a done status. */
  streamCompletionPaths?: readonly string[];
  /** Regex source strings; the first capture group is the session id. */
  sessionIdPatterns: readonly string[];
  /** Source-backed is not the same as live verified. */
  credibility: CaptureConfidence;
  /**
   * 🔴 W91 · The release channel this platform belongs to.
   * 'stable' = active in both stable and dev builds.
   * 'experimental' = active only in dev builds; inert in stable builds.
   */
  channel: PlatformChannel;
  /**
   * Opt-in, per row: "this platform carries conversation data over WebSocket".
   * Absent/false (the default for every row shipped today) means the MAIN-world
   * WebSocket wrapper observes NOTHING on that origin. Turning it on is how a
   * future task onboards a WS platform; it is not something to flip casually,
   * because it is the only switch that makes us read frame payloads at all.
   */
  webSocketCapture?: boolean;
  /** Opt-in for EventSource messages whose data is a complete response body. */
  eventSourceCapture?: boolean;
  /**
   * 🔴 The editorial facts of the generated support tables (SB-1). None of the
   * fields in this group is read by the extension's own code; they live in
   * this table because `scripts/gen-support-matrix.py` derives the public
   * README and docs tables from it, and editorial data kept beside the
   * capture rows cannot drift from the row it describes. Absent means
   * "nothing recorded", which the tables render as a dash — never as a guess.
   */
  devPriority?: DevPriority;
  /** One short public-safe caveat with a pointer (issue number, commit, doc). */
  knownIssue?: string;
  /**
   * 🔴 W960 · The account-switch risk (issue #4), as a SECOND caveat, for the
   * rows whose single `knownIssue` slot above is already spent on a different
   * issue (W944 §H item 4). The slot holds one issue, and a row could say only
   * one thing: `gemini` and `grok` spent theirs on a detail-completeness
   * caveat, so the risk the W126 audit records for them — after a switch to
   * account B inside the same profile, B's list ids can land in A's run scope
   * and a same-id B body can be accepted as A (mis-attribution, not deletion)
   * — stayed invisible from this table while other rows named it.
   *
   * Discipline, so this is a scalpel and never a blanket flag:
   *  · set it only on a row that is actually UNGUARDED on account switch — no
   *    account identity this build can actually read fires for it. Today that
   *    fires for `chatgpt` (W303's workspace header lease) and `claude`
   *    (W239's organization guard + W337's person fingerprint) and nothing
   *    else: `deepseek`/`perplexity`/`gemini`/`grok` declare a lease
   *    (`ACCOUNT_LEASE_PLATFORMS`) but no verified account id arrives on
   *    their wire, so it stays inert (W944 §E).
   *  · a row whose `knownIssue` already names the account gap must NOT carry
   *    this field — one fact, one place. (`deepseek`, `perplexity` and `kimi`
   *    name the gap in their slot; `chatgpt` and `claude` name their residual
   *    of it, which is the honest state of a platform whose guard fires.)
   *  · this records the RISK; it does not claim a guard or a fingerprint. The
   *    real account field names for grok and the other body-scan platforms
   *    are unverified conjecture (`IDENTITY_KEY_CANDIDATES` below) — when one
   *    is measured and wired, remove this field from that row: absent is then
   *    the truth.
   */
  accountSwitchRisk?: string;
  /** Present only where a dated end-to-end run of a real conversation exists. */
  lastVerified?: PlatformVerification;
}

/**
 * The platform table. Adding support means adding one row of data; the hook,
 * bridge, validator, and saver all consume these generic fields.
 */
export const ALL_PLATFORMS: readonly ChatPlatform[] = [
  {
    id: 'deepseek',
    origins: ['https://chat.deepseek.com'],
    // W473 · Measured, in a live logged-in session (2026-09-13): the page
    // loads one conversation over XHR from the GET below, with the session
    // named by a chat_session_id query, and the envelope keys named here —
    // chat_session.id is a JSON string, chat_messages a collection (the
    // surviving record of that observation is
    // apps/extension/tests/unsupported-transport.test.ts:139-158 and the
    // provenance at lib/backfill/enumerate.ts).
    // ASSUMED, never measured: that the response's nested chat_session.id
    // EQUALS the chat_session_id the request named. If that is wrong,
    // every live stable-build capture is refused at the bridge
    // (isCapturedFetchShape) and capture on this platform silently
    // disappears; the missing measurement is one logged-in session that
    // compares the two values.
    // Deliberately outside this row now: the neighboring
    // chat_session/fetch_page route (an index, not a conversation) and the
    // POSTs under the old '/api/v0/chat' prefix (the generate endpoint),
    // which the broad hints used to let through.
    pathHints: ['/api/v0/chat/history_messages'],
    methods: ['GET'],
    status: { min: 200, max: 299 },
    responseShape: {
      encoding: 'json',
      // The response contract for this route: the current session identity and
      // its message collection both live inside biz_data. A missing nested
      // field is a changed/unreadable response, never an empty conversation
      // (an EMPTY chat_messages array passes: a count of zero is a
      // measurement).
      // 🔴 The id binding (query chat_session_id = nested
      //    chat_session.id) is enforced only in isCapturedFetchShape, the
      //    page→content gate. The page hook's own copy of this row still
      //    posts a body whose nested id mismatches, or whose request
      //    carried no chat_session_id, with no warning — the required paths
      //    pass there and the hook adds no binding — and the bridge then
      //    refuses it silently. That is deliberate: a page payload is
      //    untrusted, and a mismatched body gets the same silent refusal
      //    a page-supplied sessionId gets (C21).
      requiredPaths: ['data.biz_data.chat_session.id'],
      // The collection is an array, measured: `chat_messages: []` is a
      // conversation with no messages yet (a measurement), while a
      // non-array value at that path is a changed response.
      requiredArrayPaths: ['data.biz_data.chat_messages'],
    },
    sessionIdPatterns: ['[?&]chat_session_id=([^&]+)'],
    // External source evidence checked 2026-08-17 (source code, not README), from
    // THREE independent reference implementations. No project name, licence
    // identifier, commit hash or URL is recorded here on purpose: the public
    // surface of this repository does not name third-party exporters.
    //  · The first (2026-08-14) uses https://chat.deepseek.com plus
    //    /api/v0/chat/history_messages and /api/v0/chat_session/fetch_page, and
    //    requires chat_sessions/chat_messages in the decoded business data.
    //  · A second (2026-08-15) independently uses /api/v0/chat/history_messages,
    //    /chat/s/<id>, role/fragments and non-empty content for export.
    //  · A third (2026-04-05) independently identifies non-empty DeepSeek DOM
    //    message nodes.
    // The external API route/shape differences may represent different entry
    // points or versions; this task changes credibility only, not match data.
    credibility: 'from-source',
    channel: 'stable',
    // No shipped row observes WebSocket frames. Stated explicitly, not left to
    // the default, so that "did anyone turn this on?" is one grep away.
    webSocketCapture: false,
    devPriority: 'normal',
    // Two dated runs, one record. The first (2026-09-24, extension 0.1.0.18,
    // main e71eb33) archived real conversations end to end on all five
    // stable-channel platforms, but against the BROAD row this row was then
    // ('/api/v0/chat' + '/chat/session', GET or POST, requiredAnyPaths); it
    // remains true as a fact about that build and said nothing about the
    // narrowed route above, which postdates it. The record below is the second
    // run (2026-11-06, extension 0.2.0, main 757a4764), and it ran against this
    // narrowed row: the live leg fired on the narrowed GET
    // '/api/v0/chat/history_messages' for a conversation opened in the logged-in
    // tab and that conversation reached the archive, and the conversations the
    // backfill leg staged without anyone opening them read back from the archive
    // byte-identical to their staged source. Counts, digests and session ids were
    // the whole comparison — no message text, title or account identity was read
    // on the way to writing this record.
    lastVerified: {
      date: '2026-12-24',
      version: 'extension 0.2.0',
      scope: 'live capture only, build 0.2.0+bmy1o72lg: a conversation opened in a logged-in tab was sealed and read back from the archive with an equal sha256; not a finished history backfill',
    },
    knownIssue: 'an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4)',
  },
  {
    id: 'perplexity',
    origins: ['https://www.perplexity.ai'],
    // 🔴 W28 · The route this row registers is now the CONVERSATION-CONTENT one,
    // and the conversation-LIST route ('/rest/thread/list_ask_threads') is
    // deliberately outside it. That reverses C27, and the reason C27 gave no
    // longer holds: C27 registered the list route because "the body path has no
    // source" and must not be loosened into a prefix. The body path now has a
    // source (four independent reference implementations and the endpoint table
    // extracted from the site's own front-end bundle; checked 2026-08-17), so the
    // route that carries a conversation is the one worth capturing — exactly the
    // call the kimi row makes when it keeps the message route and lets the
    // conversation-INDEX route fall outside.
    // Not a prefix by accident: '/rest/thread/' also covers the named sibling
    // routes the page posts to (list, mark-viewed, set-title, delete), and those
    // are not conversation data. What separates them is the METHOD below — the
    // content route is the GET under this prefix, and the siblings are POSTs —
    // which is why `methods` is exactly ['GET'] and why the shape gate below can
    // be strict without the list request ever reaching it.
    pathHints: ['/rest/thread/'],
    // Measured route, and the only method the content route uses: the page GETs
    // /rest/thread/<entry_uuid_or_slug> with the thread's own id in the path. The
    // list (POST) is out of scope for capture; the backfill leg reaches it through
    // its own allowlist (lib/backfill/tab-port.ts), not through this row.
    methods: ['GET'],
    status: { min: 200, max: 299 },
    // 🔴 The one field the content response is keyed by in every source:
    // { entries: [{ uuid, query_str, blocks, updated_datetime, thread_title }] }.
    // Required (not "any of"): on this route a body without `entries` is the drift
    // case, so it must fail the shape gate and get warned about rather than pass
    // through as an empty-looking capture. An EMPTY array passes — `[]` is a
    // measurement, not a missing field. One source spells the same array
    // `messages` as a fallback; that name reaches one source only, so it is not
    // required here (naming both would accept a body neither source agrees on).
    responseShape: { encoding: 'json', requiredArrayPaths: ['entries'] },
    // 🔴 Where the session id comes from, and why this order.
    // The thread's identity on the wire is the SLUG: the page URL is
    // /search/<slug>, the list response carries `slug` on each record, and the
    // content route accepts slug or uuid but is fed the slug first. The live leg
    // has to name a file by the value the backfill list would give that same
    // thread, or the same conversation lands under two names — so the page URL is
    // tried first: it is the only place where the value is unambiguously the slug.
    // A prefetched request for a different thread would then be named after the
    // address bar; that is the same trade the kimi row takes, and it is preferred
    // here to the alternative failure, where the same thread is filed twice.
    // The second pattern is the content URL itself. Its path parameter is named
    // `entry_uuid_or_slug`, so a value read there may be either shape; it is the
    // fallback for a page whose URL carries no slug yet (a brand-new thread) and
    // for a capture with no page URL at all. Its lookahead is what keeps the
    // named sibling routes from being read as ids: without it the list request
    // would yield the string 'list_ask_threads' and a list response would be
    // filed as if it were a conversation. A negative list is a closed set of
    // known route names, so a NEW sibling route would have to be added here; the
    // method gate above is the primary defence and this is the second.
    sessionIdPatterns: [
      '/search/([^/?#]+)',
      '/rest/thread/(?!(?:list_ask_threads|list_recent|list_threads|mark_viewed|set_thread_title|delete_thread_by_entry_uuid)(?:[/?#]|$))([^/?#]+)',
    ],
    // R26 cross-check (2026-08-17) supplied the list route and its request shape;
    // W28 (2026-09-14) read the content route out of four independent reference
    // implementations and the site's own extracted endpoint table. Still
    // 'from-source': nobody on either change opened a logged-in perplexity.ai
    // page, so the capture path is source-backed, never live-verified. If the
    // real route or envelope differs, the shape gate above rejects it and
    // page-hook.ts warns — it never guesses.
    credibility: 'from-source',
    channel: 'experimental',
    webSocketCapture: false,
    devPriority: 'low',
    knownIssue: 'an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4)',
  },
  {
    id: 'chatgpt',
    origins: ['https://chatgpt.com', 'https://chat.openai.com'],
    pathHints: ['/backend-api/conversation/'],
    methods: ['GET'],
    status: { min: 200, max: 299 },
    responseShape: {
      encoding: 'json',
      requiredPaths: ['mapping', 'current_node'],
    },
    sessionIdPatterns: ['/backend-api/conversation/([0-9a-fA-F-]{8,})'],
    credibility: 'from-source',
    channel: 'stable',
    // No shipped row observes WebSocket frames. Stated explicitly, not left to
    // the default, so that "did anyone turn this on?" is one grep away.
    webSocketCapture: false,
    devPriority: 'high',
    lastVerified: {
      date: '2026-12-24',
      version: 'extension 0.2.0',
      scope: 'live capture only, build 0.2.0+bmy1o72lg: a conversation opened in a logged-in tab was sealed and read back from the archive with an equal sha256; not a finished history backfill',
    },
    knownIssue: 'a workspace switch is not yet pinned to the run scope: the new workspace list ids can land in the old scope (see issue #4)',
  },
  {
    id: 'gemini',
    origins: ['https://gemini.google.com'],
    pathHints: ['/_/BardChatUi/data/batchexecute'],
    methods: ['POST'],
    status: { min: 200, max: 299 },
    responseShape: {
      encoding: 'text',
      requiredTextIncludes: ['wrb.fr', 'hNvQHb'],
    },
    // 🔴 W29 · **Where a capture's identity comes from here, and why this pattern
    //    is not it.** The list endpoint returns conversation ids in the
    //    `c_`-prefixed form (measured 2026-09-14), so a backfill debt key is one,
    //    and a live capture is filed under the same value — read out of the
    //    response's own turns and carried down as the authoritative identity
    //    (lib/gemini-capture.ts). The pattern below reads the **bare** id out of
    //    the page URL (`/app/<id>`), which is the one place the prefix is absent,
    //    so it would name the same conversation differently. It is kept as the
    //    last-resort fallback every row has and is deliberately **not** what a
    //    capture is filed under: a conversation filed twice under two names is the
    //    failure the canonical form exists to prevent. If a future path ever
    //    reaches it, that is the bug to fix, not the pattern to widen.
    sessionIdPatterns: ['/app/([A-Za-z0-9_-]{8,})'],
    // The measured route, and the only method that carries it: the page POSTs a
    // URL-encoded form to this one path for **two** RPC ids (list and detail),
    // which is why the backfill plan tells its segments apart by the rpcid in the
    // query rather than by path (lib/backfill/enumerate.ts's formSegmentFor).
    // 🔴 W29 · The request also carries three values out of the page's own
    //    `WIZ_global_data` — an XSRF token in the body's `at` field and two
    //    identifiers in the query. They are read through the page-world hook at
    //    request time and attached by lib/platform-auth.ts's
    //    `createGeminiAuthorizedFetch`; no plan-built URL or body carries one, and
    //    the allowlist refuses a message that arrives with one. Without the XSRF
    //    token the server answers HTTP 400 with a structured error entry — a real
    //    refusal, which is why a 400 here is never read as "you have no
    //    conversations".
    credibility: 'from-source',
    channel: 'stable',
    // No shipped row observes WebSocket frames. Stated explicitly, not left to
    // the default, so that "did anyone turn this on?" is one grep away.
    webSocketCapture: false,
    devPriority: 'normal',
    lastVerified: {
      date: '2026-12-24',
      version: 'extension 0.2.0',
      scope: 'live capture only, build 0.2.0+bmy1o72lg: a conversation opened in a logged-in tab was sealed and read back from the archive with an equal sha256; not a finished history backfill',
    },
    knownIssue: 'a conversation needing more than 20 detail pages is refused and not archived in part (see docs-dev/privacy.md)',
    // W960 · The slot above is spent on the completeness caveat, so the
    // account-switch risk — the same issue #4 path this table shows for every
    // other unguarded row — lives in the second field. Same sentence the
    // unguarded-by-default rows carry, because it is the same failure: no
    // account id gemini's capture exposes is reachable by the identity scan,
    // so after a switch B's list can enumerate into A's scope and a same-id B
    // body is accepted as A (W126's gemini row; the lease in
    // ACCOUNT_LEASE_PLATFORMS cannot fire — it names no account).
    accountSwitchRisk: 'an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4)',
  },
  {
    id: 'claude',
    origins: ['https://claude.ai'],
    // Deliberately NOT '/api/organizations/' — every org-scoped call (settings,
    // projects, ...) would then become a "conversation data" candidate and the
    // shape-mismatch warning would turn into noise. This hint is the
    // conversation-DETAIL route only. Note it has a trailing slash, so the
    // conversation-LIST route ('/chat_conversations', an array of summaries we
    // do not capture) falls outside and is skipped silently, which is correct:
    // it is not the data we claim to back up.
    // Also deliberately query-free: the two sources below disagree on the
    // casing of the tree flag ('?tree=true' vs '?tree=True').
    pathHints: ['/chat_conversations/'],
    methods: ['GET'],
    status: { min: 200, max: 299 },
    responseShape: {
      encoding: 'json',
      // Exactly the check the reference implementation performs before it will
      // export.
      // Required (not "any of"): on this route a body without chat_messages is
      // the drift case, so it must fail the shape gate and get warned about
      // rather than pass through as an empty-looking capture.
      requiredPaths: ['chat_messages'],
    },
    sessionIdPatterns: [
      '/chat_conversations/([0-9a-fA-F-]{8,})',
      '/chat/([0-9a-fA-F-]{8,})',
    ],
    // 🔴 The route shape below is SECOND-HAND: it comes from reading public
    // open-source exporters, NOT from a logged-in claude.ai session. Nobody on
    // this change ever opened claude.ai, so this row is source-backed, never
    // live-verified. If the real route or envelope differs, the generic gate
    // above rejects it and page-hook.ts warns — it never guesses.
    //
    // External source evidence checked 2026-08-17 (source code, not README), from
    // three independent reference implementations. No project name, licence
    // identifier, commit hash or URL is recorded here on purpose: the public
    // surface of this repository does not name third-party exporters.
    //  · The first (2026-08-08) requests
    //    /api/organizations/<org>/chat_conversations/<uuid>?tree=true&... and
    //    validates the response with Array.isArray(data.chat_messages), treating
    //    a missing chat_messages as "the endpoint may have changed" rather than
    //    as an empty conversation. Its own notes document the envelope as
    //    { name, model, current_leaf_message_uuid, chat_messages: [{ uuid,
    //    parent_message_uuid, index, sender, created_at, content }] }.
    //  · A second (2026-06-10) independently hooks the same route from a
    //    MAIN-world fetch interceptor, matching on the URL alone
    //    (/api/organizations/<org>/chat_conversations/<uuid> with the tree flag)
    //    and never inspecting the body, so it cannot tell drift from an empty
    //    chat — which is exactly why we add the body gate instead of copying its
    //    approach.
    //  · A third documents the same GET route but ships NO licence, so it was
    //    read for architecture only and no code from it was used.
    credibility: 'from-source',
    channel: 'stable',
    // No shipped row observes WebSocket frames. Stated explicitly, not left to
    // the default, so that "did anyone turn this on?" is one grep away.
    webSocketCapture: false,
    devPriority: 'normal',
    lastVerified: {
      date: '2026-12-24',
      version: 'extension 0.2.0',
      scope: 'live capture only, build 0.2.0+bmy1o72lg: a conversation opened in a logged-in tab was sealed and read back from the archive with an equal sha256; not a finished history backfill',
    },
    knownIssue: 'two accounts inside one organization are not yet distinguished by the organization check (see issue #4)',
  },
  {
    id: 'kimi',
    // 🔴 DOMAIN: verified against source, not against my own assumptions. The
    // brief suggested 'https://kimi.moonshot.cn'; the CURRENT web app is
    // https://www.kimi.com and that is the only origin here. kimi.moonshot.cn
    // is the LEGACY origin (it still appears in a 2026-02 reverse-API project,
    // paired with a completely different '/api/chat/<id>/...' route family);
    // we have no source-backed evidence that today's page serves the route
    // below from it, so it is deliberately NOT onboarded. Adding it would widen
    // the content-script match set for a guess. One origin, closed set.
    origins: ['https://www.kimi.com'],
    // Deliberately NOT '/apiv2/' or 'ChatService' — every gateway call (send,
    // list, usage, ...) would then become a "conversation data" candidate and
    // the shape-mismatch warning would turn into noise. This hint is the
    // message-LIST-for-one-conversation route only.
    // 🔴 Measured 2026-09-14, this is the call the page makes to load one
    // conversation's messages, and the only one on the origin carrying a
    // conversation. The hint stops at 'ChatService/ListMessages' rather than
    // naming a service package: the measured package is
    // 'kimi.gateway.chat.v1.ChatService' and one external implementation spells
    // the same call 'kimi.chat.v1.ChatService', so the shorter hint matches the
    // call under either spelling and the response-shape gate below is what
    // decides whether a body really is conversation data.
    // The conversation-INDEX route (measured: 'FeedService/ListFeeds', a paged
    // array of feed items whose chat entries carry a NAME and a
    // `messageContent` preview, not messages) falls outside this hint and is
    // skipped silently, which is correct for the capture leg: a preview is not
    // the conversation, and capturing it would file a summary as the data.
    pathHints: ['ChatService/ListMessages'],
    // Connect-style unary RPC: the request is a POST with a JSON body, and the
    // chat id lives in that body (`{ chat_id }`, measured), not in the URL.
    // Hence the page-URL fallback in sessionIdPatterns below.
    methods: ['POST'],
    status: { min: 200, max: 299 },
    responseShape: {
      encoding: 'json',
      // Measured 2026-09-14: the response carries `messages` at the top level and
      // nothing beside it that names the conversation. Each message carries
      // `id, parentId, role, status, blocks, scenario, createTime, isGoal`; not
      // one of those is required here, because the gate's job is "is this the
      // messages envelope at all", and pinning a nested key would turn a
      // *message* shape change into a dropped conversation rather than a
      // warning. Required as an ARRAY (not "any of" or presence-only `requiredPaths`):
      // a body whose `messages` is absent or not an array is the drift case, so it must
      // fail the shape gate and be warned about rather than pass as an empty-looking capture.
      requiredArrayPaths: ['messages'],
    },
    // 🔴 Measured 2026-09-14: chat ids appear in `/chat/<id>`, and the ids seen
    // have more than one shape (one hex-like, one alphanumeric), so the character
    // class is deliberately wide and there is **no** minimum length. The cost of
    // that width is stated rather than hidden: a `/chat/<segment>` URL that is not
    // a conversation id would also yield a value, and it becomes the file name
    // fragment. What keeps that from being a way to file one conversation under
    // another name is everything else that has to pass first — same origin, POST,
    // this row's path hint, a 2xx, and a body carrying `messages` — plus the fact
    // that the value comes from the page's own URL, not from the page's message.
    // An over-narrow pattern, by contrast, silently drops real conversations
    // whose ids happen not to match it, and "we did not save it" is worse here
    // than "we saved it under the id in the address bar".
    sessionIdPatterns: ['/chat/([A-Za-z0-9_-]+)'],
    // 🔴 OBSERVED IN A LOGGED-IN SESSION on 2026-09-14 — list + short-chat
    // detail; long-chat paging unverified. Counts and field names only:
    //  · list    POST /apiv2/kimi.gateway.feed.v1.FeedService/ListFeeds, body
    //            `{ page_size, page_token }`. The response is
    //            `{ items, nextPageToken }`, each item
    //            `{ type: 'FEED_TYPE_CHAT', chat: { id, name, messageContent,
    //            createTime, updateTime } }`. page_size 3 returned 3 items and a
    //            non-empty token; the next page returned 2 items with the token
    //            ABSENT and the two pages did not overlap.
    //  · detail  POST /apiv2/kimi.gateway.chat.v1.ChatService/ListMessages, body
    //            `{ chat_id }`. The response carries `messages` at the top level
    //            (the message keys are on the shape gate above). Five
    //            conversations were sampled, each 2-3 messages.
    //  · auth    the page sends `authorization: Bearer <token>` — the JWT this
    //            origin keeps in localStorage under `access_token` — plus
    //            `x-msh-platform: web`, `x-language: <locale>` and
    //            `content-type: application/json`. A COOKIE-ONLY list request
    //            answers HTTP 401 with a body carrying `code` and `details`:
    //            a refusal, not an empty list. Hence "a 401 is an auth halt,
    //            never 'you have no conversations'"; what the backfill leg does
    //            with that is in lib/platform-auth.ts and lib/backfill/engine.ts.
    //  · 🔴 NOT verified, and this row must not be read as if it were: whether a
    //            LONG conversation's detail response pages. Every sampled
    //            conversation was short and carried no page-token field, so the
    //            implementation treats a page-token field appearing as an
    //            incomplete body and refuses to archive it (parseKimiDetailPage,
    //            lib/backfill/enumerate.ts) rather than storing a truncated
    //            conversation as a complete one.
    // The generic gate above is what decides whether a body is conversation data
    // at all: if the envelope differs, it is rejected and page-hook.ts warns —
    // it never guesses. Kimi is also known to run front-end signing/WAF
    // challenges; that affects the page's own requests, not us — we only read
    // what the page already fetched.
    //
    // The external source evidence below was what stood here BEFORE that
    // measurement. It is kept: it is the record of how the row was first
    // written, and it independently corroborates the route above (checked
    // 2026-08-17, source code, not README), from FOUR reference implementations.
    // No project name, licence identifier, commit hash or URL is recorded here on
    // purpose: the public surface of this repository does not name third-party
    // exporters.
    //  · The first (2026-06-06) POSTs JSON to
    //    https://www.kimi.com/apiv2/kimi.gateway.chat.v1.ChatService/ListMessages
    //    with { chatId }, reads `data.messages`, and treats an absent/empty list
    //    as an error rather than as an empty conversation; its own manifest
    //    matches only https://www.kimi.com/* and its page menus key off
    //    https://www.kimi.com/chat/*.
    //  · A second (2026-03-15) independently uses BASE_URL
    //    https://www.kimi.com and a ListMessages call keyed by chat id, reading
    //    `messages` (with `items` / `data.messages` as fallbacks) — note it
    //    spells the service 'kimi.chat.v1.ChatService', which is why the path
    //    hint above stops at 'ChatService/ListMessages'.
    //  · A third (2026-08-02) independently hooks the same
    //    '/apiv2/kimi.gateway.chat.v1.ChatService/' gateway on www.kimi.com from
    //    a MAIN-world fetch interceptor.
    //  · A fourth (2026-05-14) independently hard-codes its API base as
    //    https://www.kimi.com and the same
    //    '/apiv2/kimi.gateway.chat.v1.ChatService/' service prefix.
    // One further reference implementation is GPL-3.0, so it was read for
    // architecture only and no code from it was used; it is cited solely for the
    // fact that the LEGACY origin https://kimi.moonshot.cn used an unrelated
    // '/api/chat/...' route family, which is why that origin is not in `origins`.
    credibility: 'from-source',
    channel: 'experimental',
    // No shipped row observes WebSocket frames. Stated explicitly, not left to
    // the default, so that "did anyone turn this on?" is one grep away.
    webSocketCapture: false,
    devPriority: 'low',
    knownIssue: 'an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4)',
  },
  {
    id: 'grok',
    // 🔴 DOMAIN: exactly one origin, and it is the one the sources use. No
    // wildcard, no *.grok.com, no xi.grok.com or any other subdomain — nothing
    // in the reviewed scope serves this route from another host.
    origins: ['https://grok.com'],
    // 🔴 Deliberately NOT '/rest/' or '/app-chat/'. Three endpoints live under
    // this prefix — the conversation list (GET), the message-tree skeleton
    // (GET .../response-node) and the message content (POST .../load-responses)
    // — and only the third one is the data this leg claims to back up. A
    // broader hint would make the list and the skeleton "candidates" whose
    // bodies then fail the shape gate below, turning the shape-mismatch warning
    // into noise for three requests per conversation opening. The narrow hint
    // is also why the skeleton GET is not in `methods`: it carries no content.
    pathHints: ['/load-responses'],
    methods: ['POST'],
    status: { min: 200, max: 299 },
    responseShape: {
      encoding: 'json',
      // Exactly the one field the content-bearing response is keyed by in every
      // source: { responses: [{ responseId, message, sender, createTime,
      // parentResponseId, model, ... }] }. Required (not "any of"): on this route
      // a body without `responses` is the drift case, so it must fail the shape
      // gate and get warned about rather than pass through as an empty-looking
      // capture. An EMPTY array passes — `[]` is a measurement, not a missing
      // field, and that is the difference this row has to keep.
      requiredPaths: ['responses'],
    },
    // The conversation id is a path segment of the API URL, so the API URL alone
    // is enough; the page URL (/c/<id>) is the fallback the other rows use, and
    // it is here because the content response also arrives while the user is on
    // that page. Both patterns are anchored on a path segment, never on a query.
    sessionIdPatterns: [
      '/rest/app-chat/conversations/([^/]+)/load-responses',
      '/c/([A-Za-z0-9_-]{8,})',
    ],
    // 🔴 The route shape below is SOURCE-BACKED but NOT live-verified: it comes
    // from reading public open-source projects and one closed-source store build,
    // NOT from a logged-in grok.com session. Nobody on this change ever opened
    // grok.com, so this row is 'from-source', never 'verified'. If the real route
    // or envelope differs, the generic gate above rejects it and page-hook.ts
    // warns — it never guesses.
    //
    // External source evidence checked 2026-09-14 (source code, not README):
    //  · One reference implementation (MIT) builds the base URL
    //    https://grok.com/rest/, GETs app-chat/conversations?pageSize=<n>[&pageToken=<t>]
    //    for the list, GETs app-chat/conversations/<id>/response-node for the tree
    //    skeleton, and POSTs { responseIds: [...] } to
    //    app-chat/conversations/<id>/load-responses for the content. Its own
    //    type declarations carry the exact response field names used here:
    //    { conversations: [{ conversationId, title, starred, createTime,
    //    modifyTime }], nextPageToken, textSearchMatches } for the list,
    //    { responseNodes: [{ responseId, sender, parentResponseId }] } for the
    //    skeleton, and { responses: [{ responseId, message, sender, createTime,
    //    parentResponseId, model, webSearchResults, citedWebSearchResults,
    //    fileAttachmentAssetMetadata }] } for the content. Its recorded note is
    //    that all three were verified in a logged-in browser session in 2026-07
    //    and then dogfooded against a real account. That is somebody else's
    //    verification, not this repository's.
    //  · A second reference implementation (MIT) independently uses
    //    https://grok.com/rest/app-chat with the same response-node →
    //    load-responses pair and the same { responseIds } POST body, and reads
    //    `conversations[].conversationId` / `responses[].responseId` /
    //    `responses[].message` / `responses[].sender` / `responses[].createTime`.
    //    It disagrees with the first on the LIST cursor (an integer `page` query
    //    instead of `pageToken`) — see GROK_PLAN's provenance; the content
    //    endpoint is the same in both.
    //  · A closed-source unpacked store build was read for architecture only. It
    //    corroborates the pair (.../response-node then a POST to
    //    .../load-responses whose body is exactly { responseIds } built from the
    //    skeleton's ids), and its own URL allow-list names the same two path
    //    shapes. It also shows that the page posts to the same
    //    `/app-chat/conversations` prefix for unrelated operations (title edit,
    //    delete), which is part of why the hint above is the content path itself.
    // No project name, licence identifier or URL is recorded here on purpose: the
    // public surface of this repository does not name third-party exporters.
    credibility: 'from-source',
    channel: 'stable',
    // No shipped row observes WebSocket frames. Stated explicitly, not left to
    // the default, so that "did anyone turn this on?" is one grep away.
    // 🔴 Grok is a case where this default was checked rather than assumed: the
    //    content arrives over plain REST (GET skeleton, then POST content), and
    //    the live *streaming* of a reply is a separate transport that no source
    //    in the reviewed scope captures or documents. Recording that as "not
    //    found" is the honest state; turning this switch on would claim we know
    //    how to read those frames, which we do not.
    webSocketCapture: false,
    devPriority: 'normal',
    lastVerified: {
      date: '2026-12-24',
      version: 'extension 0.2.0',
      scope: 'live capture only, build 0.2.0+bmy1o72lg: a conversation opened in a logged-in tab was sealed and read back from the archive with an equal sha256; not a finished history backfill',
    },
    knownIssue: 'the body endpoint is not paged; whether a long conversation comes back complete is unverified (see docs-dev/threat-model.md)',
    // W960 · Same reasoning as gemini's row above: the slot is spent on the
    // completeness caveat, and the account-switch risk (issue #4) needs its
    // own place. No verified account field is on grok's wire — the identity
    // scan's key names are conjecture for this platform — so a lease cannot
    // fire, and after a switch B's list can enumerate into A's scope and a
    // same-id B body is accepted as A (W126's grok row).
    accountSwitchRisk: 'an account switch is not yet guarded: the new account list ids can land in the old run scope (see issue #4)',
  },
];

// 🔴 W915 · Microsoft Copilot (the web chat) has no row in this table. That
// absence is a decision, not a backlog item — recorded 2026-08-16 in the
// archived status report (§124, the "R20 platform diff" round), restated here
// 2026-10-08 so it is read next to the table it governs.
//
// The recorded reason is the transport, not difficulty. Copilot's web chat
// carries its conversation over a WebSocket (`wss://…/sydney/ChatHub`), and
// when the decision was made the page hook intercepted only `fetch` and
// `XMLHttpRequest` (lib/page-hook.ts), so those frames were invisible to any
// row this table could add; the two recorded paths forward were a WebSocket
// hook, which did not exist yet, or DOM scraping, fragile. Since then the
// opt-in per-row `webSocketCapture` switch and its Main-world wrapper have
// landed, but enabling them for Copilot would be a new decision with its own
// frame-shape validation ahead of it, not work this table owes anyone. No
// shipped row opts in.
//
// Not GitHub Copilot CLI: that is a coding agent with local transcripts, a
// supported CLI harness, unrelated to this table.

/**
 * 🔴 W91 · Return platforms active in the specified release channel.
 * In 'stable' builds, experimental platforms are omitted entirely.
 * In 'dev' builds, all platforms are returned.
 */
export function platformsForChannel(channel: ReleaseChannel): readonly ChatPlatform[] {
  return channel === 'dev'
    ? ALL_PLATFORMS
    : ALL_PLATFORMS.filter((platform) => platform.channel === 'stable');
}

/**
 * 🔴 W91 · Check if a platform is active in the given release channel.
 */
export function isPlatformActiveInChannel(
  platformOrId: ChatPlatform | PlatformId,
  channel: ReleaseChannel,
): boolean {
  const id = typeof platformOrId === 'string' ? platformOrId : platformOrId.id;
  const platform = ALL_PLATFORMS.find((p) => p.id === id);
  if (!platform) return false;
  return channel === 'dev' || platform.channel === 'stable';
}

/**
 * 🔴 W91 · Content-script matches derived from the table for a given channel — a closed set.
 */
export function contentMatchesForChannel(channel: ReleaseChannel): string[] {
  return Array.from(
    new Set(platformsForChannel(channel).flatMap((platform) => platform.origins.map((origin) => `${origin}/*`))),
  );
}

/**
 * The platform table for the active build channel. Adding support means adding one row of data;
 * the hook, bridge, validator, and saver all consume these generic fields.
 */
export const PLATFORMS: readonly ChatPlatform[] = platformsForChannel(currentReleaseChannel());

/** Content-script matches derived from the table for the active channel — a closed set. */
export const CONTENT_MATCHES: string[] = contentMatchesForChannel(currentReleaseChannel());

/** Convenience back-compat alias for the incumbent platform origin. */
export const DEEPSEEK_ORIGIN = 'https://chat.deepseek.com';

/** Look up a platform by exact origin in the specified or active channel. */
export function getPlatformByOrigin(origin: string, channel?: ReleaseChannel): ChatPlatform | undefined {
  const list = channel ? platformsForChannel(channel) : PLATFORMS;
  return list.find((platform) => platform.origins.includes(origin));
}

/**
 * Largest response body carried as a conversation. Was 4 MiB ("larger is
 * streamed media"), until a real ChatGPT conversation measured 8.45 MB
 * (2026-09-14) — long conversations are the ones most worth keeping.
 * 16 MiB because the body travels as a string inside a bundle inside the Native
 * Messaging request: double JSON escaping can at worst quadruple a quote-heavy
 * body, and 4 × 16 MiB is the host's 64 MiB request cap. Anything larger is
 * skipped with a visible warning, never silently.
 */
export const MAX_RAW_BYTES = 16 * 1024 * 1024;

/**
 * 🔴 W299 · The bound on the transient `ChatGPT-Account-Id` value.
 *
 * The real value is an opaque workspace id of a few dozen characters; the bound exists so
 * a page cannot make this field carry a document. It is a single validator
 * (`chatGptAccountIdHeaderValue`) called from two places, and it is the only one: the
 * page→content gate (`isCapturedFetchShape`) and the fingerprint reader both call it, so a
 * value one accepts is a value the other accepts and neither can be bypassed.
 */
export const CHATGPT_ACCOUNT_ID_HEADER_MAX_CHARS = 512;

/**
 * The one reading of the transient header value: a trimmed, non-empty, bounded string, or
 * `null` for anything else. `null` means **unknown** — it is never coerced to `''`, and an
 * empty/whitespace/non-string value is refused rather than hashed, because a fingerprint
 * computed over an empty string would be a value that means "no account" dressed as one.
 */
export function chatGptAccountIdHeaderValue(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  if (trimmed.length === 0 || trimmed.length > CHATGPT_ACCOUNT_ID_HEADER_MAX_CHARS) return null;
  return trimmed;
}

export const INBOX_PREFIX = 'chat-stasher/inbox';

export interface CapturedFetch {
  /** Full response URL, e.g. https://chat.deepseek.com/api/v0/chat/... */
  url: string;
  method: string;
  status: number;
  /** Raw response text, passed through untouched so nothing is lost. */
  text: string;
  /** Needed when the provider API URL does not contain the conversation id. */
  pageUrl?: string;
  capturedAt: number;
  /**
   * 🔴 C21 · The **authoritative value** of the conversation's identity, carried
   * down by whichever side already knows who it is.
   *
   * The root cause, revisited: the identity of one conversation used to be
   * expressed twice — the debt key was the list API's items[].id, while the file
   * name was "scraped out of the URL once more". A lossy function sat between the
   * two expressions, so two different debt keys could collapse onto one file name
   * (the later write overwriting the earlier one).
   * This field is the **elimination point** of that second expression: the backfill
   * leg puts the id the enumerator gave it straight in, and the write-down path
   * stops deriving.
   *
   * 🔴 Who may fill it: only the extension itself (lib/backfill/engine.ts).
   *    A payload from a page must **never** carry this field — see
   *    isCapturedFetchShape: being able to specify the identity is the same as
   *    being able to specify which file name it is written to.
   * 🔴 Left undefined ⇒ the old extractSessionId route, byte-for-byte the same
   *    live-leg behaviour.
   */
  sessionId?: string;
  /** Extension-authored source facts for an enumerated ChatGPT conversation. */
  provenance?: ChatGptProvenance;
  /** A later observation appended separately; it never rewrites provenance.project. */
  provenanceSupplement?: ChatGptProvenanceSupplement;
  /**
   * 🔴 W984 · The conversation-level facts the enumeration read from the
   * platform's conversation-list response about this conversation (see
   * [`ConversationListing`]). Filled by the backfill engine only — the one leg
   * that reads the list — and never by a page payload:
   * `isCapturedFetchShape` **rejects on sight** a page payload carrying it,
   * exactly like `sessionId` above, for exactly the same reason: naming the
   * conversation's recorded metadata is choosing what the archive will trust.
   *
   * undefined ⇒ this capture's conversation was never enumerated by this
   * install (a live capture, or a metadata-less list row), and the bundle this
   * capture builds carries no `listing` key at all.
   */
  listing?: ConversationListing;
  /**
   * 🔴 W299 · The `ChatGPT-Account-Id` value observed on **the exact request whose
   * response this capture is** — transient input to the worker, never a durable field.
   *
   * Why it exists: ChatGPT exposes no account id in the response body, so before W299
   * every ChatGPT bundle recorded `unknown` for its account even though the page's own
   * request named one (ADR-031). This is that missing **source**. What makes it evidence
   * is the correlation, not the header: the value is read inside the same `fetch`
   * invocation that produced this response, never from "the last account seen" — a
   * page-global reading is wrong the moment two requests overlap or the account switches
   * between them.
   *
   * 🔴 It is **page-visible and untrusted**. The page can put anything here, so it is a
   *    claim about the request, not a proof of who is signed in. `isCapturedFetchShape`
   *    admits the field only on a ChatGPT capture; the fingerprint reader applies
   *    `chatGptAccountIdHeaderValue` and treats malformed values as unknown. It has
   *    consumed only by the fingerprint reader, which turns a valid value into a per-install
   *    HMAC. It must never be
   *    written to a bundle, an export, the outbox, a log line or a native-host message:
   *    `buildBundle` deletes it the moment the fingerprint has been computed.
   *
   * 🔴 Optional, and absent on every older capture and on every non-ChatGPT platform. An
   *    absent field is the named `unknown` the fingerprint path already answers with — it
   *    is never recorded as an empty string or filled with a placeholder.
   */
  chatgptAccountIdHeader?: unknown;
  /** True when the request carried the header, even when its value was invalid. This boolean
   *  prevents a malformed supplied header from falling through to a response-body id. */
  chatgptAccountIdHeaderPresent?: boolean;
  /** W337 · Transient Claude user id, consumed and deleted before persistence. */
  claudeAccountId?: unknown;
  claudeAccountIdSource?: 'response-body-claude-whoami' | 'response-body-claude-user-settings';
  /** W337 · Named outcome of the capture-boundary lookup when no id was readable. */
  claudeAccountUnknownReason?: 'no-account-id-in-capture' | 'account-id-unreadable';
}

export interface ChatGptProvenance {
  workspace: string | 'unknown';
  project: { id: string; name: string } | null | 'unknown';
  archived: boolean;
}

export interface ChatGptProvenanceSupplement {
  workspace: string;
  project: { id: string; name: string } | null;
  source: 'project-list' | 'project-enumeration-complete';
  observedAt: string;
}

/**
 * 🔴 W984 · **The conversation-level facts a platform's conversation-LIST
 * response holds about a conversation, that the captured request's own response
 * does not.** On grok the list row is
 * `conversations[].{conversationId, title, starred, createTime, modifyTime}`
 * while the content response is `{ responses: [...] }` only — measured by the
 * reference-corpus oracle (27-ORACLE §5.1 finding 3): `title` and `createTime`
 * dropped on all 38 matched pairs, and `createTime` is **not derivable** from
 * per-message times (min(response.createTime) == create_time on 0/38 — the
 * conversation exists before its first message).
 *
 * The rules this shape is written under:
 *  · **Source-backed, verbatim.** The four field names are the ones every
 *    reviewed source's type declaration carries for the list row
 *    (`GROK_PLAN`'s provenance). Values are carried byte-for-byte as read:
 *    the time is **never** converted, re-typed or formatted here, so nothing
 *    can drift in conversion — the reader gets the platform's own value.
 *  · **Absent stays absent (invariant 1).** Every field is optional and is
 *    written only when the list row named it readably; a row without a
 *    readable `title` yields a listing without a `title` key, never `''`.
 *    `createTime` is **never synthesised** — not from message times, not from
 *    the capture time, not from anything else; if the list did not name it,
 *    the bundle does not have it.
 *  · **Additive and take-no-part.** On the bundle this is an optional key
 *    (`InboxBundle.listing`) absent on every older bundle, on every capture
 *    whose conversation was never enumerated by this install (a live capture
 *    of an open conversation: the list route is outside the platform row's
 *    `pathHints` on purpose — see the grok row), and on every value this build
 *    could not read. It takes no part in the session id, the file name or the
 *    dedup key — those remain `platform.sessionId` / `file_sha256`.
 *  · **Extension-authored.** Only the backfill engine writes it (it read it
 *    out of the enumeration); `isCapturedFetchShape` rejects a page payload
 *    carrying it, exactly like `sessionId` and `provenance` — a page naming
 *    conversation metadata is choosing a fact the archive would trust.
 */
export interface ConversationListing {
  /**
   * The list row's `title`. Present only when a string was read — including an
   * empty one, which is the platform's own value, never a stand-in for "absent".
   */
  title?: string;
  /** The list row's `starred` flag. Present only when a boolean was read. */
  starred?: boolean;
  /** The list row's `createTime` — the platform's own value, unconverted. */
  createTime?: string | number;
  /** The list row's `modifyTime` — the platform's own value, unconverted. */
  modifyTime?: string | number;
}

/** Normalized provenance dimensions. Values are observations, never guesses. */
export interface SessionProvenanceDimensions {
  surface?: string[];
  tenant?: string[];
  container?: string[];
  status?: string[];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object';
}

/**
 * 🔴 W28 · **Own properties only.** The `in` operator walks the prototype chain,
 * and an array inherits a method from `Array.prototype` for every name that
 * collides with one — `entries`, `keys`, `values`, `map`, `find`, `slice`, ...
 * So `'entries' in []` is TRUE and `[]['entries']` is a FUNCTION: a presence
 * gate read that inherited method as a named field, so a top-level array passed
 * a `requiredPaths: ['entries']` gate and was captured as the envelope — "an
 * unknown recorded as a known". Perplexity now pins `entries` with
 * `requiredArrayPaths`, whose `Array.isArray` refuses the inherited function.
 * The gate asks "did the body NAME this field", so it must ask the object's own
 * keys. Kept in step with the copy in lib/page-hook.ts: the page hook posts a
 * payload iff its copy passes, and the bridge accepts it iff this one does.
 */
function getJsonPath(value: unknown, path: string): unknown {
  let current: unknown = value;
  for (const part of path.split('.')) {
    if (!current || typeof current !== 'object') return undefined;
    if (!Object.prototype.hasOwnProperty.call(current, part)) return undefined;
    current = (current as Record<string, unknown>)[part];
  }
  return current;
}

function hasUsablePath(value: unknown, path: string): boolean {
  const found = getJsonPath(value, path);
  return found !== undefined && found !== null;
}

export function findPlatformForUrl(url: string, channel?: ReleaseChannel): ChatPlatform | null {
  try {
    const origin = new URL(url).origin;
    return getPlatformByOrigin(origin, channel) ?? null;
  } catch {
    return null;
  }
}

export function matchesResponseShape(platform: ChatPlatform, text: string): boolean {
  const shape = platform.responseShape;
  if (shape.encoding === 'text') {
    return (shape.requiredTextIncludes ?? []).every((marker) => text.includes(marker));
  }

  let body: unknown;
  try {
    body = JSON.parse(text);
  } catch {
    return false;
  }
  const requiredPaths = shape.requiredPaths ?? [];
  const requiredArrayPaths = shape.requiredArrayPaths ?? [];
  const requiredAnyPaths = shape.requiredAnyPaths ?? [];
  return (
    requiredPaths.every((path) => hasUsablePath(body, path)) &&
    requiredArrayPaths.every((path) => Array.isArray(getJsonPath(body, path))) &&
    (requiredAnyPaths.length === 0 || requiredAnyPaths.some((path) => hasUsablePath(body, path)))
  );
}

/** Validate page-originated capture payloads before they reach extension APIs. */
export function isCapturedFetchShape(value: unknown): value is CapturedFetch {
  if (!isRecord(value)) return false;
  if (typeof value.url !== 'string' || typeof value.method !== 'string') return false;
  const platform = platformForTraffic(value.url, value.method);
  if (!platform) return false;
  if (
    typeof value.status !== 'number' ||
    !Number.isInteger(value.status) ||
    value.status < platform.status.min ||
    value.status > platform.status.max
  ) return false;
  if (typeof value.text !== 'string' || value.text.length === 0) return false;
  // W473 · Bind this DeepSeek body to the current-session request that named it.
  // The endpoint's nested id and query id are assumed to be two views of the
  // same conversation (assumed, not measured — see the row comment); a mismatch
  // is not a capture, and sibling/list routes are outside this contract.
  if (platform.id === 'deepseek') {
    try {
      const url = new URL(value.url);
      if (url.pathname !== '/api/v0/chat/history_messages') return false;
      const requestedId = url.searchParams.get('chat_session_id');
      const body = JSON.parse(value.text) as { data?: { biz_data?: { chat_session?: { id?: unknown } } } };
      if (typeof requestedId !== 'string' || requestedId.length === 0
        || typeof body.data?.biz_data?.chat_session?.id !== 'string'
        || body.data.biz_data.chat_session.id !== requestedId) return false;
    } catch {
      return false;
    }
  }
  if (value.pageUrl !== undefined && typeof value.pageUrl !== 'string') return false;
  // 🔴 C21: `sessionId` is the extension-internal authoritative identity channel
  //    (used by the backfill leg) and it decides the file name directly. A page
  //    being able to fill it = a page being able to choose which file is written
  //    (overwriting another conversation). So this is not "validate it", it is
  //    **reject on sight** — a payload from a page should never have this field at
  //    all.
  if ('sessionId' in value) return false;
  if ('provenance' in value) return false;
  if ('provenanceSupplement' in value) return false;
  if ('dimensions' in value) return false;
  // 🔴 W984 · `listing` is extension-authored conversation metadata (the
  //    enumeration read it from the list response). A page payload carrying it
  //    is a page choosing what the archive will record about a conversation —
  //    rejected on sight, like `sessionId` above.
  if ('listing' in value) return false;
  // 🔴 W299 · The transient ChatGPT account header is accepted only on ChatGPT captures.
  //    A forged or malformed value is page-visible metadata and becomes `unknown` in the
  //    fingerprint reader; it cannot discard a valid capture. `platform.id` is checked
  //    because a header on another platform says nothing about ChatGPT account context.
  //    `undefined` is treated as absent, the same way `pageUrl` above is: the hook omits
  //    the key rather than sending an empty one.
  if (value.chatgptAccountIdHeader !== undefined) {
    if (platform.id !== 'chatgpt') return false;
    // Malformed page-visible metadata is unknown account context, not a reason to
    // discard an otherwise valid conversation capture. The fingerprint reader
    // applies the bounded string validator and refuses to hash it.
  }
  if (value.chatgptAccountIdHeaderPresent !== undefined
    && (platform.id !== 'chatgpt' || typeof value.chatgptAccountIdHeaderPresent !== 'boolean')) return false;
  if (value.claudeAccountId !== undefined
    && (platform.id !== 'claude' || typeof value.claudeAccountId !== 'string'
      || value.claudeAccountId.trim().length === 0 || value.claudeAccountId.trim().length > 512)) return false;
  if (value.claudeAccountIdSource !== undefined
    && (platform.id !== 'claude'
      || (value.claudeAccountIdSource !== 'response-body-claude-whoami'
        && value.claudeAccountIdSource !== 'response-body-claude-user-settings'))) return false;
  if (value.claudeAccountUnknownReason !== undefined
    && (platform.id !== 'claude'
      || (value.claudeAccountUnknownReason !== 'no-account-id-in-capture'
        && value.claudeAccountUnknownReason !== 'account-id-unreadable'))) return false;
  if ((value.claudeAccountId !== undefined && value.claudeAccountUnknownReason !== undefined)
    || (value.claudeAccountIdSource !== undefined && value.claudeAccountId === undefined)) return false;
  if (typeof value.capturedAt !== 'number' || !Number.isFinite(value.capturedAt) || value.capturedAt <= 0) {
    return false;
  }
  return (
    new TextEncoder().encode(value.text).byteLength <= MAX_RAW_BYTES &&
    matchesResponseShape(platform, value.text)
  );
}

export function isCaptureMessage(
  value: unknown,
): value is { type: typeof CAPTURE_MESSAGE; payload: CapturedFetch } {
  return isRecord(value) && value.type === CAPTURE_MESSAGE && isCapturedFetchShape(value.payload);
}

/** The real page→content capture gate: source, origin, and the capture contract must agree. */
export function isPageCaptureMessage(
  event: Pick<MessageEvent<unknown>, 'source' | 'origin' | 'data'>,
  pageWindow: MessageEventSource,
  pageOrigin: string,
): event is Pick<MessageEvent<{ type: typeof CAPTURE_MESSAGE; payload: CapturedFetch }>, 'source' | 'origin' | 'data'> {
  return event.source === pageWindow && event.origin === pageOrigin && isCaptureMessage(event.data);
}

export function isMainReadyMessage(
  value: unknown,
): value is { type: typeof MAIN_READY_MESSAGE; version: string; token: string } {
  return (
    isRecord(value) &&
    value.type === MAIN_READY_MESSAGE &&
    value.version === PAGE_HOOK_VERSION &&
    typeof value.token === 'string' &&
    value.token.length >= 8
  );
}

/** v1 kept only so the CLI can recognise legacy bundles; producers write @2. */
export const SCHEMA_V1 = 'chat-stasher/inbox@1';
export const SCHEMA = 'chat-stasher/inbox@2';

/**
 * ADR-002 identity axis: the account, not the machine. Two hosts capturing the
 * same session must produce the same identity value so the CLI can dedupe.
 * Degradation chain (weakest protection for the CLI is 'default'):
 *   platform_uid -> email -> handle -> default
 */
export type IdentityLevel = 'platform_uid' | 'email' | 'handle' | 'default';

export interface InboxIdentity {
  /** Where `value` came from. 'default' means "not found, identity unreliable". */
  level: IdentityLevel;
  /** Stable per-account value. '' when level === 'default'. */
  value: string;
}

/**
 * 🔴 W128 step 1 · Where the id behind an account fingerprint came from.
 *
 * The source travels with the value because the input mechanisms carry different
 * evidence, and a reader who cannot tell them apart would treat an unverified scan
 * as a verified platform field:
 *  · 'request-url-organization'   — the id is a path segment of the page's own
 *    request (claude.ai addresses every conversation by organization). Verified,
 *    page-owned, and already the run scope's own source.
 *  · 'response-body-platform-uid' — the ADR-002 account axis, read out of the
 *    captured response body by the generic scan. That scan's candidate key names
 *    are explicitly **not** confirmed against a logged-in page, so this is the
 *    value the ledger already scopes by rather than a verified platform field.
 *  · 'request-header-chatgpt-account-id' — 🔴 W299 · the `ChatGPT-Account-Id`
 *    value on the exact request whose response this capture is (ADR-031). It is
 *    read in the page's MAIN world, so it is **untrusted input**: what it carries
 *    is that the page's own request named this value, not that a person was
 *    verified. It distinguishes the values the header distinguishes — two
 *    workspaces sharing one value are one fingerprint — which is why it is a
 *    provenance label and not a person's identity.
 *  · 'response-body-claude-whoami' — 🔴 W337 · the current-user id returned by the
 *    cache-disabled `/api/account` lookup on the logged-in Claude page.
 *  · 'response-body-claude-user-settings' — 🔴 W337 · the `userId` in the captured
 *    organization's Claude Code `user_settings` response, used when who-am-I has no id.
 *
 * 🔴 W239 · **This build no longer produces `'request-url-organization'`** — not on a
 *    bundle and not on a lease. The value is kept, and must be kept, because archives
 *    and backfill headers written before W239 carry it and have to stay readable: an
 *    old bundle whose source this build could not name would be refused and its
 *    account dropped, which is a worse answer than reading it. What changed is that
 *    the organization stops being *recorded as* an account (`AccountUnknownReason`'s
 *    `organization-is-not-an-account`), so the only way this label is met today is
 *    off disk.
 */
export type AccountIdSource =
  | 'request-url-organization'
  | 'response-body-platform-uid'
  | 'request-header-chatgpt-account-id'
  | 'response-body-claude-whoami'
  | 'response-body-claude-user-settings';

/**
 * 🔴 W199 · **The same set as a value**, for a reader that has a string off disk and
 * has to decide whether it is one of these before acting on it — step 2's lease is
 * compared before a request goes out, so a source label it cannot recognise has to
 * make it stop rather than pass.
 *
 * Written out rather than derived from the type: a `keyof` chain cannot exist over a
 * union of string literals without a second structure to derive from, and the
 * alternative — casting the stored string — is the move that reads an unknown as a
 * known. Two declarations in one file, three lines apart, is the cheapest way to keep
 * them true to each other.
 */
export const ACCOUNT_ID_SOURCES: readonly AccountIdSource[] = [
  'request-url-organization',
  'response-body-platform-uid',
  'request-header-chatgpt-account-id',
  'response-body-claude-whoami',
  'response-body-claude-user-settings',
];

/**
 * 🔴 W128 step 1 · Why a bundle carries no fingerprint. Every value is a fact, and
 * none of them is the same fact as another:
 *  · 'platform-not-recognized'          — the capture's URL matched no platform
 *                                         row, so there is no id whose shape to
 *                                         look for in the first place.
 *  · 'organization-not-in-request-url'  — an account-scoped plan, and this capture's
 *                                         URL named no organization.
 *  · 'organization-is-not-an-account'   — 🔴 W239 · this platform addresses its
 *                                         conversations by organization, and an
 *                                         organization is not a person: two accounts
 *                                         can be members of one, and a value derived
 *                                         from it alone would be **equal for both**.
 *                                         The field's contract requires that a
 *                                         different account hash differently, so here
 *                                         it says so instead of recording a value that
 *                                         a reader would take as evidence about an
 *                                         account. The organization is not lost — it
 *                                         is in the bundle's own `url`, and it remains
 *                                         the request namespace (`coordinationIdFromCapture`).
 *  · 'no-account-id-in-capture'         — nothing account-shaped was visible.
 *  · 'account-id-unreadable'             — 🔴 W337 · Claude's current-user lookup could
 *                                         not be read or parsed, so it says unknown.
 *  · 'email-is-not-an-account-id'       — an email was visible; an email is not an
 *                                         account/org id, and this field is never
 *                                         derived from one.
 *  · 'handle-is-not-an-account-id'      — a handle/display name was visible; it is
 *                                         not an id and it can change.
 *  · 'salt-unavailable'                 — this install has no readable salt and one
 *                                         could not be created or persisted, so no
 *                                         value could be made reproducible.
 *  · 'salt-unreadable'                  — a salt record exists and does not parse.
 *                                         Deliberately **not** replaced by a fresh
 *                                         one: that would re-key every later
 *                                         fingerprint and read as an account switch.
 *  · 'crypto-unavailable'               — WebCrypto HMAC is not usable here.
 */
export type AccountUnknownReason =
  | 'platform-not-recognized'
  | 'organization-not-in-request-url'
  | 'organization-is-not-an-account'
  | 'no-account-id-in-capture'
  | 'account-id-unreadable'
  | 'email-is-not-an-account-id'
  | 'handle-is-not-an-account-id'
  | 'salt-unavailable'
  | 'salt-unreadable'
  | 'crypto-unavailable';

/**
 * 🔴 W128 step 1 · **The irreversible account fingerprint an `inbox@2` bundle
 * carries**, or the named fact that it has none.
 *
 * What it is for: the same word the run scope uses for the same account, as a
 * value that can be compared without ever holding the account's id. A browser
 * profile signed in to A and then to B produces two different values, and nothing
 * in the archive can be turned back into either id.
 *
 * 🔴 `kind` has exactly two values and there is no third: a bundle either carries a
 *    fingerprint or carries the fact that it does not. There is no empty-string
 *    spelling of "not known" (CLAUDE.md invariant 1), and absent-vs-unknown stays
 *    readable: a `@1` bundle has no `account` key at all, and that is a different
 *    statement from `{kind:'unknown'}`.
 * 🔴 The value is a **keyed** digest (HMAC-SHA256 over a domain- and
 *    platform-separated message, keyed with this install's random salt), so a
 *    small id space cannot be brute-forced out of the archive.
 * 🔴 `saltId` is the salt's public half: an opaque per-install id, not the key and
 *    not derivable from it. Two fingerprints may only be compared when their
 *    `saltId`s are equal — a second install, a second profile or a cleared
 *    `cs_account_salt_v1` all produce incomparable values, which is inherent to a
 *    per-install salt and must not be read as an account switch.
 * 🔴 Not part of the id or the dedup key: those stay `platform.sessionId` and
 *    `file_sha256` (ADR-002). Adding this field changes no name and no key.
 */
export type AccountFingerprint =
  | {
    kind: 'fingerprint';
    /** Lowercase hex. Never the raw id, never an email. */
    value: string;
    source: AccountIdSource;
    /** The public half of this install's salt. Not the salt. */
    saltId: string;
  }
  | { kind: 'unknown'; reason: AccountUnknownReason };

export interface InboxBundle {
  schema: typeof SCHEMA;
  platform: PlatformId;
  sessionId: string;
  identity: InboxIdentity;
  /**
   * 🔴 W128 step 1 · Since `@2`. Every bundle produced by this build carries one of
   * the two kinds — see `AccountFingerprint`. An `@1` bundle has no `account` key,
   * and the CLI reads that as "the field did not exist yet", never as `unknown`:
   * those two are different facts about a bundle.
   */
  account: AccountFingerprint;
  /** Since W205: this browser profile's provenance. Older inbox@2 bundles omit these fields. */
  install_id: string;
  browser: string;
  profile_label: string;
  /**
   * 🔴 W213 · The content fingerprint of the capture this bundle was built from
   *    (`lib/recapture.ts` `contentFingerprint` over this same `platform` and
   *    `raw.text`) — the *same value* `deliver` sends as its message-level
   *    `fingerprint` (§6.6), carried inside the payload because the §8 export
   *    file is the payload and nothing else: a host records this field on the
   *    sealed shard for an imported export line exactly as a live delivery's
   *    message field is recorded, so `has` answers for imported bundles too.
   *    The host treats it as opaque and never recomputes it (§6.6).
   *
   *    Absent when no derivation exists (a platform without a volatile-field
   *    table, a body that is not a JSON object) and on every bundle from a
   *    build before this field. Takes no part in the id or the dedup key —
   *    those remain `platform.sessionId` / `file_sha256`.
   */
  fingerprint?: string;
  /** Immutable source membership recorded by extension enumeration. */
  provenance?: ChatGptProvenance;
  /** Append-only later source observation, if one was separately delivered. */
  provenanceSupplement?: ChatGptProvenanceSupplement;
  /** Optional normalized source provenance, authored by the extension. */
  dimensions?: SessionProvenanceDimensions;
  /**
   * 🔴 W984 · The conversation-level facts this install's enumeration read
   * from the platform's conversation-list response about this conversation
   * (`title` / `starred` / `createTime` / `modifyTime` on grok — see
   * [`ConversationListing`]). Carried **verbatim**, because — like `identity`
   * and `account` — it is not inside `raw.text` and an unparsed drop here
   * loses it permanently: the content route's own body does not hold it, and
   * `createTime` (the export's `create_time`) is not derivable from message
   * times.
   *
   * Absent on every bundle written before this change, on every capture whose
   * conversation was never enumerated by this install (a live capture of an
   * open conversation), and on every list row that named none of the fields
   * readably — all three are the same honest "no observation", and none of
   * them may appear as a value. Takes no part in the id or the dedup key:
   * those remain `platform.sessionId` / `file_sha256`.
   */
  listing?: ConversationListing;
  url: string;
  method: string;
  status: number;
  capturedAt: string;
  /** Parsed-once envelope fields, best-effort. Raw text is authoritative. */
  parsed: {
    hasJson: boolean;
    keys: string[];
  };
  raw: {
    text: string;
    bytes: number;
  };
}

/** READS raw body. After completion the response body is already consumed; use response.clone(). */
export function isChatTraffic(url: string, method: string): boolean {
  return platformForTraffic(url, method) !== null;
}

export function platformForTraffic(url: string, method: string, channel?: ReleaseChannel): ChatPlatform | null {
  try {
    const u = new URL(url);
    const list = channel ? platformsForChannel(channel) : PLATFORMS;
    return list.find(
      (platform) =>
        platform.origins.includes(u.origin) &&
        platform.methods.includes(method.toUpperCase()) &&
        platform.pathHints.some((hint) => u.pathname.includes(hint)),
    ) ?? null;
  } catch {
    return null;
  }
}

/**
 * 🔴 W519 · **What the platform's own registered URL rule names, and nothing else.**
 *
 * This is the archive-naming half of session identity, split out from
 * `extractSessionId` so the two jobs cannot quietly become one:
 *
 *  · **Naming** asks "which conversation is this capture?". Only the request or
 *    page URL can answer that: the id is in the URL by construction (the row's
 *    `sessionIdPatterns`, read out of the platform's own front-end route), so a
 *    body value that reaches here was never evidence of *which* thread this is.
 *  · **Exclusion** asks "is this value the conversation's own id?" (C21, below),
 *    and the body is a perfectly good witness for it — that is precisely why a
 *    body-derived value must be kept off the account axis rather than promoted
 *    onto it.
 *
 * Doing both with one function is what made Perplexity regress: refusing the
 * body here also erased the value C21 needs to exclude, so a body that carried
 * the same string under `session_id` and `user_id` had that string *promoted*
 * to an account id (`lib/account-fingerprint.ts`'s `accountIdFromCapture`, and
 * with it the cross-machine dedupe axis). Returns null when no registered
 * pattern matches, which is a measurement, not a fallback.
 */
export function sessionIdFromUrl(url: string, pageUrl?: string): string | null {
  const platform = findPlatformForUrl(url) ?? (pageUrl ? findPlatformForUrl(pageUrl) : null);
  if (!platform) return null;
  for (const pattern of platform.sessionIdPatterns) {
    const match = new RegExp(pattern).exec(url) ?? (pageUrl ? new RegExp(pattern).exec(pageUrl) : null);
    if (match?.[1]) {
      try {
        return decodeURIComponent(match[1]);
      } catch {
        return match[1];
      }
    }
  }
  return null;
}

/**
 * 🔴 **What this payload claims to be**, URL first and the body second.
 *
 * 🔴 This is deliberately **not** the archive file name, and the difference is
 *    load-bearing rather than cosmetic:
 *  · the **name** comes from `sessionIdFromUrl` alone (entrypoints/background.ts's
 *    `resolveCaptureSessionId`), so no response body can choose which conversation
 *    a capture is filed as;
 *  · this function's answer is what C21 excludes from the account axis
 *    (`extractIdentity` / `accountIdFromCapture`: "a value that IS the session id
 *    is not an account id"). A body is a legitimate witness for *that* question —
 *    dropping it would leave nothing to exclude, and a per-conversation string
 *    read as an account id is the mis-attribution this repo refuses everywhere
 *    else. Refusing to **name** a file by body data must not also mean admitting
 *    that same string to the account axis.
 *
 * 🔴 HONESTY: whether Perplexity's content envelope actually carries one of the
 *    candidate keys below was **never measured** — the row is `from-source`, never
 *    opened in a logged-in session. The naming refusal above is a precaution, and
 *    this one is the reason the precaution costs nothing: it changes no answer,
 *    it only keeps the two questions apart.
 *
 * Returns null when no id can be found — such captures are skipped (logged, not
 * saved).
 */
export function extractSessionId(url: string, text: string, pageUrl?: string): string | null {
  const fromUrl = sessionIdFromUrl(url, pageUrl);
  if (fromUrl !== null) return fromUrl;
  try {
    const obj = JSON.parse(text);
    if (!obj || typeof obj !== 'object') return null;
    const cand =
      obj.session_id ??
      obj.sessionId ??
      obj.data?.session_id ??
      obj.chat_session?.id ??
      obj.meta?.session_id ??
      null;
    if (typeof cand === 'string' && cand.length >= 8) return cand;
  } catch { /* not JSON — not a capturable session envelope */ }
  return null;
}

/** ADR-002 chain order. Unit tests assert this exact order. */
export const IDENTITY_LEVEL_ORDER: readonly IdentityLevel[] = [
  'platform_uid',
  'email',
  'handle',
  'default',
];

/**
 * Resolve the account-stable identity (ADR-002: account axis, not machine) from
 * a captured chat/session response BODY, then fall down the chain. Reads only
 * `text` — never opens new network calls, never touches storage, so this cannot
 * widen the extension's surface beyond the traffic we already hook.
 *
 * HONESTY: the candidate key names below were NOT verified against a real
 * logged-in DeepSeek page during this spike (no live login allowed), so they are
 * conjectured naming variants, not confirmed wire fields. The structural guards
 * (email regex / digit-long-id / not-session-shaped / not-the-session-id itself)
 * make a wrong guess degrade to `default` instead of emitting a bogus id.
 */
export const IDENTITY_KEY_CANDIDATES: Array<{ level: IdentityLevel; keys: string[] }> = [
  { level: 'platform_uid', keys: ['user_id', 'userId', 'uid', 'author_id', 'owner_id', 'creator_id', 'account_id'] },
  { level: 'email', keys: ['email', 'user_email', 'email_address', 'mail'] },
  { level: 'handle', keys: ['username', 'user_name', 'handle', 'nickname', 'display_name', 'name'] },
];

const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const DASHY_RE = /^[0-9a-fA-F-]+$/;
const IDENTIFIER_RE = /^[A-Za-z0-9_\-:.]{6,}$/;

function isSessionShaped(s: string): boolean {
  // A dashed UUID-ish token is session-shaped; a plain digit run is NOT.
  return s.includes('-') && DASHY_RE.test(s);
}

function acceptIdentityValue(level: IdentityLevel, raw: unknown, sessionId: string | null): string | null {
  if (typeof raw === 'number') raw = String(raw);
  if (typeof raw !== 'string') return null;
  const s = raw.trim();
  if (!s || s === 'null' || s === 'undefined' || s.length > 4096) return null;
  // Never let the per-session id itself impersonate an account id.
  if (sessionId && s === sessionId) return null;
  if (level === 'email') {
    return EMAIL_RE.test(s) ? s : null;
  }
  if (level === 'platform_uid') {
    // Dashed/UUID values are session-shaped, not account-shaped.
    if (isSessionShaped(s)) return null;
    if (/^\d+$/.test(s)) return s.length >= 6 ? s : null;
    return IDENTIFIER_RE.test(s) ? s : null;
  }
  // handle: a human-ish name, not an email, not a bare number.
  if (s.length > 64 || EMAIL_RE.test(s) || /^\d+$/.test(s)) return null;
  return s;
}

/** Bounded walk (depth <= 3) over JSON bodies looking for the candidate keys. */
function collectFirst(node: unknown, keys: ReadonlyArray<string>, out: unknown[], depth: number): void {
  if (depth > 3 || out.length) return;
  if (Array.isArray(node)) {
    for (const item of node) collectFirst(item, keys, out, depth + 1);
    return;
  }
  if (!node || typeof node !== 'object') return;
  for (const [key, val] of Object.entries(node as Record<string, unknown>)) {
    if (!keys.includes(key)) {
      collectFirst(val, keys, out, depth + 1);
    } else if (typeof val === 'string' || typeof val === 'number') {
      out.push(val);
    }
  }
}

export function extractIdentity(text: string, sessionId: string | null = null): InboxIdentity {
  let body: unknown = null;
  try {
    body = JSON.parse(text);
  } catch { /* not JSON → no account fields to read → default */ }
  if (!body || typeof body !== 'object') return { level: 'default', value: '' };
  for (const group of IDENTITY_KEY_CANDIDATES) {
    const found: unknown[] = [];
    collectFirst(body, group.keys, found, 0);
    for (const raw of found) {
      const accepted = acceptIdentityValue(group.level, raw, sessionId);
      if (accepted !== null) return { level: group.level, value: accepted };
    }
  }
  return { level: 'default', value: '' };
}

export function sanitizePathSegment(s: string): string {
  return s.replace(/[\x00-\x1f/\\:*?"<>| ]/g, '_');
}

/**
 * 🔴 C21 · conversation id → file-name fragment, which **must be injective** (two
 * different ids can never produce the same fragment).
 *
 * Why not "replace the unsafe characters with _ and be done": `sanitizePathSegment`
 * is **many-to-one** ('a b' and 'a/b' both become 'a_b'), and lib/download.ts used
 * conflictAction:'overwrite' — two different conversations collapse onto one name
 * and the later write **wipes the earlier one off disk**.
 *
 * What is chosen here is [identity + refusal], not [escaping]:
 *  · the fragment is safe (sanitize is a no-op) ⇒ returned unchanged. On this
 *    domain the naming function is the identity map, so injectivity is
 *    **structural** and depends on no detail of any character table.
 *  · the fragment is unsafe ⇒ null, and the caller must treat it as a **traced
 *    failure**; never force a name through.
 *
 * 🔴 Why not escaping (e.g. '_'→'_5f', ' '→'_20'): that would rename every one of
 *    **existing users'** conversations containing '_' (gemini / kimi ids use the
 *    character set [A-Za-z0-9_-]), which amounts to re-downloading the whole
 *    inbox. The identity scheme leaves every existing, path-safe id
 *    **byte-for-byte unchanged** — so the live leg's existing behaviour is
 *    preserved character for character.
 */
export function pathSafeSessionId(id: string): string | null {
  if (!id) return null;
  // Identity is injective: accept only ids that already work as a file name as-is.
  if (sanitizePathSegment(id) !== id) return null;
  // '.'/'..' would be read as a path rather than a name, and a leading '.' should not appear in the inbox either.
  if (id.startsWith('.')) return null;
  return id;
}

import Ajv2020 from 'ajv/dist/2020.js';
import inboxSchema from '../../../contracts/inbox.schema.json' with { type: 'json' };
// Reader validation is currently used by Node tooling. Compile on demand so
// importing producer types in the extension does not run AJV code generation
// under the browser's extension CSP.
let inboxSchemaValidator: ReturnType<Ajv2020['compile']> | undefined;

/** Incoming @3 is independent of the extension's current @2 emission. */
export const SCHEMA_V3 = 'chat-stasher/inbox@3';
export type CapturedFidelity =
  | { value: 'raw' }
  | { value: 'full'; representation: 'api' | 'decoded' | 'export' }
  | { value: 'partial'; note: string }
  | { value: 'unknown'; reason: string };
export interface InboxProducer {
  kind: 'send' | 'extension' | 'collect' | 'ingest';
  version: string;
  platform?: string;
  sendKeyId?: string;
}
export interface HarnessFileSource {
  role: 'transcript' | 'subagent' | 'tool-result' | 'other' | 'api-export';
  relPath: string;
  byteStart: number;
  byteEnd: number;
  sha256: string;
  parentNativeSessionId?: string;
}
export interface EncodedSlice { encoding: 'utf-8' | 'base64'; data: string }
interface InboxV3Metadata extends Omit<Partial<InboxBundle>, 'schema' | 'platform' | 'sessionId' | 'raw'> {
  schema: typeof SCHEMA_V3;
  fidelity: CapturedFidelity;
  producer?: InboxProducer;
  platformRefs?: Record<string, string>;
  dimensions?: SessionProvenanceDimensions;
  identity?: InboxIdentity;
  capturedAt?: string;
}
export type InboxWebCaptureV3 = InboxV3Metadata & {
  kind: 'web-capture'; platform: string; sessionId: string; raw: { text: string; bytes: number };
  fidelity: Exclude<CapturedFidelity, { value: 'raw' }>;
};
export type InboxHarnessFileV3 = InboxV3Metadata & {
  kind: 'harness-file'; harness: string; nativeSessionId: string;
  file: HarnessFileSource; raw: EncodedSlice;
};
export type InboxBundleV3 = InboxWebCaptureV3 | InboxHarnessFileV3;
/** Reader shape; legacy producers still use the stricter InboxBundle above. */
export type IncomingInboxBundle = InboxBundleV3 | (Omit<Partial<InboxBundle>, 'schema' | 'platform'> & {
  schema: typeof SCHEMA | typeof SCHEMA_V1; platform: string;
  sessionId: string; raw: { text: string; bytes: number };
});

/** Structural validation uses the committed JSON Schema, not a second rule table. */
export function isInboxBundle(value: unknown): value is IncomingInboxBundle {
  inboxSchemaValidator ??= new Ajv2020({ strict: false, validateFormats: false }).compile(inboxSchema);
  return inboxSchemaValidator(value) as boolean;
}

/** Verify the additional byte invariants that standard JSON Schema cannot express. */
export async function validateInboxBundle(value: unknown): Promise<boolean> {
  if (!isInboxBundle(value)) return false;
  if (value.schema !== SCHEMA_V3 || value.kind !== 'harness-file') return true;
  try {
    const { raw, file } = value;
    let bytes: Uint8Array<ArrayBuffer>;
    if (raw.encoding === 'utf-8') {
      bytes = new TextEncoder().encode(raw.data);
      // Unpaired surrogates cannot be represented as byte-identical UTF-8.
      if (new TextDecoder('utf-8', { ignoreBOM: true }).decode(bytes) !== raw.data) return false;
    } else {
      const binary = atob(raw.data);
      if (btoa(binary) !== raw.data) return false;
      bytes = Uint8Array.from(binary, c => c.charCodeAt(0));
    }
    if (file.byteEnd < file.byteStart || file.byteEnd - file.byteStart !== bytes.length) return false;
    const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
    return [...hash].map(b => b.toString(16).padStart(2, '0')).join('') === file.sha256;
  } catch { return false; }
}
