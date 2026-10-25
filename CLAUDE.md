# SenseMCP: project notes for Claude

Read this first when starting a new session. Update the **Status** and **Roadmap** sections when you change things.

## What this is
A Rust MCP server (stdio) that lets Claude **see and edit sound**, built for **motion-graphics work** (syncing visuals to audio, cutting/fading/normalizing tracks, exporting audio-reactive data). Claude cannot hear audio, so the server gives it images (waveform/spectrogram PNGs with labelled time axes) plus numbers (LUFS, silences, onsets, tempo). Typical loop: `open` -> `view` + `analyze` -> `edit` -> `view` again to verify -> `export`.

The user (Astware) is the owner; Claude writes the project. Windows 11, Git Bash shell. Project dir `D:\Projects\SenseMCP`. Git repo (local only, no remote).

## Why Rust
Decided up front: DSP speed was *not* the main reason (numpy would be fast enough for short clips). Reasons: single static `.exe` (no Python env for an MCP launched by Claude Desktop), instant start, safe memory use, long-file handling. Cost: smaller DSP ecosystem (EQ/compressor/reverb must be hand-written; MP3/Opus encode needs C bindings).

## Layout
```
Cargo.toml                workspace (resolver 3, release = thin LTO)
crates/sense-core/        library, no MCP dependency
  audio.rs                Audio{rate, planar f32 channels}; symphonia decode; hound WAV write; linear resample
  stft.rs                 reusable Hann-windowed magnitude FFT (realfft); 0 dBFS = full-scale sine
  analysis.rs             loudness (ebur128), silence regions, onsets (spectral flux, Band::Full/Bass/High),
                          tempo + beat grid (autocorrelation), per-video-frame envelope (level/low/mid/high)
  edit.rs                 EditOp enum (serde+schemars): trim, cut, insert_silence, mute, gain, fade_in/out,
                          ramp, normalize_peak/lufs, reverse, mix, append(crossfade), tone, to_mono, remove_dc
  render.rs               waveform + spectrogram -> PNG; 3x5 bitmap font (no font dep); shared plot area so
                          stacked views align in time
  session.rs              Store of sessions; undo history = Vec<Arc<Audio>> snapshots (cap 64); batch edit is atomic
crates/sensemcp/src/main.rs   rmcp 3.7 server: #[tool_router] tools, Windows tray (tray-icon + tao)
tests/e2e.py              synthetic-signal JSON-RPC test:  python -I tests/e2e.py <abs path to exe>
tests/real.py             real-file test: python -I tests/real.py <exe> <audio> <outdir>   (env BAND=bass|high|full)
README.md                 user-facing summary
```

## Tools exposed (10)
`open`, `new_sound`, `info`, `close`, `view`, `analyze`, `edit`, `history` (list/undo/redo), `export` (.wav 16/24/32f, refuses overwrite unless `overwrite:true`), `export_data` (CSV/JSON per-frame curves at `fps`, JSON also has `onsets`, `onsets_bass`, `tempo`).
- All times are seconds. Passing `fps` to `analyze` adds video frame numbers.
- `view` returns text with the exact pixel->time mapping; use `markers` to draw numbered lines at times (e.g. detected onsets) to verify detection visually.
- `analyze` has `band: "full"|"bass"|"high"`. **Bass band is essential for kick/808-driven music**: on the test track, full-band found 11 onsets in 10 s, bass found 25 that lined up with the 808 hits.
- Outputs are compact JSON with floats rounded to 3 decimals.

## How it is deployed (Claude Desktop, not the terminal)
- Registered in `%APPDATA%\Claude\claude_desktop_config.json` under `mcpServers.sensemcp` -> `D:\Projects\SenseMCP\target\release\sensemcp.exe`. Backup of the original config: `claude_desktop_config.json.bak` next to it.
- **Claude Desktop launches one `sensemcp.exe` per client (chat, Code sessions, ...) at app start and keeps it running.** Tool changes only take effect after fully quitting the app (tray icon -> Quit, not just closing the window) and reopening.
- **Rebuild gotcha:** a running exe is locked, so `cargo build --release` fails with "Access is denied (os error 5)". Fix without quitting the app: rename the running file, then build:
  `cd target/release && mv sensemcp.exe sensemcp.oldN.exe && cd ../.. && cargo build --release`
  (Windows allows renaming a running exe.) Delete the `.old*.exe` files after the next app restart. Currently present: `sensemcp.old5.exe`.
- For testing a build without touching the deployed exe: `cargo build --release --target-dir target-test`, then run the Python test scripts against it. Delete `target-test` afterwards.

## Tray icon
Windows only (`#[cfg(windows)]`). The MCP server runs on a background thread; the main thread owns the tray message loop (tao). Icon is drawn procedurally (blue waveform disc). Menu: status, "Sounds open: N", **Quit SenseMCP** (kills the server; Claude Desktop shows it disconnected until the app restarts). Tooltip refreshes every second.
- Because the app starts several server processes, only the **first** gets the icon: it claims `127.0.0.1:47213` as an "I'm first" marker; later instances just serve. Port frees automatically on exit.
- Caveat: each process has its **own** session store, so a sound opened in one client is invisible to another, and the tooltip count is only for the icon's owner. Possible fix (not done): later instances forward to the first over the local port, but then closing the first client would take the shared server down.

## Status (as of 2026-10-25)
Working and verified:
- Full tool surface via e2e test (synthetic tones: 120 BPM detected as 120.1, all 12 events found within ~1-4 ms).
- Verified on a real MP3 (MONTAGEM ZORA (Slowed), 4:42, heavily clipped: -4.2 LUFS, decoded peak +4.5 dBFS): open, view, analyze, bass onsets, markers.
- Waveform clipping display: columns blend blue -> red by share of clipped samples; axis widens to real peak (decoded MP3s overshoot 1.0) with dim red lines at +/-1.
- Onset false positives from abrupt note ends are filtered (`rising` check); onset time refinement uses steepest envelope rise (works over a steady bed).
- Tray icon + single-icon logic: built, tested with two concurrent instances (one listener, both serve, both exit cleanly) and confirmed rendering in the tray (user screenshot showed two icons *before* the single-instance fix). **Not visually re-verified after the fix**: ask the user or check Task Manager / `netstat -ano | grep 47213`.

## Known issues / risks (fix these before trusting on big jobs)
1. ~~Memory~~ fixed (A1): history capped at 64 steps and ~1 GiB per session; oldest steps evicted (always keeps current + 1 undo); `history` reports `evicted_steps`, `history_mb`, and step numbers keep counting. A single huge track still costs 2 snapshots.
2. ~~Edit times~~ fixed (A2): negative or past-the-end `start/end/at` error with the clip duration (1-frame tolerance). Fade durations longer than the clip are still clamped.
3. `mix`/`append` use **linear** resampling (fine for sync work, not mastering). Use `rubato` for quality.
4. Tempo confidence is low on dense/loud tracks (0.49-0.53 on the test track). It can lock to half/double time; the bass-band 8th-note spacing (~0.294 s) vs beat grid (0.588 s, ~102 BPM) shows this ambiguity. Treat as a hint; verify with `view` + markers.
5. Onset timing is about +/-10 ms generally (1-4 ms on clean synthetic attacks). `high` band is untested on real audio.
6. Spectrogram frequency gridlines draw dark over bright regions (cosmetic).
7. Tests: `cargo test` (12 tests: `session.rs`/`edit.rs` unit tests + `crates/sense-core/tests/core.rs` for edit ops, onset/tempo/silence/loudness on synthetic signals, PNG render smoke) plus the two Python scripts. Whole file lives in RAM as f32. Waveform scans samples directly (no peak pyramid), fine up to ~hours.
8. `export` is WAV only.

## Roadmap
The live checklist is `TODO.md` (state for the loop). `LOOP_PROMPT.md` is the prompt to start an autonomous loop session: `/loop` + checklist + decision rules. Summary of areas (order below is the intended order):
1. Fix memory cap on history (Known issue 1); clamp/validate edit times (2).
2. Motion-graphics features:
   - Beat-snap helpers: cut/trim/fade "at beat N" or snap a time to the nearest onset/beat; seamless loop finder + loop crossfade.
   - Sidechain-style **ducking** (lower a music session under a voice session, using the other session's envelope).
   - After Effects friendly exports: markers as CSV/JSX with timecode, per-band keyframe data; maybe Blender/Premiere formats.
   - Per-band onset tracks in one call (kick/snare/hat), better tempo (half/double-time handling, tempo-change detection).
3. DSP depth: EQ/filters (biquads), compressor/limiter (the test track needs de-clipping/limiting), gate, proper resampler (rubato), time-stretch/pitch-shift, noise reduction.
4. I/O: FLAC export, MP3 (LAME) and Opus export; optional `ffmpeg` fallback for rare formats.
5. Shared state across the several server processes Claude Desktop spawns (see Tray caveat), or at least a sessions listing that explains the limitation.
6. `git init`, add `cargo test` unit tests (analysis on synthetic signals, edit ops), CI-free is fine.

## Working notes / gotchas for future sessions
- In this environment, Python-in-heredoc inside Bash sometimes breaks (a quote-matching error); prefer the Write tool for files, or `python -I - <<'PYEOF'` with simple content. On Windows use **absolute** paths with Python `subprocess` (relative forward-slash paths failed).
- Writing a Windows path in a normal (non-raw) Python string mangles `\t`/`\r`; use raw strings or forward slashes when editing the Claude Desktop JSON config.
- rmcp 3.7 API: `#[tool_router]` on the impl, `#[tool_handler(router = self.tool_router)] impl ServerHandler`, `get_info() -> ServerConfig`, `CallToolResult::success(vec![ContentBlock::text(..), ContentBlock::image(b64, "image/png")])`; returning `Err(String)` from a tool yields an `isError` result. symphonia is 0.6 (new API: `format.default_track(TrackType::Audio)`, `copy_to_slice_interleaved`).
- Both Claude Desktop surfaces (chat, Code) get the tools after an app restart; deferred tool names look like `mcp__sensemcp__open` and need loading via ToolSearch in Claude Code sessions.
- User preferences seen so far: wants things registered in the **Claude Desktop app**, not the terminal; wants progress updates during long builds; wants this file kept current so sessions can be switched freely.

## Decisions (user-approved; don't ask again)
- A4: git repo approved (init + first commit, no remote/push). Ask again before later commits unless told otherwise.
- B1: beat/onset snapping = time-spec strings accepted by every edit op time field: number, or `"beat:N"`, `"onset:N"`, `"snap:T"` (nearest beat/onset). Errors if no tempo detected.
- B4: SUPERSEDED. No After Effects (no .jsx / AE keyframe export). Motion approach: **cue sheet first** (one compact frame-indexed text score: bpm, sections, beats, per-band hits, energy curve; ~1-3 KB) for Claude to drive any renderer with its own code; later maybe built-in `render_video` styles (bars/pulse/scope via ffmpeg). Keep the per-frame JSON/CSV `export_data`.
- D2: MP3/Opus via optional `ffmpeg` shell-out (temp WAV -> ffmpeg on PATH; clear error if missing). No bundled LAME/libopus. Also covers D3 fallback.
