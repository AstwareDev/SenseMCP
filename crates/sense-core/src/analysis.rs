use crate::audio::Audio;
use crate::stft::Stft;
use serde::Serialize;

pub fn db(x: f32) -> f32 {
    if x <= 1e-9 { -180.0 } else { 20.0 * x.log10() }
}

#[derive(Serialize, Debug)]
pub struct Loudness {
    pub peak_db: f32,
    pub rms_db: f32,
    pub clipped_samples: usize,
    pub dc_offset: f32,
    pub lufs_integrated: Option<f64>,
    pub loudness_range_lu: Option<f64>,
    pub true_peak_db: Option<f64>,
}

pub fn loudness(a: &Audio, start: usize, end: usize) -> Loudness {
    let mut peak = 0f32;
    let mut sumsq = 0f64;
    let mut sum = 0f64;
    let mut clipped = 0;
    let mut n = 0usize;
    for c in &a.ch {
        for &s in &c[start..end] {
            peak = peak.max(s.abs());
            sumsq += (s * s) as f64;
            sum += s as f64;
            if s.abs() >= 0.9999 {
                clipped += 1;
            }
            n += 1;
        }
    }
    let n = n.max(1) as f64;
    let (mut lufs, mut lra, mut tp) = (None, None, None);
    if let Ok(mut m) = ebur128::EbuR128::new(
        a.channels() as u32,
        a.rate,
        ebur128::Mode::I | ebur128::Mode::LRA | ebur128::Mode::TRUE_PEAK,
    ) {
        let planar: Vec<&[f32]> = a.ch.iter().map(|c| &c[start..end]).collect();
        if m.add_frames_planar_f32(&planar).is_ok() {
            lufs = m.loudness_global().ok().filter(|v| v.is_finite());
            lra = m.loudness_range().ok().filter(|v| v.is_finite());
            tp = (0..a.channels() as u32)
                .filter_map(|c| m.true_peak(c).ok())
                .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |x| x.max(v))))
                .map(|v| 20.0 * v.max(1e-9).log10());
        }
    }
    Loudness {
        peak_db: db(peak),
        rms_db: db((sumsq / n).sqrt() as f32),
        clipped_samples: clipped,
        dc_offset: (sum / n) as f32,
        lufs_integrated: lufs,
        loudness_range_lu: lra,
        true_peak_db: tp,
    }
}

#[derive(Serialize, Debug)]
pub struct Region {
    pub start: f64,
    pub end: f64,
}

/// Regions quieter than `thresh_db` (10 ms RMS blocks, all channels combined) lasting >= `min_dur` seconds.
pub fn silence_regions(a: &Audio, thresh_db: f32, min_dur: f64) -> Vec<Region> {
    let block = (a.rate as usize / 100).max(1);
    let mut out = Vec::new();
    let mut run_start: Option<usize> = None;
    let nblocks = a.frames().div_ceil(block);
    let close = |out: &mut Vec<Region>, s: usize, e: usize| {
        let t0 = (s * block) as f64 / a.rate as f64;
        let t1 = (e * block).min(a.frames()) as f64 / a.rate as f64;
        if t1 - t0 >= min_dur {
            out.push(Region { start: t0, end: t1 });
        }
    };
    for b in 0..nblocks {
        let (s, e) = (b * block, ((b + 1) * block).min(a.frames()));
        let mut sq = 0f64;
        for c in &a.ch {
            sq += c[s..e].iter().map(|x| (x * x) as f64).sum::<f64>();
        }
        let rms = (sq / ((e - s) * a.channels()) as f64).sqrt() as f32;
        if db(rms) < thresh_db {
            run_start.get_or_insert(b);
        } else if let Some(rs) = run_start.take() {
            close(&mut out, rs, b);
        }
    }
    if let Some(rs) = run_start {
        close(&mut out, rs, nblocks);
    }
    out
}

#[derive(Serialize, Debug, Clone)]
pub struct Onset {
    pub time: f64,
    pub strength: f32,
}

/// Frequency band an onset search listens to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Band {
    /// Whole spectrum (default; good for general hits).
    Full,
    /// 30-200 Hz: kicks and 808s, which the full-spectrum curve under-weights.
    Bass,
    /// 200 Hz - 4 kHz: snares, claps, vocals, most melodic attacks.
    Mid,
    /// 4 kHz and up: hats, clicks, sibilance.
    High,
}

impl Band {
    pub fn parse(s: &str) -> Option<Band> {
        match s {
            "full" => Some(Band::Full),
            "bass" => Some(Band::Bass),
            "mid" => Some(Band::Mid),
            "high" => Some(Band::High),
            _ => None,
        }
    }

    /// (fft window, low edge Hz, high edge Hz)
    fn params(self, rate: u32) -> (usize, f64, f64) {
        let nyq = rate as f64 / 2.0;
        match self {
            Band::Full => (1024, 0.0, nyq),
            Band::Bass => (2048, 30.0, 200.0),
            Band::Mid => (1024, 200.0, 4000.0),
            Band::High => (1024, 4000.0, nyq),
        }
    }
}

fn lowpass(x: &[f32], rate: u32, fc: f64) -> Vec<f32> {
    let a = (1.0 - (-2.0 * std::f64::consts::PI * fc / rate as f64).exp()) as f32;
    let (mut y1, mut y2) = (0f32, 0f32);
    x.iter()
        .map(|&v| {
            y1 += a * (v - y1);
            y2 += a * (y1 - y2);
            y2
        })
        .collect()
}

/// Onset-strength curve (log-compressed spectral flux over `band`), returned with its hop in samples.
pub fn onset_envelope(mono: &[f32], rate: u32, band: Band) -> (Vec<f32>, usize) {
    let (win, f0, f1) = band.params(rate);
    let hop = ((rate as f64 * 0.006).round() as usize).max(64);
    let mut st = Stft::new(win);
    let bins = st.bins();
    let bin_hz = rate as f64 / win as f64;
    let (k0, k1) = (((f0 / bin_hz).floor() as usize).min(bins - 1), ((f1 / bin_hz).ceil() as usize).clamp(1, bins));
    let (mut prev, mut cur) = (vec![0f32; bins], vec![0f32; bins]);
    let nframes = mono.len() / hop + 1;
    let mut flux = Vec::with_capacity(nframes);
    for i in 0..nframes {
        st.mag_at(mono, (i * hop) as isize, &mut cur);
        let mut f = 0f32;
        for k in k0..k1 {
            cur[k] = (1.0 + 100.0 * cur[k]).ln();
            f += (cur[k] - prev[k]).max(0.0);
        }
        flux.push(f);
        std::mem::swap(&mut prev, &mut cur);
    }
    if let Some(first) = flux.first_mut() {
        *first = 0.0; // no previous frame to compare against
    }
    (flux, hop)
}

/// `sensitivity` in (0,1]: higher finds more onsets. `min_gap` seconds between onsets.
pub fn onsets(a: &Audio, band: Band, sensitivity: f32, min_gap: f64) -> (Vec<Onset>, Vec<f32>, usize) {
    let mono = a.mono();
    let (flux, hop) = onset_envelope(&mono, a.rate, band);
    // timing refinement looks at the band's own waveform, so a bass hit isn't pulled toward hi-hats
    let sig = if band == Band::Bass { lowpass(&mono, a.rate, 250.0) } else { mono };
    let ratio = if band == Band::Bass { 1.2 } else { 1.5 };
    let max = flux.iter().cloned().fold(0f32, f32::max);
    if max <= 0.0 {
        return (vec![], flux, hop);
    }
    let norm: Vec<f32> = flux.iter().map(|v| v / max).collect();
    let fr = a.rate as f64 / hop as f64;
    let half = (0.25 * fr) as usize;
    let pk = ((0.03 * fr) as usize).max(1);
    let delta = 0.35 * (1.0 - sensitivity.clamp(0.0, 1.0)) + 0.03;
    let mut found: Vec<Onset> = Vec::new();
    let mut last = f64::NEG_INFINITY;
    for i in 1..norm.len() {
        let v = norm[i];
        let lo = i.saturating_sub(pk);
        let hi = (i + pk + 1).min(norm.len());
        if norm[lo..hi].iter().cloned().fold(0f32, f32::max) > v {
            continue;
        }
        let (ml, mh) = (i.saturating_sub(half), (i + half + 1).min(norm.len()));
        let mean = norm[ml..mh].iter().sum::<f32>() / (mh - ml) as f32;
        if v < mean + delta {
            continue;
        }
        let t = refine_onset(&sig, a.rate, i * hop);
        if t - last >= min_gap && rising(&sig, a.rate, t, ratio) {
            found.push(Onset { time: t, strength: v });
            last = t;
        }
    }
    (found, flux, hop)
}

/// Move a detected frame centre back to where the signal actually starts rising.
fn refine_onset(x: &[f32], rate: u32, centre: usize) -> f64 {
    let lo = centre.saturating_sub(1024);
    let hi = (centre + 512).min(x.len());
    if hi <= lo + 8 {
        return centre as f64 / rate as f64;
    }
    let sm = ((rate as f64 * 0.001) as usize).max(1);
    let env: Vec<f32> = x[lo..hi]
        .chunks(sm)
        .map(|c| c.iter().map(|s| s.abs()).sum::<f32>() / c.len() as f32)
        .collect();
    // steepest 2-chunk rise = the attack, even when a steady bed is already playing underneath
    let rise = |i: usize| env[(i + 2).min(env.len() - 1)] - env[i];
    let idx = (0..env.len()).max_by(|&a, &b| rise(a).total_cmp(&rise(b))).unwrap_or(0);
    (lo + idx * sm) as f64 / rate as f64
}

/// True if the signal is clearly louder just after `t` than just before it. Rejects the
/// spectral splatter produced by abrupt note *ends*, which flux alone mistakes for onsets.
fn rising(x: &[f32], rate: u32, t: f64, ratio: f32) -> bool {
    let w = (rate as f64 * 0.012) as usize;
    let c = (t * rate as f64) as usize;
    let rms = |s: usize, e: usize| -> f32 {
        let e = e.min(x.len());
        if e <= s { 0.0 } else { (x[s..e].iter().map(|v| v * v).sum::<f32>() / (e - s) as f32).sqrt() }
    };
    let (before, after) = (rms(c.saturating_sub(w), c), rms(c, c + w));
    after > before * ratio + 1e-4
}

#[derive(Serialize, Debug)]
pub struct TempoAlt {
    pub bpm: f64,
    /// Pulse strength at this tempo relative to the chosen one (1 = as strong); near 1 means the
    /// half/double-time reading is just as plausible.
    pub relative_strength: f64,
}

#[derive(Serialize, Debug)]
pub struct Tempo {
    pub bpm: f64,
    pub confidence: f64,
    pub first_beat: f64,
    pub beats: Vec<f64>,
    /// Half-time and double-time readings of the same pulse.
    pub alternatives: Vec<TempoAlt>,
}

/// Estimate tempo (60-200 BPM) from the onset envelope. Treat as a hint, not ground truth.
pub fn tempo(flux: &[f32], hop: usize, rate: u32, duration: f64, max_beats: usize) -> Option<Tempo> {
    tempo_in(flux, hop, rate, duration, max_beats, (60.0, 200.0))
}

/// Like `tempo`, but only considers tempos inside `range` (BPM): use it to force half/double time.
pub fn tempo_in(flux: &[f32], hop: usize, rate: u32, duration: f64, max_beats: usize, range: (f64, f64)) -> Option<Tempo> {
    let fr = rate as f64 / hop as f64;
    if flux.len() < (fr * 4.0) as usize {
        return None;
    }
    let mean = flux.iter().sum::<f32>() / flux.len() as f32;
    let x: Vec<f32> = flux.iter().map(|v| v - mean).collect();
    let ac = |lag: usize| -> f64 { (0..x.len() - lag).map(|i| (x[i] * x[lag + i]) as f64).sum::<f64>() };
    let ac0 = ac(0);
    if ac0 <= 0.0 {
        return None;
    }
    let (lmin, lmax) = ((fr * 60.0 / range.1.max(20.0)) as usize, (fr * 60.0 / range.0.max(20.0)) as usize);
    let lmax = lmax.min(x.len() - 2);
    let mut best = (0usize, f64::MIN);
    let mut vals = vec![0f64; lmax + 2];
    for lag in lmin.max(1)..=lmax {
        let bpm = 60.0 * fr / lag as f64;
        let prior = (-0.5 * ((bpm / 120.0).log2() / 0.9).powi(2)).exp();
        vals[lag] = ac(lag) * prior;
        if vals[lag] > best.1 {
            best = (lag, vals[lag]);
        }
    }
    let lag = best.0;
    if lag < 2 || best.1 <= 0.0 {
        return None;
    }
    // parabolic refinement
    let (a, b, c) = (vals[lag - 1], vals[lag], vals[lag + 1]);
    let den = a - 2.0 * b + c;
    let lagf = lag as f64 + if den.abs() > 1e-12 { 0.5 * (a - c) / den } else { 0.0 };
    let bpm = 60.0 * fr / lagf;
    // beat phase
    let mut phase = (0usize, f64::MIN);
    for o in 0..lagf.ceil() as usize {
        let mut s = 0f64;
        let mut k = 0f64;
        while (o as f64 + k * lagf).round() < flux.len() as f64 {
            s += flux[(o as f64 + k * lagf).round() as usize] as f64;
            k += 1.0;
        }
        if s > phase.1 {
            phase = (o, s);
        }
    }
    let first = phase.0 as f64 / fr;
    let period = 60.0 / bpm;
    let beats: Vec<f64> =
        (0..).map(|k| first + k as f64 * period).take_while(|t| *t <= duration).take(max_beats).collect();
    let base = ac(lag).max(1e-12);
    let alternatives = [0.5, 2.0]
        .iter()
        .filter_map(|m| {
            let l = (lagf / m).round() as usize; // half time = longer lag
            (l >= 2 && l < x.len() - 1).then(|| TempoAlt { bpm: bpm * m, relative_strength: (ac(l) / base).clamp(0.0, 2.0) })
        })
        .collect();
    Some(Tempo { bpm, confidence: (best.1 / ac0).clamp(0.0, 1.0), first_beat: first, beats, alternatives })
}

#[derive(Serialize, Debug)]
pub struct TempoSegment {
    pub start: f64,
    pub end: f64,
    pub bpm: f64,
    pub confidence: f64,
}

/// Tempo over time: tempo in `window`-second windows every `window / 2`, consecutive windows with a
/// similar tempo (within 4 %, half/double time folded together) merged into segments. One segment
/// means a steady tempo; several mean tempo changes.
pub fn tempo_map(flux: &[f32], hop: usize, rate: u32, duration: f64, window: f64, range: (f64, f64)) -> Vec<TempoSegment> {
    let fr = rate as f64 / hop as f64;
    let (w, step) = ((window * fr) as usize, ((window / 2.0) * fr).max(1.0) as usize);
    if flux.len() < w || w < (fr * 4.0) as usize {
        return vec![];
    }
    let mut wins: Vec<(f64, f64, f64, f64)> = Vec::new(); // start, end, bpm, conf
    let mut i = 0;
    while i + w <= flux.len() {
        if let Some(t) = tempo_in(&flux[i..i + w], hop, rate, window, 0, range) {
            wins.push((i as f64 / fr, (i + w) as f64 / fr, t.bpm, t.confidence));
        }
        i += step;
    }
    let same = |a: f64, b: f64| {
        let r = a / b;
        [0.5, 1.0, 2.0].iter().any(|m| (r / m - 1.0).abs() < 0.04)
    };
    let mut segs: Vec<(f64, f64, Vec<f64>, Vec<f64>)> = Vec::new();
    for (s, e, bpm, c) in wins {
        match segs.last_mut() {
            Some(l) if same(l.2.iter().sum::<f64>() / l.2.len() as f64, bpm) => {
                l.1 = e;
                l.2.push(bpm);
                l.3.push(c);
            }
            _ => segs.push((s, e, vec![bpm], vec![c])),
        }
    }
    let n = segs.len();
    segs.into_iter()
        .enumerate()
        .map(|(k, (s, e, b, c))| TempoSegment {
            // windows overlap by half: put each boundary midway between the two windows' centres
            start: if k == 0 { 0.0 } else { s + window / 4.0 },
            end: if k + 1 == n { duration } else { e - window / 4.0 },
            bpm: b.iter().sum::<f64>() / b.len() as f64,
            confidence: c.iter().sum::<f64>() / c.len() as f64,
        })
        .collect()
}

#[derive(Serialize, Debug)]
pub struct EnvelopeFrame {
    pub frame: usize,
    pub time: f64,
    pub level: f32,
    pub low: f32,
    pub mid: f32,
    pub high: f32,
}

/// Per-video-frame audio-reactive data, each series normalised to 0..1 (by its own maximum).
/// `release_ms` adds a one-pole release so values fall smoothly (attack stays instant).
pub fn envelope(a: &Audio, fps: f64, release_ms: f64) -> Vec<EnvelopeFrame> {
    let mono = a.mono();
    let nframes = (a.duration() * fps).ceil() as usize;
    let win = 2048;
    let mut st = Stft::new(win);
    let mut mag = vec![0f32; st.bins()];
    let hz = |k: usize| k as f64 * a.rate as f64 / win as f64;
    let mut out: Vec<EnvelopeFrame> = Vec::with_capacity(nframes);
    for f in 0..nframes {
        let t = f as f64 / fps;
        let centre = (t * a.rate as f64) as isize;
        let half = (a.rate as f64 / fps / 2.0) as isize;
        let (s, e) = ((centre - half).max(0) as usize, ((centre + half) as usize).min(mono.len()));
        let level = if e > s {
            (mono[s..e].iter().map(|x| x * x).sum::<f32>() / (e - s) as f32).sqrt()
        } else {
            0.0
        };
        st.mag_at(&mono, centre, &mut mag);
        let (mut lo, mut mi, mut hi) = (0f32, 0f32, 0f32);
        for (k, m) in mag.iter().enumerate() {
            let p = m * m;
            match hz(k) {
                h if h < 20.0 => {}
                h if h < 250.0 => lo += p,
                h if h < 4000.0 => mi += p,
                _ => hi += p,
            }
        }
        out.push(EnvelopeFrame { frame: f, time: t, level, low: lo.sqrt(), mid: mi.sqrt(), high: hi.sqrt() });
    }
    let max = |g: fn(&EnvelopeFrame) -> f32| out.iter().map(g).fold(1e-9f32, f32::max);
    let (ml, mlo, mm, mh) = (max(|f| f.level), max(|f| f.low), max(|f| f.mid), max(|f| f.high));
    for f in &mut out {
        f.level /= ml;
        f.low /= mlo;
        f.mid /= mm;
        f.high /= mh;
    }
    if release_ms > 0.0 {
        let k = (-1000.0 / (fps * release_ms)).exp() as f32;
        for i in 1..out.len() {
            let p = (out[i - 1].level, out[i - 1].low, out[i - 1].mid, out[i - 1].high);
            let o = &mut out[i];
            o.level = o.level.max(p.0 * k);
            o.low = o.low.max(p.1 * k);
            o.mid = o.mid.max(p.2 * k);
            o.high = o.high.max(p.3 * k);
        }
    }
    out
}

/// Mid-band onsets with kick bleed removed: drop a mid onset when a bass onset lands within 30 ms and is at
/// least as strong (a kick's body also shows up above 200 Hz). Approximation of a snare track.
pub fn snare_candidates(mid: &[Onset], bass: &[Onset]) -> Vec<Onset> {
    mid.iter()
        .filter(|m| !bass.iter().any(|b| (b.time - m.time).abs() < 0.03 && b.strength >= m.strength))
        .cloned()
        .collect()
}
