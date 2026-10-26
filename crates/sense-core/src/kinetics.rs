//! Per-video-frame kinetics (velocity / acceleration of the envelopes) and Mid/Side stereo features.
use crate::analysis::EnvelopeFrame;
use crate::audio::Audio;
use serde::Serialize;

/// Upper bound for the side/mid ratio (an out-of-phase signal has mid ~ 0, which would be infinite).
pub const WIDTH_MAX: f32 = 4.0;

/// Velocity (1/s) and acceleration (1/s^2) of one series, central differences, per-second units.
/// Ends use one-sided velocity and zero acceleration. Same length as `v`; always finite.
pub fn derivatives(v: &[f32], fps: f64) -> (Vec<f32>, Vec<f32>) {
    let n = v.len();
    let (f, f2) = (fps as f32, (fps * fps) as f32);
    let mut vel = vec![0f32; n];
    let mut acc = vec![0f32; n];
    for i in 0..n {
        vel[i] = match (i > 0, i + 1 < n) {
            (true, true) => (v[i + 1] - v[i - 1]) * f / 2.0,
            (false, true) => (v[i + 1] - v[i]) * f,
            (true, false) => (v[i] - v[i - 1]) * f,
            _ => 0.0,
        };
        if i > 0 && i + 1 < n {
            acc[i] = (v[i + 1] - 2.0 * v[i] + v[i - 1]) * f2;
        }
    }
    (vel, acc)
}

#[derive(Serialize, Debug, Clone, Default)]
pub struct Kinetic {
    pub level_vel: f32,
    pub level_acc: f32,
    pub low_vel: f32,
    pub low_acc: f32,
    pub mid_vel: f32,
    pub mid_acc: f32,
    pub high_vel: f32,
    pub high_acc: f32,
}

pub fn kinetics(env: &[EnvelopeFrame], fps: f64) -> Vec<Kinetic> {
    let col = |g: fn(&EnvelopeFrame) -> f32| derivatives(&env.iter().map(g).collect::<Vec<_>>(), fps);
    let (lv, la) = col(|f| f.level);
    let (bv, ba) = col(|f| f.low);
    let (mv, ma) = col(|f| f.mid);
    let (hv, ha) = col(|f| f.high);
    (0..env.len())
        .map(|i| Kinetic { level_vel: lv[i], level_acc: la[i], low_vel: bv[i], low_acc: ba[i], mid_vel: mv[i], mid_acc: ma[i], high_vel: hv[i], high_acc: ha[i] })
        .collect()
}

#[derive(Serialize, Debug, Clone)]
pub struct Stereo {
    /// side RMS / mid RMS with M=(L+R)/2, S=(L-R)/2; 0 = mono, 1 = hard-panned, capped at `WIDTH_MAX`
    pub width: f32,
    /// variance of `width` over the last `VAR_FRAMES` frames
    pub width_var: f32,
    /// L/R correlation in [-1, 1]; 1 for mono or silence
    pub corr: f32,
}

const VAR_FRAMES: usize = 8;

/// Mid/Side features for `nframes` video frames, each over a window of max(1 frame, 2048 samples)
/// centred on the frame. Uses the first two channels; mono gives width 0 and corr 1 everywhere.
pub fn stereo(a: &Audio, fps: f64, nframes: usize) -> Vec<Stereo> {
    let n = a.frames();
    let half = ((a.rate as f64 / fps / 2.0) as usize).max(1024) as isize;
    let mut out: Vec<Stereo> = Vec::with_capacity(nframes);
    let mut widths: Vec<f32> = Vec::with_capacity(nframes);
    for f in 0..nframes {
        let centre = (f as f64 / fps * a.rate as f64) as isize;
        let (s, e) = ((centre - half).max(0) as usize, ((centre + half) as usize).min(n));
        let (mut ll, mut rr, mut lr) = (0f64, 0f64, 0f64);
        if a.ch.len() >= 2 && e > s {
            for i in s..e {
                let (l, r) = (a.ch[0][i] as f64, a.ch[1][i] as f64);
                ll += l * l;
                rr += r * r;
                lr += l * r;
            }
        }
        // M^2 = (ll + rr + 2lr)/4, S^2 = (ll + rr - 2lr)/4
        let m2 = (ll + rr + 2.0 * lr).max(0.0);
        let s2 = (ll + rr - 2.0 * lr).max(0.0);
        let width = if s2 <= 1e-18 { 0.0 } else if m2 <= 1e-18 { WIDTH_MAX } else { ((s2 / m2).sqrt() as f32).min(WIDTH_MAX) };
        let corr = if ll <= 1e-18 && rr <= 1e-18 {
            1.0
        } else if ll <= 1e-18 || rr <= 1e-18 {
            0.0
        } else {
            (lr / (ll * rr).sqrt()).clamp(-1.0, 1.0) as f32
        };
        widths.push(width);
        let w = &widths[widths.len().saturating_sub(VAR_FRAMES)..];
        let mean = w.iter().sum::<f32>() / w.len() as f32;
        let var = w.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>() / w.len() as f32;
        out.push(Stereo { width, width_var: var, corr });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, f: f64, secs: f64, amp: f32) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize).map(|i| amp * (2.0 * std::f64::consts::PI * f * i as f64 / rate as f64).sin() as f32).collect()
    }

    #[test]
    fn derivatives_of_parabola() {
        // v(t) = t^2 sampled at 10 fps: vel = 2t, acc = 2
        let fps = 10.0;
        let v: Vec<f32> = (0..20).map(|i| (i as f32 / 10.0).powi(2)).collect();
        let (vel, acc) = derivatives(&v, fps);
        assert!((vel[5] - 1.0).abs() < 1e-3, "{}", vel[5]);
        assert!((acc[5] - 2.0).abs() < 1e-2, "{}", acc[5]);
        assert_eq!(acc[0], 0.0);
        assert!(derivatives(&[], fps).0.is_empty());
        assert_eq!(derivatives(&[0.5], fps).0, vec![0.0]);
    }

    #[test]
    fn mono_and_silence_are_defined() {
        let m = Audio { rate: 44100, ch: vec![sine(44100, 440.0, 0.5, 0.5)] };
        for s in stereo(&m, 24.0, 12) {
            assert_eq!((s.width, s.corr), (0.0, 1.0));
        }
        let z = Audio::silence(44100, 2, 22050);
        for s in stereo(&z, 24.0, 12) {
            assert_eq!((s.width, s.corr, s.width_var), (0.0, 1.0, 0.0));
        }
    }

    #[test]
    fn stereo_known_cases() {
        let x = sine(44100, 440.0, 0.5, 0.5);
        let zero = vec![0.0; x.len()];
        let neg: Vec<f32> = x.iter().map(|v| -v).collect();
        // identical channels
        let same = stereo(&Audio { rate: 44100, ch: vec![x.clone(), x.clone()] }, 24.0, 12);
        assert!(same.iter().all(|s| s.width < 1e-6 && (s.corr - 1.0).abs() < 1e-6));
        // hard-panned: M = S = x/2 -> ratio 1, corr 0
        let hard = stereo(&Audio { rate: 44100, ch: vec![x.clone(), zero] }, 24.0, 12);
        assert!(hard.iter().all(|s| (s.width - 1.0).abs() < 1e-4 && s.corr == 0.0));
        // opposite phase: corr -1, width capped
        let inv = stereo(&Audio { rate: 44100, ch: vec![x.clone(), neg] }, 24.0, 12);
        assert!(inv.iter().all(|s| (s.corr + 1.0).abs() < 1e-6 && s.width == WIDTH_MAX));
        assert!(inv.iter().all(|s| s.width_var.is_finite()));
    }
}
