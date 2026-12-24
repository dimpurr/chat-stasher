/**
 * Two faults found in a live profile's stored state (2026-12-24): a registry row
 * lost to a concurrent write, and the "workspace unknown" placeholder turned into
 * what looks like an account. Synthetic data only.
 */
import { describe, expect, it } from 'vitest';
import { loadTargets, rememberTarget, forgetTarget, BACKFILL_TARGETS_KEY } from '../lib/backfill/alarm';
import { migrateChatGptWorkspaceScopes } from '../lib/backfill/chatgpt-scope-migration';
import { memoryStore } from '../lib/backfill/store';

const row = (platform: string, scope = 'default') => ({ platform, origin: `https://${platform}.example`, scope, at: 1 });

describe('the target registry', () => {
  it('keeps every row when writes overlap', async () => {
    const store = memoryStore();
    await rememberTarget(store, row('chatgpt'));
    await Promise.all([rememberTarget(store, row('gemini')), rememberTarget(store, row('claude')), rememberTarget(store, row('grok'))]);
    expect((await loadTargets(store)).map((t) => t.platform).sort()).toEqual(['chatgpt', 'claude', 'gemini', 'grok']);
  });

  it('keeps a row added while another is being removed', async () => {
    const store = memoryStore();
    await rememberTarget(store, row('chatgpt'));
    await Promise.all([rememberTarget(store, row('gemini')), forgetTarget(store, 'chatgpt', 'default')]);
    expect((await loadTargets(store)).map((t) => t.platform)).toEqual(['gemini']);
  });
});

describe('the workspace-unknown placeholder', () => {
  it.each(['chatgpt:!workspace-unresolved', 'chatgpt:!workspace-ambiguous'])('%s is never fingerprinted as an account', async (scope) => {
    const store = memoryStore();
    await store.save(BACKFILL_TARGETS_KEY, [row('chatgpt', scope)]);
    await migrateChatGptWorkspaceScopes(store);
    expect((await store.load(BACKFILL_TARGETS_KEY) as Array<{ scope: string }>)[0]!.scope).toBe(scope);
  });
});
