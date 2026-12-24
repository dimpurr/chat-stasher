/**
 * What the extension's Errors list is for: faults. A response on a shared route
 * that was never a conversation is not one. Synthetic data only.
 */
import { afterEach, describe, expect, it, vi } from 'vitest';
import { installPageFetchHook, PAGE_HOOK_OPTIONS } from '../lib/page-hook';

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function warningsFor(origin: string, url: string, body: string): Promise<unknown[][]> {
  const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
  const win: any = {
    location: { origin, href: `${origin}/` },
    fetch: async () => new Response(body, { status: 200 }),
    addEventListener() {},
    postMessage() {},
  };
  vi.stubGlobal('window', win);
  installPageFetchHook(PAGE_HOOK_OPTIONS);
  // Gemini's route is POSTed; the others are read with GET.
  await win.fetch(origin + url, { method: origin.includes('gemini') ? 'POST' : 'GET' });
  await new Promise((resolve) => setTimeout(resolve, 0));
  return warn.mock.calls;
}

const BATCH = '/_/BardChatUi/data/batchexecute';

describe('quiet, because it is expected', () => {
  it('another Gemini RPC on the shared route', async () => {
    expect(await warningsFor('https://gemini.google.com', `${BATCH}?rpcids=otherRpc&rt=c`, ')]}\'')).toEqual([]);
  });

  it('a ChatGPT sub-route of a conversation', async () => {
    expect(await warningsFor('https://chatgpt.com',
      '/backend-api/conversation/a1b2c3d4-5e6f-4a7b-8c9d-0e1f2a3b4c5d/stream_status', '{}')).toEqual([]);
  });
});

describe('still said, because it may be a fault', () => {
  it('the conversation RPC answering in another shape', async () => {
    expect(await warningsFor('https://gemini.google.com', `${BATCH}?rpcids=hNvQHb&rt=c`, 'nothing')).toHaveLength(1);
  });

  it('a conversation itself in another shape', async () => {
    expect(await warningsFor('https://chatgpt.com',
      '/backend-api/conversation/a1b2c3d4-5e6f-4a7b-8c9d-0e1f2a3b4c5d', '{}')).toHaveLength(1);
  });
});
