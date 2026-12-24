/**
 * Claude live capture on the new claude.ai interface (2026-12-24).
 *
 * That interface loads a conversation over binary RPC (`/claudeai-rpc/…`) and makes
 * no REST GET for it, so the passive hook has nothing to read. The page hook reports
 * that an RPC happened (never its bytes) and the bridge reads the REST detail itself.
 * All ids and bodies are synthetic, in the measured key shape.
 */
import { afterEach, describe, expect, it, vi } from 'vitest';
import { CAPTURE_MESSAGE } from '../lib/contract';
import { installPageFetchHook, PAGE_HOOK_OPTIONS } from '../lib/page-hook';
import { withI18n } from './i18n-harness';

const ORIGIN = 'https://claude.ai';
const ORG = '11111111-2222-4333-8444-555555555555';
const CONV = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee';
const OTHER = 'ffffffff-bbbb-4ccc-8ddd-eeeeeeeeeeee';
const RPC = '/claudeai-rpc/anthropic.bard.api.v1alpha.ConversationService';
const RPC_SEEN = '__chat_stasher_claude_rpc__';
const detailUrl = (id: string) =>
  `${ORIGIN}/api/organizations/${ORG}/chat_conversations/${id}?tree=True&rendering_mode=messages&render_all_tools=true`;

function body(id: string, turns: Array<'human' | 'assistant'>, text = 'synthetic') {
  return JSON.stringify({
    uuid: id,
    current_leaf_message_uuid: `m${turns.length}`,
    chat_messages: turns.map((sender, i) => ({ uuid: `m${i + 1}`, sender, text: `${text}-${i}` })),
  });
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.resetModules();
});

describe('page hook: an RPC on claude.ai is reported without its bytes', () => {
  it('reports StreamTimeline and PerformAction, and nothing else', async () => {
    const posted: any[] = [];
    const fakeWindow: any = {
      location: { origin: ORIGIN, href: `${ORIGIN}/chat/${CONV}` },
      fetch: async () => new Response('\u0000binary', { status: 200 }),
      addEventListener() {},
      postMessage(message: unknown) { posted.push(message); },
    };
    vi.stubGlobal('window', fakeWindow);
    installPageFetchHook(PAGE_HOOK_OPTIONS);
    await fakeWindow.fetch(`${ORIGIN}${RPC}/StreamTimeline`, { method: 'POST', body: 'x' });
    await fakeWindow.fetch(`${ORIGIN}${RPC}/PerformAction`, { method: 'POST', body: 'x' });
    await fakeWindow.fetch(`${ORIGIN}/api/organizations/${ORG}`);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(posted.filter((m) => m.type === RPC_SEEN)).toEqual([
      { type: RPC_SEEN, action: false },
      { type: RPC_SEEN, action: true },
    ]);
    expect(posted.filter((m) => m.type === CAPTURE_MESSAGE)).toHaveLength(0);
  });
});

async function bridge(options: { path?: string; answer?: (url: string) => { status: number; text: string } } = {}) {
  vi.useFakeTimers();
  vi.stubGlobal('defineContentScript', (config: unknown) => config);
  const listeners: Array<(event: unknown) => void> = [];
  const detailGets: string[] = [];
  const captured: any[] = [];
  const location = { origin: ORIGIN, pathname: options.path ?? `/chat/${CONV}`, get href() { return `${ORIGIN}${this.pathname}`; } };
  const fetchImpl = async (input: unknown) => {
    const url = String(input);
    if (url.includes('/chat_conversations/')) {
      detailGets.push(url);
      const reply = options.answer?.(url) ?? { status: 200, text: body(CONV, ['human', 'assistant']) };
      return new Response(reply.text, { status: reply.status });
    }
    return new Response('{}', { status: 200 });
  };
  const win = {
    location,
    fetch: fetchImpl,
    addEventListener(name: string, fn: (event: unknown) => void) { if (name === 'message') listeners.push(fn); },
    removeEventListener() {},
    postMessage() {},
  };
  vi.stubGlobal('window', win);
  vi.stubGlobal('fetch', fetchImpl);
  vi.stubGlobal('document', {
    cookie: `lastActiveOrg=${ORG}`,
    documentElement: { appendChild() {} },
    createElement: () => ({ textContent: '', remove() {} }),
    visibilityState: 'visible' as const,
    addEventListener() {},
  });
  const api = withI18n({
    runtime: {
      id: 'mock-extension-id',
      onMessage: { addListener() {} },
      async sendMessage(message: any) {
        if (message?.type === 'chat-captured') captured.push(message.payload);
        return undefined;
      },
    },
  });
  vi.stubGlobal('browser', api);
  vi.stubGlobal('chrome', api);
  vi.spyOn(console, 'warn').mockImplementation(() => undefined);
  const mod = await import('../entrypoints/dw-bridge.content');
  (mod.default as { main(): void }).main();

  const post = (data: unknown) => {
    for (const fn of listeners) fn({ source: win, origin: ORIGIN, data });
  };
  return {
    detailGets,
    captured,
    location,
    rpc: (action = false) => post({ type: RPC_SEEN, action }),
    pageCapture: (id: string) => post({
      type: CAPTURE_MESSAGE,
      payload: {
        url: detailUrl(id), method: 'GET', status: 200, text: body(id, ['human', 'assistant']),
        pageUrl: `${ORIGIN}/chat/${id}`, capturedAt: Date.now(),
      },
    }),
    run: (ms: number) => vi.advanceTimersByTimeAsync(ms),
  };
}

describe('bridge: the conversation on screen is read over REST when the page does not', () => {
  it('fetches the backfill’s own detail URL once per opened conversation', async () => {
    const b = await bridge();
    b.rpc();
    await b.run(10_000);
    b.rpc();
    await b.run(600_000);
    expect(b.detailGets).toEqual([detailUrl(CONV)]);
    expect(b.captured.map((c) => c.url)).toEqual([detailUrl(CONV)]);
  });

  it('the classic interface makes no RPC, so nothing is fetched or captured twice', async () => {
    const b = await bridge();
    b.pageCapture(CONV);
    await b.run(600_000);
    expect(b.detailGets).toEqual([]);
    expect(b.captured).toHaveLength(1);
  });

  it('does not fetch a conversation the page has just read over REST itself', async () => {
    const b = await bridge();
    b.pageCapture(CONV);
    b.rpc();
    await b.run(600_000);
    expect(b.detailGets).toEqual([]);
  });

  it('follows in-page navigation, and skips conversations passed over quickly', async () => {
    const b = await bridge({ path: '/new' });
    b.rpc();
    await b.run(5_000);
    b.location.pathname = `/chat/${OTHER}`;
    await b.run(1_500);
    b.location.pathname = `/chat/${CONV}`;
    await b.run(10_000);
    expect(b.detailGets).toEqual([detailUrl(CONV)]);
  });

  it('after a send, waits for quiet, re-reads with backoff until two reads agree on a reply', async () => {
    let turns: Array<'human' | 'assistant'> = ['human', 'assistant'];
    let text = 'old';
    const b = await bridge({ answer: () => ({ status: 200, text: body(CONV, turns, text) }) });
    b.rpc();
    await b.run(10_000);
    expect(b.detailGets).toHaveLength(1);
    turns = [...turns, 'human'];
    text = 'new';
    b.rpc(true);
    for (let i = 0; i < 10; i += 1) { b.rpc(); await b.run(1_000); }
    expect(b.detailGets).toHaveLength(1);       // no storm while the stream runs
    await b.run(10_000);
    expect(b.detailGets).toHaveLength(2);       // the question, no reply yet
    await b.run(31_000);
    expect(b.detailGets).toHaveLength(3);       // still no reply: not settled
    turns = [...turns, 'assistant'];
    await b.run(61_000);
    await b.run(121_000);
    expect(b.detailGets).toHaveLength(5);       // reply read twice, then settled
    await b.run(3_600_000);
    expect(b.detailGets).toHaveLength(5);
    // Only a changed body is delivered.
    expect(b.captured).toHaveLength(3);
  });

  it('gives up after a bounded number of reads if it never settles', async () => {
    let n = 0;
    const b = await bridge({ answer: () => ({ status: 200, text: body(CONV, ['human', 'assistant'], `v${n++}`) }) });
    b.rpc(true);
    await b.run(3_600_000);
    expect(b.detailGets.length).toBeGreaterThan(2);
    expect(b.detailGets.length).toBeLessThanOrEqual(7);
  });

  it.each([401, 403, 429])('stops for the life of the page on HTTP %i', async (status) => {
    const b = await bridge({ answer: () => ({ status, text: '{}' }) });
    b.rpc();
    await b.run(10_000);
    b.location.pathname = `/chat/${OTHER}`;
    b.rpc(true);
    await b.run(3_600_000);
    expect(b.detailGets).toHaveLength(1);
    expect(b.captured).toHaveLength(0);
  });
});
