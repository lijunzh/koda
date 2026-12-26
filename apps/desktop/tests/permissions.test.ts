import { describe, expect, it } from 'vitest';
import { pageMayUse } from '../src/main/permissions';

const ORIGIN = 'app://koda';

describe('pageMayUse', () => {
  it("lets the app's page write the clipboard, as its Copy buttons do", () => {
    // A request names the page's URL; a check names its origin.
    expect(pageMayUse('clipboard-sanitized-write', 'app://koda/index.html', ORIGIN)).toBe(true);
    expect(pageMayUse('clipboard-sanitized-write', 'app://koda', ORIGIN)).toBe(true);
  });

  it('refuses every other permission to the page, reading the clipboard included', () => {
    for (const permission of ['clipboard-read', 'media', 'geolocation', 'notifications', 'openExternal', 'fullscreen']) {
      expect(pageMayUse(permission, 'app://koda/index.html', ORIGIN)).toBe(false);
    }
  });

  it('lets the page use the microphone alone, and only where dictation is offered', () => {
    const page = 'app://koda/index.html';
    const audio = { isMainFrame: true, mediaTypes: ['audio'] };
    expect(pageMayUse('media', page, ORIGIN, audio, true)).toBe(true);
    // A check says it in another field than a request.
    expect(pageMayUse('media', ORIGIN, ORIGIN, { isMainFrame: true, mediaType: 'audio' }, true)).toBe(true);
    for (const [url, asked, offered] of [
      [page, audio, false],
      ['https://example.com/', audio, true],
      [page, { ...audio, isMainFrame: false }, true],
      [page, { isMainFrame: true, mediaTypes: ['audio', 'video'] }, true],
      [page, { isMainFrame: true, mediaTypes: ['video'] }, true],
      [page, { isMainFrame: true, mediaType: 'video' }, true],
      [page, { isMainFrame: true, mediaTypes: [] }, true],
      [page, { isMainFrame: true }, true],
    ] as const) {
      expect(pageMayUse('media', url, ORIGIN, asked, offered), JSON.stringify([url, asked, offered])).toBe(false);
    }
  });

  it('refuses the clipboard to anything but the page', () => {
    for (const url of ['https://example.com/', 'app://kodax/index.html', 'app://koda.evil/', 'file:///tmp/page.html', '']) {
      expect(pageMayUse('clipboard-sanitized-write', url, ORIGIN)).toBe(false);
    }
  });
});
