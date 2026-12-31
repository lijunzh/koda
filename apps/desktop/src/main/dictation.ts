// Speech to text for the prompt box. The page records and sends the sound
// here; Koda's server, on this computer, turns it into words
// (`dictation/start` and what follows it), and they go back to the page. The
// server's messages belong to the connection that dictates, this one, so the
// page's dictations are its own by a number each.
//
// What is said stays in memory: neither the sound nor the text is written to
// a file or a log.
import type { DictationResponse, DictationStartResponse } from '../protocol/types.gen';

/** What becomes of dictation `id`. After `final` or `error` nothing more. */
export type DictationEvent =
  | { id: number; type: 'partial'; settled: string; guess: string }
  | { id: number; type: 'final'; text: string }
  | { id: number; type: 'error' };

/** What a dictation is about, whose names may be said. */
export interface DictationAbout {
  folder: string | null;
  /** Koda's project. */
  projectId: string | null;
}

/** Whether the app may use the microphone, as the system has it. */
export type MicrophoneAccess = 'granted' | 'blocked';

export interface DictationDeps {
  request(method: string, params: unknown): Promise<unknown>;
  /** Tell the page what became of a dictation. */
  send(event: DictationEvent): void;
  /** Tell the page whether dictation is there, and how its model's download is. */
  tell(state: DictationResponse): void;
  /** Ask the system for the microphone, if it hasn't been. */
  microphone(): Promise<MicrophoneAccess>;
}

/** More than the page sends at once, a tenth of a second at a time. */
const MAX_AUDIO_BYTES = 64 * 1024;

/** A dictation of the page's: the server's id for it, once it has one. */
interface Open {
  server: string | null;
  finished: boolean;
}

export class Dictation {
  private readonly open = new Map<number, Open>();
  /** What the server said of a dictation before it said its id: the last words come after those before. */
  private early: Array<{ method: string; params: Record<string, unknown> }> = [];
  private state: DictationResponse | null = null;
  /** The model as the last notice had it, since the server was last asked. */
  private noticed: DictationResponse['model'] | null = null;

  constructor(private readonly deps: DictationDeps) {}

  /** Whether the prompt boxes have a microphone. */
  get offered(): boolean {
    return this.state?.supported === true;
  }

  /** What the server last said of it; null while it hasn't. */
  get now(): DictationResponse | null {
    return this.state;
  }

  /** The app is connected to a server: ask it. */
  connected(): Promise<void> {
    return this.ask('dictation/read');
  }

  /** The connection is gone, and with it every dictation. */
  lost(): void {
    for (const id of [...this.open.keys()]) this.fail(id);
  }

  /** A message of the server's. */
  hear(message: { method?: string; params?: Record<string, unknown> }): void {
    const { method, params = {} } = message;
    if (method === 'dictation/model/updated') {
      this.noticed = params.model as DictationResponse['model'];
      if (this.state) this.said({ ...this.state, model: this.noticed });
    }
    if (method !== 'dictation/updated' && method !== 'dictation/completed') return;
    const id = [...this.open].find(([, one]) => one.server === params.dictationId)?.[0];
    if (id === undefined) {
      if ([...this.open.values()].some((one) => one.server === null)) this.early.push({ method, params });
      return;
    }
    if (method === 'dictation/updated') return this.deps.send({ id, type: 'partial', settled: String(params.settled), guess: String(params.guess) });
    if (typeof params.text !== 'string') return this.fail(id);
    this.open.delete(id);
    this.deps.send({ id, type: 'final', text: params.text });
  }

  /** Download the model; `dictation/model/updated` says how that goes. */
  async download(): Promise<void> {
    if (!this.offered) throw new Error('refused: this Koda has no dictation');
    await this.ask('dictation/model/download');
  }

  /** Stop the download; what came goes. */
  async cancelDownload(): Promise<void> {
    if (!this.offered) throw new Error('refused: this Koda has no dictation');
    await this.ask('dictation/model/cancel');
  }

  /**
   * Begin dictation `id` (`about`: `DictationAbout`); its sound may follow once
   * this resolves with whether the microphone may be used.
   */
  async start(id: unknown, about: unknown): Promise<MicrophoneAccess> {
    if (!this.offered) throw new Error('refused: this Koda has no dictation');
    if (!Number.isSafeInteger(id) || this.open.has(id as number)) throw new Error('refused: a dictation has a new number');
    const one: Open = { server: null, finished: false };
    this.open.set(id as number, one);
    // Begun while the system asks, so that the model is ready by the first word.
    const { folder, projectId } = (about ?? {}) as Record<string, unknown>;
    const params = { ...(typeof folder === 'string' && { cwd: folder }), ...(typeof projectId === 'string' && { projectId }) };
    const begun = this.deps.request('dictation/start', params).then((answer) => {
      one.server = (answer as DictationStartResponse).dictationId;
      const early = this.early.filter(({ params }) => params.dictationId === one.server);
      this.early = this.early.filter((message) => !early.includes(message));
      // Cancelled, or lost, before the server had answered.
      if (this.open.get(id as number) !== one) void this.request('dictation/cancel', one);
      else early.forEach((message) => this.hear(message));
    });
    const access = this.deps.microphone();
    try {
      await begun;
    } catch (e) {
      if (this.open.get(id as number) === one) this.open.delete(id as number);
      // The model may be gone: the next click asks for it.
      void this.connected().catch(() => {});
      throw e;
    } finally {
      if (![...this.open.values()].some((other) => other.server === null)) this.early = [];
    }
    if ((await access) === 'blocked' && this.open.get(id as number) === one) this.cancel(id);
    return access;
  }

  /** What the microphone heard next in dictation `id`. */
  audio(id: unknown, pcm: unknown): void {
    const one = this.listening(id);
    if (!one || !(pcm instanceof ArrayBuffer) || pcm.byteLength > MAX_AUDIO_BYTES) return;
    void this.request('dictation/appendAudio', one, { audio: Buffer.from(pcm).toString('base64') });
  }

  /** Everything was said: the last words follow, or an error. */
  finish(id: unknown): void {
    const one = this.listening(id);
    if (!one) return;
    one.finished = true;
    void this.request('dictation/finish', one);
  }

  /** Forget dictation `id`: nothing more is said about it. */
  cancel(id: unknown): void {
    const one = this.open.get(id as number);
    if (!one) return;
    this.open.delete(id as number);
    void this.request('dictation/cancel', one);
  }

  /** The page or the app is going. */
  stop(): void {
    for (const id of [...this.open.keys()]) this.cancel(id);
  }

  /** Dictation `id`, if it still takes sound. */
  private listening(id: unknown): Open | null {
    const one = this.open.get(id as number);
    return one && !one.finished ? one : null;
  }

  private said(state: DictationResponse): void {
    this.state = state;
    this.deps.tell(state);
  }

  private fail(id: number): void {
    if (this.open.delete(id)) this.deps.send({ id, type: 'error' });
  }

  /** Ask the server for its state. A notice that came meanwhile is newer than the answer. */
  private async ask(method: string): Promise<void> {
    this.noticed = null;
    const answer = (await this.deps.request(method, {})) as DictationResponse;
    this.said(this.noticed ? { ...answer, model: this.noticed } : answer);
  }

  /**
   * Ask the server something about `one`. If it refuses, there is no such
   * dictation any more: it said how that ended before, or it never will.
   */
  private async request(method: string, one: Open, more: object = {}): Promise<void> {
    if (one.server === null) return;
    try {
      await this.deps.request(method, { dictationId: one.server, ...more });
    } catch {
      const id = [...this.open].find(([, other]) => other === one)?.[0];
      if (id !== undefined) this.fail(id);
    }
  }
}
