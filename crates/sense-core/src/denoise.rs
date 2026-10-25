//! Spectral-subtraction noise reduction: learn the noise spectrum from a noise-only stretch, then
//! attenuate time-frequency bins that do not rise clearly above it (STFT, 75 % overlap).
use crate::audio::Audio;
use anyhow::{Result, bail};
use realfft::RealFftPlanner;
use realfft::num_complex::Complex;

const WIN: usize = 2048;
const HOP: usize = WIN / 4;

fn hann() -> Vec<f32> {
    (0..WIN).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / WIN as f32).cos()).collect()
}

/// Start (seconds) of the quietest `len`-second stretch, judged on 10 ms RMS blocks.
pub fn quietest_region(a: &Audio, len: f64) -> f64 {
    let mono = a.mono();
    let block = (a.rate as usize / 100).max(1);
    let e: Vec<f32> = mono.chunks(block).map(|c| c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).collect();
    let w = ((len * 100.0) as usize).clamp(1, e.len());
    let (mut best, mut best_i) = (f32::MAX, 0);
    let mut sum: f32 = e[..w].iter().sum();
    for i in 0..=e.len() - w {
        if i > 0 {
            sum += e[i + w - 1] - e[i - 1];
        }
        if sum < best {
            (best, best_i) = (sum, i);
        }
    }
    best_i as f64 * block as f64 / a.rate as f64
}

/// Reduce stationary noise by up to `reduction_db`, learning it from samples `[ns, ne)`.
/// `strength` scales how much of the noise estimate is subtracted (1 = nominal, 1.5-2 = more aggressive).
pub fn reduce(a: &Audio, ns: usize, ne: usize, reduction_db: f32, strength: f32) -> Result<Audio> {
    if ne < ns + WIN * 2 || ne > a.frames() {
        bail!("noise region must be at least {} samples ({:.2}s) and inside the audio", WIN * 2, (WIN * 2) as f64 / a.rate as f64);
    }
    let mut planner = RealFftPlanner::<f32>::new();
    let (fwd, inv) = (planner.plan_fft_forward(WIN), planner.plan_fft_inverse(WIN));
    let win = hann();
    let bins = WIN / 2 + 1;
    let floor = 10f32.powf(-reduction_db.abs() / 20.0);
    let mut out = a.clone();
    for (ci, ch) in a.ch.iter().enumerate() {
        let mut inbuf = fwd.make_input_vec();
        let mut spec = fwd.make_output_vec();
        let mut obuf = inv.make_output_vec();
        // noise power spectrum: mean over frames inside the noise region
        let mut noise = vec![0f32; bins];
        let mut frames = 0;
        let mut p = ns;
        while p + WIN <= ne {
            for i in 0..WIN {
                inbuf[i] = ch[p + i] * win[i];
            }
            fwd.process(&mut inbuf, &mut spec).unwrap();
            for (k, c) in spec.iter().enumerate() {
                noise[k] += c.norm_sqr();
            }
            frames += 1;
            p += HOP;
        }
        noise.iter_mut().for_each(|v| *v /= frames as f32);
        // process the whole channel; OLA of Hann windows at 75 % overlap sums to 2
        let n = ch.len();
        let mut acc = vec![0f32; n + WIN];
        let mut prev_gain = vec![1f32; bins];
        let mut pos = 0usize;
        while pos < n {
            for i in 0..WIN {
                inbuf[i] = ch.get(pos + i).copied().unwrap_or(0.0) * win[i];
            }
            fwd.process(&mut inbuf, &mut spec).unwrap();
            let mut gain = vec![0f32; bins];
            for k in 0..bins {
                let pw = spec[k].norm_sqr().max(1e-20);
                let g = (1.0 - 3.0 * strength * noise[k] / pw).max(0.0).sqrt().max(floor); // 3x: noise bins scatter widely around their mean
                // fast attack (let new sound through), slow release (no musical-noise flutter)
                gain[k] = if g > prev_gain[k] { g } else { prev_gain[k] * 0.6 + g * 0.4 };
            }
            // smooth across 3 bins
            let sm: Vec<f32> = (0..bins).map(|k| (gain[k.saturating_sub(1)] + gain[k] * 2.0 + gain[(k + 1).min(bins - 1)]) / 4.0).collect();
            for k in 0..bins {
                spec[k] = Complex::new(spec[k].re * sm[k], spec[k].im * sm[k]);
            }
            prev_gain = sm;
            inv.process(&mut spec, &mut obuf).unwrap();
            for i in 0..WIN {
                acc[pos + i] += obuf[i] / WIN as f32 / 2.0;
            }
            pos += HOP;
        }
        out.ch[ci] = acc[..n].to_vec();
    }
    Ok(out)
}
