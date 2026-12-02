// Import cookies' reading side (`main/browser-import.ts`), on stand-in
// Chrome and Firefox profiles: finding the profiles, listing sites,
// decrypting Chrome's cookies with the Keychain password, and turning them
// into what Electron sets, with Claude's 30-day cap.
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  cookieKey,
  cookieRows,
  chromiumVersion,
  decrypt,
  hostRows,
  importMessages,
  iniSections,
  listProfiles,
  type Profile,
  sensitive,
  siteOf,
  sitesOf,
  toCookie,
  under,
  withCopy,
} from '../src/main/browser-import';
import { chromeProfile, encrypt, firefoxProfile } from './browser-fixtures';
import { scratch } from './helpers';

const PASSWORD = 'test-safe-storage';
const now = Date.now() / 1000;

function fixtures() {
  const support = path.join(scratch(), 'Application Support');
  chromeProfile(support, PASSWORD, [
    { host: '.example.com', name: 'sid', value: 'secret-1', secure: true, httpOnly: true, expires: now + 400 * 86_400, sameSite: 1 },
    { host: 'app.example.com', name: 'pref', value: 'dark', expires: now + 3600, lastAccess: now - 10 },
    { host: 'old.example.com', name: 'gone', value: 'x', expires: now - 60 },
    { host: 'news.org', name: 'visit', value: 'y', lastAccess: now - 86_400 },
    { host: 'embed.net', name: 'third', value: 'z', expires: now + 60, topFrame: 'https://news.org' },
  ]);
  firefoxProfile(support, [{ host: '.mozilla.org', name: 'fx', value: 'plain', secure: true, sameSite: 2 }]);
  return support;
}

describe('listProfiles', () => {
  it('finds Chrome’s profiles from Local State and Firefox’s from profiles.ini', async () => {
    const support = fixtures();
    const found = (await listProfiles({ support })) as Profile[];
    expect(found.map((p) => [p.id, p.name, p.browserName, p.lastUsed])).toEqual([
      ['chrome:Default', 'Person 1', 'Google Chrome', true],
      ['firefox:abcd1234.default-release', 'default-release', 'Firefox', true],
    ]);
  });

  it('finds nothing where no browser is', async () => {
    expect(await listProfiles({ support: scratch() })).toEqual([]);
  });

  it('reads profiles.ini’s sections', () => {
    const s = iniSections('[Profile0]\nName=a\nPath=Profiles/x\n\n[General]\nVersion=2\n');
    expect(s.get('Profile0')?.get('Path')).toBe('Profiles/x');
  });
});

describe('a Chrome profile', () => {
  it('lists sites with live, first-party cookies, grouped and newest first', async () => {
    const support = fixtures();
    const [chrome] = (await listProfiles({ support })) as Profile[];
    const rows = await withCopy(chrome.cookies, (db) => hostRows(db, 'chrome'));
    const sites = sitesOf(rows);
    expect(sites.map((s) => [s.site, s.cookieCount])).toEqual([
      ['example.com', 2],
      ['news.org', 1],
    ]);
    expect(sites[0].hostKeys.sort()).toEqual(['.example.com', 'app.example.com']);
    // The page's own site comes first.
    expect(sitesOf(rows, 'www.news.org')[0].site).toBe('news.org');
  });

  it('decrypts with the Keychain password and checks the host hash', async () => {
    const support = fixtures();
    const [chrome] = (await listProfiles({ support })) as Profile[];
    const key = cookieKey(PASSWORD);
    const { version, rows } = await withCopy(chrome.cookies, (db) => ({
      version: chromiumVersion(db),
      rows: cookieRows(db, 'chrome', ['.example.com', 'app.example.com']),
    }));
    expect(version).toBe(24);
    expect(rows.map((r) => decrypt(r, key, version)).sort()).toEqual(['dark', 'secret-1']);
    expect(rows.map((r) => decrypt(r, cookieKey('wrong'), version))).toEqual([null, null]);
    // A value moved to another host fails its hash.
    expect(decrypt({ host_key: 'evil.com', value: '', encrypted_value: encrypt(PASSWORD, 'app.example.com', 'v') }, key, 24)).toBeNull();
    expect(decrypt({ host_key: 'a', value: 'plain', encrypted_value: new Uint8Array() }, null, 24)).toBe('plain');
  });

  it('sets a cookie as Electron takes it, living at most 30 days', async () => {
    const support = fixtures();
    const [chrome] = (await listProfiles({ support })) as Profile[];
    const rows = await withCopy(chrome.cookies, (db) => cookieRows(db, 'chrome', ['.example.com', 'app.example.com']));
    const sid = rows.find((r) => r.name === 'sid')!;
    const c = toCookie(sid, 'secret-1', now);
    expect(c).toMatchObject({ url: 'https://example.com/', domain: '.example.com', secure: true, httpOnly: true, sameSite: 'lax', path: '/' });
    expect(c.expirationDate).toBeCloseTo(now + 30 * 86_400, 0);
    const pref = toCookie(rows.find((r) => r.name === 'pref')!, 'dark', now);
    expect(pref.domain).toBeUndefined();
    expect(pref.url).toBe('http://app.example.com/');
    expect(pref.expirationDate).toBeLessThan(now + 3700);
  });
});

describe('a Firefox profile', () => {
  it('reads plain cookies, milliseconds and SameSite as Firefox stores them', async () => {
    const support = fixtures();
    const fx = ((await listProfiles({ support })) as Profile[]).find((p) => p.browser === 'firefox')!;
    const rows = await withCopy(fx.cookies, (db) => cookieRows(db, 'firefox', ['.mozilla.org']));
    expect(rows).toHaveLength(1);
    const c = toCookie(rows[0], decrypt(rows[0], null, 0)!, now);
    expect(c).toMatchObject({ value: 'plain', domain: '.mozilla.org', sameSite: 'strict', secure: true });
    expect(c.expirationDate).toBeGreaterThan(now + 3600);
  });
});

describe('sites', () => {
  it('groups a host under its site, a country’s second level included', () => {
    expect(siteOf('.mail.google.com')).toBe('google.com');
    expect(siteOf('www.bbc.co.uk')).toBe('bbc.co.uk');
    expect(siteOf('localhost')).toBe('localhost');
    expect(siteOf('127.0.0.1')).toBe('127.0.0.1');
    expect(under('.a.example.com', 'example.com')).toBe(true);
    expect(under('badexample.com', 'example.com')).toBe(false);
  });

  it('marks banks and payments, and sign-in providers, as Claude does', () => {
    expect(sensitive('chase.com', ['secure.chase.com'])).toBe('payments');
    expect(sensitive('paypal.com', ['www.paypal.com'])).toBe('payments');
    expect(sensitive('google.com', ['mail.google.com'])).toBe('sign-in');
    expect(sensitive('example.com', ['login.example.com'])).toBe('sign-in');
    expect(sensitive('github.com', ['github.com'])).toBeNull();
  });
});

describe('importMessages', () => {
  it('says what came in, in Claude’s words', () => {
    expect(importMessages([{ site: 'a.com', imported: 2, failed: 0 }], 'Google Chrome', true, true)).toEqual(['Imported cookies and site data for 1 site.']);
    expect(
      importMessages(
        [
          { site: 'a.com', imported: 2, failed: 1 },
          { site: 'b.com', imported: 1, failed: 0 },
        ],
        'Google Chrome',
        false,
        false,
      ),
    ).toEqual(['Imported cookies for 2 sites.', 'Couldn’t import some cookies for a.com.', 'Imported cookies will be cleared when you quit Koda.']);
    expect(importMessages([{ site: 'a.com', imported: 0, failed: 0 }], 'Firefox', false, true)).toEqual(['Firefox had no saved cookies for those sites.']);
  });
});
