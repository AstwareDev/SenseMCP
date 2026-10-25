use crate::analysis;
use crate::audio::{Audio, resample_linear};
use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

/// One edit step. All times are in seconds on the *current* state of the audio.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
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
    /// Downmix to mono.
    ToMono,
    /// Remove DC offset.
    RemoveDc,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    Linear,
    /// Equal-power (sine) - sounds smoother for crossfades.
    EqualPower,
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
                let src = resample_linear(&b.ch[ci.min(b.channels() - 1)], b.rate, a.rate);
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
                let src = resample_linear(&b.ch[ci.min(b.channels() - 1)], b.rate, a.rate);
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
