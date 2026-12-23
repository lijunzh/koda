// The manual's two pages on the app say what the app has: its shortcuts, and
// which commands it doesn't run.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { SHORTCUTS } from '../src/renderer/shortcuts';

const repo = path.join(__dirname, '../../..');
const page = (name: string) => readFileSync(path.join(repo, 'docs/src', name), 'utf8');
const oneSpace = (text: string) => text.replace(/ +/g, ' ');

describe('the manual', () => {
  it('lists the shortcuts Settings shows, and no others', () => {
    const text = page('desktop-app.md');
    const table = text.slice(text.indexOf('### Keyboard shortcuts')).split('\n\n')[1];
    const rows = table.split('\n').slice(2);
    expect(rows).toEqual(SHORTCUTS.map(([keys, what]) => oneSpace(`| ${keys} | ${what} |`)));
  });

  it("names the commands the app doesn't run, and only those", () => {
    const table: Array<{ name: string; app: string }> = JSON.parse(
      readFileSync(path.join(repo, 'koda-protocol/src/slash_commands.json'), 'utf8'),
    );
    const text = page('desktop-conversation.md');
    const start = text.indexOf('`/vim`');
    const said = text.slice(start, text.indexOf('\n\n', start));
    const [terminal, later] = said.split('only in the terminal.');
    const names = (part: string) => [...part.matchAll(/`\/([a-z]+)`/g)].map((m) => m[1]).sort();
    const where = (app: string) => table.filter((c) => c.app === app).map((c) => c.name).sort();
    expect(names(terminal)).toEqual(where('no'));
    expect(names(later)).toEqual(where('later'));
  });
});
