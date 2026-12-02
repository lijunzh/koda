// Stand-in browser profiles for the Import cookies tests: a Chromium cookie
// store encrypted as Chrome encrypts it on macOS, with a known Keychain
// password, and a Firefox one. Never the user's browsers.
import { createCipheriv, createHash, pbkdf2Sync } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { maskedCrc } from '../src/main/leveldb';

const EPOCH_1601 = 11_644_473_600n;
const utc = (unix: number) => (BigInt(Math.floor(unix)) + EPOCH_1601) * 1_000_000n;

export interface FixtureCookie {
  host: string;
  name: string;
  value: string;
  path?: string;
  secure?: boolean;
  httpOnly?: boolean;
  /** Seconds since 1970; none for a session cookie. */
  expires?: number;
  sameSite?: -1 | 0 | 1 | 2;
  /** Seconds since 1970. */
  lastAccess?: number;
  /** A partitioned cookie's top-level site (Chromium). */
  topFrame?: string;
}

/** Chrome's v10 encryption of `value` for `host`, as version 24 stores it. */
export function encrypt(password: string, host: string, value: string): Buffer {
  const key = pbkdf2Sync(password, 'saltysalt', 1003, 16, 'sha1');
  const c = createCipheriv('aes-128-cbc', key, Buffer.alloc(16, 0x20));
  const plain = Buffer.concat([createHash('sha256').update(host).digest(), Buffer.from(value, 'utf8')]);
  return Buffer.concat([Buffer.from('v10'), c.update(plain), c.final()]);
}

/**
 * A Chrome profile under `support` (Application Support's stand-in):
 * `Google/Chrome/Local State` and `<profile>/Network/Cookies`.
 */
export function chromeProfile(support: string, password: string, cookies: FixtureCookie[], profile = 'Default', name = 'Person 1'): string {
  const root = path.join(support, 'Google', 'Chrome');
  const dir = path.join(root, profile);
  mkdirSync(path.join(dir, 'Network'), { recursive: true });
  writeFileSync(
    path.join(root, 'Local State'),
    JSON.stringify({ profile: { last_used: profile, info_cache: { [profile]: { name } } } }),
  );
  const db = new DatabaseSync(path.join(dir, 'Network', 'Cookies'));
  db.exec(`CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
    INSERT INTO meta VALUES ('version', '24');
    CREATE TABLE cookies (creation_utc INTEGER, host_key TEXT, top_frame_site_key TEXT, name TEXT, value TEXT,
      encrypted_value BLOB, path TEXT, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER,
      last_access_utc INTEGER, has_expires INTEGER, is_persistent INTEGER, priority INTEGER, samesite INTEGER,
      source_scheme INTEGER, source_port INTEGER, last_update_utc INTEGER, source_type INTEGER, has_cross_site_ancestor INTEGER);`);
  const insert = db.prepare(`INSERT INTO cookies (creation_utc, host_key, top_frame_site_key, name, value, encrypted_value, path, expires_utc,
    is_secure, is_httponly, last_access_utc, has_expires, is_persistent, priority, samesite, source_scheme, source_port, last_update_utc,
    source_type, has_cross_site_ancestor) VALUES (?, ?, ?, ?, '', ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, 443, ?, 0, 0)`);
  const now = Date.now() / 1000;
  for (const c of cookies) {
    insert.run(
      utc(now - 3600),
      c.host,
      c.topFrame ?? '',
      c.name,
      encrypt(password, c.host, c.value),
      c.path ?? '/',
      c.expires ? utc(c.expires) : 0n,
      c.secure ? 1 : 0,
      c.httpOnly ? 1 : 0,
      utc(c.lastAccess ?? now),
      c.expires ? 1 : 0,
      c.expires ? 1 : 0,
      c.sameSite ?? -1,
      c.secure ? 2 : 1,
      utc(now),
    );
  }
  db.close();
  return dir;
}

/** A Firefox profile under `support`: `Firefox/profiles.ini` and `Profiles/<name>/cookies.sqlite`. */
export function firefoxProfile(support: string, cookies: FixtureCookie[], name = 'default-release'): string {
  const root = path.join(support, 'Firefox');
  const rel = `Profiles/abcd1234.${name}`;
  mkdirSync(path.join(root, rel), { recursive: true });
  writeFileSync(
    path.join(root, 'profiles.ini'),
    `[Install4F96D1932A9F858E]\nDefault=${rel}\nLocked=1\n\n[Profile0]\nName=${name}\nIsRelative=1\nPath=${rel}\nDefault=1\n\n[General]\nStartWithLastProfile=1\nVersion=2\n`,
  );
  const db = new DatabaseSync(path.join(root, rel, 'cookies.sqlite'));
  db.exec(`PRAGMA user_version = 16;
    CREATE TABLE moz_cookies (id INTEGER PRIMARY KEY, originAttributes TEXT NOT NULL DEFAULT '', name TEXT, value TEXT, host TEXT,
      path TEXT, expiry INTEGER, lastAccessed INTEGER, creationTime INTEGER, isSecure INTEGER, isHttpOnly INTEGER,
      inBrowserElement INTEGER DEFAULT 0, sameSite INTEGER DEFAULT 0, schemeMap INTEGER DEFAULT 0, isPartitionedAttributeSet INTEGER DEFAULT 0);`);
  const insert = db.prepare(
    `INSERT INTO moz_cookies (originAttributes, name, value, host, path, expiry, lastAccessed, creationTime, isSecure, isHttpOnly, sameSite)
     VALUES ('', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  );
  const now = Date.now() / 1000;
  for (const c of cookies) {
    insert.run(
      c.name,
      c.value,
      c.host,
      c.path ?? '/',
      // Firefox 140 on stores milliseconds.
      Math.floor((c.expires ?? now + 86_400) * 1000),
      Math.floor((c.lastAccess ?? now) * 1_000_000),
      Math.floor((now - 3600) * 1_000_000),
      c.secure ? 1 : 0,
      c.httpOnly ? 1 : 0,
      c.sameSite === -1 || c.sameSite === undefined ? 256 : c.sameSite,
    );
  }
  db.close();
  return path.join(root, rel);
}

// LevelDB's formats, written: for the reader's tests and stand-in local storage.
export const varint = (n: number | bigint) => {
  const out: number[] = [];
  let v = BigInt(n);
  do {
    let b = Number(v & 0x7fn);
    v >>= 7n;
    if (v > 0n) b |= 0x80;
    out.push(b);
  } while (v > 0n);
  return Buffer.from(out);
};
export const str = (b: Buffer) => Buffer.concat([varint(b.length), b]);
export const u32 = (n: number) => {
  const b = Buffer.alloc(4);
  b.writeUInt32LE(n >>> 0);
  return b;
};
export const u64 = (n: bigint) => {
  const b = Buffer.alloc(8);
  b.writeBigUInt64LE(n);
  return b;
};

/** A log-format file of whole records, each fitting its block. */
export function logFile(records: Buffer[]): Buffer {
  const parts: Buffer[] = [];
  for (const r of records) {
    const typed = Buffer.concat([Buffer.from([1]), r]);
    const head = Buffer.alloc(7);
    head.writeUInt32LE(maskedCrc(typed), 0);
    head.writeUInt16LE(r.length, 4);
    head[6] = 1;
    parts.push(head, r);
  }
  return Buffer.concat(parts);
}

/** A write batch: (key, value) puts and (key, null) deletions. */
export function batch(sequence: bigint, ops: Array<[Buffer, Buffer | null]>): Buffer {
  return Buffer.concat([
    u64(sequence),
    u32(ops.length),
    ...ops.map(([k, v]) => (v === null ? Buffer.concat([Buffer.from([0]), str(k)]) : Buffer.concat([Buffer.from([1]), str(k), str(v)]))),
  ]);
}

/** A version edit: the log number and the live tables. */
export function edit(log: number, tables: number[]): Buffer {
  return Buffer.concat([
    varint(1),
    str(Buffer.from('leveldb.BytewiseComparator')),
    varint(2),
    varint(log),
    ...tables.map((t) => Buffer.concat([varint(7), varint(0), varint(t), varint(100), str(Buffer.from('a')), str(Buffer.from('z'))])),
  ]);
}


/**
 * A Chromium profile's local storage under `profileDir`, as Chromium writes
 * it: CURRENT, a MANIFEST and one log holding each origin's items.
 */
export function chromeStorage(profileDir: string, origins: Record<string, Record<string, string>>) {
  const dir = path.join(profileDir, 'Local Storage', 'leveldb');
  mkdirSync(dir, { recursive: true });
  const latin1 = (s: string) => Buffer.concat([Buffer.from([1]), Buffer.from(s, 'latin1')]);
  const ops: Array<[Buffer, Buffer]> = [[Buffer.from('VERSION'), Buffer.from('1')]];
  for (const [origin, items] of Object.entries(origins)) {
    ops.push([Buffer.from(`META:${origin}`, 'latin1'), Buffer.from([8, 1])]);
    for (const [k, v] of Object.entries(items)) ops.push([Buffer.concat([Buffer.from(`_${origin}\0`, 'latin1'), latin1(k)]), latin1(v)]);
  }
  writeFileSync(path.join(dir, 'CURRENT'), 'MANIFEST-000002\n');
  writeFileSync(path.join(dir, 'MANIFEST-000002'), logFile([edit(3, [])]));
  writeFileSync(path.join(dir, '000003.log'), logFile([batch(1n, ops)]));
}
