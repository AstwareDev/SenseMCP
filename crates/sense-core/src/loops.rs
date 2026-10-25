//! Seamless-loop finder: pairs (start, end) where the sound before/after `end` resembles the sound
//! before/after `start`, so jumping end -> start is hard to notice.
use crate::audio::Audio;
use crate::stft::Stft;
use serde::Serialize;

#[derive(Serialize, Debug, Clone)]
pub struct LoopCandidate {
    pub start: f64,
    pub end: f64,
    pub length: f64,
    /// 0..1, how much more alike the two joins are than two random spots in this audio (1 = identical).
    pub score: f32,
    /// Length in beats when a tempo is known.
    pub beats: Option<f64>,
}

const BANDS: usize = 24;
const CTX: isize = 6; // frames of context each side of a join

fn features(mono: &[f32], rate: u32, hop: usize) -> Vec<[f32; BANDS]> {
    let win = ((rate as f64 * 0.046) as usize).next_power_of_two().max(512);
    let mut st = Stft::new(win);
    let mut mag = vec![0f32; st.bins()];
    let bin_hz = rate as f64 / win as f64;
    let (lo, hi) = (40.0f64, (rate as f64 / 2.0).min(12000.0));
    let edges: Vec<usize> = (0..=BANDS)
        .map(|b| ((lo * (hi / lo).powf(b as f64 / BANDS as f64) / bin_hz).round() as usize).clamp(1, mag.len() - 1))
        .collect();
    (0..mono.len() / hop + 1)
        .map(|i| {
            st.mag_at(mono, (i * hop) as isize, &mut mag);
            let mut f = [0f32; BANDS];
            for b in 0..BANDS {
                let (k0, k1) = (edges[b], edges[b + 1].max(edges[b] + 1).min(mag.len()));
                let e: f32 = mag[k0..k1].iter().map(|m| m * m).sum::<f32>() / (k1 - k0) as f32;
                f[b] = (1.0 + 1000.0 * e.sqrt()).ln();
            }
            f
        })
        .collect()
}

fn fdist(a: &[f32; BANDS], b: &[f32; BANDS]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>().sqrt()
}

/// Mean feature distance between the contexts around frames `s` and `e`.
fn join_dist(f: &[[f32; BANDS]], s: usize, e: usize) -> f32 {
    let (mut sum, mut n) = (0f32, 0);
    for k in -CTX..=CTX {
        let (i, j) = (s as isize + k, e as isize + k);
        if i >= 0 && j >= 0 && (j as usize) < f.len() {
            sum += fdist(&f[i as usize], &f[j as usize]);
            n += 1;
        }
    }
    if n == 0 { f32::MAX } else { sum / n as f32 }
}

/// Shift `end` (in samples) within +/- `reach` to the offset where the waveform around it best
/// matches the waveform around `start` (normalised cross-correlation of a +/-15 ms segment).
fn refine_end(x: &[f32], rate: u32, start: usize, end: usize, reach: usize) -> usize {
    let l = (rate as usize * 15 / 1000).max(8);
    if start < l || start + l > x.len() {
        return end;
    }
    let a = &x[start - l..start + l];
    let ea: f32 = a.iter().map(|v| v * v).sum::<f32>().max(1e-12);
    let (mut best, mut best_c) = (end, f32::MIN);
    for e in end.saturating_sub(reach).max(l)..=(end + reach).min(x.len().saturating_sub(l)) {
        let b = &x[e - l..e + l];
        let (mut dot, mut eb) = (0f32, 1e-12f32);
        for (p, q) in a.iter().zip(b) {
            dot += p * q;
            eb += q * q;
        }
        let c = dot / (ea * eb).sqrt();
        if c > best_c {
            (best_c, best) = (c, e);
        }
    }
    best
}

/// Best loop candidates with length in `[min_len, max_len]` seconds, best first.
pub fn find_loops(a: &Audio, min_len: f64, max_len: f64, max_results: usize, beat_period: Option<f64>) -> Vec<LoopCandidate> {
    let mono = a.mono();
    let hop = (a.rate as usize / 20).max(64); // 50 ms grid
    let f = features(&mono, a.rate, hop);
    let fr = a.rate as f64 / hop as f64;
    let (lmin, lmax) = ((min_len * fr).ceil() as usize, (max_len * fr).floor() as usize);
    if lmin == 0 || f.len() < lmin + 2 * CTX as usize + 2 {
        return vec![];
    }
    // baseline: typical distance between unrelated spots
    let step = (f.len() / 64).max(1);
    let (mut bsum, mut bn) = (0f32, 0);
    for i in (0..f.len()).step_by(step) {
        for j in ((i + step / 2 + 1)..f.len()).step_by(step * 3) {
            bsum += fdist(&f[i], &f[j]);
            bn += 1;
        }
    }
    let base = (bsum / bn.max(1) as f32).max(1e-6);
    let stride = if f.len() > 4000 { 2 } else { 1 };
    let mut cands: Vec<(f32, usize, usize)> = Vec::new();
    for s in (0..f.len()).step_by(stride) {
        for len in (lmin..=lmax).step_by(stride) {
            let e = s + len;
            if e >= f.len() {
                break;
            }
            cands.push((join_dist(&f, s, e), s, e));
        }
    }
    cands.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut out: Vec<(f32, usize, usize)> = Vec::new(); // (dist, start frame, refined end sample)
    let near = (fr as usize).max(1); // skip near-duplicates (within 1 s at both ends)
    let mut chosen: Vec<(usize, usize)> = Vec::new();
    for (d, s, e) in cands {
        if out.len() >= max_results {
            break;
        }
        if chosen.iter().any(|&(s2, e2)| s.abs_diff(s2) < near && e.abs_diff(e2) < near) {
            continue;
        }
        chosen.push((s, e));
        out.push((d, s, refine_end(&mono, a.rate, s * hop, e * hop, hop / 2)));
    }
    out.into_iter()
        .map(|(d, s, es)| {
            let (st, en) = ((s * hop) as f64 / a.rate as f64, es as f64 / a.rate as f64);
            LoopCandidate {
                start: st,
                end: en,
                length: en - st,
                score: (1.0 - d / base).clamp(0.0, 1.0),
                beats: beat_period.map(|p| (en - st) / p),
            }
        })
        .collect()
}
