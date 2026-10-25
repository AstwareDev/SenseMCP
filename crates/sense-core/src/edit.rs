use crate::analysis;
use crate::audio::{Audio, resample};
use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

/// One edit step. Times are seconds on the *current* state of the audio. Every `start` / `end` / `at`
/// also accepts a musical time spec string: "beat:N" (N-th detected beat, 0-based, fractions ok),
/// "onset:N" or "onset:bass:N" (N-th onset), "snap:T" (T seconds moved to the nearest beat/onset;
/// "snap:beat:T" / "snap:onset:T" restrict it). Indexes match the lists `analyze` returns. Errors if no
/// beat grid can be detected.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[schemars(transform = allow_time_specs)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    /// Keep only [start, end]; everything else is discarded.
    Trim { start: f64, end: f64 },
    /// Remove [start, end] and close the gap (ripple delete).
    Cut { start: f64, end: f64 },
    /// Insert `duration` seconds of silence at `at`, pushing later audio out.
    InsertSilence { at: f64, duration: f64 },
    /// Replace [start, end] with silence, keeping total length.
    Mute { start: f64, end: f64 },
    /// Change level by `db`, optionally only within [start, end].
    Gain { db: f32, start: Option<f64>, end: Option<f64> },
    /// Fade from silence up to full level over `duration` seconds from the start.
    FadeIn { duration: f64, curve: Option<FadeCurve> },
    /// Fade out to silence over the last `duration` seconds.
    FadeOut { duration: f64, curve: Option<FadeCurve> },
    /// Ramp gain from `from_db` to `to_db` across [start, end] (volume automation / ducking).
    Ramp { start: f64, end: f64, from_db: f32, to_db: f32 },
    /// Scale so the sample peak equals `target_db` dBFS.
    NormalizePeak { target_db: f32 },
    /// Scale so integrated loudness equals `target_lufs` (e.g. -14 for web, -23 for broadcast).
    NormalizeLufs { target_lufs: f64 },
    /// Reverse [start, end] (whole clip if omitted).
    Reverse { start: Option<f64>, end: Option<f64> },
    /// Mix another open session into this one starting at `at`; extends length if needed.
    Mix { other: String, at: f64, gain_db: Option<f32> },
    /// Append another open session to the end, with an optional crossfade in seconds.
    Append { other: String, crossfade: Option<f64> },
    /// Mix a sine tone (with short fades). Handy for sync pings and test signals.
    Tone { at: f64, duration: f64, freq: f64, gain_db: Option<f32> },
    /// Make the clip loop seamlessly: crossfades its last `crossfade` seconds into its first ones
    /// (equal-power), so playing it back-to-back has no click. Result is `crossfade` shorter.
    /// Trim to the loop region first (see `analyze` include "loops").
    LoopCrossfade { crossfade: f64 },
    /// Sidechain ducking: lower this sound while the open session `other` (e.g. a voice-over) is
    /// audible. `other` is placed at `at` (default 0). `depth_db` = how far to duck (default 12),
    /// `threshold_db` = level of `other` above which ducking starts (default -40, full depth 6 dB higher),
    /// `attack` = seconds to duck (default 0.02), `release` = seconds to recover (default 0.3).
    Duck { other: String, depth_db: Option<f32>, threshold_db: Option<f32>, attack: Option<f64>, release: Option<f64>, at: Option<f64> },
    /// Biquad EQ / filter. `freq` in Hz; `q` default 0.707 (lowpass/highpass/shelves) - larger = narrower;
    /// `gain_db` is required for low_shelf / high_shelf / peak; `stages` (default 1, max 4) cascades the
    /// filter for a steeper slope. Optional `start`/`end` limit it to a region (5 ms crossfades at the edges).
    Filter { kind: FilterKind, freq: f64, q: Option<f64>, gain_db: Option<f32>, stages: Option<u32>, start: Option<f64>, end: Option<f64> },
    /// Look-ahead peak limiter: no sample exceeds `ceiling_db` (default -1 dBFS; sample peak, not
    /// true peak). Gain is reduced smoothly just before a peak (`lookahead` seconds, default 0.005)
    /// and recovers over `release` seconds (default 0.08). Channels are linked.
    Limiter { ceiling_db: Option<f32>, lookahead: Option<f64>, release: Option<f64> },
    /// Feed-forward compressor with soft knee on the peak level (channels linked). Defaults:
    /// threshold -18 dB, ratio 4, attack 0.01 s, release 0.1 s, knee 6 dB, makeup 0 dB.
    Compressor { threshold_db: Option<f32>, ratio: Option<f32>, attack: Option<f64>, release: Option<f64>, knee_db: Option<f32>, makeup_db: Option<f32> },
    /// Noise gate: attenuates to `floor_db` (default -80) while the level is below `threshold_db`
    /// (default -50). `attack` 0.002 s, `hold` 0.05 s, `release` 0.1 s.
    Gate { threshold_db: Option<f32>, floor_db: Option<f32>, attack: Option<f64>, hold: Option<f64>, release: Option<f64> },
    /// Convert the sample rate (high quality, band-limited). Times and content are unchanged; only
    /// the rate (and sample count) changes. Useful before `export`, e.g. 48000 for video.
    Resample { rate: u32 },
    /// Spectral-subtraction noise reduction for steady noise (hiss, hum, fans). The noise is learned from
    /// `noise_start`..`noise_end` (a stretch with only noise; seconds); if omitted, the quietest 0.5 s of
    /// the clip is used. `reduction_db` = maximum cut (default 12), `strength` = how hard to subtract
    /// (default 1.0, which already subtracts 3x the average noise estimate because noise bins scatter widely; 1.5-2 is aggressive and may sound watery). Not for music-with-noise miracles: it
    /// cannot remove noise that changes over time.
    NoiseReduce { noise_start: Option<f64>, noise_end: Option<f64>, reduction_db: Option<f32>, strength: Option<f32> },
    /// Change duration without changing pitch (WSOLA). Give `factor` (2.0 = twice as long / half speed,
    /// 0.5 = twice as fast; range 0.5-2) or `to_duration` in seconds. Optional `start`/`end` stretch only that
    /// region (the rest keeps its pitch and is shifted). Best within about 0.7-1.4x; extreme ratios smear.
    TimeStretch { factor: Option<f64>, to_duration: Option<f64>, start: Option<f64>, end: Option<f64> },
    /// Shift pitch by `semitones` (-12..12) keeping the duration (WSOLA stretch + sinc resample).
    PitchShift { semitones: f64 },
    /// Downmix to mono.
    ToMono,
    /// Remove DC offset.
    RemoveDc,
}

/// Schema tweak: `start` / `end` / `at` accept a number or a time-spec string (see `timespec`).
fn allow_time_specs(schema: &mut schemars::Schema) {
    fn walk(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(serde_json::Value::Object(props)) = m.get_mut("properties") {
                    for k in ["start", "end", "at"] {
                        if let Some(serde_json::Value::Object(p)) = props.get_mut(k) {
                            match p.get_mut("type") {
                                Some(serde_json::Value::String(t)) => {
                                    let old = std::mem::take(t);
                                    p.insert("type".into(), serde_json::json!([old, "string"]));
                                }
                                Some(serde_json::Value::Array(a)) => a.push("string".into()),
                                _ => {}
                            }
                            p.insert("description".into(), "seconds, or a time spec string: \"beat:8\", \"onset:3\", \"onset:bass:3\", \"snap:12.3\"".into());
                        }
                    }
                }
                m.values_mut().for_each(walk);
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    let mut v = schema.clone().to_value();
    walk(&mut v);
    if let Ok(n) = schemars::Schema::try_from(v) {
        *schema = n;
    }
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    /// Pass below `freq`, cut above (12 dB/octave per stage).
    Lowpass,
    /// Pass above `freq`, cut below (12 dB/octave per stage).
    Highpass,
    /// Pass a band around `freq` (width set by `q`).
    Bandpass,
    /// Cut a narrow band around `freq`.
    Notch,
    /// Boost/cut everything below `freq` by `gain_db`.
    LowShelf,
    /// Boost/cut everything above `freq` by `gain_db`.
    HighShelf,
    /// Bell: boost/cut `gain_db` around `freq` (width set by `q`).
    Peak,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    Linear,
    /// Equal-power (sine) - sounds smoother for crossfades.
    EqualPower,
}

/// RBJ cookbook biquad coefficients, normalised: [b0, b1, b2, a1, a2].
fn biquad_coeffs(kind: FilterKind, f0: f64, q: f64, gain_db: f64, rate: f64) -> [f64; 5] {
    let w0 = 2.0 * std::f64::consts::PI * f0 / rate;
    let (sn, cs) = (w0.sin(), w0.cos());
    let alpha = sn / (2.0 * q);
    let a = 10f64.powf(gain_db / 40.0);
    let sa = 2.0 * a.sqrt() * alpha;
    let (b0, b1, b2, a0, a1, a2) = match kind {
        FilterKind::Lowpass => ((1.0 - cs) / 2.0, 1.0 - cs, (1.0 - cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
        FilterKind::Highpass => ((1.0 + cs) / 2.0, -(1.0 + cs), (1.0 + cs) / 2.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
        FilterKind::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
        FilterKind::Notch => (1.0, -2.0 * cs, 1.0, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
        FilterKind::Peak => (1.0 + alpha * a, -2.0 * cs, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cs, 1.0 - alpha / a),
        FilterKind::LowShelf => (
            a * ((a + 1.0) - (a - 1.0) * cs + sa),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
            a * ((a + 1.0) - (a - 1.0) * cs - sa),
            (a + 1.0) + (a - 1.0) * cs + sa,
            -2.0 * ((a - 1.0) + (a + 1.0) * cs),
            (a + 1.0) + (a - 1.0) * cs - sa,
        ),
        FilterKind::HighShelf => (
            a * ((a + 1.0) + (a - 1.0) * cs + sa),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
            a * ((a + 1.0) + (a - 1.0) * cs - sa),
            (a + 1.0) - (a - 1.0) * cs + sa,
            2.0 * ((a - 1.0) - (a + 1.0) * cs),
            (a + 1.0) - (a - 1.0) * cs - sa,
        ),
    };
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}

/// Transposed direct form II, in place.
fn biquad(x: &mut [f64], c: [f64; 5]) {
    let (mut z1, mut z2) = (0f64, 0f64);
    for v in x.iter_mut() {
        let y = c[0] * *v + z1;
        z1 = c[1] * *v - c[3] * y + z2;
        z2 = c[2] * *v - c[4] * y;
        *v = y;
    }
}

fn smooth_coef(secs: f64, rate: u32) -> f32 {
    (1.0 - (-1.0 / (secs * rate as f64)).exp()) as f32
}

/// Per-sample limiter gain (channels linked): look-ahead minimum, averaged over the look-ahead
/// window (so the gain is already down when the peak arrives), then a release-limited recovery.
/// Guarantees |x * gain| <= ceil.
fn limiter_gain(ch: &[Vec<f32>], ceil: f32, la: usize, k_rel: f32) -> Vec<f32> {
    let n = ch[0].len();
    let req: Vec<f32> = (0..n)
        .map(|i| {
            let p = ch.iter().map(|c| c[i].abs()).fold(0f32, f32::max);
            if p > ceil { ceil / p } else { 1.0 }
        })
        .collect();
    // sliding minimum of req over [i, i+la) with a monotonic deque
    let mut gmin = vec![1f32; n];
    let mut dq: std::collections::VecDeque<usize> = Default::default();
    for i in (0..n).rev() {
        while dq.back().is_some_and(|&j| req[j] >= req[i]) {
            dq.pop_back();
        }
        dq.push_back(i);
        while dq.front().is_some_and(|&j| j >= i + la) {
            dq.pop_front();
        }
        gmin[i] = req[*dq.front().unwrap()];
    }
    // causal moving average over the last `la` values of gmin, then release smoothing
    let mut out = vec![1f32; n];
    let (mut sum, mut prev) = (0f64, 1f32);
    for i in 0..n {
        sum += gmin[i] as f64;
        if i >= la {
            sum -= gmin[i - la] as f64;
        }
        let avg = (sum / la.min(i + 1) as f64) as f32;
        let g = avg.min(prev + (1.0 - prev) * k_rel);
        out[i] = g;
        prev = g;
    }
    out
}

fn lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Error if `t` is negative or past the end (tolerance: one frame) instead of silently clamping.
fn check_time(a: &Audio, name: &str, t: f64) -> Result<()> {
    let tol = 1.0 / a.rate as f64;
    if !t.is_finite() || t < -tol {
        bail!("{name} ({t}s) is negative; clip duration is {:.3}s", a.duration());
    }
    if t > a.duration() + tol {
        bail!("{name} ({t}s) is past the end of the audio (duration {:.3}s)", a.duration());
    }
    Ok(())
}

fn range(a: &Audio, start: f64, end: f64) -> Result<(usize, usize)> {
    check_time(a, "start", start)?;
    check_time(a, "end", end)?;
    if end < start {
        bail!("end ({end}) is before start ({start})");
    }
    Ok((a.time_to_frame(start), a.time_to_frame(end)))
}

fn curve(c: Option<FadeCurve>, x: f32) -> f32 {
    match c.unwrap_or(FadeCurve::Linear) {
        FadeCurve::Linear => x,
        FadeCurve::EqualPower => (x * std::f32::consts::FRAC_PI_2).sin(),
    }
}

pub type Lookup<'a> = &'a dyn Fn(&str) -> Result<Arc<Audio>>;

pub fn apply(a: &Audio, op: &EditOp, lookup: Lookup) -> Result<Audio> {
    let mut out = a.clone();
    let n = a.frames();
    match op {
        EditOp::Trim { start, end } => {
            let (s, e) = range(a, *start, *end)?;
            out.ch.iter_mut().for_each(|c| *c = c[s..e].to_vec());
        }
        EditOp::Cut { start, end } => {
            let (s, e) = range(a, *start, *end)?;
            out.ch.iter_mut().for_each(|c| {
                c.drain(s..e);
            });
        }
        EditOp::InsertSilence { at, duration } => {
            if *duration < 0.0 {
                bail!("duration must be >= 0");
            }
            check_time(a, "at", *at)?;
            let p = a.time_to_frame(*at);
            let len = (duration * a.rate as f64).round() as usize;
            out.ch.iter_mut().for_each(|c| {
                c.splice(p..p, std::iter::repeat_n(0.0, len));
            });
        }
        EditOp::Mute { start, end } => {
            let (s, e) = range(a, *start, *end)?;
            out.ch.iter_mut().for_each(|c| c[s..e].fill(0.0));
        }
        EditOp::Gain { db, start, end } => {
            let (s, e) = range(a, start.unwrap_or(0.0), end.unwrap_or(a.duration()))?;
            let g = lin(*db);
            out.ch.iter_mut().for_each(|c| c[s..e].iter_mut().for_each(|x| *x *= g));
        }
        EditOp::FadeIn { duration, curve: cv } => {
            let len = a.time_to_frame(*duration).min(n);
            out.ch.iter_mut().for_each(|c| {
                for i in 0..len {
                    c[i] *= curve(*cv, i as f32 / len as f32);
                }
            });
        }
        EditOp::FadeOut { duration, curve: cv } => {
            let len = a.time_to_frame(*duration).min(n);
            out.ch.iter_mut().for_each(|c| {
                for i in 0..len {
                    c[n - 1 - i] *= curve(*cv, i as f32 / len as f32);
                }
            });
        }
        EditOp::Ramp { start, end, from_db, to_db } => {
            let (s, e) = range(a, *start, *end)?;
            let len = (e - s).max(1) as f32;
            out.ch.iter_mut().for_each(|c| {
                for i in s..e {
                    let t = (i - s) as f32 / len;
                    c[i] *= lin(from_db + (to_db - from_db) * t);
                }
            });
            // audio after the ramp keeps the final level
            let g = lin(*to_db);
            out.ch.iter_mut().for_each(|c| c[e..].iter_mut().for_each(|x| *x *= g));
        }
        EditOp::NormalizePeak { target_db } => {
            let peak = a.ch.iter().flat_map(|c| c.iter()).fold(0f32, |m, x| m.max(x.abs()));
            if peak <= 1e-9 {
                bail!("audio is silent; cannot normalize");
            }
            let g = lin(*target_db) / peak;
            out.ch.iter_mut().for_each(|c| c.iter_mut().for_each(|x| *x *= g));
        }
        EditOp::NormalizeLufs { target_lufs } => {
            let l = analysis::loudness(a, 0, n);
            let Some(cur) = l.lufs_integrated else {
                bail!("could not measure loudness (audio too short or silent)");
            };
            let g = lin((target_lufs - cur) as f32);
            out.ch.iter_mut().for_each(|c| c.iter_mut().for_each(|x| *x *= g));
        }
        EditOp::Reverse { start, end } => {
            let (s, e) = range(a, start.unwrap_or(0.0), end.unwrap_or(a.duration()))?;
            out.ch.iter_mut().for_each(|c| c[s..e].reverse());
        }
        EditOp::Mix { other, at, gain_db } => {
            check_time(a, "at", *at)?;
            let b = lookup(other)?;
            let g = lin(gain_db.unwrap_or(0.0));
            let at = a.time_to_frame(*at);
            for ci in 0..out.channels() {
                let src = resample(&b.ch[ci.min(b.channels() - 1)], b.rate, a.rate);
                let need = at + src.len();
                if need > out.ch[ci].len() {
                    out.ch[ci].resize(need, 0.0);
                }
                for (i, s) in src.iter().enumerate() {
                    out.ch[ci][at + i] += s * g;
                }
            }
            // keep channels the same length after extension
            let max = out.ch.iter().map(Vec::len).max().unwrap_or(0);
            out.ch.iter_mut().for_each(|c| c.resize(max, 0.0));
        }
        EditOp::Append { other, crossfade } => {
            let b = lookup(other)?;
            let xf = a.time_to_frame(crossfade.unwrap_or(0.0));
            for ci in 0..out.channels() {
                let src = resample(&b.ch[ci.min(b.channels() - 1)], b.rate, a.rate);
                let xf = xf.min(src.len()).min(out.ch[ci].len());
                let base = out.ch[ci].len() - xf;
                for i in 0..xf {
                    let t = i as f32 / xf as f32;
                    let (fo, fi) = ((t * std::f32::consts::FRAC_PI_2).cos(), (t * std::f32::consts::FRAC_PI_2).sin());
                    out.ch[ci][base + i] = out.ch[ci][base + i] * fo + src[i] * fi;
                }
                out.ch[ci].extend_from_slice(&src[xf..]);
            }
            let max = out.ch.iter().map(Vec::len).max().unwrap_or(0);
            out.ch.iter_mut().for_each(|c| c.resize(max, 0.0));
        }
        EditOp::Tone { at, duration, freq, gain_db } => {
            if *duration <= 0.0 || *freq <= 0.0 {
                bail!("tone needs positive duration and freq");
            }
            check_time(a, "at", *at)?;
            let g = lin(gain_db.unwrap_or(-6.0));
            let s = a.time_to_frame(*at);
            let len = (duration * a.rate as f64).round() as usize;
            let fade = ((a.rate as f64 * 0.002) as usize).min(len / 2).max(1);
            for c in &mut out.ch {
                if c.len() < s + len {
                    c.resize(s + len, 0.0);
                }
                for i in 0..len {
                    let env = (i.min(len - 1 - i).min(fade) as f32) / fade as f32;
                    let ph = 2.0 * std::f64::consts::PI * freq * i as f64 / a.rate as f64;
                    c[s + i] += ph.sin() as f32 * g * env;
                }
            }
            let max = out.ch.iter().map(Vec::len).max().unwrap_or(0);
            out.ch.iter_mut().for_each(|c| c.resize(max, 0.0));
        }
        EditOp::LoopCrossfade { crossfade } => {
            let xf = a.time_to_frame(*crossfade);
            if xf == 0 || xf * 2 > n {
                bail!("crossfade must be > 0 and at most half the clip ({:.3}s)", a.duration() / 2.0);
            }
            for c in out.ch.iter_mut() {
                let src = std::mem::take(c);
                let mut v = src[..n - xf].to_vec();
                for i in 0..xf {
                    let t = i as f32 / xf as f32;
                    let (fi, fo) = ((t * std::f32::consts::FRAC_PI_2).sin(), (t * std::f32::consts::FRAC_PI_2).cos());
                    v[i] = src[i] * fi + src[n - xf + i] * fo;
                }
                *c = v;
            }
        }
        EditOp::Duck { other, depth_db, threshold_db, attack, release, at } => {
            let at = at.unwrap_or(0.0);
            check_time(a, "at", at)?;
            let (depth, thr) = (depth_db.unwrap_or(12.0), threshold_db.unwrap_or(-40.0));
            let (atk, rel) = (attack.unwrap_or(0.02), release.unwrap_or(0.3));
            if depth < 0.0 || atk <= 0.0 || rel <= 0.0 {
                bail!("duck needs depth_db >= 0 and positive attack/release");
            }
            let b = lookup(other)?;
            let side = resample(&b.mono(), b.rate, a.rate);
            let off = a.time_to_frame(at);
            let rate = a.rate as f64;
            let coef = |t: f64| (1.0 - (-1.0 / (t * rate)).exp()) as f32;
            let (k_det, k_atk, k_rel) = (coef(0.005), coef(atk), coef(rel));
            let (mut det, mut s) = (0f32, 0f32);
            for i in off..n {
                let x = side.get(i - off).map_or(0.0, |v| v.abs());
                det += (x - det) * k_det;
                let db = 20.0 * det.max(1e-9).log10();
                let p = ((db - thr) / 6.0).clamp(0.0, 1.0);
                s += (p - s) * if p > s { k_atk } else { k_rel };
                let g = lin(-depth * s);
                for c in out.ch.iter_mut() {
                    c[i] *= g;
                }
            }
        }
        EditOp::Filter { kind, freq, q, gain_db, stages, start, end } => {
            let nyq = a.rate as f64 / 2.0;
            if !(*freq >= 10.0 && *freq < nyq * 0.99) {
                bail!("freq must be between 10 Hz and {:.0} Hz (just under Nyquist)", nyq * 0.99);
            }
            let q = q.unwrap_or(std::f64::consts::FRAC_1_SQRT_2);
            if q <= 0.0 {
                bail!("q must be > 0");
            }
            let stages = stages.unwrap_or(1);
            if !(1..=4).contains(&stages) {
                bail!("stages must be 1-4");
            }
            if matches!(kind, FilterKind::LowShelf | FilterKind::HighShelf | FilterKind::Peak) && gain_db.is_none() {
                bail!("{kind:?} needs gain_db");
            }
            let co = biquad_coeffs(*kind, *freq, q, gain_db.unwrap_or(0.0) as f64, a.rate as f64);
            let (s, e) = range(a, start.unwrap_or(0.0), end.unwrap_or(a.duration()))?;
            let xf = if s == 0 && e == n { 0 } else { (a.rate as usize / 200).max(1) };
            for c in out.ch.iter_mut() {
                let mut wet: Vec<f64> = c.iter().map(|&v| v as f64).collect();
                for _ in 0..stages {
                    biquad(&mut wet, co);
                }
                for i in s..e {
                    let w = if xf == 0 { 1.0 } else { (((i - s + 1) as f64 / xf as f64).min((e - i) as f64 / xf as f64)).min(1.0) };
                    c[i] = (c[i] as f64 + (wet[i] - c[i] as f64) * w) as f32;
                }
            }
        }
        EditOp::Limiter { ceiling_db, lookahead, release } => {
            let ceil = lin(ceiling_db.unwrap_or(-1.0));
            if !(ceil > 0.0 && ceil <= 1.0) {
                bail!("ceiling_db must be <= 0");
            }
            let la = ((lookahead.unwrap_or(0.005) * a.rate as f64).round() as usize).max(1);
            let rel = release.unwrap_or(0.08);
            if rel <= 0.0 {
                bail!("release must be > 0");
            }
            let g = limiter_gain(&a.ch, ceil, la, (1.0 - (-1.0 / (rel * a.rate as f64)).exp()) as f32);
            for c in out.ch.iter_mut() {
                c.iter_mut().zip(&g).for_each(|(x, g)| *x *= g);
            }
        }
        EditOp::Compressor { threshold_db, ratio, attack, release, knee_db, makeup_db } => {
            let (thr, ratio, knee) = (threshold_db.unwrap_or(-18.0), ratio.unwrap_or(4.0), knee_db.unwrap_or(6.0).max(0.0));
            let (atk, rel) = (attack.unwrap_or(0.01), release.unwrap_or(0.1));
            if ratio < 1.0 || atk <= 0.0 || rel <= 0.0 {
                bail!("compressor needs ratio >= 1 and positive attack/release");
            }
            let makeup = makeup_db.unwrap_or(0.0);
            let (ka, kr) = (smooth_coef(atk, a.rate), smooth_coef(rel, a.rate));
            let slope = 1.0 / ratio - 1.0;
            let mut gr = 0f32; // smoothed gain reduction in dB (<= 0)
            let (mut env, k_env) = (0f32, smooth_coef(0.01, a.rate)); // peak detector: instant attack, 10 ms fall
            for i in 0..n {
                let p = a.ch.iter().map(|c| c[i].abs()).fold(0f32, f32::max);
                env = if p > env { p } else { env + (p - env) * k_env };
                let over = 20.0 * env.max(1e-9).log10() - thr;
                let target = if 2.0 * over < -knee {
                    0.0
                } else if knee > 0.0 && 2.0 * over.abs() <= knee {
                    slope * (over + knee / 2.0).powi(2) / (2.0 * knee)
                } else {
                    slope * over
                };
                gr += (target - gr) * if target < gr { ka } else { kr };
                let g = lin(gr + makeup);
                for c in out.ch.iter_mut() {
                    c[i] *= g;
                }
            }
        }
        EditOp::Gate { threshold_db, floor_db, attack, hold, release } => {
            let thr = lin(threshold_db.unwrap_or(-50.0));
            let floor = lin(floor_db.unwrap_or(-80.0));
            let (atk, hold, rel) = (attack.unwrap_or(0.002), hold.unwrap_or(0.05), release.unwrap_or(0.1));
            if atk <= 0.0 || rel <= 0.0 || hold < 0.0 || floor > 1.0 {
                bail!("gate needs positive attack/release, hold >= 0 and floor_db <= 0");
            }
            let (ka, kr) = (smooth_coef(atk, a.rate), smooth_coef(rel, a.rate));
            let (k_det, hold_n) = (smooth_coef(0.001, a.rate), (hold * a.rate as f64) as usize);
            let (mut det, mut g, mut since) = (0f32, floor, usize::MAX / 2);
            for i in 0..n {
                let p = a.ch.iter().map(|c| c[i].abs()).fold(0f32, f32::max);
                det = if p > det { p } else { det + (p - det) * k_det };
                if det >= thr {
                    since = 0;
                } else {
                    since = since.saturating_add(1);
                }
                let target = if since <= hold_n { 1.0 } else { floor };
                g += (target - g) * if target > g { ka } else { kr };
                for c in out.ch.iter_mut() {
                    c[i] *= g;
                }
            }
        }
        EditOp::Resample { rate } => {
            if !(8000..=384_000).contains(rate) {
                bail!("rate must be between 8000 and 384000 Hz");
            }
            out.ch = a.ch.iter().map(|c| resample(c, a.rate, *rate)).collect();
            out.rate = *rate;
        }
        EditOp::NoiseReduce { noise_start, noise_end, reduction_db, strength } => {
            let (ns, ne) = match (noise_start, noise_end) {
                (Some(s), Some(e)) => {
                    let (s, e) = range(a, *s, *e)?;
                    (s, e)
                }
                (None, None) => {
                    let t = crate::denoise::quietest_region(a, 0.5);
                    (a.time_to_frame(t), a.time_to_frame(t + 0.5))
                }
                _ => bail!("give both noise_start and noise_end, or neither"),
            };
            let strength = strength.unwrap_or(1.0);
            if strength <= 0.0 {
                bail!("strength must be > 0");
            }
            out = crate::denoise::reduce(a, ns, ne, reduction_db.unwrap_or(12.0), strength)?;
        }
        EditOp::TimeStretch { factor, to_duration, start, end } => {
            let (s, e) = range(a, start.unwrap_or(0.0), end.unwrap_or(a.duration()))?;
            if e <= s {
                bail!("time_stretch needs a non-empty region");
            }
            let region = (e - s) as f64 / a.rate as f64;
            let f = match (factor, to_duration) {
                (Some(f), None) => *f,
                (None, Some(d)) if *d > 0.0 => d / region,
                _ => bail!("give exactly one of factor or to_duration (> 0)"),
            };
            let mid: Vec<Vec<f32>> = a.ch.iter().map(|c| c[s..e].to_vec()).collect();
            let stretched = crate::stretch::time_stretch(&mid, a.rate, f)?;
            for (ci, c) in out.ch.iter_mut().enumerate() {
                let mut v = a.ch[ci][..s].to_vec();
                v.extend_from_slice(&stretched[ci]);
                v.extend_from_slice(&a.ch[ci][e..]);
                *c = v;
            }
        }
        EditOp::PitchShift { semitones } => {
            out.ch = crate::stretch::pitch_shift(&a.ch, a.rate, *semitones)?;
        }
        EditOp::ToMono => {
            let m = a.mono();
            out.ch = vec![m];
        }
        EditOp::RemoveDc => {
            out.ch.iter_mut().for_each(|c| {
                let mean = c.iter().map(|x| *x as f64).sum::<f64>() / c.len().max(1) as f64;
                c.iter_mut().for_each(|x| *x -= mean as f32);
            });
        }
    }
    Ok(out)
}

pub fn describe(op: &EditOp) -> String {
    let d = format!("{op:?}");
    if d.chars().count() > 70 { format!("{}...", d.chars().take(70).collect::<String>()) } else { d }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> Audio {
        Audio { rate: 1000, ch: vec![vec![0.5; 6000]] } // 6 s
    }

    fn run(op: EditOp) -> Result<Audio> {
        apply(&clip(), &op, &|_| bail!("no sessions"))
    }

    #[test]
    fn out_of_range_times_error_with_duration() {
        let e = run(EditOp::Trim { start: 5.0, end: 99.0 }).unwrap_err().to_string();
        assert!(e.contains("6.000"), "{e}");
        assert!(run(EditOp::Cut { start: -1.0, end: 2.0 }).is_err());
        assert!(run(EditOp::Mute { start: 7.0, end: 8.0 }).is_err());
        assert!(run(EditOp::InsertSilence { at: 9.0, duration: 1.0 }).is_err());
        assert!(run(EditOp::Tone { at: 9.0, duration: 1.0, freq: 440.0, gain_db: None }).is_err());
        assert!(run(EditOp::Gain { db: 1.0, start: Some(0.0), end: Some(6.5) }).is_err());
    }

    #[test]
    fn valid_edges_still_work() {
        assert_eq!(run(EditOp::Trim { start: 0.0, end: 6.0 }).unwrap().frames(), 6000);
        assert_eq!(run(EditOp::Trim { start: 5.0, end: 6.0 }).unwrap().frames(), 1000);
        assert_eq!(run(EditOp::InsertSilence { at: 6.0, duration: 1.0 }).unwrap().frames(), 7000);
        assert_eq!(run(EditOp::Reverse { start: None, end: None }).unwrap().frames(), 6000);
    }
}

#[cfg(test)]
mod duck_tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn duck_lowers_music_under_voice_and_recovers() {
        let rate = 8000usize;
        let tone = |f: f32, amp: f32, from: usize, to: usize| -> Vec<f32> {
            (0..4 * rate).map(|i| if (from..to).contains(&i) { amp * (2.0 * std::f32::consts::PI * f * i as f32 / rate as f32).sin() } else { 0.0 }).collect()
        };
        let music = Audio { rate: rate as u32, ch: vec![tone(220.0, 0.8, 0, 4 * rate)] };
        let voice = Audio { rate: rate as u32, ch: vec![tone(1000.0, 0.5, rate, 2 * rate)] };
        let v = Arc::new(voice);
        let op = EditOp::Duck { other: "v".into(), depth_db: Some(12.0), threshold_db: None, attack: Some(0.02), release: Some(0.2), at: None };
        let out = apply(&music, &op, &|_| Ok(v.clone())).unwrap();
        let db = |a: &[f32], b: &[f32]| 20.0 * (rms(a) / rms(b)).log10();
        let before = db(&out.ch[0][..rate / 2], &music.ch[0][..rate / 2]);
        let under = db(&out.ch[0][rate + rate / 5..2 * rate - rate / 10], &music.ch[0][rate + rate / 5..2 * rate - rate / 10]);
        let after = db(&out.ch[0][3 * rate..], &music.ch[0][3 * rate..]);
        assert!(before.abs() < 0.1, "before {before}");
        assert!((under + 12.0).abs() < 1.0, "under {under}");
        assert!(after.abs() < 0.5, "after {after}");
        assert!(apply(&music, &EditOp::Duck { other: "v".into(), depth_db: Some(-1.0), threshold_db: None, attack: None, release: None, at: None }, &|_| Ok(v.clone())).is_err());
    }
}
