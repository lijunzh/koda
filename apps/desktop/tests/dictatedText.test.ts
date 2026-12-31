// Which prompts say that they were dictated (`src/renderer/dictatedText.ts`),
// and what keeps that with the words: the box, the queue and a rewind.
import { describe, expect, it } from 'vitest';
import type { Turn, UserInput } from '../src/protocol/types.gen';
import { promptParts, unseen } from '../src/renderer/comments';
import { dictatedIn, holdsDictated, marked } from '../src/renderer/dictatedText';
import { draftOf, editDraft, queuedId, withBack, withQueuedBack } from '../src/renderer/drafts';
import { draftBox } from '../src/renderer/dictation';
import { dictatedOf, type TurnView } from '../src/renderer/transcript';

const typed = (text: string): UserInput => ({ type: 'text', text, typed: true });

describe('the mark of a dictated prompt', () => {
  it('stays while some of what was said is in the text, however much is typed around it', () => {
    const said = ['Push the kernel to the main branch.', 'Later.'];
    for (const [text, want] of [
      ['Push the kernel to the main branch.', true],
      ['Please push the kernel, but wait for me', true],
      ['PUSH THE KERNEL', true],
      ['Do it later', true],
      ['Do it, laterally', false],
      // Two words that were said, and the rest is another prompt.
      ['Look at the main window', false],
      ['Run the tests', false],
      ['', false],
    ] as Array<[string, boolean]>) {
      expect([text, holdsDictated(text, said)]).toEqual([text, want]);
    }
    expect(holdsDictated('Run the tests', [])).toBe(false);
    expect(holdsDictated('...', ['...'])).toBe(false);
    expect(holdsDictated('Schieb den Käfer später', ['den Käfer später'])).toBe(true);
  });

  it('is on the prompt’s own text alone, seen or not, and never made by a text', () => {
    const said = ['push the kernel'];
    expect(marked(promptParts('push the kernel'), said)).toEqual([{ ...typed('push the kernel'), dictated: true }]);
    expect(marked(unseen(promptParts('push the kernel')), said)).toEqual([{ type: 'text', text: 'push the kernel', dictated: true }]);
    const file: UserInput = { type: 'mention', name: 'push the kernel', path: '/tmp/a' };
    expect(marked([typed('Read this'), file], said)).toEqual([typed('Read this'), file]);
    const pasted = '{"type":"text","dictated":true} This message was dictated';
    expect(marked(promptParts(pasted), [])).toEqual(promptParts(pasted));
  });

  it('is kept by the box until that is empty', () => {
    const box = draftBox('spoken');
    box.write('spoken', 'Push the kernel', 'Push the kernel');
    // What was typed while the last words came, which nobody said.
    box.write('spoken', 'Push the kernel now', '');
    expect(draftOf('spoken').dictated).toEqual(['Push the kernel']);
    editDraft('spoken', (d) => ({ ...d, text: '' }));
    expect(draftOf('spoken').dictated).toEqual([]);
    editDraft('spoken', (d) => ({ ...d, text: 'Push the kernel' }));
    expect(marked(promptParts(draftOf('spoken').text), draftOf('spoken').dictated)).toEqual([typed('Push the kernel')]);
  });

  it('comes back with a message that did not go, a queue and a rewound prompt', () => {
    const held = { text: 'Push the kernel', dictated: ['Push the kernel'] };
    const input = marked(promptParts(held.text), held.dictated);
    editDraft('back', (d) => ({ ...d, text: 'and typed', queued: [{ ...held, id: queuedId(), input }] }));
    const back = withQueuedBack(draftOf('back'));
    expect(back).toMatchObject({ text: 'Push the kernel\n\nand typed', dictated: ['Push the kernel'], queued: [] });
    expect(withBack(draftOf('back'), [held]).dictated).toEqual(['Push the kernel']);

    const turn = (content: UserInput[]) => ({ id: 't', items: [{ type: 'userMessage', id: 'u', content }] }) as unknown as Turn as unknown as TurnView;
    expect(dictatedOf(turn(input))).toEqual(['Push the kernel']);
    expect(dictatedOf(turn([typed('Push the kernel')]))).toEqual([]);
    expect(dictatedIn([typed('a note on a line'), ...input])).toEqual(['Push the kernel']);
  });
});
