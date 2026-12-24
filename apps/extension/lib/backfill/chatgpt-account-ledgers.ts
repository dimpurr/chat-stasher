/**
 * Whose ChatGPT ledger is whose, once the signed-in account is known.
 *
 *  · The signed-in account gets a ledger of its own by itself.
 *  · A ledger for another account is left exactly as it is and not run.
 *  · A ledger whose "account" is the hash of the workspace-unknown placeholder
 *    belongs to nobody (an older scope migration made it): it is no longer woken
 *    or reported, and its record stays.
 *  · The unscoped `default` ledger of older builds keeps its own debts; another
 *    ledger does not owe them a second time.
 */
import { ACCOUNT_FINGERPRINT_DOMAIN, fingerprintAccountId, loadOrCreateAccountSalt } from '../account-fingerprint';
import { forgetTarget, loadTargets, MAX_TARGET_ENTRIES, rememberTarget } from './alarm';
import {
  chatGptScopeWorkspace,
  chatGptUnresolvedScope,
  fingerprintedChatGptScope,
  isChatGptScope,
  isFingerprintedChatGptScope,
  isUnresolvedChatGptScope,
} from './chatgpt-workspace';
import { readDebtSet } from './debt-store';
import type { BackfillStore } from './store';
import { haltClassOf, isHeader, stateKey, type AccountIdentity } from './types';

/** The account last seen signed in: a fingerprinted scope, never an id. */
export const CHATGPT_ACCOUNT_KEY = 'cs_chatgpt_account_v1';
export const LEGACY_CHATGPT_SCOPE = 'default';

export type LedgerStanding = 'current' | 'other-account' | 'no-account';

export interface ChatGptAccounts {
  /** null until an account has been seen. */
  current: string | null;
  /** Fingerprinted scopes that are only a hashed placeholder. */
  placeholders: ReadonlySet<string>;
}

export function ledgerStanding(scope: string, accounts: ChatGptAccounts): LedgerStanding {
  if (accounts.placeholders.has(scope)) return 'no-account';
  if (accounts.current === null) return 'current';
  if (isUnresolvedChatGptScope(scope)) return 'no-account';
  return isFingerprintedChatGptScope(scope) && scope !== accounts.current ? 'other-account' : 'current';
}

export async function readChatGptAccounts(store: BackfillStore): Promise<ChatGptAccounts> {
  const record = await store.load(CHATGPT_ACCOUNT_KEY) as { scope?: unknown } | null | undefined;
  const current = typeof record?.scope === 'string' && isFingerprintedChatGptScope(record.scope) ? record.scope : null;
  const placeholders = new Set<string>();
  // Nothing to recognise before an account has been seen; no salt is made for it.
  if (current !== null) {
    const salt = await loadOrCreateAccountSalt(store);
    if (salt && salt !== 'unreadable') {
      for (const reason of ['workspace-unresolved', 'workspace-ambiguous'] as const) {
        const raw = chatGptScopeWorkspace(chatGptUnresolvedScope(reason));
        const digest = await fingerprintAccountId(salt, ACCOUNT_FINGERPRINT_DOMAIN, 'chatgpt', raw);
        if (digest) placeholders.add(fingerprintedChatGptScope(digest));
      }
    }
  }
  return { current, placeholders };
}

/**
 * Record the signed-in account and give it a ledger, where ChatGPT history was
 * already being collected. A full registry is left alone: adding would evict
 * another ledger.
 */
export async function noteChatGptAccount(
  store: BackfillStore,
  identity: AccountIdentity,
  origin: string,
  now: number,
): Promise<void> {
  const scope = fingerprintedChatGptScope(identity.value);
  const known = await store.load(CHATGPT_ACCOUNT_KEY) as { scope?: unknown } | null | undefined;
  if (known?.scope !== scope) await store.save(CHATGPT_ACCOUNT_KEY, { scope, at: now });

  const accounts = await readChatGptAccounts(store);
  const rows = (await loadTargets(store)).filter((t) => t.platform === 'chatgpt'
    && (t.scope === LEGACY_CHATGPT_SCOPE || isChatGptScope(t.scope)));
  if (rows.length === 0) return;
  for (const row of rows) {
    if (ledgerStanding(row.scope, accounts) === 'no-account') await forgetTarget(store, 'chatgpt', row.scope);
  }
  if (await legacyStillListing(store, scope)) return;
  const targets = await loadTargets(store);
  if (targets.some((t) => t.platform === 'chatgpt' && t.scope === scope) || targets.length >= MAX_TARGET_ENTRIES) return;
  await rememberTarget(store, { platform: 'chatgpt', origin, scope, at: now });
}

/**
 * The unscoped ledger is still listing for this account. A second ledger beside it
 * could take a conversation it is about to list, and both would fetch it, so the
 * account's ledger starts once that listing is over (or cannot go on).
 */
export async function legacyStillListing(store: BackfillStore, scope: string): Promise<boolean> {
  const header = await store.load(stateKey('chatgpt', LEGACY_CHATGPT_SCOPE));
  if (!isHeader(header) || header.enumCursor.complete || header.enumCursor.truncated !== undefined) return false;
  if (header.halted && haltClassOf(header.halted.reason) === 'permanent') return false;
  if (header.suspended !== undefined) return false;
  return header.accountLease === undefined || fingerprintedChatGptScope(header.accountLease.value) === scope;
}

/**
 * The conversations another ledger already holds, which a ledger for `scope` must
 * not fetch again. `null` = that ledger exists and its debts cannot be read.
 *  · for an account's ledger: what the unscoped ledger holds. If that one is
 *    leased to a different account it will not fetch them for this one, so only
 *    what it has archived counts;
 *  · for the unscoped ledger: what the ledger of its leased account holds, in
 *    case it ever lists again.
 */
export async function idsHeldElsewhere(store: BackfillStore, scope: string): Promise<Set<string> | null> {
  const legacy = await store.load(stateKey('chatgpt', LEGACY_CHATGPT_SCOPE));
  let other: string;
  if (isFingerprintedChatGptScope(scope)) {
    other = LEGACY_CHATGPT_SCOPE;
    if (!isHeader(legacy)) return new Set();
  } else if (scope === LEGACY_CHATGPT_SCOPE && isHeader(legacy) && legacy.accountLease) {
    other = fingerprintedChatGptScope(legacy.accountLease.value);
    if (!isHeader(await store.load(stateKey('chatgpt', other)))) return new Set();
  } else {
    return new Set();
  }
  const debts = await readDebtSet('chatgpt', other);
  if (debts === null) return null;
  const lease = isHeader(legacy) ? legacy.accountLease : undefined;
  const elsewhere = other === LEGACY_CHATGPT_SCOPE && lease !== undefined && fingerprintedChatGptScope(lease.value) !== scope;
  return new Set(elsewhere ? debts.archived : [...debts.pending, ...debts.archived]);
}
