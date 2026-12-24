/**
 * Which ChatGPT account this tab's requests speak for, as the bridge knows it.
 *
 * The page's own requests carry `ChatGPT-Account-Id`, and that is preferred. A tab
 * that has sent nothing since the bridge began listening (just loaded, just
 * cleared, idle since an install) would otherwise have no identity, so the
 * account id is then read from the session the same requests authenticate with.
 * Either way the value fingerprinted is the value sent, so what comes back can
 * only be filed under the account it was asked for.
 */
import { chatGptAccountIdHeaderValue } from './contract';
import {
  observeChatGptWorkspaceFingerprint,
  resolveChatGptWorkspace,
  type ChatGptWorkspaceObservation,
  type ChatGptWorkspaceResolution,
} from './backfill/chatgpt-workspace';
import type { AccountIdentity } from './backfill/types';

/** A session that named no account is not asked again sooner than this. */
export const CHATGPT_SESSION_RETRY_MS = 30_000;

export interface ChatGptAccountTrackerDeps {
  fingerprint(accountId: string): Promise<AccountIdentity | null>;
  readSessionAccountId(): Promise<string | null>;
  now?(): number;
}

export function createChatGptAccountTracker(deps: ChatGptAccountTrackerDeps) {
  const now = deps.now ?? Date.now;
  let observation: ChatGptWorkspaceObservation = { identities: [] };
  let raw: string | null = null;
  let generation = 0;
  let fromSession = false;
  let sessionAskedAt = -Infinity;
  let pending: Promise<void> = Promise.resolve();

  const reset = (): void => {
    generation += 1;
    raw = null;
    fromSession = false;
    observation = { identities: [] };
  };

  const set = (next: string): void => {
    if (next !== raw) generation += 1;
    raw = next;
    const at = generation;
    pending = deps.fingerprint(next).then((identity) => {
      if (at !== generation || raw === null || !identity) return;
      observation = observeChatGptWorkspaceFingerprint(observation, identity);
    }).catch(() => undefined);
  };

  /** Make sure there is a header to send, and wait for its fingerprint. */
  const ensure = async (): Promise<void> => {
    await pending;
    if (observation.identities.length > 0) return;
    if (raw === null) {
      if (now() - sessionAskedAt < CHATGPT_SESSION_RETRY_MS) return;
      sessionAskedAt = now();
      const id = chatGptAccountIdHeaderValue(await deps.readSessionAccountId());
      // The page may have spoken while the session was read; it wins.
      if (raw === null && id !== null) {
        set(id);
        fromSession = true;
      }
    } else {
      set(raw);
    }
    await pending;
  };

  return {
    /** A page request was seen: its account header, or null when a route that needs one had none. */
    observe(accountId: string | null): void {
      const next = accountId === null ? null : chatGptAccountIdHeaderValue(accountId);
      if (next === null) {
        reset();
        sessionAskedAt = -Infinity;
        return;
      }
      if (fromSession && next !== raw) reset();
      fromSession = false;
      set(next);
    },
    clear(): void {
      reset();
      sessionAskedAt = -Infinity;
    },
    ensure,
    header: (): { value: string | null; generation: number } => ({ value: raw, generation }),
    async resolve(): Promise<ChatGptWorkspaceResolution> {
      await ensure();
      return resolveChatGptWorkspace(observation);
    },
  };
}
