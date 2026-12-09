# TODO — continue the on-device ASR work on Linux

## Session start

- [ ] **1. Check for the R1 first** (before any other work):
  - `lsusb` — look for MediaTek `0e8d:2000` (preloader) / `0e8d:201c` (fastboot), or `1d6b:0104` "r1metal console" (device already running r1metal).
  - Report what was found. If nothing: say so and continue — the code work does not need the device; flashing does.
- [ ] **2. Clone and read**:
      git clone https://github.com/strhwste/r1metal-rabbit-r1-source.git
      cd r1metal-rabbit-r1-source
  - Read in full, before writing code: `docs/overview.md`, `docs/architecture.md`, `asr/README.md`.
- [ ] **3. Baseline**: `cargo test -p r1-funcore` → expect **2511 passed, 0 failed, 8 ignored** (main is at `671b4b9`).
- [ ] **4. Ask the user** where the self-built `nemo-speech` binary should be hosted for the download button (GitHub release on the fork vs another pinned URL). Use a pinned URL constant until answered.

## Phase 1 — batch STT in the firmware

- [ ] **5. funcore ASR module** (pure decisions, `no_std`, no syscalls): `nemo-speech serve` args (`--asr-model`, `--device cpu`, `--host 127.0.0.1`, `--port 8080`, `--no-ui`, `--threads`; no `--keep-resident` exists), loopback endpoints (`/health`, `/ready`, `/v1/audio/transcriptions`), download manifest (model: HF `nvidia/nemotron-3.5-asr-streaming-0.6b` @ `1c8deaecc64b91f034d73e08dd8b64625eb3395d`, 741,548,352 bytes, SHA-256 `a5c435f294eea8f88ce68dd27b8c3bfea7f777cb2fbba04fcd30eaa555f429ae`; device paths under `/data/.r1metal/asr/`). Tests native.
- [ ] **6. Local batch STT path**: 16 kHz mono PCM16 capture (WAV) branch at `Shared::write_down` in `crates/impshell/src/voiced.rs` (~line 70); remote path keeps m4a AAC untouched; local path books nothing in the usage ledger. `parse_answer` already reads the local server's `{"text":...}` shape.
- [ ] **7. ASR supervisor** (impshell effects): lazy-spawn on first recording, poll `/ready`, idle-kill after N s, restart on crash; pid1 orphan-cleanup concern (`crates/impshell/src/pid1.rs` — `wait_for` reaps non-app children silently). Exceptions-rule comment with evidence per `docs/architecture.md:102`.
- [ ] **8. Download provisioning**: on-device download button (setup step after WiFi selection), impshell downloader, on-device SHA-256 verification of model + binary.
- [ ] **9. Flash + verify on the device** (if step 1 found one): standard r1metal flow (`scripts/setupcodebase.sh` installs `udev/70-r1metal.rules`). Checklist: RTF per chunk size R∈{0,1,3,6,13}; ASR RSS ≤ ~1.2 GB; cold load < ~10 s, warm < ~2 s; speech→visible partial < ~600 ms at 320 ms; temperature after 60 s; **German + English transcripts — user supplies the audio samples, do not fabricate**.

## Then

- [ ] **10. Phase 2** — WebSocket live partials (NeMo-Speech.cpp `docs/api.md` + `docs/server.md`): growing text while holding, finalize with punctuation on release, default chunk 320 ms (R=3), resample 24→16 kHz, language default de-DE configurable incl. auto, `<xx-XX>` keep-option client-side, 1–60 s utterances without OOM/dropped chunks.
- [ ] **11. Phase 3** — config polish: all options documented; remote URL switch (`stt_backend <url>`) with zero code changes; rewrite `docs/app/openai.md:3` ("Every paid service r1metal uses is OpenAI's") in the same commit as the local-backend change.
- [ ] **12. Final summary** with the recorded deviations (see below).

## Rules that do not change

- Additive changes only; no cloud calls on the default path; ASR server loopback-only; no new network listeners.
- funcore = pure decisions, impshell = effects; one module, one concern; the concept's one home (`docs/architecture.md`).
- Facts change in the same commit as the code (docs parity). Commit per phase, **do not squash**; push to `origin` (the fork).
- Where the brief conflicts with upstream docs, trust upstream and note it.

## Deviations to record in the final summary

1. Brief said "no runtime downloads"; the user directed an owner-triggered, SHA-256-verified download button as a post-WiFi setup step.
2. `nemo-speech serve` has no `--keep-resident` flag — lifecycle is lazy-spawn + idle-kill.
3. nemo-speech binary hosting for the download button was unresolved at handoff (step 4).
4. Environment fixes committed separately and flagged: `.gitattributes` (`* text=auto eol=lf`) and the `fixtures.rs` path-separator fix — both needed to run the suite on a fresh checkout.

## Budgets (acceptance criteria)

ASR RSS ≤ ~1.2 GB loaded; system headroom ≥ 500 MB; RTF ≥ 1.0 at default chunk; cold load < ~10 s; warm < ~2 s; no regression to themes, camera, live translator, voice notes, news.

## Build notes for this machine

- `cargo test -p r1-funcore` — host tests, no cross tooling. On Linux the repo's `tools/` sh wrappers work natively; no bypasses.
- impshell: `scripts/setupcodebase.sh`, then `cargo r1 build` once (first build ~17 GB: kernel source, LLVM 23.1.3, musl sysroot; `.cargo/config.toml` needs that clang on PATH + `kernel/toolchain/sysroot`). Then `cargo build --target aarch64-unknown-linux-musl -p r1-impshell`.
- ASR binary/model: `scripts/build-asr.sh` with `ASR_TOOLCHAIN_ROOT` at an Arm GNU toolchain (15.3.rel2 verified) on x86_64; native on aarch64. Artifacts in `out/asr/` with `SHA256SUMS`.
- Runtime tests without the device: QEMU rig in `asr/tests/qemu/` (proved the binary in Phase 0).