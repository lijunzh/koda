// Import cookies from the user's own browser into the Browser pane, as
// Claude Code's desktop app's "Import cookies…" does (read from its bundle,
// 2026-12-02, Claude 18.19841.1): Google Chrome, Microsoft Edge, Brave,
// Chromium or Firefox; a profile; the sites chosen from those it has
// cookies for; cookies and, from a Chromium browser, local storage, never
// passwords. A Chromium browser encrypts cookies with a key the macOS
// Keychain holds ("Chrome Safe Storage"), so macOS asks for the Mac's login
// password before Koda can read them. An imported cookie lasts at most 30
// days, as in Claude.
//
// This file reads; `browser-views.ts` asks the user and writes into the
// pane's browser.
import { execFile } from 'node:child_process';
import { createDecipheriv, createHash, pbkdf2Sync, timingSafeEqual } from 'node:crypto';
import { copyFile, mkdtemp, readdir, readFile, rm, stat } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { LEVELDB_MAX_BYTES, localStorage, type StorageItem } from './leveldb';

export type BrowserId = 'chrome' | 'edge' | 'brave' | 'chromium' | 'firefox';

interface Browser {
  id: BrowserId;
  name: string;
  /** Under Application Support. */
  folder: string;
  /** The Keychain item holding the cookie key: service and account. */
  keychain?: [string, string];
}

/** Claude's browsers, in its order. Safari and Arc aren't among them. */
export const BROWSERS: readonly Browser[] = [
  { id: 'chrome', name: 'Google Chrome', folder: 'Google/Chrome', keychain: ['Chrome Safe Storage', 'Chrome'] },
  { id: 'edge', name: 'Microsoft Edge', folder: 'Microsoft Edge', keychain: ['Microsoft Edge Safe Storage', 'Microsoft Edge'] },
  { id: 'brave', name: 'Brave', folder: 'BraveSoftware/Brave-Browser', keychain: ['Brave Safe Storage', 'Brave'] },
  { id: 'chromium', name: 'Chromium', folder: 'Chromium', keychain: ['Chromium Safe Storage', 'Chromium'] },
  { id: 'firefox', name: 'Firefox', folder: 'Firefox' },
];

/** The most a cookie store may be, as Claude's 64 MB. */
const MAX_DB = 64 * 1024 * 1024;
/** Seconds from 1601 (Chromium's clock) to 1970. */
const EPOCH_1601 = 11_644_473_600;
/** An imported cookie's longest life, as Claude's: 30 days. */
export const IMPORTED_COOKIE_DAYS = 30;

/** A browser profile with cookies. */
export interface Profile {
  /** `<browser>:<profile folder>`. */
  id: string;
  name: string;
  browser: BrowserId;
  browserName: string;
  cookies: string;
  dir: string;
  lastUsed: boolean;
}

/** Where browsers keep their profiles: Application Support, or the tests' stand-in. */
export interface Places {
  support: string;
}

export function places(): Places {
  // The end-to-end tests point this at fixture profiles, never the user's.
  const test = process.env.KODA_DESKTOP_TEST === '1' ? process.env.KODA_TEST_BROWSER_DATA : undefined;
  return { support: test || path.join(os.homedir(), 'Library', 'Application Support') };
}

/** A read macOS refused (Files & Folders), as distinct from a file that isn't there. */
export class Blocked extends Error {}

const exists = async (file: string) => (await stat(file).catch(() => null))?.isFile() ?? false;
const written = async (file: string) => {
  const times = await Promise.all([file, `${file}-wal`].map((f) => stat(f).then((s) => s.mtimeMs, () => 0)));
  return Math.max(...times);
};
const blocked = (e: unknown) => (e as NodeJS.ErrnoException)?.code === 'EPERM' || (e as NodeJS.ErrnoException)?.code === 'EACCES';

const PROFILE_DIR = /^(Default|Profile \d+)$/;

async function chromiumProfiles(b: Browser, root: string): Promise<Profile[]> {
  let last = 'Default';
  const names = new Map<string, string>();
  try {
    const state = JSON.parse(await readFile(path.join(root, 'Local State'), 'utf8')) as {
      profile?: { last_used?: unknown; info_cache?: Record<string, { name?: unknown }> };
    };
    if (typeof state.profile?.last_used === 'string' && PROFILE_DIR.test(state.profile.last_used)) last = state.profile.last_used;
    for (const [dir, info] of Object.entries(state.profile?.info_cache ?? {})) {
      if (!PROFILE_DIR.test(dir)) continue;
      const name = typeof info?.name === 'string' && info.name.trim() ? info.name.trim().slice(0, 64) : dir;
      names.set(dir, name);
    }
  } catch (e) {
    if (blocked(e)) throw new Blocked(b.name);
  }
  if (!names.has('Default')) names.set('Default', 'Default');
  const out: Profile[] = [];
  for (const [dir, name] of names) {
    // Newer Chromium keeps cookies under Network/; an older profile, beside it.
    const found = await newest([path.join(root, dir, 'Network', 'Cookies'), path.join(root, dir, 'Cookies')]);
    if (found) out.push({ id: `${b.id}:${dir}`, name, browser: b.id, browserName: b.name, cookies: found, dir: path.join(root, dir), lastUsed: dir === last });
  }
  return out;
}

/** The most recently written of `files` that exists and isn't too big. */
async function newest(files: string[]): Promise<string | null> {
  let best: { file: string; size: number; at: number } | null = null;
  for (const file of files) {
    const s = await stat(file).catch(() => null);
    if (!s?.isFile()) continue;
    const at = await written(file);
    if (!best || at > best.at) best = { file, size: s.size, at };
  }
  return best && best.size <= MAX_DB ? best.file : null;
}

/** `profiles.ini`'s sections. */
export function iniSections(text: string): Map<string, Map<string, string>> {
  const out = new Map<string, Map<string, string>>();
  let section: Map<string, string> | null = null;
  for (const line of text.split(/\r?\n/)) {
    const head = /^\[(.+)\]$/.exec(line.trim());
    if (head) {
      section = new Map();
      out.set(head[1], section);
    } else {
      const eq = line.indexOf('=');
      if (section && eq > 0) section.set(line.slice(0, eq).trim(), line.slice(eq + 1).trim());
    }
  }
  return out;
}

async function firefoxProfiles(b: Browser, root: string): Promise<Profile[]> {
  let ini: string;
  try {
    ini = await readFile(path.join(root, 'profiles.ini'), 'utf8');
  } catch (e) {
    if (blocked(e)) throw new Blocked(b.name);
    return [];
  }
  const sections = iniSections(ini);
  // The install's default profile is the one Firefox opens; else Default=1.
  const installDefaults = new Set<string>();
  let flagged: string | undefined;
  for (const [name, s] of sections) {
    const d = s.get('Default');
    if (name.startsWith('Install') && d) installDefaults.add(d);
    else if (name.startsWith('Profile') && d === '1') flagged ??= s.get('Path');
  }
  const out: Array<Profile & { rel: string }> = [];
  for (const [name, s] of sections) {
    const rel = name.startsWith('Profile') ? s.get('Path') : undefined;
    if (!rel) continue;
    const absolute = s.get('IsRelative') === '0';
    const dir = absolute ? rel : path.join(root, rel);
    // A relative path must stay inside Firefox's folder.
    if (absolute ? !path.isAbsolute(rel) : path.relative(root, dir).startsWith('..')) continue;
    const cookies = await newest([path.join(dir, 'cookies.sqlite')]);
    if (!cookies) continue;
    let id = `${b.id}:${path.basename(rel)}`;
    for (let n = 2; out.some((p) => p.id === id); n++) id = `${b.id}:${path.basename(rel)}~${n}`;
    out.push({ id, name: (s.get('Name') || path.basename(rel)).slice(0, 64), browser: b.id, browserName: b.name, cookies, dir, lastUsed: false, rel });
  }
  let pick: (typeof out)[number] | undefined;
  let at = -1;
  for (const p of out) {
    if (!installDefaults.has(p.rel)) continue;
    const w = await written(p.cookies);
    if (w > at) {
      at = w;
      pick = p;
    }
  }
  pick ??= out.find((p) => p.rel === flagged);
  if (pick) pick.lastUsed = true;
  return out.map(({ rel: _rel, ...p }) => p);
}

/** The profiles of the user's browsers that have cookies, each browser's last used first. */
export async function listProfiles(where: Places = places()): Promise<Array<Profile | { browser: BrowserId; browserName: string; blocked: true }>> {
  const out: Array<Profile | { browser: BrowserId; browserName: string; blocked: true }> = [];
  for (const b of BROWSERS) {
    const root = path.join(where.support, b.folder);
    try {
      const found = b.id === 'firefox' ? await firefoxProfiles(b, root) : await chromiumProfiles(b, root);
      found.sort((x, y) => Number(y.lastUsed) - Number(x.lastUsed) || x.name.localeCompare(y.name));
      out.push(...found);
    } catch (e) {
      if (e instanceof Blocked) out.push({ browser: b.id, browserName: b.name, blocked: true });
      else throw e;
    }
  }
  return out;
}

/**
 * Run `read` on a copy of the SQLite file at `file`: the browser may be
 * running and holding it, and nothing here may change it.
 */
export async function withCopy<T>(file: string, read: (db: DatabaseSync) => T): Promise<T> {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'koda-import-'));
  try {
    const copy = path.join(dir, 'db.sqlite');
    await copyFile(file, copy);
    for (const side of ['-wal', '-journal']) if (await exists(file + side)) await copyFile(file + side, copy + side);
    const db = new DatabaseSync(copy, { readOnly: false });
    try {
      return read(db);
    } finally {
      db.close();
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

/** A host the browser has cookies for, and how many. */
export interface HostRow {
  hostKey: string;
  cookieCount: number;
  /** Seconds since 1970. */
  lastAccess: number;
}

/** Chromium's cookie table version (`meta`), which decides the formats. */
export function chromiumVersion(db: DatabaseSync): number {
  const row = db.prepare("SELECT value FROM meta WHERE key = 'version'").get() as { value?: string } | undefined;
  return Number.parseInt(row?.value ?? '', 10) || 0;
}

/** Only first-party cookies: a partitioned one (version 18 on) belongs to another site's frame. */
const unpartitioned = (db: DatabaseSync) => (chromiumVersion(db) >= 18 ? "top_frame_site_key = '' AND " : '');

/** The hosts with cookies that haven't expired. */
export function hostRows(db: DatabaseSync, browser: BrowserId): HostRow[] {
  const now = Math.floor(Date.now() / 1000);
  if (browser === 'firefox') {
    return (
      db
        .prepare(
          `SELECT host AS hostKey, COUNT(*) AS cookieCount, MAX(lastAccessed / 1000000) AS lastAccess FROM moz_cookies
           WHERE originAttributes = '' AND (CASE WHEN expiry > 1000000000000 THEN expiry / 1000 ELSE expiry END) > ? GROUP BY host`,
        )
        .all(now) as unknown as HostRow[]
    ).map((r) => ({ ...r, lastAccess: Math.max(0, Number(r.lastAccess)) }));
  }
  const nowUtc = (BigInt(now) + BigInt(EPOCH_1601)) * 1_000_000n;
  return (
    db
      .prepare(
        `SELECT host_key AS hostKey, COUNT(*) AS cookieCount, MAX(last_access_utc / 1000000 - ${EPOCH_1601}) AS lastAccess FROM cookies
         WHERE ${unpartitioned(db)}(has_expires = 0 OR expires_utc > ?) GROUP BY host_key`,
      )
      .all(nowUtc) as unknown as HostRow[]
  ).map((r) => ({ ...r, lastAccess: Math.max(0, Number(r.lastAccess)) }));
}

const IP = /^(\d{1,3}(\.\d{1,3}){3}|\[[0-9a-f:]+\])$/i;

/** The site a host belongs to: its last two labels, or three under a country's second level (`co.uk`). */
export function siteOf(host: string): string {
  const h = host.replace(/^\./, '').toLowerCase();
  if (IP.test(h) || !h.includes('.')) return h;
  const labels = h.split('.');
  const take = /\.(ac|co|com|edu|go|gov|ne|net|or|org)\.[a-z]{2}$/.test(h) ? 3 : 2;
  return labels.slice(-take).join('.');
}

/** Whether `host` is `site` or under it. */
export function under(host: string, site: string): boolean {
  const h = host.replace(/^\./, '').toLowerCase();
  return h === site || h.endsWith(`.${site}`);
}

// What Claude's list marks, so the user thinks before bringing them in.
const SIGN_IN_SITES = new Set([
  'google.com',
  'microsoft.com',
  'microsoftonline.com',
  'live.com',
  'apple.com',
  'icloud.com',
  'okta.com',
  'onelogin.com',
  'auth0.com',
  '1password.com',
  'bitwarden.com',
  'lastpass.com',
  'dashlane.com',
  'keepersecurity.com',
  'proton.me',
  'yahoo.com',
]);
const SIGN_IN_HOST = /(^|\.)(login|signin|accounts?|auth|sso|id|idp|appleid|passwords?|vault)\./;
const PAYMENTS =
  /(bank|pay|card|credit|wallet|invest|broker|fidelity|schwab|vanguard|chase|wellsfargo|citi|capitalone|americanexpress|amex|discover|venmo|stripe|coinbase|robinhood|etrade|ally|sofi|wise|revolut|klarna|affirm)/;

export type Sensitive = 'payments' | 'sign-in' | null;

/** Whether a site holds money or sign-ins, as Claude marks "Bank or payments" and "Sign-in provider". */
export function sensitive(site: string, hosts: Iterable<string>): Sensitive {
  if (PAYMENTS.test(site.split('.')[0])) return 'payments';
  if (SIGN_IN_SITES.has(site)) return 'sign-in';
  for (const h of hosts) if (SIGN_IN_HOST.test(`${h}.`)) return 'sign-in';
  return null;
}

/** A site the user can pick. */
export interface Site {
  site: string;
  hostKeys: string[];
  cookieCount: number;
  lastAccess: number;
  sensitive: Sensitive;
}

/** The hosts, by site, the page's own site first, then the most recently used. */
export function sitesOf(rows: readonly HostRow[], current: string | null = null): Site[] {
  const by = new Map<string, { hostKeys: Set<string>; hosts: Set<string>; cookieCount: number; lastAccess: number }>();
  for (const r of rows) {
    const host = r.hostKey.replace(/^\./, '').toLowerCase();
    if (!host) continue;
    const site = siteOf(host);
    const s = by.get(site) ?? { hostKeys: new Set(), hosts: new Set(), cookieCount: 0, lastAccess: 0 };
    s.hostKeys.add(r.hostKey);
    s.hosts.add(host);
    s.cookieCount += Number(r.cookieCount);
    s.lastAccess = Math.max(s.lastAccess, r.lastAccess);
    by.set(site, s);
  }
  const mine = current ? siteOf(current) : null;
  return [...by]
    .map(([site, s]) => ({ site, hostKeys: [...s.hostKeys], cookieCount: s.cookieCount, lastAccess: s.lastAccess, sensitive: sensitive(site, s.hosts) }))
    .sort((a, b) => Number(b.site === mine) - Number(a.site === mine) || b.lastAccess - a.lastAccess || a.site.localeCompare(b.site));
}

/** A cookie as the browser stores it. */
export interface CookieRow {
  host_key: string;
  name: string;
  value: string;
  encrypted_value: Uint8Array;
  path: string;
  is_secure: number;
  is_httponly: number;
  samesite: number;
  has_expires: number;
  /** Seconds since 1970, or 0. */
  expires_unix: number;
  /** Whether it was set over HTTPS (Chromium's `source_scheme`). */
  set_over_https: number;
}

/** The cookies of `hostKeys`, secure ones last so they win a clash. */
export function cookieRows(db: DatabaseSync, browser: BrowserId, hostKeys: readonly string[]): CookieRow[] {
  if (hostKeys.length === 0) return [];
  const marks = hostKeys.map(() => '?').join(', ');
  if (browser === 'firefox') {
    const modern = firefoxModern(db);
    return (
      db
        .prepare(
          `SELECT host AS host_key, name, value, path, isSecure AS is_secure, isHttpOnly AS is_httponly, sameSite AS samesite,
           (CASE WHEN expiry > 1000000000000 THEN expiry / 1000 ELSE expiry END) AS expires_unix
           FROM moz_cookies WHERE originAttributes = '' AND host IN (${marks}) ORDER BY isSecure`,
        )
        .all(...hostKeys) as unknown as CookieRow[]
    ).map((r) => ({
      ...r,
      encrypted_value: new Uint8Array(),
      has_expires: 1,
      set_over_https: 0,
      // Firefox's 0 was "None" before it had a way to say "unset".
      samesite: r.samesite === 1 || r.samesite === 2 ? r.samesite : r.samesite === 0 && modern && r.is_secure === 1 ? 0 : -1,
    }));
  }
  const https = chromiumVersion(db) >= 12 ? 'source_scheme = 2' : '0';
  return db
    .prepare(
      `SELECT host_key, name, value, encrypted_value, path, is_secure, is_httponly, samesite, has_expires,
       CASE WHEN has_expires = 1 THEN expires_utc / 1000000 - ${EPOCH_1601} ELSE 0 END AS expires_unix,
       ${https} AS set_over_https
       FROM cookies WHERE ${unpartitioned(db)}host_key IN (${marks}) ORDER BY is_secure`,
    )
    .all(...hostKeys) as unknown as CookieRow[];
}

/** Whether Firefox's table can say "SameSite unset" (schema 14 on), so its 0 means None. */
function firefoxModern(db: DatabaseSync): boolean {
  const v = (db.prepare('PRAGMA user_version').get() as { user_version?: number } | undefined)?.user_version ?? 0;
  return v >= 14 || db.prepare('SELECT 1 FROM moz_cookies WHERE sameSite = 256 LIMIT 1').get() !== undefined;
}

/** Chromium's cookie key on macOS, from the Keychain item's password. */
export function cookieKey(password: string): Buffer {
  return pbkdf2Sync(password, 'saltysalt', 1003, 16, 'sha1');
}

/**
 * A cookie's value: its plain `value`, or `encrypted` decrypted with `key`
 * ("v10", AES-128-CBC). From version 24 the text starts with the SHA-256 of
 * its host, which must match. Null when it can't be read.
 */
export function decrypt(row: Pick<CookieRow, 'host_key' | 'value' | 'encrypted_value'>, key: Buffer | null, version: number): string | null {
  const data = Buffer.from(row.encrypted_value ?? []);
  if (data.length === 0) return row.value;
  if (!key || data.length <= 3 || data.toString('latin1', 0, 3) !== 'v10') return null;
  let plain: Buffer;
  try {
    const d = createDecipheriv('aes-128-cbc', key, Buffer.alloc(16, 0x20));
    plain = Buffer.concat([d.update(data.subarray(3)), d.final()]);
  } catch {
    return null;
  }
  if (version >= 24) {
    const hash = createHash('sha256').update(row.host_key).digest();
    if (plain.length < hash.length || !timingSafeEqual(plain.subarray(0, hash.length), hash)) return null;
    plain = plain.subarray(hash.length);
  }
  return plain.toString('utf8');
}

const SAME_SITE = { [-1]: 'unspecified', 0: 'no_restriction', 1: 'lax', 2: 'strict' } as const;

/** What Electron's `cookies.set` takes. */
export interface CookieDetails {
  url: string;
  name: string;
  value: string;
  domain?: string;
  path: string;
  secure: boolean;
  httpOnly: boolean;
  sameSite: 'unspecified' | 'no_restriction' | 'lax' | 'strict';
  expirationDate?: number;
}

/** A row as Electron sets it, its life at most 30 days from `now` (seconds). */
export function toCookie(row: CookieRow, value: string, now: number): CookieDetails {
  const hostOnly = !row.host_key.startsWith('.');
  const host = hostOnly ? row.host_key : row.host_key.slice(1);
  const p = row.path || '/';
  const latest = now + IMPORTED_COOKIE_DAYS * 86_400;
  return {
    url: `${row.is_secure || row.set_over_https ? 'https' : 'http'}://${host}${p}`,
    name: row.name,
    value,
    ...(hostOnly ? {} : { domain: row.host_key }),
    path: p,
    secure: row.is_secure === 1,
    httpOnly: row.is_httponly === 1,
    sameSite: SAME_SITE[row.samesite as -1 | 0 | 1 | 2] ?? 'unspecified',
    // A session cookie stays one, as in Claude.
    ...(row.has_expires ? { expirationDate: Math.min(row.expires_unix, latest) } : {}),
  };
}

/** Why the Keychain didn't give the key. */
export type KeychainFailure = 'item_missing' | 'denied' | 'error';

export class KeychainError extends Error {
  constructor(readonly reason: KeychainFailure) {
    super(`Keychain: ${reason}`);
  }
}

/**
 * The browser's cookie key. macOS asks the user to allow it, with their
 * login password; Koda never sees that password.
 */
export async function keychainKey(browser: BrowserId): Promise<Buffer> {
  const b = BROWSERS.find((x) => x.id === browser);
  if (!b?.keychain) throw new KeychainError('error');
  const test = process.env.KODA_DESKTOP_TEST === '1' ? process.env.KODA_TEST_SAFE_STORAGE : undefined;
  if (test !== undefined) return cookieKey(test);
  if (process.platform !== 'darwin') throw new KeychainError('error');
  const [service, account] = b.keychain;
  const password = await new Promise<string>((resolve, reject) => {
    execFile('/usr/bin/security', ['find-generic-password', '-w', '-s', service, '-a', account], { timeout: 120_000 }, (error, stdout) => {
      if (!error) return resolve(stdout.replace(/\n$/, ''));
      const code = (error as { code?: number }).code;
      // 44: not found. 51 or 128: the user denied or cancelled.
      reject(new KeychainError(code === 44 ? 'item_missing' : code === 51 || code === 128 ? 'denied' : 'error'));
    });
  });
  if (!password) throw new KeychainError('error');
  return cookieKey(password);
}

/** What an import did, in Claude's words. */
export function importMessages(
  results: ReadonlyArray<{ site: string; imported: number; failed: number }>,
  browserName: string,
  storage: boolean,
  saved: boolean,
): string[] {
  const done = results.filter((r) => r.imported > 0).length;
  if (done === 0) return [`${browserName} had no saved cookies for those sites.`];
  const sites = `${done} ${done === 1 ? 'site' : 'sites'}`;
  const out = [storage ? `Imported cookies and site data for ${sites}.` : `Imported cookies for ${sites}.`];
  const partial = results.filter((r) => r.failed > 0).map((r) => r.site);
  if (partial.length === 1) out.push(`Couldn’t import some cookies for ${partial[0]}.`);
  else if (partial.length > 1)
    out.push(`Couldn’t import some cookies for ${partial[0]} and ${partial.length - 1} ${partial.length === 2 ? 'other site' : 'other sites'}.`);
  if (!saved) out.push('Imported cookies will be cleared when you quit Koda.');
  return out;
}

/** A Chromium profile's local storage for `sites`, by origin. Firefox's isn't read, as in Claude. */
export async function profileStorage(profile: Profile, sites: readonly string[]): Promise<Map<string, StorageItem[]>> {
  if (profile.browser === 'firefox' || sites.length === 0) return new Map();
  const dir = path.join(profile.dir, 'Local Storage', 'leveldb');
  const names = await readdir(dir).catch(() => null);
  if (!names) return new Map();
  const files = new Map<string, Uint8Array>();
  let total = 0;
  for (const name of names) {
    if (name === 'LOCK' || name.startsWith('LOG')) continue;
    const file = path.join(dir, name);
    const s = await stat(file).catch(() => null);
    if (!s?.isFile()) continue;
    total += s.size;
    if (total > LEVELDB_MAX_BYTES) throw new Error('local storage too large');
    files.set(name, await readFile(file));
  }
  return localStorage(files, (host) => sites.some((site) => under(host, site)));
}
