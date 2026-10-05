/**
 * W128 step 1 · **The irreversible account fingerprint every captured bundle carries.**
 *
 * Why this exists: one browser profile can be signed in to account B after having
 * been signed in to account A. Nothing today distinguishes the two inside a
 * bundle, so A's scope can end up holding B's conversation, or B's body can be
 * accepted as A's. The smallest step that makes that visible is to stamp each
 * bundle with a value that is **stable per account and reversible by nobody** —
 * including us, including whoever reads the archive.
 *
 * The shape of the guarantee, stated as an intent rather than a list of attacks:
 *  · **What makes a bundle's fingerprint meaningful** is that the same account on
 *    the same install hashes the same string every time, and a different account
 *    hashes a different one. If either half fails the field is worse than absent,
 *    because it would be read as evidence about an account. 🔴 W239 · The second
 *    half is why an organization-scoped plan gets no fingerprint at all: a value
 *    derived from an organization is equal for every account in it, so recording it
 *    would make the archive assert a sameness that is not there.
 *  · **What makes it irreversible** is that the input id is never stored, and the
 *    hash is keyed with a random 32-byte secret that exists only in this install's
 *    `storage.local`. So the archive alone cannot recover the id — not by reading
 *    the bundle, not by brute force over a small id space, which a bare hash would
 *    allow.
 *  · **What invalidates it** is the salt: a fingerprint is only comparable to
 *    another fingerprint carrying the same `saltId`. Two installs, two profiles,
 *    or one install whose `cs_account_salt_v1` was cleared produce incomparable
 *    values. This is inherent to "salt stored locally per install" and is why
 *    `saltId` travels with the value instead of being left implicit.
 *  · **Never the raw id, never an email.** The id itself is not written anywhere
 *    by this module. An email is not an account *id*, so when an email is the only
 *    thing a capture offered, the fingerprint is `unknown` with its own reason —
 *    see `AccountUnknownReason`.
 *
 * 🔴 **When there is no id, this says so.** `unknown` is a value on the bundle with
 *    a named reason, never an absent field and never a placeholder hash. A
 *    fingerprint computed from a guessed id would be indistinguishable from a real
 *    one at every later step, which is exactly the failure this project refuses
 *    (CLAUDE.md invariant 1). Nothing in this module ever falls back to hashing
 *    something else.
 *
 * 🔴 **Where the salt lives, and where it must never go.** `storage.local` only,
 *    under `cs_account_salt_v1` — never `storage.sync` (`docs-dev/privacy.md`), and
 *    never into a page. All hashing happens in the extension's service worker, so
 *    the secret never crosses into a content script or the MAIN world; what travels
 *    from a page is the id, which the capture path already reads.
 */
import { chatGptAccountIdHeaderValue, extractIdentity, findPlatformForUrl, type AccountFingerprint, type AccountIdSource, type AccountUnknownReason, type CapturedFetch } from './contract';
import { backfillPlanFor } from './backfill/enumerate';
import { orgFromRequestUrl } from './backfill/claude-org';
import type { BackfillStore } from './backfill/store';

/** The one key this module owns. Never synced: `storage.local` only. */
export const ACCOUNT_SALT_KEY = 'cs_account_salt_v1';

/** 32 bytes = the HMAC-SHA256 key length. */
export const ACCOUNT_SALT_BYTES = 32;

/**
 * Domain separation, **including the platform id**.
 *
 * The message is not the bare id: two platforms could issue the same id string,
 * and a fingerprint that did not say which platform it was over would then be
 * mistaken for the same account. The prefix is also a version tag, so a future
 * algorithm cannot silently produce a value that looks like this one's.
 */
export const ACCOUNT_FINGERPRINT_DOMAIN = 'chat-stasher/account-fingerprint/v1';

/** What is stored under `ACCOUNT_SALT_KEY`. */
interface StoredAccountSalt {
  /** The public half: an opaque per-install id. Not the key, and not derived from it. */
  id: string;
  /** The secret half, base64 of `ACCOUNT_SALT_BYTES` random bytes. */
  key: string;
  /** When this install's salt was created, ms since epoch. */
  createdAt: number;
}

export interface AccountSalt {
  id: string;
  key: Uint8Array;
}

/** The id/unknown decision, before any hashing happens. Exported for tests and for the source table below. */
export type AccountIdReading =
  | { kind: 'id'; id: string; source: AccountIdSource }
  | { kind: 'unknown'; reason: AccountUnknownReason };

function base64FromBytes(bytes: Uint8Array): string {
  let binary = '';
  for (const b of bytes) binary += String.fromCharCode(b);
  return btoa(binary);
}

function bytesFromBase64(text: string): Uint8Array | null {
  try {
    const binary = atob(text);
    const out = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) out[i] = binary.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}

/**
 * WebCrypto availability. Two separate capabilities are needed and both are
 * checked: HMAC (importKey + sign) for the fingerprint, and `getRandomValues`
 * for the salt. A context with one and not the other cannot do this, and the
 * reason codes below keep them apart so a trace says which one was missing.
 */
function hmacSubtle(): SubtleCrypto | null {
  const c = (globalThis as { crypto?: Crypto }).crypto;
  return c && typeof c.subtle?.importKey === 'function' && typeof c.subtle?.sign === 'function'
    ? c.subtle
    : null;
}

function randomCrypto(): Crypto | null {
  const c = (globalThis as { crypto?: Crypto }).crypto;
  return c && typeof c.getRandomValues === 'function' && typeof c.randomUUID === 'function' ? c : null;
}

/**
 * `key` must be exactly `ACCOUNT_SALT_BYTES` of base64, and `id` a plausible opaque
 * id. Anything else means the stored record is not one this module wrote or is not
 * one it can read.
 *
 * 🔴 **A record that fails this is not replaced by a fresh salt.** Silent
 *    regeneration would change every fingerprint from that moment on while the old
 *    ones stayed in the archive, so two bundles from one unchanged account would
 *    carry different values and be read as an account switch — a false accusation
 *    invented by a repair. The caller gets `salt-unreadable` and the human gets a
 *    visible reason; deleting the key is the deliberate way to start over.
 */
function readSalt(raw: unknown): AccountSalt | { unreadable: true } | null {
  if (raw === null || raw === undefined) return null;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return { unreadable: true };
  const record = raw as Partial<StoredAccountSalt>;
  const id = record.id;
  const key = record.key;
  if (typeof id !== 'string' || id.length === 0 || id.length > 128) return { unreadable: true };
  if (typeof key !== 'string') return { unreadable: true };
  const bytes = bytesFromBase64(key);
  if (bytes === null || bytes.length !== ACCOUNT_SALT_BYTES) return { unreadable: true };
  return { id, key: bytes };
}

/**
 * 🔴 **The one creation in flight, per store.**
 *
 * `loadOrCreateAccountSalt` is `async` all the way down — it awaits `store.load`
 * before it knows whether a salt exists — so on a fresh install two callers can
 * both read "none" and each mint its own. The second `store.save` then wins the
 * key while the first caller keeps hashing with the salt it was handed, and the
 * two disagree about what one unchanged account looks like: one bundle's
 * `saltId` no longer matches the stored one, and `compareAccountLease` reads
 * that as `incomparable` rather than `agrees`.
 *
 * This is not a test-only ordering. On a real install the salt is missing on
 * exactly the first run, which is when a capture (`accountFingerprintFor`) and a
 * backfill tick (the lease, and `fingerprintChatGptWorkspace`) both need it, and
 * `browser.storage.local` resolves in a later turn rather than synchronously —
 * so the window is open in the field and only its width is scheduler-dependent.
 * That is the property `tests/w165-account-fingerprint.test.ts` pins.
 *
 * A `WeakMap` rather than a module-level variable: the memo is scoped to the
 * store it belongs to, so a test that swaps stores (and the real service worker,
 * which is re-created on every reload) never reads another store's answer. The
 * entry is dropped as soon as the creation settles, so the entry for a salt that
 * later became unreadable is not kept alive past the answer that reported it.
 */
const inFlightSaltCreations = new WeakMap<BackfillStore, Promise<AccountSalt | 'unreadable' | null>>();

/**
 * The install's salt, created on first use.
 *
 * Three outcomes, and the third is not the second: a salt, "there is none yet"
 * (which is created here), and "there is one and it cannot be read". A store that
 * is absent is a fourth: this returns null and the caller reports
 * `salt-unavailable` rather than inventing a salt that would not survive a reload.
 */
export async function loadOrCreateAccountSalt(
  store: BackfillStore | null,
): Promise<AccountSalt | 'unreadable' | null> {
  if (!store) return null;
  const inFlight = inFlightSaltCreations.get(store);
  if (inFlight) return await inFlight;
  const creation = createOrLoadAccountSalt(store);
  inFlightSaltCreations.set(store, creation);
  try {
    return await creation;
  } finally {
    // Dropped on the way out, including the failure paths: the memo exists to
    // collapse callers that overlap, not to become a second source of truth that
    // could outlive the record it was derived from.
    if (inFlightSaltCreations.get(store) === creation) inFlightSaltCreations.delete(store);
  }
}

async function createOrLoadAccountSalt(
  store: BackfillStore,
): Promise<AccountSalt | 'unreadable' | null> {
  let existing: unknown = null;
  try {
    existing = await store.load(ACCOUNT_SALT_KEY);
  } catch {
    // A store that cannot be read is not a store that is empty. `unreadable` is
    // the honest answer: the caller must not create a salt over the top of one
    // that may be there, because that would silently re-key every later bundle.
    return 'unreadable';
  }
  const parsed = readSalt(existing);
  if (parsed === null) {
    const c = randomCrypto();
    if (!c) return null;
    const key = new Uint8Array(ACCOUNT_SALT_BYTES);
    c.getRandomValues(key);
    const created: StoredAccountSalt = {
      id: c.randomUUID(),
      key: base64FromBytes(key),
      createdAt: Date.now(),
    };
    try {
      await store.save(ACCOUNT_SALT_KEY, created);
    } catch {
      // The salt was not persisted ⇒ its fingerprints would not be reproducible
      // after a reload, so there is nothing to return. The id is not a salt.
      return null;
    }
    return { id: created.id, key };
  }
  if ('unreadable' in parsed) return 'unreadable';
  return parsed;
}

/**
 * HMAC-SHA256 of `domain \0 platform \0 id`, lowercase hex.
 * Returns null when WebCrypto HMAC is unavailable — the caller must then report
 * `crypto-unavailable`, never a bare digest and never the id.
 */
export async function fingerprintAccountId(
  salt: AccountSalt,
  domain: string,
  platform: string,
  id: string,
): Promise<string | null> {
  const subtle = hmacSubtle();
  if (!subtle) return null;
  try {
    const key = await subtle.importKey(
      'raw',
      salt.key as unknown as BufferSource,
      { name: 'HMAC', hash: 'SHA-256' },
      false,
      ['sign'],
    );
    const message = `${domain}\u0000${platform}\u0000${id}`;
    const signature = await subtle.sign('HMAC', key, new TextEncoder().encode(message));
    let out = '';
    for (const b of new Uint8Array(signature)) out += b.toString(16).padStart(2, '0');
    return out;
  } catch {
    return null;
  }
}

/**
 * The account id a capture makes visible, or the named fact that it makes none.
 * Pure: no storage, no network, no clock.
 *
 * 🔴 W128 · **Where the id comes from, per platform.** The input mechanisms carry
 *    different evidence, which is why the bundle records the source as well as
 *    the hash:
 *
 *  · **Claude — a current-user id when the page exposes one (🔴 W337), otherwise
 *    `organization-is-not-an-account` (🔴 W239).** Before delivery, the content bridge
 *    asks the logged-in page's cache-disabled `/api/account` endpoint, then falls back
 *    to the captured organization's Claude Code `user_settings.userId`. The transient
 *    id is fingerprinted here and removed before anything is persisted or sent to the
 *    native host. If neither endpoint supplies an id, the organization in the request
 *    path is not substituted: two accounts can share one organization, so a value
 *    derived from it would be equal for both and falsely attribute their captures. The
 *    organization remains the bundle URL and the backfill/coordination scope. See
 *    `ORGANIZATION_SCOPED_PLATFORMS` (lib/backfill/enumerate.ts) for that distinction.
 *
 *  · **ChatGPT, Gemini, Grok, DeepSeek, Perplexity — `response-body-platform-uid`,
 *    the ADR-002 account axis, labelled as exactly that.** These five expose no
 *    account id in any path we see (they are captured on conversation-detail routes
 *    only), so the only account-shaped value visible is the one the ledger already
 *    scopes by: `extractIdentity`'s `platform_uid` level. It is used here **because
 *    it is the same value the run scope is built from**, so the fingerprint cannot
 *    disagree with the scope it exists to protect. It is *not* presented as a
 *    verified platform field: contract.ts's own note says those key names were
 *    never confirmed against a logged-in page, and a wrong match degrades to
 *    another level rather than to a bogus id (`acceptIdentityValue`).
 *
 *  · **ChatGPT — `request-header-chatgpt-account-id`, preferred over its own body
 *    axis (🔴 W299).** ChatGPT is the one of those five whose stable id is known to
 *    exist, and it is not in the response body: it is the `ChatGPT-Account-Id`
 *    request header (ADR-031). W299 carries that header value, read on the exact
 *    request whose response this is, as a transient field on the capture, and this
 *    reader selects it **before** the body scan — so a ChatGPT bundle is stamped
 *    with the id its own request named instead of `unknown`. It is still only a
 *    claim: the header is page-visible input, so it is fingerprinted (never stored)
 *    and it distinguishes what the header distinguishes — two workspaces sharing a
 *    value are one fingerprint — rather than being proof of a person. A malformed
 *    supplied header is a named `unknown`; older captures without the optional field
 *    retain their previous body-axis behaviour.
 *    the raw value must never reach a bundle, an export, a log or the host (see
 *    `coordinationIdFromCapture`, which refuses this source by name).
 *
 *  · **Email and handle are refused as inputs.** `extractIdentity` will report an
 *    email, and an email does identify an account — but it is not an account/org
 *    *id*, and it is the exact value the instruction names as forbidden. So an
 *    email-only or handle-only reading is `unknown`, with a reason code that says
 *    which one it was. This is the conservative reading of an ambiguous
 *    instruction; see the report's open-question note.
 *
 * `sessionId` is passed in rather than re-derived so the session-id guard below
 * has a witness even when the body is the only place one exists. 🔴 W519: it is
 * background.ts's `claimedSessionId`, **not** its `resolveCaptureSessionId` — the
 * file name may be refused (a Perplexity capture whose URL names no thread is
 * named by nothing), and handing *this* guard that refusal would leave it with
 * nothing to exclude, so a body carrying one string under both `session_id` and
 * `user_id` would have that per-conversation string promoted to an account id.
 * A value that IS the session id is not an account id, and the value that decides
 * that is what the payload claims to be.
 */
export function accountIdFromCapture(captured: CapturedFetch, sessionId: string | null): AccountIdReading {
  const row = findPlatformForUrl(captured.url)
    ?? (captured.pageUrl ? findPlatformForUrl(captured.pageUrl) : null);
  if (!row) return { kind: 'unknown', reason: 'platform-not-recognized' };

  // 🔴 W337 · Claude's page-side cache-disabled identity probe supplies the
  //    current user's id as a transient capture field. It precedes the old
  //    generic body scan: Claude conversation responses carry organization ids,
  //    which are containers and must remain an honest unknown account value.
  if (row.id === 'claude') {
    if (captured.claudeAccountId !== undefined) {
      const id = typeof captured.claudeAccountId === 'string' ? captured.claudeAccountId.trim() : '';
      return id.length > 0 && id.length <= 512
        ? {
            kind: 'id', id,
            source: captured.claudeAccountIdSource ?? 'response-body-claude-whoami',
          }
        : { kind: 'unknown', reason: 'no-account-id-in-capture' };
    }
    if (captured.claudeAccountUnknownReason) {
      return { kind: 'unknown', reason: captured.claudeAccountUnknownReason };
    }
  }

  if (backfillPlanFor(row.id)?.scopeInPath) {
    // 🔴 W239 · A path-carried scope is a container the platform addresses conversations
    //    by, and an organization is not a person. Two accounts can share one, so a value
    //    derived from it is equal for both — which is the one thing this field may not
    //    be, because it is read as evidence about an account. `scopeInPath` is the right
    //    predicate rather than the platform id: it is the structural fact (the id is a
    //    path segment) that this answer is about, and the only path-carried id source
    //    `AccountIdSource` has is the organization one. The scope this platform's work is
    //    filed under is still read from the same URL, by the same predicate, everywhere
    //    the organization is the right answer — see `coordinationIdFromCapture` below.
    //
    //    The two ways this branch can answer are kept apart, because "this URL named no
    //    organization" is a fact about *this capture* and "an organization is not an
    //    account" is a fact about the platform. Reading the second over the first would
    //    replace a specific unknown with a general one, which is invariant 1's mistake
    //    in the other direction.
    const org = orgFromRequestUrl(captured.url);
    return org === null
      ? { kind: 'unknown', reason: 'organization-not-in-request-url' }
      : { kind: 'unknown', reason: 'organization-is-not-an-account' };
  }

  // 🔴 W299 · ChatGPT's own request header, **before** the body-derived axis. ChatGPT
  //    exposes no account id in the response body, so without this the bundle records
  //    `unknown` while the page's own request named one (ADR-031). The value is read
  //    here only as a *reading*; the caller must fingerprint it and then discard the
  //    raw field (see `buildBundle`) — it is a page-visible identifier and must reach
  //    no bundle, export, log or host message. The header is preferred over a body id
  //    because both are claims about the same response, and the request that produced
  //    it is the narrower, page-owned observation. `chatGptAccountIdHeaderValue` is the
  //    one validator, so a value this reader accepts is one the shape gate also accepts.
  if (row.id === 'chatgpt') {
    if (captured.chatgptAccountIdHeaderPresent === false) {
      return { kind: 'unknown', reason: 'no-account-id-in-capture' };
    }
    if (captured.chatgptAccountIdHeaderPresent === true || captured.chatgptAccountIdHeader !== undefined) {
      const header = chatGptAccountIdHeaderValue(captured.chatgptAccountIdHeader);
      return header !== null
        ? { kind: 'id', id: header, source: 'request-header-chatgpt-account-id' }
        : { kind: 'unknown', reason: 'no-account-id-in-capture' };
    }
  }

  const identity = extractIdentity(captured.text, sessionId);
  switch (identity.level) {
    case 'platform_uid':
      return { kind: 'id', id: identity.value, source: 'response-body-platform-uid' };
    case 'email':
      return { kind: 'unknown', reason: 'email-is-not-an-account-id' };
    case 'handle':
      return { kind: 'unknown', reason: 'handle-is-not-an-account-id' };
    case 'default':
      return { kind: 'unknown', reason: 'no-account-id-in-capture' };
  }
}

/**
 * 🔴 W239 · **The id this capture's requests are filed under — a namespace, not an
 *    account.**
 *
 * One question, asked by a different reader than `accountIdFromCapture`'s: which bucket does
 * work on this capture belong to, on this machine? The answer goes to the native host as
 * `account_id` (§6.2's deliver message), which derives the cross-install key from it
 * (EXT-11) and keys two things by it — the per-platform budget D1 arbitrates on, and the
 * instance registry — so the value has to be the **namespace the requests address**:
 *
 *  · **an organization-scoped plan: the organization.** Every request the run makes carries
 *    it in the path, so two installs working in one organization are, correctly, one budget;
 *  · **everything else: step 1's own account id**, unchanged — the ADR-002 body axis, which
 *    is the value the run scope is built from on those plans.
 *
 * 🔴 **Why this is a second function rather than the first one's return value.** The two
 *    readers want different things from the same capture and, for an organization-scoped
 *    plan, they want *different answers*: the host wants the namespace, and the archive wants
 *    the fact that no account can be named. One function serving both would have to call the
 *    organization an account for the host's sake, which is exactly the claim W239 removed —
 *    so the split is the change, not an implementation detail of it.
 *
 * 🔴 The value never enters the archive through this path: it is sent to the host and
 *    returned to no caller that writes a bundle. The bundle's `account` field comes from
 *    `accountFingerprintFor`, which is the function that answers the *attribution* question.
 *
 * Returns null when no id is visible. That is a state the host's contract already has ("no
 * account id"), and inventing a placeholder would key a budget on a value no request carries.
 */
export function coordinationIdFromCapture(captured: CapturedFetch, sessionId: string | null): string | null {
  const row = findPlatformForUrl(captured.url)
    ?? (captured.pageUrl ? findPlatformForUrl(captured.pageUrl) : null);
  if (!row) return null;
  if (backfillPlanFor(row.id)?.scopeInPath) return orgFromRequestUrl(captured.url);
  // The session id is passed through rather than dropped: step 1's guard against a capture
  // whose only "id" is the session id it is filed under applies here too, and a reader that
  // omitted it would key a budget on the conversation's own name.
  const reading = accountIdFromCapture(captured, sessionId);
  // 🔴 W299 · The ChatGPT request header is a **raw page-visible account identifier**, and
  //    this function's answer is sent to the native host as `account_id` (§6.2) and
  //    persisted in the outbox entry. It must never leave the extension: the header's only
  //    permitted exit is the HMAC `accountFingerprintFor` computes. ChatGPT is not an
  //    organization-scoped plan, so without this it would fall through to the reading
  //    above and leak. Returning null keeps today's behaviour exactly — before W299 this
  //    platform's body carried no platform uid either, so it coordinated as "no account
  //    id" — and it is the structural guard that does not depend on `buildBundle` having
  //    already deleted the field.
  if (reading.kind === 'id' && reading.source === 'request-header-chatgpt-account-id') return null;
  return reading.kind === 'id' ? reading.id : null;
}

/**
 * The bundle's `account` field. Always answers with one of the two kinds — there is
 * no third "not applicable", because every bundle either carries a fingerprint or
 * carries the fact that it does not.
 *
 * Never throws: a capture whose fingerprint cannot be computed is still a capture,
 * and losing the conversation over a metadata step would be the worst trade here.
 */
export async function accountFingerprintFor(
  captured: CapturedFetch,
  store: BackfillStore | null,
  sessionId: string | null,
): Promise<AccountFingerprint> {
  const row = findPlatformForUrl(captured.url)
    ?? (captured.pageUrl ? findPlatformForUrl(captured.pageUrl) : null);
  const reading = accountIdFromCapture(captured, sessionId);
  if (reading.kind === 'unknown') return { kind: 'unknown', reason: reading.reason };
  if (!row) return { kind: 'unknown', reason: 'platform-not-recognized' };

  if (!hmacSubtle()) return { kind: 'unknown', reason: 'crypto-unavailable' };
  const salt = await loadOrCreateAccountSalt(store);
  if (salt === 'unreadable') return { kind: 'unknown', reason: 'salt-unreadable' };
  if (salt === null) return { kind: 'unknown', reason: 'salt-unavailable' };

  const value = await fingerprintAccountId(salt, ACCOUNT_FINGERPRINT_DOMAIN, row.id, reading.id);
  if (value === null) return { kind: 'unknown', reason: 'crypto-unavailable' };
  return { kind: 'fingerprint', value, source: reading.source, saltId: salt.id };
}
