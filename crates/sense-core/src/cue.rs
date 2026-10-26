//! Cue sheet: one compact, frame-indexed text score of a sound, cheap for an LLM to read and
//! enough to drive an animation written in any renderer.
use crate::analysis::{self, Band};
use crate::audio::Audio;
use crate::kinetics;

pub struct Marker {
    pub time: f64,
    pub label: &'static str,
}

pub struct CueSheet {
    pub text: String,
    pub markers: Vec<Marker>,
}

/// Non-drop timecode HH:MM:SS:FF at `fps` (rounded to an integer base).
pub fn timecode(t: f64, fps: f64) -> String {
    let base = fps.round().max(1.0) as u64;
    let total = (t * fps).round().max(0.0) as u64;
    let (f, s) = (total % base, total / base);
    format!("{:02}:{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60, f)
}

fn digits(v: &[f32]) -> String {
    // v is 0..1 relative to its own maximum; map -40..0 dB onto 0..9
    v.iter()
        .map(|&x| {
            let db = 20.0 * x.max(1e-4).log10();
            char::from(b'0' + (((db + 40.0) / 40.0).clamp(0.0, 1.0) * 9.0).round() as u8)
        })
        .collect()
}

fn frames_list(times: &[f64], fps: f64, max: usize) -> String {
    let mut s: Vec<String> = times.iter().take(max).map(|t| ((t * fps).round() as i64).to_string()).collect();
    if times.len() > max {
        s.push(format!("...+{} more", times.len() - max));
    }
    s.join(" ")
}

/// Pick section boundaries (seconds) where the mean energy changes most, at least `min_gap` apart.
fn boundaries(e: &[[f32; 4]], step: f64, min_gap: f64) -> Vec<f64> {
    let w = ((min_gap / step).round() as usize).max(2);
    if e.len() < 2 * w + 1 {
        return vec![];
    }
    let mean = |a: usize, b: usize, k: usize| e[a..b].iter().map(|v| v[k]).sum::<f32>() / (b - a) as f32;
    // change between the windows before and after i, averaged over level/low/mid/high
    let diff = |i: usize| (0..4).map(|k| (mean(i, i + w, k) - mean(i - w, i, k)).abs()).sum::<f32>() / 4.0;
    let mut nov: Vec<(f32, usize)> = (w..=e.len() - w).map(|i| (diff(i), i)).collect();
    nov.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut picked: Vec<usize> = Vec::new();
    for (n, i) in nov {
        if n < 0.07 || picked.len() >= 11 {
            break; // at most 12 sections
        }
        if picked.iter().all(|&p| p.abs_diff(i) >= w) {
            picked.push(i);
        }
    }
    picked.sort();
    picked.into_iter().map(|i| i as f64 * step).collect()
}

/// `t0` = where `a` starts in the original sound, so all times and frames refer to the original.
pub fn cue_sheet(a: &Audio, name: &str, fps: f64, step: f64, max_events: usize, t0: f64) -> CueSheet {
    let dur = a.duration();
    let env = analysis::envelope(a, 1.0 / step, 0.0);
    let col = |g: fn(&analysis::EnvelopeFrame) -> f32| -> Vec<f32> { env.iter().map(g).collect() };
    // 0..1 loudness curve (dB scaled) used to find sections
    let scale = |x: f32| ((20.0 * x.max(1e-4).log10() + 40.0) / 40.0).clamp(0.0, 1.0);
    let e: Vec<[f32; 4]> = env.iter().map(|f| [scale(f.level), scale(f.low), scale(f.mid), scale(f.high)]).collect();

    let (_, flux, hop) = analysis::onsets(a, Band::Full, 0.5, 0.05);
    let (bass, _, _) = analysis::onsets(a, Band::Bass, 0.5, 0.1);
    let (mid, _, _) = analysis::onsets(a, Band::Mid, 0.5, 0.05);
    let (high, _, _) = analysis::onsets(a, Band::High, 0.5, 0.05);
    let mid = analysis::snare_candidates(&mid, &bass);
    let tempo = analysis::tempo(&flux, hop, a.rate, dur, 100_000);
    let t = |v: &[analysis::Onset]| v.iter().map(|o| o.time + t0).collect::<Vec<f64>>();
    let (snare_t, bass_t, high_t) = (t(&mid), t(&bass), t(&high));

    let mut markers: Vec<Marker> = Vec::new();
    let mut out = String::new();
    out += &format!("cue_sheet {name} | {t0:.2}-{:.2}s ({dur:.2}s) @{fps}fps = frames {}-{}", t0 + dur, (t0 * fps).round() as u64, ((t0 + dur) * fps).ceil() as u64);
    match &tempo {
        Some(tp) => out += &format!(" | {:.1} BPM (confidence {:.2}{})\n", tp.bpm, tp.confidence, if tp.confidence < 0.4 { ", LOW: treat beats as a hint" } else { "" }),
        None => out += " | no steady tempo found\n",
    }
    out += "all times/frames refer to the original sound; lists ascending.\n";

    let mut cuts = vec![0.0];
    cuts.extend(boundaries(&e, step, (dur / 24.0).clamp(4.0, 12.0)));
    cuts.push(dur);
    out += "sections (start-end s, energy 0-9): ";
    let secs: Vec<String> = cuts
        .windows(2)
        .map(|w| {
            let (i0, i1) = (((w[0] / step) as usize).min(e.len()), ((w[1] / step).ceil() as usize).min(e.len()));
            let m = if i1 > i0 { e[i0..i1].iter().map(|v| v[0]).sum::<f32>() / (i1 - i0) as f32 } else { 0.0 };
            format!("{:.1}-{:.1} e{}", w[0] + t0, w[1] + t0, (m * 9.0).round() as u8)
        })
        .collect();
    out += &secs.join(" | ");
    out += "\n";
    for c in &cuts[1..cuts.len() - 1] {
        markers.push(Marker { time: *c + t0, label: "section" });
    }
    if let Some(tp) = &tempo {
        // the beat grid is perfectly regular, so describe it instead of listing every beat
        if let (Some(b0), Some(b1)) = (tp.beats.first(), tp.beats.get(1)) {
            out += &format!("beat grid: {} beats, first at frame {}, every {:.2} frames (beat n = first + n*period)\n", tp.beats.len(), ((b0 + t0) * fps).round() as i64, (b1 - b0) * fps);
            out += "beat_phase: export_data columns beat_index + beat_phase = 0..1 ramp from each beat to the next (follows tempo changes; negative index before the first beat)
";
        }
        markers.extend(tp.beats.iter().map(|&time| Marker { time: time + t0, label: "beat" }));
    }
    for (label, key, v) in [("kick (30-200 Hz hits)", "kick", &bass_t), ("snare (mid-band hits)", "snare", &snare_t), ("hat (4 kHz+ hits)", "hat", &high_t)] {
        out += &format!("{label}@f ({}): {}\n", v.len(), frames_list(v, fps, max_events));
        let key: &'static str = key;
        markers.extend(v.iter().map(|&time| Marker { time, label: key }));
    }
    out += &format!("curves every {step}s from {t0:.2}s ({} samples, digit 9 = within 4 dB of that curve's peak, 0 = 36+ dB below):\n", env.len());
    for (n, g) in [("level", col(|f| f.level)), ("low  ", col(|f| f.low)), ("mid  ", col(|f| f.mid)), ("high ", col(|f| f.high))] {
        out += &format!("{n}: {}\n", digits(&g));
    }
    // kinetics + stereo at the curve step
    let cfps = 1.0 / step;
    let acc: Vec<f32> = {
        let lv: Vec<f32> = env.iter().map(|f| f.level).collect();
        let a: Vec<f32> = kinetics::derivatives(&lv, cfps).1.iter().map(|x| x.abs()).collect();
        let m = a.iter().cloned().fold(1e-9f32, f32::max);
        a.iter().map(|x| x / m).collect()
    };
    let st = kinetics::stereo(a, cfps, env.len());
    let n = st.len().max(1) as f32;
    out += &format!("acc  : {}
", digits(&acc));
    out += &format!("wide : {}
", st.iter().map(|s| char::from(b'0' + (s.width.clamp(0.0, 1.0) * 9.0).round() as u8)).collect::<String>());
    out += &format!(
        "stereo: width {:.2} avg (0 mono, 1 hard-panned), corr {:.2} avg, min {:.2}{}; acc = |level acceleration| (dB digits), wide = side/mid 0-9 linear
",
        st.iter().map(|s| s.width).sum::<f32>() / n,
        st.iter().map(|s| s.corr).sum::<f32>() / n,
        st.iter().map(|s| s.corr).fold(1.0f32, f32::min),
        if a.ch.len() < 2 { " (mono)" } else { "" }
    );
    let tb = crate::timbre::timbre(a, cfps, env.len());
    let tn = tb.len().max(1) as f32;
    let dig = |x: f32| char::from(b'0' + (x.clamp(0.0, 1.0) * 9.0).round() as u8);
    out += &format!("cent : {}
", tb.iter().map(|t| dig(t.centroid_norm)).collect::<String>());
    out += &format!("crest: {}
", tb.iter().map(|t| dig(t.crest_db / 20.0)).collect::<String>());
    let (zc, ce, cr) = (tb.iter().map(|t| t.zcr).sum::<f32>() / tn, tb.iter().map(|t| t.centroid_hz).sum::<f32>() / tn, tb.iter().map(|t| t.crest_db).sum::<f32>() / tn);
    out += &format!("timbre: zcr avg {zc:.3}, centroid avg {:.2} kHz, crest avg {cr:.1} dB{}; cent = log centroid 20 Hz-Nyquist 0-9, crest = 0-20 dB
", ce / 1000.0, if cr < 3.0 { " (hard clipped/squashed)" } else { "" });
    markers.sort_by(|a, b| a.time.total_cmp(&b.time));
    CueSheet { text: out, markers }
}

pub fn markers_csv(m: &[Marker], fps: f64) -> String {
    let mut s = String::from("time_s,frame,timecode,label\n");
    for k in m {
        s += &format!("{:.3},{},{},{}\n", k.time, (k.time * fps).round() as i64, timecode(k.time, fps), k.label);
    }
    s
}
