# SenseMCP

An MCP server that lets Claude **see** and **edit** sound, built for motion-graphics work.
Claude can't hear audio, so it inspects it through labelled waveform/spectrogram images and
numeric analysis (loudness, silences, onsets, tempo), then edits and re-checks its own work.

## Build and register

```bash
cargo build --release
claude mcp add sensemcp -- D:/Projects/SenseMCP/target/release/sensemcp.exe
```

## Tools

| Tool | Purpose |
|---|---|
| `open` / `new_sound` / `info` / `close` | Manage sessions (decode wav, mp3, flac, ogg, aac, ...) |
| `view` | Waveform and/or spectrogram PNG, zoomable, with marker lines and a pixel-to-time mapping |
| `analyze` | LUFS / peak / true peak / clipping, silence regions, onsets, tempo + beat grid; `fps` adds frame numbers |
| `edit` | Ordered, atomic ops: trim, cut, insert_silence, mute, gain, fade_in/out, ramp, normalize_peak/lufs, reverse, mix, append (crossfade), tone, to_mono, remove_dc |
| `history` | List / undo / redo |
| `export` | Write .wav (16/24-bit PCM or 32-bit float) |
| `export_data` | Per-frame audio-reactive curves (level/low/mid/high, 0..1) as CSV/JSON, plus onset and beat markers with frame numbers |

## Layout

- `crates/sense-core`: decode/encode, edit ops, undo history, analysis, rendering (no MCP dependency)
- `crates/sensemcp`: thin MCP server over stdio (`rmcp`)
- `tests/e2e.py`: drives the built binary over JSON-RPC (`python tests/e2e.py target/release/sensemcp.exe`)

## Known limits

- Export is WAV only (MP3/Opus/FLAC encode not yet implemented).
- Mix/append resample with linear interpolation; fine for sync work, not for mastering.
- Onset times are accurate to roughly a few ms on clean attacks; tempo is an estimate.
- The whole file is held in memory as f32.
