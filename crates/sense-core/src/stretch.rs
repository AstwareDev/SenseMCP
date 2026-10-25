//! Time-stretch (WSOLA: waveform-similarity overlap-add) that keeps pitch, and pitch-shift built on
//! it (stretch, then resample back to the original length). Good at modest ratios (about 0.7-1.4x);
//! beyond that sustained tones start to smear. All channels share the same segment positions so
//! stereo stays coherent.
use anyhow::{Result, bail};

pub const MIN_FACTOR: f64 = 0.5;
pub const MAX_FACTOR: f64 = 2.0;

/// Normalised cross-correlation of `a` and `b[off..]` sampled every `stride` samples.
fn ncc(a: &[f32], b: &[f32], stride: usize) -> f32 {
    let (mut dot, mut ea, mut eb) = (0f32, 1e-9f32, 1e-9f32);
    let mut i = 0;
    while i < a.len() && i < b.len() {
        dot += a[i] * b[i];
        ea += a[i] * a[i];
        eb += b[i] * b[i];
        i += stride;
    }
    dot / (ea * eb).sqrt()
}

/// Stretch all channels by `factor` (>1 = longer/slower, <1 = shorter/faster); output length is
/// `round(len * factor)`.
pub fn time_stretch(ch: &[Vec<f32>], rate: u32, factor: f64) -> Result<Vec<Vec<f32>>> {
    if !(MIN_FACTOR..=MAX_FACTOR).contains(&factor) {
        bail!("stretch factor must be between {MIN_FACTOR} and {MAX_FACTOR} (got {factor})");
    }
    let n = ch[0].len();
    let n_out = (n as f64 * factor).round() as usize;
    if n < 64 || (factor - 1.0).abs() < 1e-9 {
        return Ok(ch.to_vec());
    }
    let win_len = ((rate as f64 * 0.046) as usize).max(256) & !1; // ~46 ms, even
    let hs = win_len / 2; // synthesis hop
    let ha = hs as f64 / factor; // analysis hop
    let tol = (rate as f64 * 0.012) as usize; // search +/- 12 ms
    let pad = win_len + tol;
    let mono: Vec<f32> = (0..n).map(|i| ch.iter().map(|c| c[i]).sum::<f32>() / ch.len() as f32).collect();
    // zero-padded copies so every read is in range
    let padded = |x: &[f32]| -> Vec<f32> {
        let mut v = vec![0f32; pad];
        v.extend_from_slice(x);
        v.extend(std::iter::repeat_n(0.0, pad + win_len));
        v
    };
    let m = padded(&mono);
    let chp: Vec<Vec<f32>> = ch.iter().map(|c| padded(c)).collect();
    let hann: Vec<f32> = (0..win_len).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / win_len as f32).cos()).collect();
    let mut out: Vec<Vec<f32>> = vec![vec![0f32; n_out + 2 * win_len]; ch.len()];

    let mut prev: Option<usize> = None; // padded position of the previous chosen segment
    let mut k = 0usize;
    loop {
        let out_pos = k * hs;
        if out_pos >= n_out {
            break;
        }
        let target = pad as f64 + k as f64 * ha;
        let pos = match prev {
            None => target.round() as usize,
            Some(pp) => {
                // what the previous segment would have played next
                let reference = &m[pp + hs..pp + hs + hs];
                let centre = target.round() as isize;
                let lo = (centre - tol as isize).max(0) as usize;
                let hi = ((centre + tol as isize) as usize).min(m.len() - win_len - 1);
                // coarse search (stride 2 offsets, stride 4 samples), then refine
                let (mut best, mut best_c) = (centre.clamp(lo as isize, hi as isize) as usize, f32::MIN);
                let mut c = lo;
                while c <= hi {
                    let v = ncc(reference, &m[c..c + hs], 4);
                    if v > best_c {
                        (best_c, best) = (v, c);
                    }
                    c += 2;
                }
                let (rlo, rhi) = (best.saturating_sub(2).max(lo), (best + 2).min(hi));
                for c in rlo..=rhi {
                    let v = ncc(reference, &m[c..c + hs], 1);
                    if v > best_c {
                        (best_c, best) = (v, c);
                    }
                }
                best
            }
        };
        // first frame: keep the very start of the sound at full level instead of fading it in
        for (ci, o) in out.iter_mut().enumerate() {
            for i in 0..win_len {
                let w = if k == 0 && i < hs { 1.0 } else { hann[i] };
                o[out_pos + i] += chp[ci][pos + i] * w;
            }
        }
        prev = Some(pos);
        k += 1;
    }
    for o in &mut out {
        o.truncate(n_out);
    }
    Ok(out)
}

/// Pitch-shift by `semitones` (-12..12) keeping the duration.
pub fn pitch_shift(ch: &[Vec<f32>], rate: u32, semitones: f64) -> Result<Vec<Vec<f32>>> {
    if !(-12.0..=12.0).contains(&semitones) {
        bail!("semitones must be between -12 and 12");
    }
    let r = 2f64.powf(semitones / 12.0);
    let n = ch[0].len();
    let stretched = time_stretch(ch, rate, r)?;
    // play the stretched sound r times faster: pitch x r, duration back to the original
    let out: Vec<Vec<f32>> = stretched.iter().map(|c| crate::audio::resample_ratio(c, 1.0 / r)).collect();
    Ok(out.into_iter().map(|mut c| { c.resize(n, 0.0); c }).collect())
}
