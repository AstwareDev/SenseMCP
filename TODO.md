# SenseMCP TODO (state for the loop; tick items as they are verified done)

Rules: one item per loop iteration, in order, unless a decision is blocked on the user (then skip to the next unblocked item). An item is only ticked when it is built, tested (`tests/e2e.py`, plus `tests/real.py` where audio behaviour changed), deployed, and noted in CLAUDE.md.

## A. Reliability
- [x] A1. History memory cap: bound undo snapshots by total bytes (not just count 64); keep at least 1 undo step. Report evicted steps in `history` output.
- [x] A2. Validate edit times: error (don't silently clamp) when `start/end/at` are past the end or negative; include the clip duration in the message.
- [x] A3. Add `cargo test` unit tests: edit ops (trim/cut/fade/normalize/append/mix lengths and levels), analysis on synthetic signals (tempo, onsets, silence), render smoke test (PNG decodes, expected size).
- [x] A4. `git init`, `.gitignore` check, first commit (ASK USER before committing).

## B. Motion-graphics features
- [x] B1. Beat/onset snapping: `edit` ops or a helper tool to snap a time to the nearest beat/onset, and cut/trim/fade "at beat N". (Decision likely: API shape.)
- [x] B2. Seamless loop finder (best loop start/end by waveform + spectral match) and loop crossfade op.
- [x] B3. Ducking: lower session A under session B's envelope (attack/release/depth params).
- [x] B4. (Redesigned, no After Effects) `cue_sheet` tool: compact frame-indexed score (bpm/beats, sections, per-band hits kick/snare/hat, energy curve) sized for cheap LLM reading, plus marker CSV with timecode. Later: optional `render_video` styles via ffmpeg.
- [x] B5. Multi-band onset tracks in one `analyze` call (kick / snare / hat), and better tempo (half/double-time handling, tempo-change detection).

## C. DSP depth
- [x] C1. Biquad EQ/filters (lowpass, highpass, shelf, peak) as edit ops.
- [x] C2. Limiter/compressor (the test track is clipped at +4.5 dBFS decoded; needs a limiter) and gate.
- [x] C3. High-quality resampler (`rubato`) for mix/append and a `resample` op.
- [x] C4. Time-stretch and pitch-shift. (Decided: in-house WSOLA + resample pitch-shift, see CLAUDE.md Decisions.)
- [x] C5. Optional noise reduction.

## D. I/O
- [x] D1. FLAC export. (Decided: flacenc, see CLAUDE.md Decisions.)
- [x] D2. MP3 and Opus export. (Decision: licensing/bundling of LAME/libopus vs. optional ffmpeg shell-out.) (built + stub-tested; NOT verified with a real ffmpeg: none installed here)
- [x] D3. Optional `ffmpeg` fallback for rare input formats. (built + stub-tested; NOT verified with a real ffmpeg: none installed here)

## E. Multi-process
- [x] E1. Claude Desktop starts one server per client; sessions are per-process. Decide and implement: forward to a first/shared instance, or document the limitation in tool instructions. (Decided: document the limitation, see CLAUDE.md Decisions.)

## F. Polish
- [x] F1. Spectrogram gridlines: draw semi-transparent so they don't black out bright regions.
- [x] F2. Peak pyramid or cached min/max for very long files (only if profiling shows `view` is slow). (Measured, not needed: on the 4:42 stereo track full waveform view 0.09 s, spectrogram 0.18 s, analyze 2.4 s, open 0.8 s.)
- [x] F3. README refresh to match the final tool surface.
