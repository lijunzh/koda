// The LevelDB reader Import cookies uses for a Chromium profile's local
// storage (`main/leveldb.ts`): stores written here in LevelDB's formats,
// read back; the newest value wins, a deletion removes, a bad checksum fails.
import { describe, expect, it } from 'vitest';
import { LevelDbError, localStorage, maskedCrc, readLevelDb, storageOrigin, unsnappy } from '../src/main/leveldb';
import { batch, edit, logFile, str, u32, u64, varint } from './browser-fixtures';

/** A block of sorted entries, no shared prefixes, one restart. */
function blockOf(entries: Array<[Buffer, Buffer]>): Buffer {
  return Buffer.concat([...entries.map(([k, v]) => Buffer.concat([varint(0), varint(k.length), varint(v.length), k, v])), u32(0), u32(1)]);
}

/** Snappy with literals only, which is valid Snappy. */
const snappy = (data: Buffer) => Buffer.concat([varint(data.length), Buffer.from([(data.length - 1) << 2]), data]);

/** A table of one data block (compressed or not). */
function table(entries: Array<[Buffer, bigint, Buffer | null]>, compress = false): Buffer {
  const internal = entries.map(([k, seq, v]): [Buffer, Buffer] => [Buffer.concat([k, u64((seq << 8n) | (v === null ? 0n : 1n))]), v ?? Buffer.alloc(0)]);
  const withTrailer = (raw: Buffer, type: number) => {
    const body = Buffer.concat([raw, Buffer.from([type])]);
    return Buffer.concat([body, u32(maskedCrc(body))]);
  };
  const raw = blockOf(internal);
  const data = compress ? withTrailer(snappy(raw), 1) : withTrailer(raw, 0);
  const dataSize = data.length - 5;
  const handle = Buffer.concat([varint(0), varint(dataSize)]);
  const index = withTrailer(blockOf([[internal[internal.length - 1][0], handle]]), 0);
  const meta = withTrailer(blockOf([]), 0);
  const metaAt = data.length;
  const indexAt = metaAt + meta.length;
  const handles = Buffer.concat([varint(metaAt), varint(meta.length - 5), varint(indexAt), varint(index.length - 5)]);
  const footer = Buffer.concat([handles, Buffer.alloc(40 - handles.length), u32(0x8b80fb57), u32(0xdb477524)]);
  return Buffer.concat([data, meta, index, footer]);
}

function store(opts: { tables?: Record<number, Buffer>; logs?: Record<number, Buffer>; logNumber?: number }) {
  const files = new Map<string, Uint8Array>();
  files.set('CURRENT', Buffer.from('MANIFEST-000002\n'));
  files.set('MANIFEST-000002', logFile([edit(opts.logNumber ?? 3, Object.keys(opts.tables ?? {}).map(Number))]));
  for (const [n, t] of Object.entries(opts.tables ?? {})) files.set(`${String(n).padStart(6, '0')}.ldb`, t);
  for (const [n, l] of Object.entries(opts.logs ?? {})) files.set(`${String(n).padStart(6, '0')}.log`, l);
  return files;
}

const k = (s: string) => Buffer.from(s, 'latin1');
const text = (s: string) => Buffer.concat([Buffer.from([1]), Buffer.from(s, 'latin1')]);
const utf16 = (s: string) => Buffer.concat([Buffer.from([0]), Buffer.from(s, 'utf16le')]);
const lsKey = (origin: string, key: Buffer) => Buffer.concat([Buffer.from(`_${origin}\0`, 'latin1'), key]);

describe('readLevelDb', () => {
  it('reads a log, the newest value of a key winning and a deletion removing it', () => {
    const files = store({
      logs: {
        3: logFile([
          batch(1n, [
            [k('a'), k('1')],
            [k('b'), k('2')],
          ]),
          batch(3n, [
            [k('a'), k('3')],
            [k('b'), null],
          ]),
        ]),
      },
    });
    const out = readLevelDb(files);
    expect([...out.keys()]).toEqual(['a']);
    expect(Buffer.from(out.get('a')!).toString()).toBe('3');
  });

  it('reads tables, plain and Snappy-compressed, under a newer log', () => {
    const files = store({
      tables: {
        5: table([
          [k('a'), 1n, k('old')],
          [k('c'), 2n, k('kept')],
        ]),
        6: table([[k('d'), 3n, k('packed')]], true),
      },
      logs: { 7: logFile([batch(10n, [[k('a'), k('new')]])]) },
      logNumber: 7,
    });
    const out = readLevelDb(files);
    expect(Object.fromEntries([...out].map(([key, v]) => [key, Buffer.from(v).toString()]))).toEqual({ a: 'new', c: 'kept', d: 'packed' });
  });

  it('leaves out a log older than the MANIFEST’s', () => {
    const files = store({ logs: { 2: logFile([batch(1n, [[k('gone'), k('x')]])]) }, logNumber: 3 });
    expect(readLevelDb(files).size).toBe(0);
  });

  it('fails on a table whose block was damaged', () => {
    const t = table([[k('a'), 1n, k('value')]]);
    t[2] ^= 0xff;
    expect(() => readLevelDb(store({ tables: { 5: t } }))).toThrow(LevelDbError);
  });

  it('stops at a log record cut short, keeping what came before', () => {
    const whole = logFile([batch(1n, [[k('a'), k('1')]]), batch(2n, [[k('b'), k('2')]])]);
    const out = readLevelDb(store({ logs: { 3: whole.subarray(0, whole.length - 3) } }));
    expect([...out.keys()]).toEqual(['a']);
  });
});

describe('unsnappy', () => {
  it('copies earlier bytes, overlapping', () => {
    // "ab" then a copy of 6 bytes from 2 back: "abababab".
    const data = Buffer.from([8, (2 - 1) << 2, 0x61, 0x62, 0x01 | ((6 - 4) << 2), 2]);
    expect(Buffer.from(unsnappy(data)).toString()).toBe('abababab');
  });
  it('refuses a copy from before the start', () => {
    expect(() => unsnappy(Buffer.from([4, 0x01, 9]))).toThrow(LevelDbError);
  });
});

describe('localStorage', () => {
  it('gives each web origin its items, in Latin-1 or UTF-16, for the hosts wanted', () => {
    const files = store({
      logs: {
        3: logFile([
          batch(1n, [
            [k('VERSION'), k('1')],
            [k('META:https://app.example.com'), k('x')],
            [lsKey('https://app.example.com', text('token')), text('abc')],
            [lsKey('https://app.example.com', utf16('名前')), utf16('値')],
            [lsKey('https://other.org', text('k')), text('v')],
            [lsKey('chrome-extension://abc', text('k')), text('v')],
            [lsKey('https://app.example.com^0https://top.site', text('k')), text('partitioned')],
          ]),
        ]),
      },
    });
    const out = localStorage(files, (host) => host.endsWith('example.com'));
    expect([...out.keys()]).toEqual(['https://app.example.com']);
    expect(out.get('https://app.example.com')).toEqual(
      expect.arrayContaining([
        { key: 'token', value: 'abc' },
        { key: '名前', value: '値' },
      ]),
    );
  });

  it('reads an origin only from a key of its own shape', () => {
    expect(storageOrigin(lsKey('https://a.com', text('k')))?.origin).toBe('https://a.com');
    expect(storageOrigin(lsKey('https://a.com/path', text('k')))).toBeNull();
    expect(storageOrigin(k('META:https://a.com'))).toBeNull();
  });
});
