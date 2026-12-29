// The microphone, while someone dictates: opened when dictation starts and
// closed as soon as it ends, so the system's sign that it is on goes out.
// Its sound goes to the main process and is kept nowhere.

/** Why there is no sound. */
export type MicrophoneProblem = 'blocked' | 'missing';

/** One that the user chose: the page's id for it, and its name for when it isn't there. */
export interface ChosenMicrophone {
  id: string;
  name: string;
}

/** Which one is heard. */
export interface HeardWith {
  name: string;
  /** The name of the one the user chose, which isn't there. */
  missing?: string;
}

export interface Microphone extends HeardWith {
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

/** A microphone's name without what Chromium puts behind it: "Webcam (046d:0825)", "MacBook Pro Microphone (Built-in)". */
export const plainName = (label: string): string => label.replace(/ \((?:[0-9a-f]{4}:[0-9a-f]{4}|Built-in|Virtual|Bluetooth)\)$/i, '');

/** The microphones there are, and the name of the one that macOS has as its input. */
export async function microphones(): Promise<{ system: string | null; named: ChosenMicrophone[] }> {
  const all = (await navigator.mediaDevices.enumerateDevices()).filter((device) => device.kind === 'audioinput');
  // Chromium has the system's twice: by itself, and as "Default - " and its name.
  const named = all.filter((device) => !['default', 'communications', ''].includes(device.deviceId) && device.label);
  const system = all.find((device) => device.deviceId === 'default');
  const same = named.find((device) => system && (system.groupId === device.groupId || system.label.endsWith(device.label)));
  const label = same?.label ?? system?.label ?? named[0]?.label;
  return { system: label ? plainName(label) : null, named: named.map((device) => ({ id: device.deviceId, name: plainName(device.label) })) };
}

/** The one of `named` that was chosen: also by its name, as the page's ids are new once its data was cleared. */
export const chosenOf = (named: ChosenMicrophone[], chosen: ChosenMicrophone): ChosenMicrophone | undefined =>
  named.find((one) => one.id === chosen.id) ?? named.find((one) => one.name === chosen.name);

export async function openMicrophone(heard: MicrophoneHeard, chosen: ChosenMicrophone | null = null): Promise<Microphone> {
  const open = (id?: string) => navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, ...(id && { deviceId: { exact: id } }) } });
  let { system, named } = await microphones();
  if (!named.length) {
    // They have no names before one was open.
    stop(await open());
    ({ system, named } = await microphones());
  }
  const there = chosen && chosenOf(named, chosen);
  let used = there;
  const stream = await open(there?.id).catch((e: unknown) => {
    // Unplugged this moment.
    if (!there || (e as Error).name !== 'OverconstrainedError') throw e;
    used = undefined;
    return open();
  });
  const name = used?.name ?? system ?? plainName(stream.getAudioTracks()[0]?.label ?? '');
  try {
    return { ...(await listen(stream, heard)), name, ...(chosen && !used && { missing: chosen.name }) };
  } catch (e) {
    stop(stream);
    throw e;
  }
}

const stop = (stream: MediaStream) => stream.getTracks().forEach((track) => track.stop());

async function listen(stream: MediaStream, heard: MicrophoneHeard): Promise<Pick<Microphone, 'close'>> {
  // Also while the rest is made ready.
  for (const track of stream.getTracks()) track.addEventListener('ended', () => heard.lost());
  // Nothing is played, so it needs no speaker, nor waits for one.
  // (`sinkId` isn't in TypeScript's types of the page yet.)
  const context = new AudioContext({ sampleRate: 16_000, sinkId: { type: 'none' } } as AudioContextOptions);
  await context.audioWorklet.addModule('/microphone-worklet.js').catch((e: unknown) => {
    void context.close();
    throw e;
  });
  const node = new AudioWorkletNode(context, 'microphone', { numberOfOutputs: 0 });
  let last = () => {};
  node.port.onmessage = ({ data }: MessageEvent<{ pcm: ArrayBuffer; peak: number; last: boolean }>) => {
    if (data.pcm.byteLength) heard.sound(data.pcm, data.peak);
    if (data.last) last();
  };
  context.createMediaStreamSource(stream).connect(node);
  return {
    close: async () => {
      // An audio thread that has stopped answering doesn't hold the words back.
      await new Promise<void>((resolve) => {
        last = resolve;
        node.port.postMessage('end');
        setTimeout(resolve, 500);
      });
      stop(stream);
      await context.close();
    },
  };
}
