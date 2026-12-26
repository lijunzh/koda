// The microphone's sound, a tenth of a second at a time, as 16-bit samples
// with how loud it was. Asked to end, it passes on what it still has.
const SIZE = 1600;

class Microphone extends AudioWorkletProcessor {
  constructor() {
    super();
    this.samples = new Int16Array(SIZE);
    this.at = 0;
    this.peak = 0;
    this.ended = false;
    this.port.onmessage = () => {
      this.pass(true);
      this.ended = true;
    };
  }

  pass(last) {
    const pcm = this.samples.slice(0, this.at).buffer;
    this.port.postMessage({ pcm, peak: this.peak, last }, [pcm]);
    this.at = 0;
    this.peak = 0;
  }

  process([input]) {
    for (const sample of input[0] ?? []) {
      const s = Math.max(-1, Math.min(1, sample));
      this.peak = Math.max(this.peak, Math.abs(s));
      this.samples[this.at++] = s * 32767;
      if (this.at === SIZE) this.pass(false);
    }
    return !this.ended;
  }
}

registerProcessor('microphone', Microphone);
