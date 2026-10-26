//! Per-video-frame micro-timbral features (ZCR, spectral centroid, crest factor, spectral crest, flatness)
//! for distortion / glitch shaders. Every value is finite; silent frames give the defaults listed on `Timbre`.
use crate::audio::Audio;
use crate::stft::Stft;
use serde::Serialize;

const WIN: usize = 2048;
const LOW_HZ: f64 = 20.0;

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Timbre {
    /// sign changes per sample pair, 0..1 (a sine of f Hz gives 2f/rate); silence 0
    pub zcr: f32,
    /// spectral centroid in Hz, 0 for silence
    pub centroid_hz: f32,
    /// log-scaled centroid: ln(c/20)/ln(nyquist/20) clamped to 0..1, 0 for silence
    pub centroid_norm: f32,
    /// 20 log10(peak/RMS) of the window in dB (sine 3.01, square 0, click 20+); 0 for silence
    pub crest_db: f32,
    /// max / mean spectral magnitude, >= 1 (1 for silence and flat spectra)
    pub spec_crest: f32,
    /// geometric / arithmetic mean of the magnitude spectrum, 0..1 (noise high, pure tone ~0); 0 for silence
    pub flatness: f32,
}

impl Timbre {
    fn silent() -> Self {
        Timbre { zcr: 0.0, centroid_hz: 0.0, centroid_norm: 0.0, crest_db: 0.0, spec_crest: 1.0, flatness: 0.0 }
    }
}

/// Features for `nframes` frames at `fps`, each over a 2048-sample window centred on the frame (mono mix).
pub fn timbre(a: &Audio, fps: f64, nframes: usize) -> Vec<Timbre> {
    let mono = a.mono();
    let nyq = a.rate as f64 / 2.0;
    let mut st = Stft::new(WIN);
    let mut mag = vec![0f32; st.bins()];
    let mut out = Vec::with_capacity(nframes);
    for f in 0..nframes {
        let centre = (f as f64 / fps * a.rate as f64) as isize;
        let s = (centre - WIN as isize / 2).max(0) as usize;
        let e = ((centre + WIN as isize / 2).max(0) as usize).min(mono.len());
        if e <= s + 1 {
            out.push(Timbre::silent());
            continue;
        }
        let w = &mono[s..e];
        let ss: f64 = w.iter().map(|&x| (x as f64) * (x as f64)).sum();
        let rms = (ss / w.len() as f64).sqrt();
        if !(rms > 1e-9) {
            out.push(Timbre::silent());
            continue;
        }
        let peak = w.iter().fold(0f32, |m, x| m.max(x.abs())) as f64;
        let crossings = w.windows(2).filter(|p| (p[0] < 0.0) != (p[1] < 0.0)).count();
        let zcr = crossings as f64 / (w.len() - 1) as f64;
        let crest_db = 20.0 * (peak / rms).max(1.0).log10();

        st.mag_at(&mono, centre, &mut mag);
        let bins = &mag[1..]; // skip DC
        let sum: f64 = bins.iter().map(|&m| m as f64).sum();
        let (centroid, spec_crest, flat) = if sum > 1e-12 {
            let hz = |k: usize| (k + 1) as f64 * a.rate as f64 / WIN as f64;
            let c = bins.iter().enumerate().map(|(k, &m)| hz(k) * m as f64).sum::<f64>() / sum;
            let mean = sum / bins.len() as f64;
            let mx = bins.iter().fold(0f32, |m, &x| m.max(x)) as f64;
            let eps = mean * 1e-6;
            let geo = (bins.iter().map(|&m| (m as f64 + eps).ln()).sum::<f64>() / bins.len() as f64).exp();
            (c, (mx / mean).max(1.0), (geo / (mean + eps)).clamp(0.0, 1.0))
        } else {
            (0.0, 1.0, 0.0)
        };
        let norm = if centroid > LOW_HZ && nyq > LOW_HZ { ((centroid / LOW_HZ).ln() / (nyq / LOW_HZ).ln()).clamp(0.0, 1.0) } else { 0.0 };
        out.push(Timbre {
            zcr: zcr as f32,
            centroid_hz: centroid.clamp(0.0, nyq) as f32,
            centroid_norm: norm as f32,
            crest_db: crest_db as f32,
            spec_crest: spec_crest as f32,
            flatness: flat as f32,
        });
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
    fn sine_known_values() {
        let a = Audio { rate: 44100, ch: vec![sine(44100, 1000.0, 1.0, 0.5)] };
        let t = timbre(&a, 24.0, 20);
        for x in &t[2..18] {
            assert!((x.zcr - 2000.0 / 44100.0).abs() < 0.003, "zcr {}", x.zcr);
            assert!((x.centroid_hz - 1000.0).abs() < 60.0, "centroid {}", x.centroid_hz);
            assert!((x.crest_db - 3.01).abs() < 0.4, "crest {}", x.crest_db);
            assert!(x.flatness < 0.1 && x.spec_crest > 10.0, "{x:?}");
        }
    }

    #[test]
    fn square_clipped_crest_near_zero_and_noise_flat() {
        let sq: Vec<f32> = sine(44100, 200.0, 1.0, 5.0).iter().map(|v| v.clamp(-0.5, 0.5)).collect();
        let a = Audio { rate: 44100, ch: vec![sq] };
        let t = timbre(&a, 24.0, 20);
        assert!(t[5].crest_db < 1.5, "{}", t[5].crest_db);
        // deterministic pseudo-noise
        let mut s = 12345u32;
        let n: Vec<f32> = (0..44100)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect();
        let t = timbre(&Audio { rate: 44100, ch: vec![n] }, 24.0, 20);
        assert!(t[5].flatness > 0.4 && t[5].spec_crest < 8.0, "{:?}", t[5]);
        assert!(t[5].zcr > 0.4 && t[5].centroid_hz > 8000.0, "{:?}", t[5]);
    }

    #[test]
    fn silence_and_tiny_inputs_defined() {
        for a in [Audio::silence(44100, 2, 44100), Audio { rate: 44100, ch: vec![vec![]] }, Audio { rate: 8000, ch: vec![vec![0.3]] }] {
            for t in timbre(&a, 24.0, 5) {
                assert!(t.zcr.is_finite() && t.centroid_hz.is_finite() && t.crest_db.is_finite() && t.spec_crest.is_finite() && t.flatness.is_finite());
                assert!((0.0..=1.0).contains(&t.centroid_norm));
            }
        }
        assert_eq!(timbre(&Audio::silence(44100, 1, 44100), 24.0, 3)[1], Timbre::silent());
    }
}
