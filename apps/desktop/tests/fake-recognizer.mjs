#!/usr/bin/env node
// A stand-in for the recognizer (`src/main/dictation.ts` has the lines it
// speaks): it hears nothing and says what the test scripts, one entry of
// FAKE_DICTATION for each dictation in turn:
//   {"partials":[["Open the","file"]],"final":"Open the file.","hold":"/path"}
// The partials come with the first sound, the final text once everything was
// said and, with `hold`, once that file is there. `"exit":true` ends the
// program with the first sound instead, and `"fail":true` once everything was
// said. What it was sent goes to the file
// FAKE_DICTATION_HEARD, sound as its size alone.
import { appendFileSync, existsSync } from 'node:fs';
import { createInterface } from 'node:readline';

const script = JSON.parse(process.env.FAKE_DICTATION ?? '[]');
const open = new Map();
const say = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);

createInterface({ input: process.stdin }).on('line', (line) => {
  const { pcm, ...message } = JSON.parse(line);
  const heard = pcm === undefined ? message : { ...message, bytes: Buffer.from(pcm, 'base64').length };
  if (process.env.FAKE_DICTATION_HEARD) appendFileSync(process.env.FAKE_DICTATION_HEARD, `${JSON.stringify(heard)}\n`);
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
      if (now.fail) process.exit(1);
      say({ id, type: 'final', text: now.final });
    };
    end();
  }
});
