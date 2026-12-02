// A reader for the LevelDB folder where Chromium keeps a profile's local
// storage, so Import cookies can bring a site's local storage along with its
// cookies, as Claude Code's desktop app's import does. Written from
// LevelDB's documented formats (`doc/log_format.md`, `doc/table_format.md`,
// `db/version_edit.cc`) and Snappy's (`format_description.txt`).
//
// It reads only: the files are read whole into memory first, so Chrome may
// keep running. Every block's checksum is checked, so a file Chrome was
// writing while it was read fails instead of giving wrong data.

/** The most a store may hold before it's refused, as Claude's 64 MB. */
export const LEVELDB_MAX_BYTES = 64 * 1024 * 1024;

const BLOCK = 32 * 1024;
const HEADER = 7;
const FOOTER = 48;
const MAGIC_LOW = 0x8b80fb57;
const MAGIC_HIGH = 0xdb477524;

/** A LevelDB file that can't be read as one. */
export class LevelDbError extends Error {
  constructor(what: string) {
    super(`LevelDB: ${what}`);
  }
}

const fail = (what: string): never => {
  throw new LevelDbError(what);
};

/** Reads LevelDB's integers and strings from a buffer. */
class Reader {
  pos = 0;
  constructor(readonly data: Uint8Array) {}
  done() {
    return this.pos >= this.data.length;
  }
  byte() {
    if (this.pos >= this.data.length) fail('truncated');
    return this.data[this.pos++];
  }
  take(n: number) {
    if (n < 0 || this.pos + n > this.data.length) fail('truncated');
    const out = this.data.subarray(this.pos, this.pos + n);
    this.pos += n;
    return out;
  }
  varint(): bigint {
    let value = 0n;
    for (let shift = 0n; shift < 64n; shift += 7n) {
      const b = this.byte();
      value |= BigInt(b & 0x7f) << shift;
      if (!(b & 0x80)) return value;
    }
    return fail('varint');
  }
  int() {
    return Number(this.varint());
  }
  string() {
    return this.take(this.int());
  }
  u32() {
    const b = this.take(4);
    return new DataView(b.buffer, b.byteOffset, 4).getUint32(0, true);
  }
  u64() {
    const b = this.take(8);
    return new DataView(b.buffer, b.byteOffset, 8).getBigUint64(0, true);
  }
}

// CRC-32C (Castagnoli), as LevelDB stores it: masked.
const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0x82f63b78 ^ (c >>> 1) : c >>> 1;
    table[i] = c >>> 0;
  }
  return table;
})();

/** LevelDB's masked CRC-32C of `data`. */
export function maskedCrc(data: Uint8Array): number {
  let c = 0xffffffff;
  for (const b of data) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  c = (c ^ 0xffffffff) >>> 0;
  return ((((c >>> 15) | (c << 17)) >>> 0) + 0xa282ead8) >>> 0;
}

/** Snappy's block format, decompressed. */
export function unsnappy(data: Uint8Array, max = LEVELDB_MAX_BYTES): Uint8Array {
  const r = new Reader(data);
  const length = r.int();
  if (length > max) fail('snappy length');
  const out = new Uint8Array(length);
  let at = 0;
  while (!r.done()) {
    const tag = r.byte();
    let len: number;
    let offset: number;
    switch (tag & 3) {
      case 0: {
        len = (tag >> 2) + 1;
        if (len > 60) {
          const bytes = len - 60;
          len = 0;
          for (let i = 0; i < bytes; i++) len += r.byte() * 2 ** (8 * i);
          len += 1;
        }
        if (at + len > out.length) fail('snappy literal');
        out.set(r.take(len), at);
        at += len;
        continue;
      }
      case 1:
        len = 4 + ((tag >> 2) & 7);
        offset = ((tag >> 5) << 8) | r.byte();
        break;
      case 2:
        len = (tag >> 2) + 1;
        offset = r.byte() | (r.byte() << 8);
        break;
      default:
        len = (tag >> 2) + 1;
        offset = (r.byte() | (r.byte() << 8) | (r.byte() << 16) | (r.byte() << 24)) >>> 0;
    }
    if (offset === 0 || offset > at || at + len > out.length) fail('snappy copy');
    // Byte by byte: a copy may overlap what it writes.
    for (let i = 0; i < len; i++, at++) out[at] = out[at - offset];
  }
  if (at !== out.length) fail('snappy length');
  return out;
}

/** The records of a log-format file (a `.log` or the MANIFEST). */
function records(file: Uint8Array, strict: boolean): Uint8Array[] {
  const out: Uint8Array[] = [];
  let parts: Uint8Array[] = [];
  let pos = 0;
  while (pos + HEADER <= file.length) {
    const left = BLOCK - (pos % BLOCK);
    if (left < HEADER) {
      pos += left; // the block's trailer
      continue;
    }
    const view = new DataView(file.buffer, file.byteOffset + pos, HEADER);
    const crc = view.getUint32(0, true);
    const length = view.getUint16(4, true);
    const type = file[pos + 6];
    const start = pos + HEADER;
    if (start + length > file.length) {
      // A write cut short at the end of a log: what came before stands.
      if (strict) fail('log truncated');
      break;
    }
    pos = start + length;
    if (type === 0) continue; // preallocated zeros
    if (crc !== maskedCrc(file.subarray(start - 1, start + length))) {
      if (strict) fail('log checksum');
      break;
    }
    const data = file.subarray(start, start + length);
    if (type === 1) out.push(data);
    else if (type === 2) parts = [data];
    else if (type === 3) parts.push(data);
    else if (type === 4) {
      parts.push(data);
      out.push(Buffer.concat(parts));
      parts = [];
    }
  }
  return out;
}

/** What one entry of the store says: a value, or null for a deletion. */
type Visit = (key: Uint8Array, sequence: bigint, value: Uint8Array | null) => void;

/** The entries of a log file's write batches. */
function readLog(file: Uint8Array, visit: Visit) {
  for (const batch of records(file, false)) {
    const r = new Reader(batch);
    let sequence = r.u64();
    const count = r.u32();
    for (let i = 0; i < count; i++, sequence++) {
      const tag = r.byte();
      const key = r.string();
      visit(key, sequence, tag === 1 ? r.string() : null);
    }
  }
}

/** The block at `offset` of a table, its checksum checked, decompressed. */
function block(file: Uint8Array, offset: number, size: number): Uint8Array {
  if (offset + size + 5 > file.length) fail('block handle');
  const data = file.subarray(offset, offset + size);
  const type = file[offset + size];
  const crc = new DataView(file.buffer, file.byteOffset + offset + size + 1, 4).getUint32(0, true);
  if (crc !== maskedCrc(file.subarray(offset, offset + size + 1))) fail('block checksum');
  if (type === 0) return data;
  if (type === 1) return unsnappy(data);
  return fail('block compression');
}

/** A block's entries, their keys rebuilt from the shared prefixes. */
function* entries(data: Uint8Array): Generator<{ key: Uint8Array; value: Uint8Array }> {
  if (data.length < 4) fail('block');
  const restarts = new DataView(data.buffer, data.byteOffset + data.length - 4, 4).getUint32(0, true);
  const end = data.length - 4 - restarts * 4;
  if (end < 0) fail('block restarts');
  const r = new Reader(data.subarray(0, end));
  let key: Uint8Array = new Uint8Array();
  while (!r.done()) {
    const shared = r.int();
    const own = r.int();
    const valueLength = r.int();
    if (shared > key.length) fail('block entry');
    const next = new Uint8Array(shared + own);
    next.set(key.subarray(0, shared));
    next.set(r.take(own), shared);
    key = next;
    yield { key, value: r.take(valueLength) };
  }
}

/** The entries of a table file (`.ldb`, `.sst`). */
function readTable(file: Uint8Array, visit: Visit) {
  if (file.length < FOOTER) fail('table footer');
  const tail = new DataView(file.buffer, file.byteOffset + file.length - 8, 8);
  if (tail.getUint32(0, true) !== MAGIC_LOW || tail.getUint32(4, true) !== MAGIC_HIGH) fail('table magic');
  const footer = new Reader(file.subarray(file.length - FOOTER));
  footer.varint(); // the metaindex: filters, which a full read doesn't need
  footer.varint();
  const index = block(file, footer.int(), footer.int());
  for (const { value } of entries(index)) {
    const handle = new Reader(value);
    for (const { key, value: v } of entries(block(file, handle.int(), handle.int()))) {
      if (key.length < 8) fail('internal key');
      const tag = new DataView(key.buffer, key.byteOffset + key.length - 8, 8).getBigUint64(0, true);
      visit(key.subarray(0, key.length - 8), tag >> 8n, (tag & 0xffn) === 1n ? v : null);
    }
  }
}

/** Which tables and logs the store's current MANIFEST says are live. */
function live(files: ReadonlyMap<string, Uint8Array>): { tables: string[]; logs: string[] } {
  const current = Buffer.from(files.get('CURRENT') ?? fail('no CURRENT')).toString('latin1').trim();
  if (!/^MANIFEST-\d+$/.test(current)) fail('CURRENT');
  const tables = new Set<bigint>();
  let logNumber = 0n;
  let prevLog = 0n;
  for (const edit of records(files.get(current) ?? fail('no MANIFEST'), true)) {
    const r = new Reader(edit);
    while (!r.done()) {
      switch (r.int()) {
        case 1: // comparator
          r.string();
          break;
        case 2:
          logNumber = r.varint();
          break;
        case 3: // next file number
        case 4: // last sequence
          r.varint();
          break;
        case 5: // compact pointer
          r.varint();
          r.string();
          break;
        case 6: // deleted file
          r.varint();
          tables.delete(r.varint());
          break;
        case 7: // new file
          r.varint();
          tables.add(r.varint());
          r.varint();
          r.string();
          r.string();
          break;
        case 9:
          prevLog = r.varint();
          break;
        default:
          fail('manifest tag');
      }
    }
  }
  const names = [...files.keys()];
  const logs = names
    .filter((n) => /^\d+\.log$/.test(n))
    .map((n) => ({ n, num: BigInt(n.slice(0, -4)) }))
    .filter(({ num }) => num >= logNumber || (prevLog !== 0n && num >= prevLog))
    .sort((a, b) => (a.num < b.num ? -1 : 1))
    .map(({ n }) => n);
  const tableNames = [...tables].map((num) => {
    const base = String(num).padStart(6, '0');
    return names.find((n) => n === `${base}.ldb` || n === `${base}.sst`) ?? fail('table missing');
  });
  return { tables: tableNames, logs };
}

/**
 * The store's live entries, each key's newest value; deleted keys are left
 * out. Keys are given as Latin-1 strings, so any bytes survive.
 */
export function readLevelDb(files: ReadonlyMap<string, Uint8Array>, wanted: (key: Uint8Array) => boolean = () => true): Map<string, Uint8Array> {
  const { tables, logs } = live(files);
  const newest = new Map<string, { sequence: bigint; value: Uint8Array | null }>();
  const visit: Visit = (key, sequence, value) => {
    if (!wanted(key)) return;
    const k = Buffer.from(key).toString('latin1');
    const seen = newest.get(k);
    if (!seen || seen.sequence < sequence) newest.set(k, { sequence, value });
  };
  for (const name of tables) readTable(files.get(name)!, visit);
  for (const name of logs) readLog(files.get(name)!, visit);
  const out = new Map<string, Uint8Array>();
  for (const [k, { value }] of newest) if (value !== null) out.set(k, value);
  return out;
}

/** One local storage item. */
export interface StorageItem {
  key: string;
  value: string;
}

/**
 * Chromium's local storage text: a first byte of 0 for UTF-16, 1 for
 * Latin-1, then the text.
 */
function text(data: Uint8Array): string | null {
  if (data.length === 0) return null;
  const rest = Buffer.from(data.subarray(1));
  if (data[0] === 1) return rest.toString('latin1');
  if (data[0] === 0 && rest.length % 2 === 0) return rest.toString('utf16le');
  return null;
}

/** The origin a local storage key belongs to (`_<origin>\0<key>`), when it's a web one. */
export function storageOrigin(key: Uint8Array): { origin: string; host: string; item: Uint8Array } | null {
  if (key[0] !== 0x5f) return null; // "_"
  const nul = key.indexOf(0, 1);
  if (nul < 0) return null;
  const origin = Buffer.from(key.subarray(1, nul)).toString('latin1');
  // A partitioned key carries "^" and its top-level site: not imported.
  if (origin.includes('^') || !/^https?:\/\//.test(origin)) return null;
  try {
    const url = new URL(origin);
    if (url.origin !== origin) return null;
    return { origin, host: url.hostname, item: key.subarray(nul + 1) };
  } catch {
    return null;
  }
}

/** A profile's local storage, by origin, for the hosts `want` accepts. */
export function localStorage(files: ReadonlyMap<string, Uint8Array>, want: (host: string) => boolean): Map<string, StorageItem[]> {
  const raw = readLevelDb(files, (key) => {
    const o = storageOrigin(key);
    return o !== null && want(o.host);
  });
  const out = new Map<string, StorageItem[]>();
  for (const [k, v] of raw) {
    const o = storageOrigin(Buffer.from(k, 'latin1'));
    const key = o && text(o.item);
    const value = text(v);
    if (!o || key === null || value === null) continue;
    const items = out.get(o.origin) ?? [];
    items.push({ key, value });
    out.set(o.origin, items);
  }
  return out;
}
