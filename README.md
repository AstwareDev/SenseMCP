# SenseMCP

An MCP server that lets Claude **see** and **edit** sound, built for motion-graphics work.
Claude can't hear audio, so it inspects it through labelled waveform/spectrogram images and
numeric analysis (loudness, silences, onsets, tempo), then edits and re-checks its own work.
There is no After Effects (or other editor) integration by design: Claude reads a compact audio
score and writes the animation itself, in whatever renderer you use.

Typical loop: `open` -> `view` + `analyze` / `cue_sheet` -> `edit` -> `view` again to verify -> `export`.

## Build and register

```bash
cargo build --release
claude mcp add sensemcp -- D:/Projects/SenseMCP/target/release/sensemcp.exe
```

(For Claude Desktop, add it under `mcpServers` in `claude_desktop_config.json` and fully restart the app.)

## Tools

| Tool | Purpose |
|---|---|
| `open` / `new_sound` / `info` / `close` | Manage sessions. Decodes wav, mp3, flac, ogg, aac, ... natively; other formats via optional ffmpeg |
| `view` | Waveform and/or spectrogram PNG, zoomable, with marker lines and a pixel-to-time mapping |
| `analyze` | Loudness (LUFS, peak, true peak, clipping), silence, onsets (full / bass / mid / high band), tempo with half/double-time alternatives and tempo-change segments, `tracks` (kick / snare / hat in one call), `loops` (seamless loop candidates). `fps` adds frame numbers |
| `cue_sheet` | One compact text score for planning motion: tempo, sections, beat grid, kick/snare/hat frames, level/low/mid/high energy curves as digit strings. Optional markers CSV with timecode |
| `edit` | Ordered, atomic ops (see below) |
| `history` | List / undo / redo; undo memory is capped (~1 GiB, 64 steps) and reports evictions |
| `export` | Write .wav (16/24-bit PCM or 32-bit float) or lossless .flac (16/24-bit); .mp3 / .opus through ffmpeg |
| `export_data` | Per-frame audio-reactive curves (level/low/mid/high, 0..1) as CSV/JSON, plus onset and beat markers with frame numbers |

### Edit ops

- **Cut and arrange:** `trim`, `cut`, `insert_silence`, `mute`, `reverse`, `mix`, `append` (crossfade), `tone`, `loop_crossfade`
- **Level:** `gain`, `fade_in`, `fade_out`, `ramp`, `normalize_peak`, `normalize_lufs`, `duck` (sidechain a sound under another session), `limiter`, `compressor`, `gate`
- **Tone and clean-up:** `filter` (lowpass, highpass, bandpass, notch, shelves, peak EQ), `noise_reduce`, `remove_dc`
- **Time and pitch:** `time_stretch` (keeps pitch, 0.5x-2x), `pitch_shift` (keeps duration, +/-12 semitones)
- **Format:** `to_mono`, `resample` (band-limited sample-rate conversion)

Every `start` / `end` / `at` is seconds, or a musical time spec resolved against the current audio:
`"beat:8"`, `"beat:8.5"`, `"onset:3"`, `"onset:bass:3"`, `"snap:12.3"` (nearest beat or onset). Times
outside the clip are an error, not silently clamped.

## Optional: ffmpeg

MP3 / Opus export and opening unusual formats shell out to `ffmpeg` if it is on `PATH` (or set
`SENSEMCP_FFMPEG` to its full path). Nothing else needs it, and without it you get a clear error.

## Layout

- `crates/sense-core`: decode/encode, edit ops, analysis (onsets, tempo, loops, cue sheet), rendering, undo history (no MCP dependency)
- `crates/sensemcp`: MCP server over stdio (`rmcp`) and the Windows tray icon
- `tests/e2e.py`: drives the built binary over JSON-RPC (`python -I tests/e2e.py <abs path to exe>`)
- `tests/real.py`: runs the tools on a real file
- `cargo test`: unit and synthetic-signal tests for edits, analysis, rendering

## Known limits

- Export is WAV and FLAC natively; MP3/Opus need ffmpeg. FLAC compresses 16-bit normally, but very loud 24-bit material barely shrinks with the bundled encoder.
- Time-stretch / pitch-shift (WSOLA) are clean at modest ratios (about 0.7-1.4x); extreme ratios smear sustained tones.
- The limiter holds the *sample* peak, not the true peak: use a ceiling around -2 dB to be safe.
- Onset times are accurate to roughly 10 ms on real music (a few ms on clean attacks); tempo is an
  estimate (check `confidence`, `alternatives` and the `tempo_min` / `tempo_max` override). Kick / snare / hat are band
  based approximations.
- Claude Desktop starts one server process per client, and each process has its own sessions: a sound
  opened in one chat is not visible to another.
- The whole file is held in memory as f32.
- Audio results are checked with numbers and images; nothing here has been judged by ear.
