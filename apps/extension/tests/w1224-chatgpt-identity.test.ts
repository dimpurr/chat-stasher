/**
 * The ChatGPT account identity on an ordinary open tab (2026-12-24): a ledger
 * halted for good on one missed observation. Synthetic ids only.
 */
import { describe, expect, it } from 'vitest';
import { createChatGptAccountTracker } from '../lib/chatgpt-account';
import { readChatGptSessionAccountId } from '../lib/platform-auth';
import { runBackfill, type HttpResponse } from '../lib/backfill/engine';
import { memoryStore } from '../lib/backfill/store';
import { fingerprintedChatGptScope } from '../lib/backfill/chatgpt-workspace';
import { haltClassOf, type AccountIdentity } from '../lib/backfill/types';

const identityOf = (id: string) => ({
  value: (id === 'acct-a' ? 'a' : 'b').repeat(64), saltId: 's', source: 'request-header-chatgpt-account-id',
}) as AccountIdentity;

function tracker(session: () => string | null) {
  let t = 1_000_000;
  const reads: number[] = [];
  const it = createChatGptAccountTracker({
    fingerprint: async (id) => identityOf(id),
    readSessionAccountId: async () => { reads.push(t); return session(); },
    now: () => t,
  });
  return { it, reads, later: (ms: number) => { t += ms; } };
}

describe('the account tracker', () => {
  it('learns the account from the session when the page has sent nothing yet', async () => {
    const { it: account } = tracker(() => 'acct-a');
    expect(await account.resolve()).toMatchObject({ ok: true, identity: identityOf('acct-a'), observed: true });
    expect(account.header().value).toBe('acct-a');
  });

  it('prefers what the page sends, and a different value replaces the session one', async () => {
    const { it: account, reads } = tracker(() => 'acct-a');
    await account.resolve();
    account.observe('acct-b');
    expect(await account.resolve()).toMatchObject({ ok: true, identity: identityOf('acct-b') });
    expect(account.header().value).toBe('acct-b');
    expect(reads).toHaveLength(1);
  });

  it('does not ask the session when the page already said', async () => {
    const { it: account, reads } = tracker(() => 'acct-a');
    account.observe('acct-b');
    expect(await account.resolve()).toMatchObject({ identity: identityOf('acct-b') });
    expect(reads).toHaveLength(0);
  });

  it('two accounts from the page stay ambiguous', async () => {
    const { it: account } = tracker(() => 'acct-a');
    account.observe('acct-a');
    await account.resolve();
    account.observe('acct-b');
    expect(await account.resolve()).toMatchObject({ ok: false, reason: 'workspace-ambiguous' });
  });

  it('a signed-out session is unknown, and is asked again later, not at once', async () => {
    let signedIn: string | null = null;
    const { it: account, reads, later } = tracker(() => signedIn);
    expect(await account.resolve()).toMatchObject({ ok: false, reason: 'workspace-unresolved' });
    await account.resolve();
    expect(reads).toHaveLength(1);
    signedIn = 'acct-a';
    later(60_000);
    expect(await account.resolve()).toMatchObject({ ok: true });
  });

  it('after a clear the account is established again', async () => {
    const { it: account } = tracker(() => 'acct-a');
    await account.resolve();
    account.clear();
    expect(account.header().value).toBeNull();
    expect(await account.resolve()).toMatchObject({ ok: true });
  });

  it('reads only the account id from the session', async () => {
    const id = await readChatGptSessionAccountId('https://chatgpt.com', async (url) => {
      expect(url).toBe('https://chatgpt.com/api/auth/session');
      return { status: 200, text: async () => JSON.stringify({ accessToken: 'synthetic', account: { id: 'acct-a' } }) };
    });
    expect(id).toBe('acct-a');
    expect(await readChatGptSessionAccountId('https://chatgpt.com', async () => ({ status: 200, text: async () => '{}' }))).toBeNull();
  });
});

describe('a ledger that could not learn the account waits', () => {
  const scope = fingerprintedChatGptScope('a'.repeat(64));
  async function ledger(identity: () => AccountIdentity | null, request?: () => never) {
    let t = Date.parse('2026-12-24T00:00:00.000Z');
    const clock = { now: () => t, async sleep(ms: number) { t += ms; } };
    const asked: string[] = [];
    const http = Object.assign(async (url: string): Promise<HttpResponse> => {
      asked.push(url);
      request?.();
      return { status: 200, text: JSON.stringify({ items: [], total: 0 }), chatgptAccountIdentity: identityOf('acct-a') };
    }, { chatgptAccountIdentity: async () => identity() });
    const store = memoryStore();
    const tick = () => {
      t += 3 * 60 * 60_000;
      return runBackfill({ platform: 'chatgpt', origin: 'https://chatgpt.com', scope, store, http, clock });
    };
    return { tick, asked };
  }

  it.each(['org-unresolved', 'org-ambiguous', 'chatgpt-account-header-unavailable'])(
    'a request refused with %s is retried, with no suspension', async (why) => {
      let miss = true;
      const l = await ledger(() => identityOf('acct-a'), (() => { if (miss) throw new Error(why); }) as () => never);
      let report = await l.tick();
      expect(report.halted?.reason).toBe('identity-unobserved');
      expect(haltClassOf(report.halted!.reason)).toBe('transient');
      expect(report.halted?.retryAt).toBeDefined();
      expect(report.state.suspended).toBeUndefined();
      miss = false;
      report = await l.tick();
      expect(report.halted).toBeNull();
    });

  it('no identity at the start asks nothing and tries again', async () => {
    let known: AccountIdentity | null = null;
    const l = await ledger(() => known);
    let report = await l.tick();
    expect(l.asked).toHaveLength(0);
    expect(report.halted?.reason).toBe('identity-unobserved');
    expect(report.state.suspended).toBeUndefined();
    known = identityOf('acct-a');
    report = await l.tick();
    expect(l.asked.length).toBeGreaterThan(0);
    expect(report.halted).toBeNull();
  });
});
