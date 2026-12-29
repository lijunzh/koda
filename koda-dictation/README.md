# koda-dictation

The program that turns speech into text for Koda's server, with
[whisper.cpp](https://github.com/ggml-org/whisper.cpp). It runs on this
computer, on Apple Silicon Macs, and opens neither the microphone nor the
network: the sound comes in on its stdin, the words go out on its stdout, one
JSON object per line. `src/lines.rs` has the lines.

It is a program of its own so that a crash ends a dictation and no thread, and
so that ending it gives the model's memory back.

```bash
koda-dictation MODEL SPEECH_DETECTOR
```

Both are files in whisper.cpp's format. With each dictation comes a list of the
project's names: Whisper is told to expect the first ones, and a phrase that can
only mean one of them is written as it is spelled (`src/names.rs`). Nothing that
is said goes to a file or a log.
