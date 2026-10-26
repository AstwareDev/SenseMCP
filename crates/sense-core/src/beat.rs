//! Beat-relative ramps: per video frame, which beat we are in and how far (0..1) to the next one.
use crate::analysis;
use serde::Serialize;

#[derive(Serialize, Debug, Clone, Copy, PartialEq)]
pub struct BeatPos {
    /// 0 = first detected beat; negative before it, counting on past the last detected beat
    pub beat_index: i64,
    /// position between this beat and the next, in [0, 1)
    pub beat_phase: f32,
}

/// Beat times (seconds) that follow tempo changes: when `tempo_map` reports several segments the grid
/// of each segment is estimated on its own part of the onset envelope and the grids are concatenated.
/// Falls back to the single global grid (also when a segment cannot be analysed).
pub fn beat_grid(flux: &[f32], hop: usize, rate: u32, duration: f64, range: (f64, f64)) -> Option<Vec<f64>> {
    let global = analysis::tempo_in(flux, hop, rate, duration, 1_000_000, range)?;
    let segs = analysis::tempo_map(flux, hop, rate, duration, 20.0, range);
    if segs.len() < 2 {
        return Some(global.beats);
    }
    let fr = rate as f64 / hop as f64;
    let mut beats: Vec<f64> = Vec::new();
    for s in &segs {
        let (i0, i1) = (((s.start * fr) as usize).min(flux.len()), ((s.end * fr) as usize).min(flux.len()));
        let local = if i1 > i0 { analysis::tempo_in(&flux[i0..i1], hop, rate, s.end - s.start, 1_000_000, range) } else { None };
        match local {
            Some(t) => beats.extend(t.beats.iter().map(|b| b + s.start).filter(|b| *b >= s.start && *b < s.end)),
            None => beats.extend(global.beats.iter().copied().filter(|b| *b >= s.start && *b < s.end)),
        }
    }
    beats.sort_by(|a, b| a.total_cmp(b));
    beats.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    (beats.len() >= 2).then_some(beats)
}

/// Phase/index per frame (`t = frame / fps`) from an ascending beat list (needs >= 2 beats).
/// Between beats the phase is the exact fraction of the surrounding beat interval; before the first /
/// after the last beat the nearest interval is extended.
pub fn beat_phase(beats: &[f64], fps: f64, nframes: usize) -> Option<Vec<BeatPos>> {
    if beats.len() < 2 || !beats.windows(2).all(|w| w[1] > w[0]) {
        return None;
    }
    let n = beats.len();
    let mut out = Vec::with_capacity(nframes);
    let mut i = 0usize; // beats[i] <= t < beats[i+1], advancing monotonically
    for f in 0..nframes {
        let t = f as f64 / fps;
        let (idx, start, len) = if t < beats[0] {
            let len = beats[1] - beats[0];
            let k = ((beats[0] - t) / len).ceil(); // beats back from the first
            (-(k as i64), beats[0] - k * len, len)
        } else if t >= beats[n - 1] {
            let len = beats[n - 1] - beats[n - 2];
            let k = ((t - beats[n - 1]) / len).floor();
            ((n as i64 - 1) + k as i64, beats[n - 1] + k * len, len)
        } else {
            while i + 2 < n && beats[i + 1] <= t {
                i += 1;
            }
            (i as i64, beats[i], beats[i + 1] - beats[i])
        };
        let p = ((t - start) / len).clamp(0.0, 1.0) as f32;
        out.push(BeatPos { beat_index: idx, beat_phase: if p >= 1.0 { 0.0 } else { p } });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_grid_phase_known_values() {
        // 120 BPM: beats every 0.5 s starting at 0.25
        let beats: Vec<f64> = (0..20).map(|k| 0.25 + 0.5 * k as f64).collect();
        let p = beat_phase(&beats, 40.0, 200).unwrap(); // 40 fps: frame 10 = 0.25 s exactly
        assert_eq!(p[10], BeatPos { beat_index: 0, beat_phase: 0.0 });
        assert!((p[15].beat_phase - 0.25).abs() < 1e-6 && p[15].beat_index == 0);
        assert_eq!(p[30].beat_index, 1);
        // before the first beat: index -1, phase 0.5 at t = 0
        assert_eq!(p[0].beat_index, -1);
        assert!((p[0].beat_phase - 0.5).abs() < 1e-6);
        // after the last beat (t = 9.75): extrapolated
        let t = beat_phase(&beats, 40.0, 400).unwrap();
        assert_eq!(t[390].beat_index, 19);
        assert!(t[395].beat_index >= 19 && t.iter().all(|x| (0.0..1.0).contains(&x.beat_phase)));
    }

    #[test]
    fn phase_rises_strictly_within_each_beat_and_follows_tempo_change() {
        // intervals 0.5 s then 0.25 s
        let mut beats: Vec<f64> = (0..8).map(|k| k as f64 * 0.5).collect();
        beats.extend((1..16).map(|k| 3.5 + k as f64 * 0.25));
        let p = beat_phase(&beats, 100.0, 700).unwrap();
        for w in p.windows(2) {
            if w[1].beat_index == w[0].beat_index {
                assert!(w[1].beat_phase > w[0].beat_phase);
            } else {
                assert_eq!(w[1].beat_index, w[0].beat_index + 1);
                assert!(w[1].beat_phase < 0.06);
            }
        }
        // t = 4.12 s is 0.12 s into the 0.25 s beat starting at 4.0 s
        assert!((p[412].beat_phase - 0.48).abs() < 1e-5, "{:?}", p[412]);
    }

    #[test]
    fn degenerate_inputs() {
        assert!(beat_phase(&[], 24.0, 10).is_none());
        assert!(beat_phase(&[1.0], 24.0, 10).is_none());
        assert!(beat_phase(&[1.0, 1.0], 24.0, 10).is_none());
        assert!(beat_phase(&[0.0, 1.0], 24.0, 0).unwrap().is_empty());
    }
}
