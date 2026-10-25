use anyhow::{Context, Result, bail};
use std::path::Path;
use symphonia::core::audio::sample::Sample;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::TrackType;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// Planar f32 audio, one `Vec<f32>` per channel, all the same length.
#[derive(Clone, Debug)]
pub struct Audio {
    pub rate: u32,
    pub ch: Vec<Vec<f32>>,
}

impl Audio {
    pub fn silence(rate: u32, channels: usize, frames: usize) -> Self {
        Self { rate, ch: vec![vec![0.0; frames]; channels.max(1)] }
    }

    pub fn frames(&self) -> usize {
        self.ch.first().map_or(0, Vec::len)
    }

    pub fn channels(&self) -> usize {
        self.ch.len()
    }

    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.rate as f64
    }

    pub fn time_to_frame(&self, t: f64) -> usize {
        ((t.max(0.0) * self.rate as f64).round() as usize).min(self.frames())
    }

    pub fn frame_to_time(&self, f: usize) -> f64 {
        f as f64 / self.rate as f64
    }

    /// Average of all channels.
    pub fn mono(&self) -> Vec<f32> {
        if self.ch.len() == 1 {
            return self.ch[0].clone();
        }
        let n = self.ch.len() as f32;
        (0..self.frames()).map(|i| self.ch.iter().map(|c| c[i]).sum::<f32>() / n).collect()
    }

    pub fn load(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let mut format = symphonia::default::get_probe()
            .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
            .context("unrecognised audio format")?;
        let track = format.default_track(TrackType::Audio).context("no audio track")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .context("track has no audio parameters")?;
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .context("unsupported codec")?;
        let track_id = track.id;

        let mut rate = 0u32;
        let mut ch: Vec<Vec<f32>> = Vec::new();
        let mut tmp: Vec<f32> = Vec::new();
        while let Some(packet) = format.next_packet().context("reading packets")? {
            if packet.track_id != track_id {
                continue;
            }
            match decoder.decode(&packet) {
                Ok(buf) => {
                    let n = buf.spec().channels().count();
                    if ch.is_empty() {
                        rate = buf.spec().rate();
                        ch = vec![Vec::new(); n];
                    } else if n != ch.len() {
                        bail!("channel count changed mid-stream");
                    }
                    tmp.resize(buf.samples_interleaved(), f32::MID);
                    buf.copy_to_slice_interleaved(&mut tmp);
                    for frame in tmp.chunks_exact(n) {
                        for (c, s) in ch.iter_mut().zip(frame) {
                            c.push(*s);
                        }
                    }
                }
                Err(Error::DecodeError(_)) => {}
                Err(e) => return Err(e).context("decoding"),
            }
        }
        if ch.is_empty() {
            bail!("file contained no decodable audio");
        }
        Ok(Self { rate, ch })
    }

    /// Write a WAV file. `bits` is 16, 24 (integer PCM) or 32 (float).
    pub fn save_wav(&self, path: &Path, bits: u16) -> Result<()> {
        let spec = hound::WavSpec {
            channels: self.channels() as u16,
            sample_rate: self.rate,
            bits_per_sample: bits,
            sample_format: if bits == 32 { hound::SampleFormat::Float } else { hound::SampleFormat::Int },
        };
        if !matches!(bits, 16 | 24 | 32) {
            bail!("bits must be 16, 24 or 32");
        }
        let mut w = hound::WavWriter::create(path, spec).with_context(|| format!("creating {}", path.display()))?;
        for i in 0..self.frames() {
            for c in &self.ch {
                let s = c[i];
                match bits {
                    16 => w.write_sample((s.clamp(-1.0, 1.0) * 32767.0).round() as i16)?,
                    24 => w.write_sample((s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32)?,
                    _ => w.write_sample(s)?,
                }
            }
        }
        w.finalize()?;
        Ok(())
    }
}

/// Linear-interpolation resample of one channel (adequate for mixing; not for mastering).
pub fn resample_linear(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let n = (x.len() as f64 / ratio).round() as usize;
    (0..n)
        .map(|i| {
            let p = i as f64 * ratio;
            let i0 = p.floor() as usize;
            let f = (p - i0 as f64) as f32;
            let a = x[i0.min(x.len() - 1)];
            let b = x[(i0 + 1).min(x.len() - 1)];
            a + (b - a) * f
        })
        .collect()
}
