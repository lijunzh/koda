// Speech to text for the prompt box, on this computer. The page records and
// sends the sound here; this process passes it to a recognizer and sends its
// words back. A recognizer is a small program of its own, so one that crashes
// ends a dictation and nothing else, and a different one is a different
// program. It is started with the first dictation and kept, so the next one
// starts at once; it reads and writes one JSON object per line and ends when
// its stdin closes, so it can't outlive the app.
//
//   to it:   {"id":1,"type":"start","language":"en","words":["Koda"]}
//            {"id":1,"type":"audio","pcm":"<base64: 16 kHz, mono, 16-bit>"}
//            {"id":1,"type":"finish"}   or   {"id":1,"type":"cancel"}
//   from it: {"id":1,"type":"partial","settled":"Open the","guess":"file"}
//            {"id":1,"type":"final","text":"Open the file."}
//            {"id":1,"type":"error"}
//
// What is said stays in memory: neither the sound nor the text is written to
// a file or a log, and nor is what a broken line from the program held.
import { type ChildProcess, spawn } from 'node:child_process';
import { dictationWords } from './dictation-words';

/** What a recognizer says about dictation `id`. After `final` or `error` it says no more. */
export type DictationEvent =
  | { id: number; type: 'partial'; settled: string; guess: string }
  | { id: number; type: 'final'; text: string }
  | { id: number; type: 'error' };

/** Whether the app may use the microphone, as the system has it. */
export type MicrophoneAccess = 'granted' | 'blocked';

export interface DictationDeps {
  /** The recognizer's program; null while there is none, and dictation isn't offered. */
  program: string | null;
  env: NodeJS.ProcessEnv;
  /** Send the page what the recognizer said. */
  send(event: DictationEvent): void;
  /** Ask the system for the microphone, if it hasn't been. */
  microphone(): Promise<MicrophoneAccess>;
  /** How long the last words may take, once everything was said. */
  finalWithinMs?: number;
}

/** More than the page sends at once, a tenth of a second at a time. */
const MAX_AUDIO_BYTES = 64 * 1024;
/** A line longer than any the recognizer has a reason to write. */
const MAX_LINE = 1024 * 1024;

export class Dictation {
  private program: ChildProcess | null = null;
  /** The dictations under way, each with the wait for its last words. */
  private readonly open = new Map<number, NodeJS.Timeout | null>();

  constructor(private readonly deps: DictationDeps) {}

  get available(): boolean {
    return this.deps.program !== null;
  }

  /**
   * Begin dictation `id`, in a prompt box where `names` may be said; its sound
   * may follow at once. Answers whether the microphone may be used.
   */
  async start(id: unknown, names?: unknown): Promise<MicrophoneAccess> {
    if (!this.available) throw new Error('refused: there is no recognizer');
    if (!Number.isSafeInteger(id) || this.open.has(id as number)) throw new Error('refused: a dictation has a new number');
    this.open.set(id as number, null);
    // Started while the system asks, so that it is ready by the first word.
    this.write({ id, type: 'start', language: 'en', words: dictationWords(names) });
    const access = await this.deps.microphone();
    if (access === 'blocked') this.cancel(id);
    return access;
  }

  /** What the microphone heard next in dictation `id`. */
  audio(id: unknown, pcm: unknown): void {
    if (!this.listening(id) || !(pcm instanceof ArrayBuffer) || pcm.byteLength > MAX_AUDIO_BYTES) return;
    this.write({ id, type: 'audio', pcm: Buffer.from(pcm).toString('base64') });
  }

  /** Everything was said: the last words follow, or an error if they take too long. */
  finish(id: unknown): void {
    if (!this.listening(id)) return;
    this.open.set(
      id,
      setTimeout(() => this.fail(id), this.deps.finalWithinMs ?? 15_000),
    );
    this.write({ id, type: 'finish' });
  }

  /** Forget dictation `id`: nothing more is said about it. */
  cancel(id: unknown): void {
    if (typeof id !== 'number' || !this.close(id)) return;
    this.write({ id, type: 'cancel' });
  }

  /** End every dictation and the recognizer: the page or the app is going. */
  stop(): void {
    for (const id of [...this.open.keys()]) this.close(id);
    const program = this.program;
    this.program = null;
    program?.stdin?.end();
    program?.kill();
  }

  /** Whether dictation `id` still takes sound. */
  private listening(id: unknown): id is number {
    return typeof id === 'number' && this.open.get(id) === null;
  }

  private close(id: number): boolean {
    const wait = this.open.get(id);
    if (wait) clearTimeout(wait);
    return this.open.delete(id);
  }

  private fail(id: number): void {
    if (this.close(id)) this.deps.send({ id, type: 'error' });
  }

  private write(message: object): void {
    this.program ??= this.launch();
    if (this.program.stdin?.writable) this.program.stdin.write(`${JSON.stringify(message)}\n`);
  }

  private launch(): ChildProcess {
    // Its stderr goes nowhere: it could hold what was said.
    const program = spawn(this.deps.program!, [], { env: this.deps.env, stdio: ['pipe', 'pipe', 'ignore'] });
    let rest = '';
    program.stdout.setEncoding('utf8');
    program.stdout.on('data', (chunk: string) => {
      if (this.program !== program) return;
      const lines = (rest + chunk).split('\n');
      rest = lines.pop()!;
      if (rest.length > MAX_LINE) rest = '';
      for (const line of lines) this.hear(line);
    });
    const gone = () => {
      if (this.program !== program) return;
      this.program = null;
      for (const id of [...this.open.keys()]) this.fail(id);
    };
    program.on('error', gone);
    program.on('exit', gone);
    // Written to as it ended: `exit` says so.
    program.stdin.on('error', () => {});
    return program;
  }

  private hear(line: string): void {
    const event = dictationEvent(line);
    if (!event || !this.open.has(event.id)) return;
    if (event.type !== 'partial') this.close(event.id);
    this.deps.send(event);
  }
}

/** What a line of the recognizer's says, or null when it isn't one of the lines above. */
export function dictationEvent(line: string): DictationEvent | null {
  let said: Record<string, unknown>;
  try {
    said = (JSON.parse(line) ?? {}) as Record<string, unknown>;
  } catch {
    return null;
  }
  const { id } = said;
  if (typeof id !== 'number') return null;
  if (said.type === 'partial' && typeof said.settled === 'string' && typeof said.guess === 'string')
    return { id, type: 'partial', settled: said.settled, guess: said.guess };
  if (said.type === 'final' && typeof said.text === 'string') return { id, type: 'final', text: said.text };
  return said.type === 'error' ? { id, type: 'error' } : null;
}
