# SenseMCP TODO (state for the loop; tick items as they are verified done)

Rules: one item per loop iteration, in order, unless a decision is blocked on the user (then skip to the next unblocked item). An item is only ticked when it is built, tested (`tests/e2e.py`, plus `tests/real.py` where audio behaviour changed), deployed, and noted in CLAUDE.md.

## A. Reliability
- [x] A1. History memory cap: bound undo snapshots by total bytes (not just count 64); keep at least 1 undo step. Report evicted steps in `history` output.
- [x] A2. Validate edit times: error (don't silently clamp) when `start/end/at` are past the end or negative; include the clip duration in the message.
- [x] A3. Add `cargo test` unit tests: edit ops (trim/cut/fade/normalize/append/mix lengths and levels), analysis on synthetic signals (tempo, onsets, silence), render smoke test (PNG decodes, expected size).
- [x] A4. `git init`, `.gitignore` check, first commit (ASK USER before committing).

## B. Motion-graphics features
- [ ] B1. Beat/onset snapping: `edit` ops or a helper tool to snap a time to the nearest beat/onset, and cut/trim/fade "at beat N". (Decision likely: API shape.)
- [ ] B2. Seamless loop finder (best loop start/end by waveform + spectral match) and loop crossfade op.
- [ ] B3. Ducking: lower session A under session B's envelope (attack/release/depth params).
- [ ] B4. (Redesigned, no After Effects) `cue_sheet` tool: compact frame-indexed score (bpm/beats, sections, per-band hits kick/snare/hat, energy curve) sized for cheap LLM reading, plus marker CSV with timecode. Later: optional `render_video` styles via ffmpeg.
- [ ] B5. Multi-band onset tracks in one `analyze` call (kick / snare / hat), and better tempo (half/double-time handling, tempo-change detection).

## C. DSP depth
- [ ] C1. Biquad EQ/filters (lowpass, highpass, shelf, peak) as edit ops.
- [ ] C2. Limiter/compressor (the test track is clipped at +4.5 dBFS decoded; needs a limiter) and gate.
- [ ] C3. High-quality resampler (`rubato`) for mix/append and a `resample` op.
- [ ] C4. Time-stretch and pitch-shift. (Decision: algorithm/quality vs. dependency.)
- [ ] C5. Optional noise reduction.

## D. I/O
- [ ] D1. FLAC export. (Decision: crate choice.)
- [ ] D2. MP3 and Opus export. (Decision: licensing/bundling of LAME/libopus vs. optional ffmpeg shell-out.)
- [ ] D3. Optional `ffmpeg` fallback for rare input formats.

## E. Multi-process
- [ ] E1. Claude Desktop starts one server per client; sessions are per-process. Decide and implement: forward to a first/shared instance, or document the limitation in tool instructions. (Decision required.)

## F. Polish
- [ ] F1. Spectrogram gridlines: draw semi-transparent so they don't black out bright regions.
- [ ] F2. Peak pyramid or cached min/max for very long files (only if profiling shows `view` is slow).
- [ ] F3. README refresh to match the final tool surface.
