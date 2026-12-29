#!/usr/bin/env node
// A stand-in for `koda-dictation`, the program that Koda's server turns speech
// into text with: it hears nothing and says what the test scripts, one entry of
// the JSON file MODEL.script for each dictation in turn:
//   {"partials":[["Open the","file"]],"final":"Open the file.","hold":"/path"}
// The partials come with the first sound, the final text once everything was
// said and, with `hold`, once that file is there. `"exit":true` ends the
// program with the first sound instead. What it was sent goes to the file
// MODEL.heard, sound as its size alone.
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

const model = process.argv[2];
const heardIn = `${model}.heard`;
// One that takes over from another goes on where that one was.
const before = existsSync(heardIn) ? readFileSync(heardIn, 'utf8').match(/"type":"start"/g)?.length ?? 0 : 0;
const script = JSON.parse(readFileSync(`${model}.script`, 'utf8')).slice(before);
const open = new Map();
const say = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);

createInterface({ input: process.stdin }).on('line', (line) => {
  const { pcm, ...message } = JSON.parse(line);
  const heard = pcm === undefined ? message : { ...message, bytes: Buffer.from(pcm, 'base64').length };
  appendFileSync(heardIn, `${JSON.stringify(heard)}\n`);
  const { id, type } = message;
  if (type === 'start') return void open.set(id, { ...(script.shift() ?? { final: '' }), spoken: false });
  const now = open.get(id);
  if (!now) return;
  if (type === 'cancel') return void open.delete(id);
  if (type === 'audio' && !now.spoken) {
    now.spoken = true;
    if (now.exit) process.exit(1);
    for (const [settled, guess] of now.partials ?? []) say({ id, type: 'partial', settled, guess });
  }
  if (type === 'finish') {
    const end = () => {
      if (now.hold && !existsSync(now.hold)) return void setTimeout(end, 20);
      say(now.fail ? { id, type: 'error' } : { id, type: 'final', text: now.final });
    };
    end();
  }
});
