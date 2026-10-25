//! Musical time specs for edit ops: any `start` / `end` / `at` may be a number of seconds or a string
//! resolved against the *current* audio state (so earlier ops in the same batch are taken into account).
//!
//! * `"beat:N"`        N-th beat (0-based, fractions interpolate: `"beat:8.5"`) of the detected beat grid
//! * `"onset:N"`       N-th onset (0-based); `"onset:bass:N"` / `"onset:high:N"` pick a band
//! * `"snap:T"`        T seconds moved to the nearest beat or onset; `"snap:beat:T"`, `"snap:onset:T"`,
//!                     `"snap:onset:bass:T"` restrict the candidates
//!
//! Beats/onsets are exactly those `analyze` reports with default settings, so indexes match its lists.
use crate::analysis::{self, Band};
use crate::audio::Audio;
use crate::edit::EditOp;
use anyhow::{Context, Result, bail};
use serde_json::Value;

const TIME_KEYS: [&str; 3] = ["start", "end", "at"];

#[derive(Default)]
struct Grid {
    beats: Option<Vec<f64>>,
    onsets: [Option<Vec<f64>>; 4],
}

fn band_idx(b: Band) -> usize {
    match b {
        Band::Full => 0,
        Band::Bass => 1,
        Band::Mid => 3,
        Band::High => 2,
    }
}

impl Grid {
    fn onsets(&mut self, a: &Audio, band: Band) -> &[f64] {
        self.onsets[band_idx(band)]
            .get_or_insert_with(|| analysis::onsets(a, band, 0.5, 0.05).0.iter().map(|o| o.time).collect())
    }

    fn beats(&mut self, a: &Audio) -> Result<&[f64]> {
        if self.beats.is_none() {
            let (_, flux, hop) = analysis::onsets(a, Band::Full, 0.5, 0.05);
            let t = analysis::tempo(&flux, hop, a.rate, a.duration(), 100_000)
                .context("no beat grid: not enough rhythmic material (need >= ~4 s with a steady pulse); use plain seconds")?;
            self.beats = Some(t.beats);
        }
        Ok(self.beats.as_deref().unwrap())
    }
}

fn parse_band(s: &str) -> Option<Band> {
    Band::parse(s)
}

fn resolve(a: &Audio, g: &mut Grid, spec: &str) -> Result<f64> {
    if let Ok(t) = spec.trim().parse::<f64>() {
        return Ok(t); // numeric string
    }
    let parts: Vec<&str> = spec.trim().split(':').collect();
    let (kind, rest) = (parts[0], &parts[1..]);
    let Some(num) = rest.last().and_then(|n| n.trim().parse::<f64>().ok()) else {
        bail!("time spec '{spec}': last part must be a number (e.g. \"beat:8\", \"onset:bass:3\", \"snap:12.3\")");
    };
    let mid = &rest[..rest.len() - 1];
    match kind {
        "beat" => {
            if !mid.is_empty() {
                bail!("time spec '{spec}': expected \"beat:N\"");
            }
            if num < 0.0 {
                bail!("time spec '{spec}': beat index must be >= 0");
            }
            let beats = g.beats(a)?;
            let (i, f) = (num.floor() as usize, num.fract());
            let Some(&t0) = beats.get(i) else {
                bail!("time spec '{spec}': only {} beats detected (indexes 0..{})", beats.len(), beats.len().saturating_sub(1));
            };
            if f == 0.0 {
                return Ok(t0);
            }
            let Some(&t1) = beats.get(i + 1) else {
                bail!("time spec '{spec}': no beat after #{i} to interpolate to");
            };
            Ok(t0 + (t1 - t0) * f)
        }
        "onset" => {
            let band = match mid {
                [] => Band::Full,
                [b] => parse_band(b).with_context(|| format!("time spec '{spec}': band must be full, bass, mid or high"))?,
                _ => bail!("time spec '{spec}': expected \"onset:N\" or \"onset:bass:N\""),
            };
            if num < 0.0 || num.fract() != 0.0 {
                bail!("time spec '{spec}': onset index must be a whole number >= 0");
            }
            let list = g.onsets(a, band);
            list.get(num as usize).copied().with_context(|| format!("time spec '{spec}': only {} onsets detected", list.len()))
        }
        "snap" => {
            let (mut use_beats, mut use_onsets, mut band) = (true, true, Band::Full);
            for m in mid {
                match *m {
                    "beat" => use_onsets = false,
                    "onset" => use_beats = false,
                    b => band = parse_band(b).with_context(|| format!("time spec '{spec}': unknown part '{b}'"))?,
                }
            }
            if !use_beats && !use_onsets {
                bail!("time spec '{spec}': pick either beat or onset, not both");
            }
            let mut cand: Vec<f64> = Vec::new();
            if use_beats {
                cand.extend_from_slice(g.beats(a)?);
            }
            if use_onsets {
                cand.extend_from_slice(g.onsets(a, band));
            }
            cand.into_iter()
                .min_by(|x, y| (x - num).abs().total_cmp(&(y - num).abs()))
                .with_context(|| format!("time spec '{spec}': nothing to snap to"))
        }
        _ => bail!("unknown time spec '{spec}' (use \"beat:N\", \"onset:N\", \"snap:T\" or plain seconds)"),
    }
}

/// Turn a JSON op into an `EditOp`, replacing string time specs with seconds measured on `a`.
pub fn parse_op(a: &Audio, v: &Value) -> Result<EditOp> {
    let mut v = v.clone();
    let mut grid = Grid::default();
    if let Some(obj) = v.as_object_mut() {
        for k in TIME_KEYS {
            if let Some(Value::String(s)) = obj.get(k) {
                let t = resolve(a, &mut grid, s).with_context(|| format!("'{k}'"))?;
                obj.insert(k.into(), Value::from(t));
            }
        }
    }
    serde_json::from_value(v).context("invalid edit op")
}
