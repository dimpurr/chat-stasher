import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { CATALOGS, catalogFetch, withI18n, type TestLocale } from './i18n-harness';
import type { HaltRecord } from '../lib/backfill/types';

const NOW = Date.parse('2026-10-04T12:00:00.000Z');

function halt(reason: string, detail = 'synthetic detail', extra: Partial<HaltRecord> = {}): HaltRecord {
  return { reason: reason as HaltRecord['reason'], at: NOW, detail, ...extra };
}

function catalogText(locale: TestLocale, key: string): string {
  return CATALOGS[locale][key.replaceAll('.', '_')]!.message;
}

async function useLocale(locale: TestLocale) {
  const i18n = await import('../lib/i18n');
  await i18n.applyUiLocale(locale);
  const { haltNote } = await import('../lib/halt-note');
  return haltNote;
}

beforeEach(() => {
  vi.resetModules();
  vi.unstubAllGlobals();
  const fakeBrowser = withI18n({
    runtime: { id: 'halt-note-edge-test' },
    storage: { local: { async get(query: Record<string, unknown>) { return { ...query }; }, async set() {} } },
  });
  vi.stubGlobal('browser', fakeBrowser);
  vi.stubGlobal('chrome', fakeBrowser);
  vi.stubGlobal('fetch', catalogFetch());
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe.each(['en', 'zh_CN'] as const)('haltNote (%s)', (locale) => {
  it('returns null when there is no halt record', async () => {
    const haltNote = await useLocale(locale);
    expect(haltNote(null, 'chatgpt', 0, NOW)).toBeNull();
  });

  it('maps unsupported-platform and preserves an empty detail boundary', async () => {
    const haltNote = await useLocale(locale);
    const note = haltNote(halt('unsupported-platform', ''), 'synthetic-platform', 0, NOW)!;
    // Full equality with the catalog's own placeholders filled: pins the
    // sentence, the platform interpolation, and the empty detail boundary
    // together — and a reworded message cannot break it the way a
    // hardcoded opening phrase did when W426 reworded this sentence.
    expect(note).toBe(
      catalogText(locale, 'popup.notes.halted.unsupportedPlatform')
        .replaceAll('{platform}', 'synthetic-platform')
        .replaceAll('{detail}', ''),
    );
    expect(note).not.toContain('synthetic detail');
    expect(note).not.toContain('undefined');
  });

  it('maps auth-refused with its own message, interpolation, and rounded retry time', async () => {
    const haltNote = await useLocale(locale);
    const note = haltNote(halt('auth-refused', 'synthetic auth detail', {
      attempts: 3,
      retryAt: NOW + 60_001,
    }), 'synthetic-platform', 0, NOW)!;
    // Full equality with the catalog's placeholders filled: the sentence,
    // both interpolations, the attempt count, and the retry minute a
    // 60_001ms backoff rounds up to — one assertion, with the expected
    // text derived from the catalog so no locale's wording is hardcoded
    // here (T5: Chinese lives in zh_CN.yml only).
    expect(note).toBe(
      catalogText(locale, 'popup.notes.halted.authRefused')
        .replaceAll('{platform}', 'synthetic-platform')
        .replaceAll('{detail}', 'synthetic auth detail')
        .replaceAll('{minutes}', '2')
        .replaceAll('{attempts}', '3'),
    );
  });

  it('maps refused-unknown separately from auth-refused', async () => {
    const haltNote = await useLocale(locale);
    const note = haltNote(halt('refused-unknown', 'synthetic code 91', {
      attempts: 2,
      retryAt: NOW + 1,
    }), 'synthetic-platform', 0, NOW)!;
    // Full equality with the catalog's placeholders filled. Equality
    // with this sentence is also the separation from auth-refused:
    // the login remedy that sentence carries would make the two
    // rendered messages differ, and this assertion would fail.
    expect(note).toBe(
      catalogText(locale, 'popup.notes.halted.refusedUnknown')
        .replaceAll('{platform}', 'synthetic-platform')
        .replaceAll('{detail}', 'synthetic code 91')
        .replaceAll('{minutes}', '1')
        .replaceAll('{attempts}', '2'),
    );
  });

  it('maps other transient reasons to the waiting sentence and pins retry-minute boundaries', async () => {
    const haltNote = await useLocale(locale);
    const reason = 'transport-error';
    const render = (retryAt?: number) => haltNote(halt(reason, 'synthetic transport detail', {
      attempts: 4,
      ...(retryAt === undefined ? {} : { retryAt }),
    }), 'synthetic-platform', 0, NOW)!;
    // The whole rendered sentence with the retry minute as the only
    // variable: full equality pins the boundary rounding (a
    // millisecond into the future already rounds up to a whole
    // minute) and every interpolation at once, and the expected
    // text comes from the catalog so no locale's wording is
    // hardcoded here (T5: Chinese lives in zh_CN.yml only).
    const rendered = (minutes: number) =>
      catalogText(locale, 'popup.notes.halted.waitingRetry')
        .replaceAll('{reason}', reason)
        .replaceAll('{minutes}', String(minutes))
        .replaceAll('{attempts}', '4')
        .replaceAll('{detail}', 'synthetic transport detail');

    expect(render()).toBe(rendered(0));
    expect(render(NOW - 1)).toBe(rendered(0));
    expect(render(NOW)).toBe(rendered(0));
    expect(render(NOW + 1)).toBe(rendered(1));
    expect(render(NOW + 60_000)).toBe(rendered(1));
    expect(render(NOW + 60_001)).toBe(rendered(2));
  });

  it.each([
    ['org-ambiguous', 'chatgpt', 'workspaceAmbiguous'],
    ['org-unresolved', 'chatgpt', 'workspaceUnresolved'],
    ['org-ambiguous', 'claude', 'orgAmbiguous'],
    ['org-unresolved', 'claude', 'orgUnresolved'],
  ])('maps %s on %s to the matching organization sentence', async (reason, platform, key) => {
    const haltNote = await useLocale(locale);
    const note = haltNote(halt(reason, 'synthetic resolver detail'), platform, 0, NOW)!;
    // Full equality, not a prefix: three of the four English sentences open with
    // the same words, so a prefix check would pass even if the mappings were
    // swapped (the W500 review's Low finding).
    expect(note).toBe(catalogText(locale, `popup.notes.halted.${key}`));
    expect(note).not.toContain('synthetic resolver detail');
  });

  it('maps account-changed without describing it as an automatic retry', async () => {
    const haltNote = await useLocale(locale);
    const note = haltNote(halt('account-changed', 'synthetic account detail'), 'claude', 0, NOW)!;
    // Full equality with the catalog's placeholder filled. Equality
    // with this sentence is also the proof it is not the waiting
    // sentence: the backoff wording that one carries would differ
    // from this text.
    expect(note).toBe(
      catalogText(locale, 'popup.notes.halted.accountChanged')
        .replaceAll('{detail}', 'synthetic account detail'),
    );
  });

  it('maps detail-unsupported and interpolates the pending count, including zero', async () => {
    const haltNote = await useLocale(locale);
    const note = haltNote(halt('detail-unsupported', 'synthetic detail capability'), 'synthetic-platform', 0, NOW)!;
    expect(note).toContain(catalogText(locale, 'popup.notes.halted.detailUnsupported').split('{platform}')[0]!.trim());
    expect(note).toContain('synthetic-platform');
    expect(note).toContain('0');
    expect(note).toContain('synthetic detail capability');
  });

  it('uses the generic fallback for an unrecognized reason', async () => {
    const haltNote = await useLocale(locale);
    const note = haltNote(halt('future-reason', 'synthetic future detail'), 'claude', 0, NOW)!;
    expect(note).toContain(catalogText(locale, 'popup.notes.halted.other').split('{reason}')[0]!.trim());
    expect(note).toContain('future-reason');
    expect(note).toContain('synthetic future detail');
  });
});
