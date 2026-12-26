// The microphone, while someone dictates: opened when dictation starts and
// closed as soon as it ends, so the system's sign that it is on goes out.
// Its sound goes to the main process and is kept nowhere.

/** Why there is no sound. */
export type MicrophoneProblem = 'blocked' | 'missing';

export interface Microphone {
  /** Stop it, once what it heard last was passed on. */
  close(): Promise<void>;
}

export interface MicrophoneHeard {
  /** The next tenth of a second: 16 kHz, mono, 16-bit, and how loud it was (0 to 1). */
  sound(pcm: ArrayBuffer, peak: number): void;
  /** It was unplugged, or the system took it away. */
  lost(): void;
}

/** What `getUserMedia` failed with, as a reason the prompt box can say; null for any other. */
export function microphoneProblem(error: unknown): MicrophoneProblem | null {
  const name = (error as { name?: unknown } | null)?.name;
  if (name === 'NotAllowedError') return 'blocked';
  return name === 'NotFoundError' ? 'missing' : null;
}

export async function openMicrophone(heard: MicrophoneHeard): Promise<Microphone> {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1 } });
  const stop = () => stream.getTracks().forEach((track) => track.stop());
  // Nothing is played, so it needs no speaker, nor waits for one.
  // (`sinkId` isn't in TypeScript's types of the page yet.)
  const context = new AudioContext({ sampleRate: 16_000, sinkId: { type: 'none' } } as AudioContextOptions);
  try {
    await context.audioWorklet.addModule('/microphone-worklet.js');
  } catch (e) {
    stop();
    void context.close();
    throw e;
  }
  const node = new AudioWorkletNode(context, 'microphone', { numberOfOutputs: 0 });
  let last = () => {};
  node.port.onmessage = ({ data }: MessageEvent<{ pcm: ArrayBuffer; peak: number; last: boolean }>) => {
    if (data.pcm.byteLength) heard.sound(data.pcm, data.peak);
    if (data.last) last();
  };
  context.createMediaStreamSource(stream).connect(node);
  for (const track of stream.getTracks()) track.addEventListener('ended', () => heard.lost());
  return {
    close: async () => {
      // An audio thread that has stopped answering doesn't hold the words back.
      await new Promise<void>((resolve) => {
        last = resolve;
        node.port.postMessage('end');
        setTimeout(resolve, 500);
      });
      stop();
      await context.close();
    },
  };
}
