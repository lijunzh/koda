// TypeScript types for Koda's protocol, generated from the schema the Rust
// types produce (docs/src/protocol-schema.json, which a koda-protocol test
// keeps current). Writes src/protocol/types.gen.ts, which isn't committed:
// the page can't drift from the server it ships with. Also writes
// src/protocol/side.gen.ts: the words a side chat is opened with, which
// koda-protocol keeps for the TUI's `/side` too (`koda-protocol/src/side.rs`),
// and src/protocol/commands.gen.ts: the slash commands, one table for the
// TUI and the app (`koda-protocol/src/slash_commands.rs`).
import { compile } from 'json-schema-to-typescript';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const app = join(dirname(fileURLToPath(import.meta.url)), '..');
const schemaPath = join(app, '../../docs/src/protocol-schema.json');
const outPath = join(app, 'src/protocol/types.gen.ts');
const schema = JSON.parse(readFileSync(schemaPath, 'utf8'));

// A $ref with sibling keys (a description) makes json-schema-to-typescript
// emit a numbered copy of the type it names (Session1, Turn3…): keep the $ref.
const bareRefs = (v) => {
  if (Array.isArray(v)) return v.map(bareRefs);
  if (v && typeof v === 'object') {
    if (typeof v.$ref === 'string') return { $ref: v.$ref };
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, bareRefs(x)]));
  }
  return v;
};
const defs = bareRefs(schema.$defs);
// The schema's root is a catalogue of methods, not a type: a root that
// references every definition makes each one a named export.
const root = {
  title: 'KodaProtocol',
  type: 'object',
  additionalProperties: false,
  properties: Object.fromEntries(Object.keys(defs).map((k) => [k, { $ref: `#/$defs/${k}` }])),
  $defs: defs,
};
let ts = await compile(root, 'KodaProtocol', {
  bannerComment:
    '/* Generated from docs/src/protocol-schema.json by scripts/gen-types.mjs. Do not edit. */',
  additionalProperties: false,
  unreachableDefinitions: true,
  strictIndexSignatures: false,
  format: false,
  declareExternallyReferenced: true,
});
// Method name -> its params and result types, from the catalogue.
const name = (ref) => (ref && ref.$ref ? ref.$ref.split('/').pop() : 'unknown');
const table = (obj, fields) =>
  Object.entries(obj)
    .map(
      ([m, v]) =>
        `  ${JSON.stringify(m)}: { ${fields.map((f) => `${f}: ${v[f] ? name(v[f]) : 'unknown'}`).join('; ')} };`,
    )
    .join('\n');
ts += `\nexport interface Methods {\n${table(schema.methods, ['params', 'result'])}\n}\n`;
ts += `export interface Notifications {\n${table(schema.notifications, ['params'])}\n}\n`;
ts += `export interface ServerRequests {\n${table(schema.serverRequests, ['params', 'result'])}\n}\n`;
mkdirSync(dirname(outPath), { recursive: true });
writeFileSync(outPath, ts);

// A side chat's instructions and boundary, the TUI's words.
const sideText = (file) => readFileSync(join(app, '../../koda-protocol/src', file), 'utf8');
writeFileSync(
  join(app, 'src/protocol/side.gen.ts'),
  '/* Generated from koda-protocol/src/side_*.txt by scripts/gen-types.mjs. Do not edit. */\n' +
    `export const SIDE_DEVELOPER_INSTRUCTIONS = ${JSON.stringify(sideText('side_instructions.txt'))};\n` +
    `export const SIDE_BOUNDARY = ${JSON.stringify(sideText('side_boundary.txt'))};\n`,
);

// The slash commands both clients offer, the table the TUI reads.
const commands = JSON.parse(sideText('slash_commands.json'));
writeFileSync(
  join(app, 'src/protocol/commands.gen.ts'),
  '/* Generated from koda-protocol/src/slash_commands.json by scripts/gen-types.mjs. Do not edit. */\n' +
    'export interface SlashCommand {\n' +
    '  name: string;\n' +
    '  aliases?: readonly string[];\n' +
    '  description: string;\n' +
    '  argumentHint?: string;\n' +
    '  terminal?: boolean;\n' +
    "  app: 'yes' | 'later' | 'no';\n" +
    '}\n' +
    `export const SLASH_COMMANDS: readonly SlashCommand[] = ${JSON.stringify(commands, null, 2)};\n` +
    // What `/init` and Draft for me ask the model, the TUI's words.
    `export const INIT_PROMPT = ${JSON.stringify(sideText('init_prompt.txt').trimEnd())};\n`,
);
