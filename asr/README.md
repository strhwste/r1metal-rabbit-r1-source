# On-device speech recognition

The R1 writes down what you say with a speech model that lives on Rabbit's
servers. This directory adds one that lives on the device: NeMo-Speech.cpp
serving NVIDIA's Nemotron 3.5 ASR (streaming, 0.6B, Q8_0) as a process of its
own, speaking the OpenAI-compatible HTTP API on the device's loopback
address, so nothing about what was said leaves the R1 unless the owner sends
it somewhere. The firmware's transcription client grows a local branch that
talks to it; the remote path is untouched and stays the default until the
owner switches.

Nothing here is built by `scripts/setupcodebase.sh`; run `scripts/build-asr.sh`
for the recognizer and its model, and see the phases below for what the
firmware does with them.

## What runs on the device

| Piece | Where it comes from | What it is |
|---|---|---|
| `nemo-speech` | [NVIDIA/NeMo-Speech.cpp](https://github.com/NVIDIA/NeMo-Speech.cpp) at `abb0523d8c9cd47737ebf0f6cbe389e5537ff0f8`, built by `scripts/build-asr.sh` with [patches/](patches/) | A fully static aarch64 executable, ~9 MB, no dynamic loader, ggml built for plain ARMv8-A (the Cortex-A53), no runtime downloads |
| `nemotron-3.5-asr-streaming-0.6b.q8_0.gguf` | [nvidia/nemotron-3.5-asr-streaming-0.6b](https://huggingface.co/nvidia/nemotron-3.5-asr-streaming-0.6b) at revision `1c8deaecc64b91f034d73e08dd8b64625eb3395d` | 741,548,352 bytes, SHA-256 `a5c435f294eea8f88ce68dd27b8c3bfea7f777cb2fbba04fcd30eaa555f429ae`; 16 kHz mono in, streaming RNNT out |
| SentencePiece | [google/sentencepiece](https://github.com/google/sentencepiece) at `31646a467d2051eb904e0b45de3a73e91fe1c1e3` | Built static into `nemo-speech`; never runs on its own |

Licenses: NeMo-Speech.cpp is Apache-2.0, SentencePiece is Apache-2.0, the model
weights are under the [NVIDIA Open Model Data Warehouse License 1.1](https://www.nvidia.com/en-us/agreements/nvidia-open-model-data-warehouse-license-agreement/), and r1metal itself is GPL-2.0. The build reproduces all of it from the pinned commits and revisions above; `dependencies/` and `out/` hold what it fetched and built, and neither is committed.

## Building

    scripts/build-asr.sh

Requirements: git, CMake (3.26 or newer), Ninja, curl, and a compiler for
aarch64 Linux. Three ways to have one:

- **Cross from any host**: install an [Arm GNU toolchain](https://developer.arm.com/downloads/-/arm-gnu-toolchain-downloads)
  (15.3.rel2 is what this was verified with; the Windows, Linux and macOS host
  builds all work) and point `ASR_TOOLCHAIN_ROOT` at its install root:

        ASR_TOOLCHAIN_ROOT=/path/to/arm-gnu-toolchain-15.3.rel2-x86_64-aarch64-none-linux-gnu \
            scripts/build-asr.sh

  [asr/toolchain-aarch64.cmake](toolchain-aarch64.cmake) is the CMake file it
  configures with; the resulting binaries link glibc statically because the
  R1's rootfs has no loader to give them.
- **Native on aarch64 Linux**: the script builds with the host compiler, no
  toolchain variable needed.
- **macOS**: through the same Lima VM `scripts/setupcodebase.sh` sets up,
  cross-building as above inside it.

The artifacts land in `out/asr/`: `nemo-speech`, the model GGUF, and
`SHA256SUMS` covering both. The model is fetched at most once and kept only
whole and as pinned; a rerun rebuilds the binary and reuses both.

## How it was verified

Phase 0 ran the built binary under `qemu-system-aarch64 -M virt -cpu cortex-a53`
with an Alpine `linux-virt` kernel and a busybox initramfs ([tests/qemu/](tests/qemu/)),
the closest thing to the R1's A53 without the device in hand:

- `nemo-speech transcribe` loaded the model and transcribed a test WAV, exit 0.
- `nemo-speech serve` came up on loopback: `/health` reported ok, `/ready`
  reported ready once the model was loaded, `/v1/models` listed the model, and
  a multipart `POST /v1/audio/transcriptions` — the exact request shape the
  firmware's transcription client sends — answered `200 {"text": "..."}`.
- The binary is a static ELF: no `PT_INTERP`, no dynamic section.

What only the device can answer — real-time factor per chunk size, resident
memory, cold and warm load times, partial-transcript latency, temperature —
is the device verification checklist in the flashing guide.

## Onto the device

The firmware does not carry the recognizer; the owner fetches it once, over WiFi, with a click on `SPEECH MODEL`
under `SETTINGS`, `FEATURES`, `NOTES`. The line tells where the files stand: `CLICK TO FETCH N MB`, `FETCHING, N%`,
`ON THE DEVICE`, or `FAILED, CLICK TO TRY AGAIN`. The `recognizer` thread fetches the server, then the model, into
`.r1metal/asr/` under the safe's key, each into `NAME.new` first: a download cut short is taken up where it
stopped (`Range`), a redirect is followed only to another `https` address, and a file takes its place only once it
has its pinned size and SHA-256 (`r1_funcore::asr::fetch::FILES`). The server comes from the fork's release
`asr-nemo-speech-abb0523`, built by `scripts/build-asr.sh`; the model from Hugging Face at its pinned revision.
The directory is the device's own: no backup takes it, and a restore keeps it.

Until both files are on the device, a recording written down on the device fails with the recognizer missing
(`asr::to_missing_line`); nothing is sent elsewhere in its place.

## The firmware's side

The phases below are the firmware work this directory exists for; each lands
as its own commit:

1. **Batch transcription**: hold the button, speak, release; the recording is
   written down by the local server instead of Rabbit's, and the words flow on
   into the conversation as they do today. A supervisor starts the server when
   the first recording asks for it and stops it again when idle.
2. **Live partials**: the words appear while the button is held, over the
   server's realtime WebSocket, and finalize with punctuation on release.
3. **The switch**: a setting names where words are written down — `local`, or
   the URL of any OpenAI-compatible transcription endpoint — with the local
   path the default once the model is on the device.

The server binds `127.0.0.1` only; no new listener faces the network, and the
default path makes no cloud calls.