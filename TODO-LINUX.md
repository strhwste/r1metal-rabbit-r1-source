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

- [x] **5. funcore ASR module** (pure decisions, `no_std`, no syscalls): `nemo-speech serve` args (`--asr-model`, `--device cpu`, `--host 127.0.0.1`, `--port 8080`, `--no-ui`, `--threads`; no `--keep-resident` exists), loopback endpoints (`/health`, `/ready`, `/v1/audio/transcriptions`), download manifest (model: HF `nvidia/nemotron-3.5-asr-streaming-0.6b` @ `1c8deaecc64b91f034d73e08dd8b64625eb3395d`, 741,548,352 bytes, SHA-256 `a5c435f294eea8f88ce68dd27b8c3bfea7f777cb2fbba04fcd30eaa555f429ae`; device paths under `/data/.r1metal/asr/`). Tests native.
  - **Done:** `crates/funcore/src/asr.rs` — `serve_args`, `HOST`/`PORT`/`THREADS`/`RECOGNITION_RATE`, `HEALTH`/`READY`/`TRANSCRIPTIONS`, `MODEL_PATH`/`MODEL_URL`/`MODEL_BYTES`/`MODEL_SHA256`, `to_recognition_wav` (m4a→decode→lead→48→16 kHz→WAV), `request_form` (WAV + language + prompt). Layer 3 (`&["hw","input","fs","net","asr"]` in `boundaries.rs`), `pub mod asr;` in `lib.rs`. 4 tests pass; full funcore suite 2517 passed / 0 failed / 8 ignored (baseline 2511 + 2 wav + 4 asr).
  - **Deviation recorded:** the WAV form builder lives in `asr.rs` (not beside the WAV encoder in `codec/wav.rs`) — the form is a recognizer decision (language/prompt fields, `note.wav` name), the encoder is a format; one home each. `to_recognition_wav` reuses `codec::aac::{read_track, Config, Decoder, track_samples}` + `base::resample::Resampler` + `codec::wav::encode` + `codec::form::Form`, all `pub(crate)`/`pub` crate-reachable.
  - **API note for step 7 (supervisor):** `serve_args()` returns the arguments *behind* the binary (`"serve"` first); the supervisor spawns `BINARY_PATH` with those args (`/data/.r1metal/asr/nemo-speech`, a constant beside `MODEL_PATH`). `to_recognition_wav` returns `Err(Flaw)` for what is no recording; `request_form(boundary, wav, language, prompt)` omits empty language/prompt fields.
  - **Confirmed against upstream `docs/server.md` + `docs/api.md`** (pinned commit `abb0523`): serve defaults `--host 127.0.0.1 --port 8080`; `--no-ui` disables the playground; `--threads N` (default 4). Readiness is `GET /ready` → `{"ready": true, ...}`, **503 while not ready**; `GET /health` → `{"status":"ok",...}`; both unauthenticated. Transcription is `POST /v1/audio/transcriptions`, multipart, field `file` = **RIFF/WAVE** (PCM16 or float32, 8–96 kHz, mono or stereo→downmixed), **not** m4a/AAC; `language` = a language code (model default otherwise); `prompt` = one boosted phrase; `automatic_punctuation` defaults true. Response `{"text":"..."}` (json) — the exact shape `openai::transcript::parse_answer` already reads. The server binds loopback by default; keep it there.
- [x] **6. Local batch STT path**: branch at `Shared::write_down` in `crates/impshell/src/voiced.rs` (~line 70); remote path keeps m4a AAC untouched; local path books nothing in the usage ledger.
  - **Done:** the branch is in `Shared::write_down`: `Stt::Local` posts the recording's sound to the device's own recognizer over the loopback, anywhere else it goes to the remote service as before. funcore: `Target::parse` now takes `http`/`ws` but only for a host that is the device itself (the loopback addresses and localhost), `Target::is_loopback` says whether a target names it, and `asr::transcription_url` names the endpoint beside its constants. impshell: the connection stream is now `Plain` (a bare TCP wire, loopback only) or `Secure` (TLS), `web::reach` drops the naming and the handshake for the device's own address, and the test servers gain a clear variant; a new `asr` module (layer 12) decodes the m4a to the recognition's WAVE and posts it in the clear with no key, booking nothing in the ledger; `Account` holds the owner's `Stt` word, pushed from `follow_settings` as the terms are. Tests: funcore 2518 passed (+ the clear-scheme target test), impshell 265 passed + boundaries 23, zero warnings.
  - **Deviation recorded:** the local path decodes the recorded m4a (48 kHz AAC) to the recognition's 16 kHz-mono WAVE instead of adding a second 16 kHz capture mode — the smaller additive change that reaches the same WAV. Live partials (`on_words`) are ignored until Phase 2 and the language is left to the model's auto-detect until Phase 3 adds the setting; `Stt::Remote` still routes to the OpenAI service until Phase 3 wires the owner's address.
  - **Design decision (derived, record it):** `write_down` receives the finished **m4a/AAC** bytes (`Query::Voice { sound, seconds }`; `sound` is the m4a from `Memo::finish`), but the local server wants **WAV/PCM16/16 kHz**. Rather than add a second 16 kHz capture mode that branches the recording pipeline (a bigger, riskier change against "additive only"), the local branch **decodes the m4a AAC → PCM, resamples 48→16 kHz, and wraps in WAV, all in funcore**, reusing `codec::aac::Decoder` and `base::resample::Resampler`. The remote path is unchanged. (The brief/TODO's "16 kHz capture" wording is the ideal; decoding the existing m4a is the smaller additive change that reaches the same WAV. Note as a deviation if it matters.)
  - **New funcore piece (no existing WAV writer — checked):** a WAV encoder for mono PCM16 at a given rate, in the layer that owns sound formats. The local request form is **not** `openai::transcript::request_form` (that builds an m4a/`audio/mp4` form); it needs a WAV form. Keep the local form builder beside the WAV encoder, one home.
  - `parse_answer` already reads the local server's `{"text":...}` shape, so the answer side is reused as-is.
  - **Layering (verified against `boundaries.rs` `CORE_LAYERS`):** a new root module must be named in a layer and may import only strictly-lower layers. `asr` imports `base` (L1) and `codec` (L2), so it goes in layer 3: add `asr` to `&["hw","input","fs","net","asr"]` in `crates/impshell/tests/boundaries.rs`, and `pub mod asr;` in `crates/funcore/src/lib.rs`.
  - **File plan (funcore, step 5+6):**
    - `crates/funcore/src/codec/wav.rs` — the WAV encoder (mono PCM16 at a rate); a sound format, so `codec` (L2), uses only `base`. No WAV writer exists today (checked).
    - `crates/funcore/src/asr.rs` — the device's own recognizer's decisions: `nemo-speech serve` args, loopback endpoint paths (`/health`, `/ready`, `/v1/audio/transcriptions`), the download manifest (pinned model + SHA-256 + device path), the local transcription request form (WAV, not m4a), and the m4a→16 kHz-mono-PCM chain. Uses `codec::aac::{read_track, track_samples, Decoder}` (both `pub(crate)`, crate-reachable), `base::resample::Resampler` (`pub(crate)`), `codec::form::Form` (`pub(crate)`), `codec::wav`.
    - Wire the local branch into `Shared::write_down` (`crates/impshell/src/voiced.rs`): when the setting is `Stt::Local`, build the WAV from the m4a and POST to `http://127.0.0.1:8080/v1/audio/transcriptions`; book nothing in the ledger. The remote path is untouched.
- [x] **7. ASR supervisor** (impshell effects): lazy-spawn on first recording, poll `/ready`, idle-kill after N s, restart on crash; pid1 orphan-cleanup concern (`crates/impshell/src/pid1.rs` — `wait_for` reaps non-app children silently). Exceptions-rule comment with evidence per `docs/architecture.md:102`.
  - **Done:** funcore `asr.rs` holds the decisions — `READY_PATIENCE` (30 s), `READY_POLL` (250 ms), `IDLE_STANDING` (120 s), `is_patience_spent`/`is_idle`, and the lifecycle lines (`to_starting_line`, `to_ready_line`, `to_ended_line`, `to_idle_line`, `to_unready_line`, `to_missing_line`). impshell `asr.rs` holds the effects: a watcher thread (spawned on the first local transcription, behind one `SERVER`/`ASKED`/`CHANGED` mutex+condvar) that lazily `fork`/`execv`s `BINARY_PATH` with `asr::serve_args()`, polls `GET /ready` in the clear over `web::reach`+`ask_once`, and reaps the child, idle-kills it (`SIGKILL`) once it has stood past its time, and clears a crashed one so the next ask starts a fresh one; the transcription path asks the watcher for a ready server and posts to it. Tests: funcore 2520 passed (+2 asr), impshell 266 passed + boundaries 23, zero warnings.
  - **pid1 orphan concern resolved without touching pid1:** the server is forked with `PR_SET_PDEATHSIG` (`SIGKILL`), so it dies with the watch and is never orphaned onto pid1, whose `waitpid(-1)` in `wait_for` would otherwise reap it silently and leave it standing with its ~1.2 GB. The one-line why-comment with that evidence sits on the `prctl` call per `docs/architecture.md:102`.
- [x] **8. Download provisioning** (built 2026-12-10, not yet run on the device): `SPEECH MODEL` under `SETTINGS`, `FEATURES`, `NOTES` shows where the files stand and fetches them on a click.
  - **Done:** funcore `asr::fetch` (the files, their pinned URL/size/SHA-256, `Range` resume, redirects only to `https`, the checks of an answer, of a part and of the whole) and `domain::recognizer` (the state: asks counted by the Ui, phases `Unknown`/`Absent`/`Fetching`/`Kept`/`Failed`, told only when the percent changes); the line and its words in `ui/screen/recognizer.rs`; impshell `recognizer.rs`, a part of its own (`sources!`, `Parts`, `start`/`serve`/`steer`, `is_quiet`) that holds the network with `Online::hold` (no key), writes into `NAME.new` and gives it its place only once whole (`Data::size`, `extend`, `settle`). `asr` moved up to funcore's layer of `openai` so it may use `storage::paths`; `.r1metal/asr` is the device's own in backups.
  - **Gates (VM):** `cargo test --workspace` (funcore 2527, impshell 267, boundaries 23), both clippys with `-D warnings`, `fmt --check` and `r1 visibility` pass; the `--ignored` gate needs `stock/` and was not run. The earlier ASR commits failed fmt, clippy and visibility; fixed in their own commits.
  - **Binary pinned:** `scripts/build-asr.sh` in the VM (native aarch64) built `out/asr/nemo-speech`, 9,109,424 bytes, SHA-256 `87efb378c18e69e27be14b219a55cb25901089ba5cdc3e8c163da39193e58e03`: static (no `PT_INTERP`), no dotprod/i8mm/fp16 instructions, LSE atomics only in libgcc's runtime-switched `__aarch64_*` helpers; `serve` came ready with the model in 4 s in the VM (not the A53). The script had three gaps, fixed: it did not init the `llama.cpp` and `cpp-httplib` submodules, a native build tuned ggml to the building CPU, and a native build linked dynamically; it now refuses an executable that asks for a loader.
  - **Open:** the owner uploads exactly that `out/asr/nemo-speech` to the fork's release `asr-nemo-speech-abb0523`; until then the server's download answers 404 and nothing is kept. Not a setup step after WiFi yet: the line lives in the settings; a recording written down locally with the files missing still fails with `to_missing_line` (no cloud fallback, by the rule "no cloud calls on the default path").
- [ ] **9. Flash + verify on the device** (if step 1 found one): standard r1metal flow (`scripts/setupcodebase.sh` installs `udev/70-r1metal.rules`). Checklist: RTF per chunk size R∈{0,1,3,6,13}; ASR RSS ≤ ~1.2 GB; cold load < ~10 s, warm < ~2 s; speech→visible partial < ~600 ms at 320 ms; temperature after 60 s; **German + English transcripts — user supplies the audio samples, do not fabricate**.

## Then

- [ ] **10. Phase 2** — WebSocket live partials (NeMo-Speech.cpp `docs/api.md` + `docs/server.md`): growing text while holding, finalize with punctuation on release, default chunk 320 ms (R=3), resample 24→16 kHz, language default de-DE configurable incl. auto, `<xx-XX>` keep-option client-side, 1–60 s utterances without OOM/dropped chunks.
- [ ] **11. Phase 3** — config polish: all options documented; remote URL switch (`stt_backend <url>`) with zero code changes; rewrite `docs/app/openai.md:3` ("Every paid service r1metal uses is OpenAI's") in the same commit as the local-backend change.
- [ ] **12. Final summary** with the recorded deviations (see below).

## Phase 4 — one remote endpoint for every service, brought over by QR (owner-directed, after Phase 3)

The owner runs a LiteLLM proxy on a tailnet (Tailscale or similar) that fronts every
service the device uses, behind one API key. Instead of typing a URL and a key on the
320x480 screen, a small HTML page turns them into a QR code the R1 scans in its existing
key window, and the R1 points all of its OpenAI-compatible traffic at that one endpoint.
A harness (opencode / Hermes / Claude CLI / codex) runs on another device and connects the
same way opencode's own QR login does. Record every decision here before building it.

- [ ] **13. Configurable base URL for every OpenAI-compatible service.** Today every
  endpoint is a hardcoded `api.openai.com` constant (`openai::models::{transcriber,responses,image,realtime,live,...}::ADDRESS`)
  parsed by `openai::request::parse_target` -> `codec::http::Target::parse`. Add one
  owner-set base URL the `Account` holds (set where `Account::set_terms` already lands from
  the settings' keeper) and have every ask resolve its path against it instead of the
  constant. One home for the concept: the base URL is an `Account` field, not a per-service
  switch. Keep `https`/`wss` unless step 14 says otherwise.
- [ ] **14. Plain HTTP on the tailnet, or TLS at the proxy.** `Target::parse` accepts only
  `https`/`wss` (architecture: "HTTP and WebSocket under TLS only", `docs/firmware/network.md`).
  A tailnet LiteLLM is usually plain `http://`. Decide and record: either the proxy serves
  TLS (tailscale serve / a cert) and nothing changes, or a narrow exception lets a
  tailnet-range endpoint speak plain HTTP. Do **not** open plain HTTP to arbitrary hosts.
  This is a real tension with the law; note it as a deviation either way.
- [ ] **15. QR provisioning of endpoint + key.** The key window (`ui/screen/keying.rs`,
  `domain::scene::Scan { Key, Tunnel }`, `Ui::take_scan`/`take_key_scan`/`take_tunnel_scan`)
  already scans an OpenAI key or a WireGuard config. Add a `Scan` variant (e.g. `Endpoint`)
  carrying base URL + API key (and, if step 14 needs it, a flag), parsed from the scanned
  code by funcore, kept where the key and tunnel are kept. The HTML page (a small static
  file, or generated by a script) encodes the same shape into a QR the R1's viewfinder reads.
- [ ] **16. API key through the same path.** LiteLLM needs a key; it is the same `openai::key`
  the account already stores (`.r1metal/openai/key`, `key::parse_file`/`to_bearer`), so the
  QR carries it and it lands in the existing store. No second key concept.
- [ ] **17. Harness connection (stretch, last).** Let the R1 connect to a harness on another
  device the way opencode's QR login does. This is the largest and least-specified piece:
  decide what "interface for decision making" means against r1metal's own `funcore`/`impshell`
  split before writing code. Likely out of scope for a firmware change; capture the shape
  and the owner's exact intent first, then decide whether it belongs on the device at all.
- [ ] **18. Document it.** A README/section for the endpoint+QR flow, and update
  `docs/app/openai.md` (the "Every paid service r1metal uses is OpenAI's" line) once the
  base URL is configurable. Same-commit facts parity.

## Owner's answers (2026-12-10)

- **Device:** the R1 runs Rabbit OS with a **locked** bootloader. The unlock is the owner's to do, in Rabbit OS (developer mode, then the unlock under device modification, online); the device test waits until then.
- **Order:** step 8 (download button) comes before any flash, so that a fresh flash with `stt_backend local` has a way to the recognizer. Phase 4 joins this work: own OpenAI-compatible endpoint + API key, Tailscale and opencode, all brought over by QR, none typed.
- **Binary hosting (step 4 answered):** a GitHub release of the fork `strhwste/r1metal-rabbit-r1-source`; the firmware pins its URL and SHA-256 as constants, the owner uploads the file.
- **Tailscale:** `tailscaled` runs **on the R1** as a supervised process of its own (as `nemo-speech` is), userspace networking, auth key by QR. A plain WireGuard config cannot join a tailnet (Tailscale needs its control plane), so the existing `Scan::Tunnel` does not cover it. Deviation: a third-party binary and a loopback proxy on the device.
- **Plain HTTP (step 14 answered):** allowed **only** for tailnet addresses, `100.64.0.0/10` and names under `.ts.net`; the path is WireGuard-encrypted. Everywhere else TLS stays required. Deviation from "HTTP and WebSocket under TLS only".
- **opencode (step 17 answered):** the R1 is a **voice client** of an `opencode serve` on another machine: speech in, the reply read aloud. Pairing by the QR that `opencode pair` prints (a one-use link `http://HOST:PORT/auth/connect/CODE`, 5 minutes; a JSON request to it returns a session token used as the password, basic auth user `opencode`). API per opencode.ai/docs/server: `POST /api/session`, `POST /api/session/{id}/prompt` (returns once queued), `POST /api/experimental/session/{id}/wait`, `GET /api/session/{id}/message`, events on `GET /api/event`. The prompt body's fields are not documented on that page: read them from opencode's OpenAPI before building.
- **Build disk:** the Mac has ~11 GB free; the Lima VM's disk goes on the external `SANDISK USB` (exFAT, ~38 GB free, no sparse files, no unix sockets: only the disk image may lie there).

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
5. Owner-directed (Phase 4): every OpenAI-compatible service redirectable to one LiteLLM endpoint over a tailnet, provisioned by a scanned QR (endpoint + API key), with a harness (opencode/Hermes/Claude CLI/codex) connectable the way opencode's QR login does. Tension to resolve and record: `codec::http::Target::parse` is TLS-only (`https`/`wss`), but a tailnet LiteLLM is usually plain `http://` (step 14).

## Budgets (acceptance criteria)

ASR RSS ≤ ~1.2 GB loaded; system headroom ≥ 500 MB; RTF ≥ 1.0 at default chunk; cold load < ~10 s; warm < ~2 s; no regression to themes, camera, live translator, voice notes, news.

## Build notes for this machine

- `cargo test -p r1-funcore` — host tests, no cross tooling. On Linux the repo's `tools/` sh wrappers work natively; no bypasses.
- impshell: `scripts/setupcodebase.sh`, then `cargo r1 build` once (first build ~17 GB: kernel source, LLVM 23.1.3, musl sysroot; `.cargo/config.toml` needs that clang on PATH + `kernel/toolchain/sysroot`). Then `cargo build --target aarch64-unknown-linux-musl -p r1-impshell`.
- ASR binary/model: `scripts/build-asr.sh` with `ASR_TOOLCHAIN_ROOT` at an Arm GNU toolchain (15.3.rel2 verified) on x86_64; native on aarch64. Artifacts in `out/asr/` with `SHA256SUMS`.
- Runtime tests without the device: QEMU rig in `asr/tests/qemu/` (proved the binary in Phase 0).