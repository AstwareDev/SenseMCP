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
                          ramp, normalize_peak/lufs, reverse, mix, append(crossfade), loop_crossfade, duck, filter, limiter, compressor, gate, resample, noise_reduce, time_stretch, pitch_shift, tone, to_mono, remove_dc
  render.rs               waveform + spectrogram -> PNG; 3x5 bitmap font (no font dep); shared plot area so
                          stacked views align in time
  cue.rs                  cue sheet text score (tempo/beat grid, sections, kick/snare/hat frames, digit energy curves) + markers CSV with timecode
  kinetics.rs             envelope velocity/acceleration (central diff, per second) + Mid/Side stereo (width, width_var, corr); unit-tested
  timbre.rs               per-frame ZCR, spectral centroid (Hz + log-normalised), crest dB, spectral crest, flatness; unit-tested
  beat.rs                 beat_grid (per-segment grids when tempo_map shows tempo changes) + beat_phase (index + 0..1 ramp per frame); unit-tested
  denoise.rs              spectral-subtraction noise reduction (STFT 2048, hop 512, 3x over-subtraction, gain smoothing)
  encode.rs               mp3/opus export through optional ffmpeg (SENSEMCP_FFMPEG or PATH); temp output then rename
  stretch.rs              WSOLA time-stretch (all channels share segment positions) + pitch_shift (stretch then sinc resample_ratio)
  loops.rs                seamless loop finder (24-band log spectra, join-context distance over a 50 ms grid, waveform-correlation refine of the end point)
  timespec.rs             time-spec strings in edit ops ("beat:N", "onset:[band:]N", "snap:[beat|onset:]T"), resolved per op on the current state
  session.rs              Store of sessions; undo history = Vec<Arc<Audio>> snapshots (cap 64); batch edit is atomic
crates/sensemcp/src/main.rs   rmcp 3.7 server: #[tool_router] tools, Windows tray (tray-icon + tao)
tests/e2e.py              synthetic-signal JSON-RPC test:  python -I tests/e2e.py <abs path to exe>
tests/synth_av.py         synthetic AV-metric test (sine, driven+limited, 120 BPM clicks, silence, mono) via export_data:  python -I tests/synth_av.py <abs exe>
tests/real.py             real-file test: python -I tests/real.py <exe> <audio> <outdir>   (env BAND=bass|high|full)
README.md                 user-facing summary
```

## Tools exposed (11)
`open`, `new_sound`, `info`, `close`, `view`, `analyze`, `edit`, `history` (list/undo/redo), `export` (.wav 16/24/32f and .flac 16/24 native; .mp3/.opus via ffmpeg with `bitrate_kbps`; refuses overwrite unless `overwrite:true`), `cue_sheet`, `export_data` (CSV/JSON per-frame curves at `fps`, JSON also has `onsets`, `onsets_bass`, `tempo`).
- All times are seconds. Passing `fps` to `analyze` adds video frame numbers.
- `view` returns text with the exact pixel->time mapping; use `markers` to draw numbered lines at times (e.g. detected onsets) to verify detection visually.
- `analyze` has `band: "full"|"bass"|"high"`. **Bass band is essential for kick/808-driven music**: on the test track, full-band found 11 onsets in 10 s, bass found 25 that lined up with the 808 hits.
- `edit` start/end/at accept numbers or time-spec strings (B1, done): "beat:8", "beat:8.5", "onset:3", "onset:bass:3", "snap:12.3", "snap:beat:T". Beats/onsets = `analyze` defaults (indexes match its lists); `edit` ops arrive as raw JSON (`Vec<Value>`, schema patched via `allow_time_specs`) and are parsed in `timespec::parse_op`. Verified on the real track: `cut beat:8..beat:16` removed 4.709 s = beats[16]-beats[8] from analyze. Beat grid there has confidence 0.53, so check `analyze` tempo first.
- `analyze include:["loops"]` (B2, done) returns up to `max_loops` seamless loop candidates {start,end,length,score,beats} between `loop_min`/`loop_max` (default 2-30 s); then `edit` trim + `loop_crossfade {crossfade}` (equal-power, result is shorter by the crossfade). Real track: whole 4:42 file in 1.6 s; top hits were exact 8- and 16-beat spans (4.706 s / 9.397 s at ~101.9 BPM), score 0.82-0.85. Verified by spectra/numbers only, **not by ear**.
- `edit` op `duck` (B3, done): `{op:duck, other:<session id>, depth_db=12, threshold_db=-40, attack=0.02, release=0.3, at=0}` lowers this sound under the other session's level (5 ms peak follower -> 6 dB soft threshold window -> attack/release smoothing). Unit test on synthetic tones: -12.0 dB under the voice, back to 0 dB after release. Not tried on real speech/music, not judged by ear. Numeric strings like "0.5" are accepted as times.
- `cue_sheet {id, fps, step?, max_events?, start?, end?, markers_csv?, overwrite?}` (B4, done) = the cheap motion-planning tool: ~3.7 KB text for the 4:42 real track (default step = length/200 clamped 0.25-2 s). Beat grid is described (first frame + period), not listed; kick/hit/hat are bass/full/high-band onsets (not true snare detection: that is B5); 0-9 digit curves for level/low/mid/high; sections from energy+spectral change (max 12; weak on flat, loudness-maxed masters like the test track). `markers_csv` writes time,frame,timecode,label rows. Zoom with start/end. No AE exports by design.
- B5 (done): `analyze include:["tracks"]` returns kick (bass 30-200 Hz) / snare (new `mid` band 200 Hz-4 kHz, minus hits within 30 ms of an equal-or-stronger kick) / hat (4 kHz+) in one call; `band` also accepts `mid`. `tempo` now carries `alternatives` (half/double time with relative_strength), `segments_20s_windows` (tempo change detection, clips >= 30 s, half/double folded together) and honours `tempo_min`/`tempo_max` to force an octave. Real track: steady 101.9 BPM (one segment), alternatives 51 (0.79) and 203.9 (0.84) = genuinely ambiguous; forcing 160-240 gives 203.9 at conf 0.32. cue_sheet now lists kick/snare/hat (the old 'hit' list is gone). Kick/snare/hat separation verified on band-pure synthetic drums only; real-drum quality judged from numbers, not by ear.
- `edit` op `filter` (C1, done): `{op:filter, kind: lowpass|highpass|bandpass|notch|low_shelf|high_shelf|peak, freq, q=0.707, gain_db (needed for shelves/peak), stages=1..4 (12 dB/oct each), start?, end?}`; RBJ biquads in f64, region edits get 5 ms crossfades. Unit tests match theory (-3 dB at cutoff, -24 dB two octaves up, +6 dB peak, shelves, notch >30 dB). Real track spectrograms confirmed a 300 Hz lowpass and a 2 kHz highpass on 2 s regions. Not judged by ear.
- Dynamics ops (C2, done): `limiter {ceiling_db=-1, lookahead=0.005, release=0.08}` (look-ahead, channels linked; guarantees SAMPLE peak <= ceiling, not true peak: real track ended at true peak +0.09 dBTP), `compressor {threshold_db=-18, ratio=4, attack=0.01, release=0.1, knee_db=6, makeup_db=0}` (peak detector with 10 ms fall, soft knee), `gate {threshold_db=-50, floor_db=-80, attack=0.002, hold=0.05, release=0.1}`. Tested on synthetic tones (ceiling held and recovered, -9 dB at 12 dB over 4:1, quiet part gated >30 dB). Real clipped track: limiter -1 dB took peak +4.5 -> -1.0 dBFS, clipped samples 1,037,718 -> 0, LUFS -4.2 -> -6.3; waveform view confirmed, but that is ~5.5 dB of gain reduction so it will likely sound squashed: **not judged by ear**. For inter-sample safety use a ceiling of about -2 dB.
- `edit` op `resample {rate}` (C3, done; 8000-384000 Hz) changes the session sample rate; `export` then writes that rate. Tests: 1 kHz 44.1->48 kHz max error < 2e-3 (5x better than linear), 15 kHz tone vanishes when downsampled to 22.05 kHz (linear aliases). Real track 44.1->48 kHz: 0.6 s, duration identical, LUFS -4.221 -> -4.225. Not judged by ear.
- `edit` op `noise_reduce {noise_start?, noise_end?, reduction_db=12, strength=1}` (C5, done): learns steady noise from a noise-only stretch (or the quietest 0.5 s if omitted) and spectrally subtracts it. Synthetic test (440 Hz tone + white hiss): noise-only part down > 9 dB, tone level within 1.5 dB, residual vs clean tone down > 40 %. On the real (clean, clipped) track auto mode found silence and changed nothing (1.8 s). Only works on stationary noise; **real noisy recordings and musical-noise artefacts not judged by ear**.
- `open` (D3, done): symphonia first; if that fails on an existing file, `Audio::load_with` converts via ffmpeg to a temp 32f WAV (`encode::decode_with_ffmpeg`) and loads that; errors carry both failures. Verified with a real ffmpeg on a .wma file.
- `edit` ops `time_stretch {factor 0.5-2 | to_duration, start?, end?}` and `pitch_shift {semitones -12..12}` (C4, done, WSOLA ~46 ms frames, +/-12 ms search). Tests: duration exact, pitch within 1-1.5 % for sines at 0.7-2x and -12..+12 st, drum hits land within 30 ms of the stretched grid, stereo stays identical. Real track (40 s): x1.25 stretch 0.57 s, pulse scaled exactly (forced tempo range gave 81.4 BPM = 101.9/1.25; unforced analyze got confused at 108.9, conf 0.24); pitch -2 st kept duration and tempo. Region stretch has no crossfade at its joins. **Quality (smearing, artefacts) not judged by ear**.
- `export` .flac (D1, done) via pure-Rust `flacenc` 0.5 (Apache-2.0): 16 or 24 bit, round-trip verified sample-exact through symphonia. Two workarounds in `encode::export_flac`: (1) STREAMINFO min block size is patched to the max (flacenc writes the short last block there, symphonia then rejects the file); (2) if flacenc's output is bigger than raw PCM (it expands loud 24-bit material because Rice params cap at 14) the file is re-encoded with verbatim subframes. Real track (4:42, limited): 16-bit 33.8 MB vs 49.7 MB raw; 24-bit 74.0 MB (~raw, no gain on this loud track). No ffmpeg needed.
- G1 (done): `export_data` has extra columns `level|low|mid|high_vel` (1/s) and `_acc` (1/s^2), signed, plus `width` (side/mid RMS, 0 mono..1 hard-panned, cap 4), `width_var` (last 8 frames) and `corr` (-1..1; mono/silence = 1; one silent channel = 0). `cue_sheet` adds `acc`/`wide` digit lines + a `stereo:` summary (4.2 KB total on the real track). Real track: width mean 0.34, corr mean 0.77, max |level_acc| 526 at 24 fps; wide digits rise at the stereo-wide fade-out. Not judged by ear; cue_sheet `acc` is at the coarse curve step, use export_data for per-frame values.
- G2 (done): `export_data` columns `zcr, centroid_hz, centroid_norm, crest_db, spec_crest, flatness`; `cue_sheet` adds `cent`/`crest` digit lines + `timbre:` summary (point samples of one 2048-sample window per curve step, not averages). Unit tests: sine ZCR = 2f/rate, centroid, crest 3.01 dB, clipped square ~0 dB, noise flat, silence/tiny inputs defined. Real track: zcr mean 0.051, centroid mean 2.7 kHz, crest mean 6.9 dB, flatness 0.025. Not judged by ear.
- G3 (done): `export_data` columns `beat_index, beat_phase` (empty/null if no tempo; args `tempo_min`/`tempo_max` as in analyze); `cue_sheet` has one line describing them. Phase interpolates the actual beat list (per-segment grids when `tempo_map` finds >1 segment, global grid otherwise); extrapolates with the nearest interval at the ends, negative index before the first beat. Tempo-change grids tested only on constructed beat lists, not on a real tempo-changing track. Real track: index -1..478, phase in [0,1) and strictly rising within every beat; kick phases cluster near 0.04 / 0.34 / 0.54 (on-beat + off-beats at 101.9 BPM). Not judged by ear.
- G4 (done): `tests/synth_av.py` (ranges, finite values, sine ZCR = 2f/rate, centroid, crest 3 dB, identical channels width 0/corr 1, click-train phase within 0.015 of a beat at clicks, silence/mono defined), `tests/real.py` G1-G3 range checks on the real track, and cargo tests `av_metrics_on_click_train` + per-module unit tests (kinetics hard-panned width 1 / corr 0, opposite phase corr -1, clipped-square crest ~0 dB). 44 cargo tests total. Gap: the tools have no pan op, so hard-panned/clipped cases are covered by Rust unit tests, not the MCP-level script.
- Outputs are compact JSON with floats rounded to 3 decimals.

## How it is deployed (Claude Desktop, not the terminal)
- Registered in `%APPDATA%\Claude\claude_desktop_config.json` under `mcpServers.sensemcp` -> `D:\Projects\SenseMCP\target\release\sensemcp.exe`. Backup of the original config: `claude_desktop_config.json.bak` next to it.
- **Claude Desktop launches one `sensemcp.exe` per client (chat, Code sessions, ...) at app start and keeps it running.** Tool changes only take effect after fully quitting the app (tray icon -> Quit, not just closing the window) and reopening.
- **Rebuild gotcha:** a running exe is locked, so `cargo build --release` fails with "Access is denied (os error 5)". Fix without quitting the app: rename the running file, then build:
  `cd target/release && mv sensemcp.exe sensemcp.oldN.exe && cd ../.. && cargo build --release`
  (Windows allows renaming a running exe.) Delete the `.old*.exe` files after the next app restart. Currently present: `sensemcp.old24.exe`.
- For testing a build without touching the deployed exe: `cargo build --release --target-dir target-test`, then run the Python test scripts against it. Delete `target-test` afterwards.

## Tray icon
Windows only (`#[cfg(windows)]`). The MCP server runs on a background thread; the main thread owns the tray message loop (tao). Icon is drawn procedurally (blue waveform disc). Menu: status, "Sounds open: N", **Quit SenseMCP** (kills the server; Claude Desktop shows it disconnected until the app restarts). Tooltip refreshes every second.
- Because the app starts several server processes, only the **first** gets the icon: it claims `127.0.0.1:47213` as an "I'm first" marker; later instances just serve. Port frees automatically on exit.
- E1 (done by documenting): server instructions and `info` (list mode now returns `{sessions:[...], note}`) tell Claude that sessions are per process. Caveat: each process has its **own** session store, so a sound opened in one client is invisible to another, and the tooltip count is only for the icon's owner. Possible fix (not done): later instances forward to the first over the local port, but then closing the first client would take the shared server down.

## Status (as of 2026-10-26)
Working and verified:
- All TODO.md items done. Live check in Claude Desktop after restart (2026-10-26): open, edit (trim+limiter), cue_sheet, export .mp3 (ffmpeg on PATH) and .flac all worked.
- Full tool surface via e2e test (synthetic tones: 120 BPM detected as 120.1, all 12 events found within ~1-4 ms).
- Verified on a real MP3 (MONTAGEM ZORA (Slowed), 4:42, heavily clipped: -4.2 LUFS, decoded peak +4.5 dBFS): open, view, analyze, bass onsets, markers.
- Waveform clipping display: columns blend blue -> red by share of clipped samples; axis widens to real peak (decoded MP3s overshoot 1.0) with dim red lines at +/-1.
- Onset false positives from abrupt note ends are filtered (`rising` check); onset time refinement uses steepest envelope rise (works over a steady bed).
- Tray icon + single-icon logic: built, tested with two concurrent instances (one listener, both serve, both exit cleanly) and confirmed rendering in the tray (user screenshot showed two icons *before* the single-instance fix). **Not visually re-verified after the fix**: ask the user or check Task Manager / `netstat -ano | grep 47213`.

## Known issues / risks (fix these before trusting on big jobs)
1. ~~Memory~~ fixed (A1): history capped at 64 steps and ~1 GiB per session; oldest steps evicted (always keeps current + 1 undo); `history` reports `evicted_steps`, `history_mb`, and step numbers keep counting. A single huge track still costs 2 snapshots.
2. ~~Edit times~~ fixed (A2): negative or past-the-end `start/end/at` error with the clip duration (1-frame tolerance). Fade durations longer than the clip are still clamped.
3. ~~Linear resampling~~ fixed (C3): `audio::resample` uses `rubato` 5 (MIT, FFT resampler, exact output length) for mix/append/duck and the new `resample` op; linear is only the fallback.
4. Tempo confidence is low on dense/loud tracks (0.49-0.53 on the test track) and can lock to half/double time. B5 added `alternatives`, `tempo_min/max` and per-window `segments`, so check those before trusting beats; verify with `view` + markers.
5. Onset timing is about +/-10 ms generally (1-4 ms on clean synthetic attacks). `high` band is untested on real audio.
6. ~~Spectrogram gridlines~~ fixed (F1): frequency/time gridlines are 14-20 % white alpha blends (`Canvas::blend`), so they no longer black out bright regions (checked on the real track's spectrogram).
7. Tests: `cargo test` (33 tests: `session.rs`/`edit.rs` unit tests + `crates/sense-core/tests/core.rs` for edit ops, onset/tempo/silence/loudness on synthetic signals, PNG render smoke) plus the two Python scripts. Whole file lives in RAM as f32. Waveform scans samples directly (no peak pyramid; measured F2: 4:42 stereo full view 0.09 s, spectrogram 0.18 s, so not needed).
8. `export` writes WAV natively; `.mp3`/`.opus` (D2) shell out to ffmpeg (`encode.rs`), verified with a real ffmpeg (gyan.dev essentials 2026-10-22, unzipped to Downloads/ffmpeg-extracted, used via `SENSEMCP_FFMPEG`, not on PATH): 10 s excerpt -> mp3 192k (241 KB) and opus 96k (123 KB) reopened with exact durations; a .wma opened through the fallback. Also stub-tested.

## Roadmap
The live checklist is `TODO.md` (state for the loop). `LOOP_PROMPT_G.md` is the current loop prompt (TODO group G: AV visualizer features); the older `LOOP_PROMPT.md` covered groups A-F, all done. `LOOP_PROMPT.md` is the prompt to start an autonomous loop session: `/loop` + checklist + decision rules. Summary of areas (order below is the intended order):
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
- C4: time-stretch/pitch-shift = in-house WSOLA time-stretch (0.5x-2x) + pitch_shift as stretch then resample (duration kept); ops `time_stretch {factor | to_duration, start?, end?}` and `pitch_shift {semitones}`. No new dependency.
- D1: FLAC export via the pure-Rust `flacenc` crate (MIT/Apache), verified by round-trip decode. ffmpeg not required for FLAC.
- E1: document the per-process session limitation (server instructions + `info` note); no shared store.
- F3/F2/D2/D3: README refreshed; F2 not needed (measured); D2/D3 verified with a real ffmpeg (now on the user's PATH).
- G1: kinetics + stereo live in `export_data` columns (full res: `<band>_vel`, `<band>_acc` signed, `width`, `width_var`, `corr`) and as extra `cue_sheet` digit lines (accel magnitude, width) plus a one-line stereo summary. Derivatives: central difference on the existing release-smoothed envelope, per-second units (vel = (e[t+1]-e[t-1])*fps/2, acc = (e[t+1]-2e[t]+e[t-1])*fps^2), not normalized. Mono: width 0, corr 1.
- G2: micro-timbral = export_data columns (zcr, centroid_hz, centroid_norm, crest_db, spec_crest, flatness) + cue_sheet digit lines (cent, crest) + timbre summary. 2048-sample window centred on each frame; centroid_norm = log(c/20)/log(nyq/20) clamped 0..1; crest_db raw dB; silence: zcr 0, centroid 0/0, crest_db 0, spec_crest 1, flatness 0.
- G3: `beat_phase` (0..1) + `beat_index` columns in export_data (and in JSON frames) + one cue_sheet line. Phase interpolates between the detected beat list (follows tempo drift/changes); before the first beat / after the last it extrapolates with the nearest interval (beat_index negative before the first). export_data accepts tempo_min/tempo_max like analyze.
