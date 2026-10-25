//! MP3 / Opus export and rare-format import by shelling out to an optional `ffmpeg` (no codec library is linked into the exe).
use crate::audio::Audio;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Codec {
    Mp3,
    Opus,
}

impl Codec {
    pub fn from_path(p: &str) -> Option<Codec> {
        let l = p.to_lowercase();
        if l.ends_with(".mp3") {
            Some(Codec::Mp3)
        } else if l.ends_with(".opus") {
            Some(Codec::Opus)
        } else {
            None
        }
    }

    pub fn default_kbps(self) -> u32 {
        match self {
            Codec::Mp3 => 192,
            Codec::Opus => 128,
        }
    }
}

/// ffmpeg arguments (without the executable) to encode `input` to `output`.
pub fn ffmpeg_args(input: &Path, output: &Path, codec: Codec, kbps: u32) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-i"].map(String::from).to_vec();
    a.push(input.to_string_lossy().into_owned());
    match codec {
        Codec::Mp3 => a.extend(["-vn", "-c:a", "libmp3lame", "-b:a"].map(String::from)),
        Codec::Opus => a.extend(["-vn", "-c:a", "libopus", "-f", "ogg", "-b:a"].map(String::from)),
    }
    a.push(format!("{kbps}k"));
    a.push(output.to_string_lossy().into_owned());
    a
}

fn unique_tmp(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    dir.join(format!("{stem}.sensemcp-{}-{t}.{ext}", std::process::id()))
}

/// Encode `audio` to `path` (mp3 or opus) with the given ffmpeg executable. The caller has already
/// decided overwriting is allowed. Output is written to a temp file next to the target and renamed.
pub fn export_with(ffmpeg: &str, audio: &Audio, path: &Path, codec: Codec, kbps: u32) -> Result<()> {
    if !(16..=512).contains(&kbps) {
        bail!("bitrate_kbps must be between 16 and 512");
    }
    let tmp_wav = unique_tmp(&std::env::temp_dir(), "sensemcp-in", "wav");
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    let tmp_out = unique_tmp(dir, "sensemcp-out", ext);
    audio.save_wav(&tmp_wav, 32).context("writing temporary wav")?;
    let result = Command::new(ffmpeg).args(ffmpeg_args(&tmp_wav, &tmp_out, codec, kbps)).output();
    let _ = std::fs::remove_file(&tmp_wav);
    let out = match result {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("ffmpeg not found ('{ffmpeg}'). Install ffmpeg and put it on PATH (or set SENSEMCP_FFMPEG to its full path); .wav export works without it.")
        }
        Err(e) => bail!("could not run ffmpeg: {e}"),
    };
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp_out);
        bail!("ffmpeg failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim());
    }
    if !tmp_out.exists() {
        bail!("ffmpeg reported success but wrote no file");
    }
    std::fs::rename(&tmp_out, path).with_context(|| format!("moving result to {}", path.display()))?;
    Ok(())
}

/// Same, locating ffmpeg via `SENSEMCP_FFMPEG` or PATH.
pub fn export(audio: &Audio, path: &Path, codec: Codec, kbps: u32) -> Result<()> {
    let bin = std::env::var("SENSEMCP_FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
    export_with(&bin, audio, path, codec, kbps)
}

/// Convert any file ffmpeg understands to a temporary 32-bit float WAV and load that.
pub fn decode_with_ffmpeg(ffmpeg: &str, path: &Path) -> Result<Audio> {
    let tmp = unique_tmp(&std::env::temp_dir(), "sensemcp-dec", "wav");
    let args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-i"].map(String::from).into_iter()
        .chain([path.to_string_lossy().into_owned()])
        .chain(["-vn", "-c:a", "pcm_f32le", "-f", "wav"].map(String::from))
        .chain([tmp.to_string_lossy().into_owned()])
        .collect();
    let result = Command::new(ffmpeg).args(&args).output();
    let out = match result {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("ffmpeg not found ('{ffmpeg}'); install it and put it on PATH (or set SENSEMCP_FFMPEG) to open this format")
        }
        Err(e) => bail!("could not run ffmpeg: {e}"),
    };
    let loaded = if out.status.success() {
        Audio::load_native(&tmp).context("reading ffmpeg output")
    } else {
        Err(anyhow::anyhow!("ffmpeg failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim()))
    };
    let _ = std::fs::remove_file(&tmp);
    loaded
}

/// Write lossless FLAC (pure-Rust `flacenc`). `bits` is 16 or 24; samples beyond full scale are clamped.
pub fn export_flac(audio: &Audio, path: &Path, bits: u16) -> Result<()> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    if bits != 16 && bits != 24 {
        bail!("FLAC export supports bits 16 or 24 (got {bits}); 32-bit float is only available in .wav");
    }
    let ch = audio.channels();
    if ch == 0 || ch > 8 {
        bail!("FLAC supports 1-8 channels");
    }
    let scale = ((1i64 << (bits - 1)) - 1) as f32;
    let mut inter: Vec<i32> = Vec::with_capacity(audio.frames() * ch);
    for i in 0..audio.frames() {
        for c in &audio.ch {
            inter.push((c[i].clamp(-1.0, 1.0) * scale).round() as i32);
        }
    }
    let encode = |cfg: flacenc::config::Encoder| -> Result<Vec<u8>> {
        let config = cfg.into_verified().map_err(|e| anyhow::anyhow!("flac config: {e:?}"))?;
        let source = flacenc::source::MemSource::from_samples(&inter, ch, bits as usize, audio.rate as usize);
        let stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
            .map_err(|e| anyhow::anyhow!("flac encode: {e:?}"))?;
        let mut sink = flacenc::bitsink::ByteSink::new();
        stream.write(&mut sink).map_err(|e| anyhow::anyhow!("flac write: {e:?}"))?;
        Ok(sink.as_slice().to_vec())
    };
    let mut bytes = encode(flacenc::config::Encoder::default())?;
    // flacenc's predictors can expand loud 24-bit material (Rice parameters are capped at 14), ending up
    // larger than the raw PCM. Fall back to verbatim subframes in that case: still lossless, never bigger.
    let raw = audio.frames() * ch * (bits as usize / 8);
    if bytes.len() > raw {
        let mut cfg = flacenc::config::Encoder::default();
        cfg.subframe_coding.use_fixed = false;
        cfg.subframe_coding.use_lpc = false;
        let verbatim = encode(cfg)?;
        if verbatim.len() < bytes.len() {
            bytes = verbatim;
        }
    }
    // flacenc records the short final block as the stream's minimum block size even though every
    // frame uses the fixed-blocksize strategy. The FLAC spec (and the reference encoder) set
    // min = max for fixed-blocksize streams, and strict decoders such as symphonia reject the
    // mismatch. STREAMINFO min/max block size are the two u16s at bytes 8..12.
    if bytes.len() > 42 && &bytes[..4] == b"fLaC" {
        let max = [bytes[10], bytes[11]];
        bytes[8..10].copy_from_slice(&max);
    }
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let tmp = unique_tmp(dir, "sensemcp-out", "flac");
    std::fs::write(&tmp, &bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("moving result to {}", path.display()))?;
    Ok(())
}
