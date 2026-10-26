use sense_core::analysis::{self, Band};
use sense_core::audio::Audio;
use sense_core::edit::{self, EditOp, FadeCurve};
use sense_core::render::{self, SpecOpts, WaveOpts};
use std::sync::Arc;

const RATE: u32 = 8000;

fn dc(secs: f64, v: f32) -> Audio {
    Audio { rate: RATE, ch: vec![vec![v; (secs * RATE as f64) as usize]] }
}

fn run(a: &Audio, op: EditOp) -> Audio {
    edit::apply(a, &op, &|_| anyhow::bail!("no sessions")).unwrap()
}

fn run_with(a: &Audio, op: EditOp, other: Audio) -> Audio {
    let other = Arc::new(other);
    edit::apply(a, &op, &move |_| Ok(other.clone())).unwrap()
}

#[test]
fn trim_cut_insert_lengths() {
    let a = dc(4.0, 0.5);
    assert_eq!(run(&a, EditOp::Trim { start: 1.0, end: 3.0 }).frames(), 2 * RATE as usize);
    assert_eq!(run(&a, EditOp::Cut { start: 1.0, end: 2.0 }).frames(), 3 * RATE as usize);
    assert_eq!(run(&a, EditOp::InsertSilence { at: 1.0, duration: 0.5 }).frames(), 4 * RATE as usize + 4000);
    let m = run(&a, EditOp::Mute { start: 1.0, end: 2.0 });
    assert_eq!(m.frames(), a.frames());
    assert_eq!(m.ch[0][RATE as usize + 10], 0.0);
    assert_eq!(m.ch[0][10], 0.5);
}

#[test]
fn gain_and_fades() {
    let a = dc(2.0, 0.5);
    let g = run(&a, EditOp::Gain { db: -6.0206, start: None, end: None });
    assert!((g.ch[0][100] - 0.25).abs() < 1e-3);
    let f = run(&a, EditOp::FadeIn { duration: 1.0, curve: None });
    assert!(f.ch[0][0].abs() < 1e-6);
    assert!((f.ch[0][RATE as usize / 2] - 0.25).abs() < 1e-3);
    assert!((f.ch[0][RATE as usize + 5] - 0.5).abs() < 1e-6);
    let f = run(&a, EditOp::FadeOut { duration: 1.0, curve: Some(FadeCurve::EqualPower) });
    assert!(f.ch[0][f.frames() - 1].abs() < 1e-3);
    assert_eq!(f.ch[0][10], 0.5);
}

#[test]
fn normalize_peak_hits_target() {
    let a = Audio { rate: RATE, ch: vec![vec![0.1, -0.2, 0.05, 0.0]] };
    let n = run(&a, EditOp::NormalizePeak { target_db: -3.0 });
    let peak = n.ch[0].iter().fold(0f32, |m, x| m.max(x.abs()));
    assert!((peak - 10f32.powf(-3.0 / 20.0)).abs() < 1e-4);
}

#[test]
fn append_and_mix_lengths_and_levels() {
    let a = dc(2.0, 0.25);
    let b = dc(1.0, 0.25);
    let ap = run_with(&a, EditOp::Append { other: "b".into(), crossfade: None }, b.clone());
    assert_eq!(ap.frames(), 3 * RATE as usize);
    let ap = run_with(&a, EditOp::Append { other: "b".into(), crossfade: Some(0.5) }, b.clone());
    assert_eq!(ap.frames(), 3 * RATE as usize - RATE as usize / 2);
    // mix extends past the end and sums levels
    let mx = run_with(&a, EditOp::Mix { other: "b".into(), at: 1.5, gain_db: None }, b);
    assert_eq!(mx.frames(), 2 * RATE as usize + RATE as usize / 2);
    assert!((mx.ch[0][10] - 0.25).abs() < 1e-6);
    assert!((mx.ch[0][RATE as usize * 7 / 4] - 0.5).abs() < 1e-5);
}

#[test]
fn reverse_to_mono_remove_dc() {
    let a = Audio { rate: RATE, ch: vec![vec![1.0, 2.0, 3.0], vec![3.0, 2.0, 1.0]] };
    let r = run(&a, EditOp::Reverse { start: None, end: None });
    assert_eq!(r.ch[0], vec![3.0, 2.0, 1.0]);
    let m = run(&a, EditOp::ToMono);
    assert_eq!(m.channels(), 1);
    assert_eq!(m.ch[0], vec![2.0, 2.0, 2.0]);
    let d = run(&dc(1.0, 0.3), EditOp::RemoveDc);
    assert!(d.ch[0].iter().all(|x| x.abs() < 1e-6));
}

/// 10 s of 1 kHz decaying clicks every 0.5 s, first at 0.25 s (120 BPM).
fn clicks() -> (Audio, Vec<f64>) {
    let rate = 44100u32;
    let mut x = vec![0.0f32; rate as usize * 10];
    let times: Vec<f64> = (0..20).map(|i| 0.25 + 0.5 * i as f64).collect();
    for t in &times {
        let s = (t * rate as f64) as usize;
        for i in 0..(rate as usize / 25) {
            let env = (-(i as f32) / (rate as f32 * 0.008)).exp();
            x[s + i] += 0.8 * env * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / rate as f32).sin();
        }
    }
    (Audio { rate, ch: vec![x] }, times)
}

#[test]
fn detects_onsets_and_tempo() {
    let (a, times) = clicks();
    let (ons, flux, hop) = analysis::onsets(&a, Band::Full, 0.5, 0.1);
    assert_eq!(ons.len(), times.len(), "onsets: {:?}", ons.iter().map(|o| o.time).collect::<Vec<_>>());
    for (o, t) in ons.iter().zip(&times) {
        assert!((o.time - t).abs() < 0.015, "onset {} vs {}", o.time, t);
    }
    let t = analysis::tempo(&flux, hop, a.rate, a.duration(), 64).expect("tempo");
    assert!((t.bpm - 120.0).abs() < 3.0, "bpm {}", t.bpm);
}

#[test]
fn finds_silence_and_loudness() {
    let rate = 8000u32;
    let mut x = vec![0.0f32; rate as usize * 3];
    for (i, s) in x.iter_mut().enumerate() {
        if !(rate as usize..2 * rate as usize).contains(&i) {
            *s = 0.5 * (i as f32 * 0.3).sin();
        }
    }
    let a = Audio { rate, ch: vec![x] };
    let r = analysis::silence_regions(&a, -60.0, 0.5);
    assert_eq!(r.len(), 1);
    assert!((r[0].start - 1.0).abs() < 0.02 && (r[0].end - 2.0).abs() < 0.02, "{r:?}");
    let l = analysis::loudness(&a, 0, a.frames());
    assert!((l.peak_db - (-6.02)).abs() < 0.1, "{}", l.peak_db);
    assert_eq!(l.clipped_samples, 0);
}

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    (u32::from_be_bytes(bytes[16..20].try_into().unwrap()), u32::from_be_bytes(bytes[20..24].try_into().unwrap()))
}

#[test]
fn render_smoke() {
    let (a, _) = clicks();
    let w = render::waveform(&a, &WaveOpts { start: 0.0, end: 10.0, width: 800, lane_height: 120, channel: None, markers: &[1.0, 2.0] });
    let (pw, ph) = png_size(&w.png().unwrap());
    assert_eq!(pw as usize, w.w);
    assert_eq!(ph as usize, w.h);
    assert_eq!(w.w, 800);
    let (s, info) = render::spectrogram(
        &a,
        &SpecOpts { start: 0.0, end: 10.0, width: 800, height: 300, fmin: 20.0, fmax: 20000.0, log: true, window: 2048, range_db: 80.0, channel: None, markers: &[] },
    );
    assert_eq!(png_size(&s.png().unwrap()).0 as usize, s.w);
    assert!(info.peak_db < 0.1 && info.peak_db > -30.0, "{}", info.peak_db);
}

#[test]
fn time_specs_resolve_against_beats_and_onsets() {
    use sense_core::timespec::parse_op;
    let (a, times) = clicks();
    let get = |v: serde_json::Value| match parse_op(&a, &v).unwrap() {
        EditOp::Cut { start, end } => (start, end),
        o => panic!("{o:?}"),
    };
    let (s, e) = get(serde_json::json!({"op":"cut","start":"onset:2","end":"snap:3.3"}));
    assert!((s - times[2]).abs() < 0.015, "{s}");
    assert!((e - 3.25).abs() < 0.03, "snap 3.3 -> {e}"); // nearest click is at 3.25
    let (b0, b4) = get(serde_json::json!({"op":"cut","start":"beat:0","end":"beat:4"}));
    assert!(((b4 - b0) - 2.0).abs() < 0.05, "4 beats at 120 BPM = 2 s, got {}", b4 - b0);
    let (h0, h1) = get(serde_json::json!({"op":"cut","start":"beat:2","end":"beat:2.5"}));
    assert!(((h1 - h0) - 0.25).abs() < 0.03);
    assert!(parse_op(&a, &serde_json::json!({"op":"cut","start":"onset:999","end":5})).is_err());
    assert!(parse_op(&a, &serde_json::json!({"op":"cut","start":"wibble:1","end":5})).is_err());
    // plain numbers still work
    assert_eq!(get(serde_json::json!({"op":"cut","start":1,"end":2})), (1.0, 2.0));
    // no rhythm -> clear error
    let silent = dc(5.0, 0.0);
    let err = parse_op(&silent, &serde_json::json!({"op":"cut","start":"beat:1","end":3})).unwrap_err();
    assert!(format!("{err:#}").contains("beat grid"), "{err:#}");
}

/// 1.3 s chirp intro, then a 1.5 s three-note pattern repeated 6 times.
fn looped() -> Audio {
    let rate = 22050u32;
    let r = rate as f64;
    let mut x = Vec::new();
    for i in 0..(1.3 * r) as usize {
        let t = i as f64 / r;
        x.push((0.4 * (2.0 * std::f64::consts::PI * (100.0 * t + 700.0 * t * t)).sin()) as f32);
    }
    for _ in 0..6 {
        for f in [440.0, 660.0, 550.0] {
            for i in 0..(0.5 * r) as usize {
                let t = i as f64 / r;
                let env = (-t * 6.0).exp();
                x.push((0.6 * env * (2.0 * std::f64::consts::PI * f * t).sin()) as f32);
            }
        }
    }
    Audio { rate, ch: vec![x] }
}

#[test]
fn finds_loop_length_of_repeating_pattern() {
    let a = looped();
    let found = sense_core::loops::find_loops(&a, 1.4, 4.6, 3, None);
    assert!(!found.is_empty());
    let l = &found[0];
    let k = l.length / 1.5;
    assert!((k - k.round()).abs() < 0.02, "length {} is not a multiple of 1.5 s", l.length);
    assert!(l.score > 0.7, "score {}", l.score);
    assert!(l.start >= 0.0 && l.end <= a.duration());
}

#[test]
fn loop_crossfade_shortens_and_wraps_smoothly() {
    let a = looped();
    let src = &a.ch[0];
    let out = run(&a, EditOp::LoopCrossfade { crossfade: 0.1 });
    let xf = (0.1 * a.rate as f64).round() as usize;
    assert_eq!(out.frames(), a.frames() - xf);
    // first output sample continues the original tail (cos fade = 1), last sample is the original one before it
    assert!((out.ch[0][0] - src[a.frames() - xf]).abs() < 1e-6);
    assert_eq!(out.ch[0][out.frames() - 1], src[out.frames() - 1]);
    assert!(edit::apply(&a, &EditOp::LoopCrossfade { crossfade: 0.0 }, &|_| anyhow::bail!("x")).is_err());
}

#[test]
fn cue_sheet_is_compact_and_correct() {
    use sense_core::cue;
    let (a, _) = clicks();
    let sheet = cue::cue_sheet(&a, "clicks", 30.0, 0.25, 400, 0.0);
    let t = &sheet.text;
    assert!(t.contains("120.") || t.contains("119."), "{t}");
    assert!(t.contains("sections") && t.contains("beat grid") && t.contains("snare (mid-band hits)@f"), "{t}");
    // first click at 0.25 s = frame 7.5 -> 8 (or 7), listed in the hit list
    let hits = t.lines().find(|l| l.starts_with("kick")).unwrap();
    assert!(hits.contains(" 8 ") || hits.contains(": 8 ") || hits.contains(" 7 ") || hits.contains(": 7 "), "{hits}");
    let level = t.lines().find(|l| l.starts_with("level:")).unwrap();
    assert_eq!(level.trim_start_matches("level: ").len(), 40); // 10 s / 0.25 s
    assert!(t.len() < 3000, "cue sheet too big: {} bytes", t.len());
    let csv = cue::markers_csv(&sheet.markers, 30.0);
    assert!(csv.starts_with("time_s,frame,timecode,label\n") && csv.contains("00:00:00:"));
    assert_eq!(cue::timecode(61.5, 30.0), "00:01:01:15");
}

#[test]
fn tempo_alternatives_range_and_changes() {
    let (a, _) = clicks();
    let (_, flux, hop) = analysis::onsets(&a, Band::Full, 0.5, 0.05);
    let t = analysis::tempo(&flux, hop, a.rate, a.duration(), 8).unwrap();
    assert!((t.bpm - 120.0).abs() < 3.0);
    assert!(t.alternatives.iter().any(|x| (x.bpm - 60.0).abs() < 2.0) && t.alternatives.iter().any(|x| (x.bpm - 240.0).abs() < 4.0));
    let slow = analysis::tempo_in(&flux, hop, a.rate, a.duration(), 8, (40.0, 90.0)).unwrap();
    assert!((slow.bpm - 60.0).abs() < 2.5, "forced half time gave {}", slow.bpm);

    // 24 s at 120 BPM then 24 s at 90 BPM
    let rate = 22050u32;
    let mut x = vec![0.0f32; rate as usize * 48];
    let mut place = |t: f64| {
        let s = (t * rate as f64) as usize;
        for i in 0..(rate as usize / 40) {
            x[s + i] += 0.8 * (-(i as f32) / (rate as f32 * 0.006)).exp() * (2.0 * std::f32::consts::PI * 800.0 * i as f32 / rate as f32).sin();
        }
    };
    let mut tt = 0.25;
    while tt < 24.0 {
        place(tt);
        tt += 0.5;
    }
    while tt < 47.5 {
        place(tt);
        tt += 60.0 / 90.0;
    }
    let b = Audio { rate, ch: vec![x] };
    let (_, flux, hop) = analysis::onsets(&b, Band::Full, 0.5, 0.05);
    let segs = analysis::tempo_map(&flux, hop, b.rate, b.duration(), 16.0, (60.0, 200.0));
    assert!(segs.len() >= 2, "{segs:?}");
    assert!((segs[0].bpm - 120.0).abs() < 4.0 && (segs.last().unwrap().bpm - 90.0).abs() < 4.0, "{segs:?}");
    let change = segs[1].start;
    assert!((change - 24.0).abs() < 8.0, "change at {change}");
}

/// Band-pure drum pattern, 8 s: kick (60 Hz) at 0.25+1.0k, snare (600 Hz) at 0.75+1.0k, hat (8 kHz) at 0.5+1.0k.
fn drums() -> (Audio, Vec<f64>, Vec<f64>, Vec<f64>) {
    let rate = 44100u32;
    let mut x = vec![0.0f32; rate as usize * 8];
    let mut burst = |t: f64, f: f32, amp: f32, decay: f32, len: f64| {
        let s = (t * rate as f64) as usize;
        for i in 0..(len * rate as f64) as usize {
            let tt = i as f32 / rate as f32;
            let att = (tt / 0.003).min(1.0);
            x[s + i] += amp * att * (-tt / decay).exp() * (2.0 * std::f32::consts::PI * f * tt).sin();
        }
    };
    let (mut k, mut sn, mut h) = (vec![], vec![], vec![]);
    for i in 0..7 {
        let b = i as f64;
        burst(0.25 + b, 60.0, 0.9, 0.08, 0.4);
        burst(0.75 + b, 600.0, 0.6, 0.05, 0.2);
        burst(0.5 + b, 8000.0, 0.3, 0.02, 0.1);
        k.push(0.25 + b);
        sn.push(0.75 + b);
        h.push(0.5 + b);
    }
    (Audio { rate, ch: vec![x] }, k, sn, h)
}

#[test]
fn band_tracks_separate_kick_snare_hat() {
    let (a, k, sn, h) = drums();
    let near = |found: &[analysis::Onset], want: &[f64]| want.iter().filter(|w| found.iter().any(|o| (o.time - **w).abs() < 0.03)).count();
    let (kick, _, _) = analysis::onsets(&a, Band::Bass, 0.5, 0.1);
    let (mid, _, _) = analysis::onsets(&a, Band::Mid, 0.5, 0.05);
    let (hat, _, _) = analysis::onsets(&a, Band::High, 0.5, 0.05);
    let snare = analysis::snare_candidates(&mid, &kick);
    assert!(near(&kick, &k) >= 6 && near(&kick, &sn) == 0, "kick {:?}", kick.iter().map(|o| o.time).collect::<Vec<_>>());
    assert!(near(&snare, &sn) >= 6 && near(&snare, &k) <= 1, "snare {:?}", snare.iter().map(|o| o.time).collect::<Vec<_>>());
    assert!(near(&hat, &h) >= 6 && near(&hat, &k) == 0, "hat {:?}", hat.iter().map(|o| o.time).collect::<Vec<_>>());
}

fn sines(freqs: &[f64], secs: f64) -> Audio {
    let rate = 44100u32;
    let n = (secs * rate as f64) as usize;
    let x = (0..n).map(|i| freqs.iter().map(|f| (2.0 * std::f64::consts::PI * f * i as f64 / rate as f64).sin() as f32 * 0.3).sum()).collect();
    Audio { rate, ch: vec![x] }
}

/// Gain in dB of the filtered output vs the input for a pure tone (measured on the settled second half).
fn tone_gain(kind: edit::FilterKind, freq: f64, tone: f64, gain_db: Option<f32>, stages: Option<u32>) -> f32 {
    let a = sines(&[tone], 1.0);
    let o = run(&a, EditOp::Filter { kind, freq, q: None, gain_db, stages, start: None, end: None });
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    let h = a.frames() / 2;
    20.0 * (rms(&o.ch[0][h..]) / rms(&a.ch[0][h..])).log10()
}

#[test]
fn biquad_filters_match_theory() {
    use edit::FilterKind::*;
    // 2nd-order Butterworth: -3 dB at cutoff, -12 dB/oct beyond, ~0 dB far inside the passband
    assert!((tone_gain(Lowpass, 1000.0, 1000.0, None, None) + 3.0).abs() < 0.3);
    let lp = tone_gain(Lowpass, 1000.0, 4000.0, None, None);
    assert!((lp + 24.0).abs() < 2.0, "lp 2 oct up {lp}");
    assert!(tone_gain(Lowpass, 1000.0, 100.0, None, None).abs() < 0.2);
    assert!(tone_gain(Lowpass, 1000.0, 4000.0, None, Some(2)) < lp - 20.0);
    assert!((tone_gain(Highpass, 1000.0, 250.0, None, None) + 24.0).abs() < 2.0);
    assert!(tone_gain(Highpass, 1000.0, 8000.0, None, None).abs() < 0.2);
    assert!(tone_gain(Notch, 1000.0, 1000.0, None, None) < -30.0);
    assert!(tone_gain(Bandpass, 1000.0, 1000.0, None, None).abs() < 0.3);
    assert!((tone_gain(Peak, 1000.0, 1000.0, Some(6.0), None) - 6.0).abs() < 0.3);
    assert!((tone_gain(LowShelf, 500.0, 50.0, Some(-9.0), None) + 9.0).abs() < 0.5);
    assert!((tone_gain(HighShelf, 4000.0, 15000.0, Some(5.0), None) - 5.0).abs() < 0.8);
    assert!(tone_gain(LowShelf, 500.0, 10000.0, Some(-9.0), None).abs() < 0.3);
}

#[test]
fn filter_validation_and_region() {
    use edit::FilterKind::*;
    let a = sines(&[100.0, 5000.0], 2.0);
    let bad = |op: EditOp| edit::apply(&a, &op, &|_| anyhow::bail!("x")).is_err();
    assert!(bad(EditOp::Filter { kind: Lowpass, freq: 30000.0, q: None, gain_db: None, stages: None, start: None, end: None }));
    assert!(bad(EditOp::Filter { kind: Peak, freq: 1000.0, q: None, gain_db: None, stages: None, start: None, end: None }));
    assert!(bad(EditOp::Filter { kind: Lowpass, freq: 1000.0, q: None, gain_db: None, stages: Some(9), start: None, end: None }));
    // region only: untouched before start
    let o = run(&a, EditOp::Filter { kind: Lowpass, freq: 500.0, q: None, gain_db: None, stages: Some(2), start: Some(1.0), end: None });
    assert_eq!(o.ch[0][..44000], a.ch[0][..44000]);
    assert_ne!(o.ch[0][60000], a.ch[0][60000]);
}

fn tone(freq: f64, amp: f32, secs: f64) -> Vec<f32> {
    let rate = 44100.0;
    (0..(secs * rate) as usize).map(|i| amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate).sin() as f32).collect()
}

fn rms_db(x: &[f32]) -> f32 {
    20.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt().log10()
}

#[test]
fn limiter_holds_ceiling_and_recovers() {
    // 3 s: 0.2 amp tone with a 0.2 s burst of amplitude 2.0 starting at 1 s
    let mut x = tone(200.0, 0.2, 3.0);
    for v in &mut x[44100..44100 + 8820] {
        *v *= 10.0;
    }
    let a = Audio { rate: 44100, ch: vec![x.clone(), x.clone()] };
    let o = run(&a, EditOp::Limiter { ceiling_db: Some(-1.0), lookahead: None, release: None });
    let ceil = 10f32.powf(-1.0 / 20.0);
    let peak = o.ch.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
    assert!(peak <= ceil + 1e-5, "peak {peak} > ceiling {ceil}");
    assert!(peak > ceil * 0.95, "limiter should reach, not undershoot, the ceiling: {peak}");
    // well before the burst and well after the release: untouched
    assert!((o.ch[0][20000] - x[20000]).abs() < 1e-4);
    assert!((o.ch[0][44100 + 8820 + 44100] - x[44100 + 8820 + 44100]).abs() < 2e-3);
}

#[test]
fn compressor_reduces_by_ratio_and_leaves_quiet_alone() {
    let loud = Audio { rate: 44100, ch: vec![tone(300.0, 0.5, 2.0)] }; // peak -6 dBFS
    let op = |thr: f32| EditOp::Compressor { threshold_db: Some(thr), ratio: Some(4.0), attack: Some(0.005), release: Some(0.05), knee_db: Some(0.0), makeup_db: None };
    let o = run(&loud, op(-18.0));
    let h = loud.frames() / 2;
    let d = rms_db(&o.ch[0][h..]) - rms_db(&loud.ch[0][h..]);
    assert!((d + 9.0).abs() < 1.0, "expected about -9 dB (12 dB over a 4:1 ratio), got {d}");
    let o2 = run(&loud, op(0.0)); // threshold above the signal: untouched
    assert!((o2.ch[0][h] - loud.ch[0][h]).abs() < 1e-6);
    let m = run(&loud, EditOp::Compressor { threshold_db: Some(-18.0), ratio: Some(4.0), attack: Some(0.005), release: Some(0.05), knee_db: Some(0.0), makeup_db: Some(9.0) });
    assert!((rms_db(&m.ch[0][h..]) - rms_db(&loud.ch[0][h..])).abs() < 1.0);
    assert!(edit::apply(&loud, &EditOp::Compressor { threshold_db: None, ratio: Some(0.5), attack: None, release: None, knee_db: None, makeup_db: None }, &|_| anyhow::bail!("x")).is_err());
}

#[test]
fn gate_mutes_quiet_passages() {
    let mut x = tone(300.0, 0.5, 1.0);
    x.extend(tone(300.0, 0.001, 1.0)); // -60 dBFS
    let a = Audio { rate: 44100, ch: vec![x.clone()] };
    let o = run(&a, EditOp::Gate { threshold_db: Some(-50.0), floor_db: None, attack: None, hold: None, release: None });
    assert!((o.ch[0][20000] - x[20000]).abs() < 1e-3, "loud part must pass");
    let (qa, qb) = (44100 + 22050, 88200);
    assert!(rms_db(&o.ch[0][qa..qb]) < rms_db(&x[qa..qb]) - 30.0, "quiet part must be gated");
}

#[test]
fn rubato_resampler_is_accurate_and_band_limited() {
    use sense_core::audio::{resample, resample_linear};
    let sine = |f: f64, rate: u32, n: usize| -> Vec<f32> { (0..n).map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / rate as f64).sin() as f32 * 0.5).collect() };
    // 44.1 -> 48 kHz keeps length and waveform of a 1 kHz sine
    let x = sine(1000.0, 44100, 44100);
    let y = resample(&x, 44100, 48000);
    assert_eq!(y.len(), 48000);
    let ideal = sine(1000.0, 48000, 48000);
    let err = |a: &[f32], b: &[f32]| (2000..46000).map(|i| (a[i] - b[i]).abs()).fold(0f32, f32::max);
    let (e_new, e_lin) = (err(&y, &ideal), err(&resample_linear(&x, 44100, 48000), &ideal));
    assert!(e_new < 2e-3, "rubato max error {e_new}");
    assert!(e_new * 5.0 < e_lin, "rubato {e_new} should beat linear {e_lin}");
    // down to 22.05 kHz: a 15 kHz tone is above the new Nyquist and must vanish, not alias to 7 kHz
    let hi = sine(15000.0, 44100, 44100);
    let d = resample(&hi, 44100, 22050);
    assert_eq!(d.len(), 22050);
    let rms = |v: &[f32]| (v[2000..20000].iter().map(|s| s * s).sum::<f32>() / 18000.0).sqrt();
    assert!(rms(&d) < 0.5 * 0.707 * 0.02, "aliased energy {}", rms(&d));
    assert!(rms(&resample_linear(&hi, 44100, 22050)) > 0.1, "sanity: linear does alias");
}

#[test]
fn resample_op_changes_rate_not_duration() {
    let a = Audio { rate: 44100, ch: vec![vec![0.1; 44100], vec![0.2; 44100]] };
    let o = run(&a, EditOp::Resample { rate: 48000 });
    assert_eq!(o.rate, 48000);
    assert_eq!(o.channels(), 2);
    assert_eq!(o.frames(), 48000);
    assert!((o.duration() - 1.0).abs() < 1e-6);
    assert!(edit::apply(&a, &EditOp::Resample { rate: 100 }, &|_| anyhow::bail!("x")).is_err());
}

#[test]
fn noise_reduce_cuts_hiss_keeps_tone() {
    let rate = 44100u32;
    let n = rate as usize * 3;
    let mut seed = 12345u32;
    let mut noise = Vec::with_capacity(n);
    for _ in 0..n {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        noise.push(((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.1);
    }
    let tone: Vec<f32> = (0..n).map(|i| if i > rate as usize { 0.3 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin() } else { 0.0 }).collect();
    let noisy: Vec<f32> = tone.iter().zip(&noise).map(|(t, z)| t + z).collect();
    let a = Audio { rate, ch: vec![noisy] };
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    let (lo, hi) = (rate as usize * 3 / 2, rate as usize * 5 / 2);
    // noise-only part: should drop by close to the 12 dB maximum
    let o = run(&a, EditOp::NoiseReduce { noise_start: Some(0.0), noise_end: Some(0.9), reduction_db: Some(12.0), strength: None });
    assert_eq!(o.frames(), a.frames());
    let quiet_before = rms(&a.ch[0][4000..30000]);
    let quiet_after = rms(&o.ch[0][4000..30000]);
    assert!(20.0 * (quiet_before / quiet_after).log10() > 9.0, "noise-only part reduced by {:.1} dB", 20.0 * (quiet_before / quiet_after).log10());
    // residual vs the clean tone while it plays: hiss reduced, tone level kept
    let resid = |x: &[f32]| rms(&x[lo..hi].iter().zip(&tone[lo..hi]).map(|(v, t)| v - t).collect::<Vec<f32>>());
    assert!(resid(&o.ch[0]) < resid(&a.ch[0]) * 0.6, "residual {} vs {}", resid(&o.ch[0]), resid(&a.ch[0]));
    let tone_gain = 20.0 * (rms(&o.ch[0][lo..hi]) / rms(&a.ch[0][lo..hi])).log10();
    assert!(tone_gain.abs() < 1.5, "tone level changed by {tone_gain} dB");
    // auto profile and validation
    let auto = run(&a, EditOp::NoiseReduce { noise_start: None, noise_end: None, reduction_db: None, strength: None });
    assert!(rms(&auto.ch[0][4000..30000]) < quiet_before * 0.5);
    assert!(edit::apply(&a, &EditOp::NoiseReduce { noise_start: Some(0.0), noise_end: None, reduction_db: None, strength: None }, &|_| anyhow::bail!("x")).is_err());
    assert!(edit::apply(&a, &EditOp::NoiseReduce { noise_start: Some(0.0), noise_end: Some(0.01), reduction_db: None, strength: None }, &|_| anyhow::bail!("x")).is_err());
}

#[test]
fn ffmpeg_export_plumbing() {
    use sense_core::encode::{self, Codec};
    assert_eq!(Codec::from_path("x/Song.MP3"), Some(Codec::Mp3));
    assert_eq!(Codec::from_path("a.opus"), Some(Codec::Opus));
    assert_eq!(Codec::from_path("a.wav"), None);
    let args = encode::ffmpeg_args("in.wav".as_ref(), "out.mp3".as_ref(), Codec::Mp3, 192);
    assert!(args.windows(2).any(|w| w == ["-c:a", "libmp3lame"]) && args.contains(&"192k".to_string()) && args.last().unwrap() == "out.mp3");
    let a = dc(1.0, 0.1);
    let dir = std::env::temp_dir().join(format!("sensemcp-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // missing ffmpeg -> clear error, nothing left behind
    let err = encode::export_with("definitely-not-ffmpeg-xyz", &a, &dir.join("o.mp3"), Codec::Mp3, 128).unwrap_err().to_string();
    assert!(err.contains("ffmpeg not found"), "{err}");
    assert!(!dir.join("o.mp3").exists());
    assert!(encode::export_with("x", &a, &dir.join("o.mp3"), Codec::Mp3, 1).is_err());
    // stub "ffmpeg" (batch file) that writes a fake output to its last argument
    #[cfg(windows)]
    {
        let stub = dir.join("fake_ffmpeg.bat");
        std::fs::write(&stub, "@echo off\r\n:loop\r\nif \"%~2\"==\"\" goto done\r\nshift\r\ngoto loop\r\n:done\r\necho FAKEMP3> %1\r\n").unwrap();
        let out = dir.join("o.mp3");
        encode::export_with(stub.to_str().unwrap(), &a, &out, Codec::Mp3, 128).unwrap();
        assert!(std::fs::read_to_string(&out).unwrap().contains("FAKEMP3"));
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(!left.iter().any(|n| n.contains("sensemcp-out")), "temp output left behind: {left:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ffmpeg_import_fallback() {
    let dir = std::env::temp_dir().join(format!("sensemcp-dec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let weird = dir.join("clip.xyz");
    std::fs::write(&weird, b"this is not any audio format at all").unwrap();
    // without ffmpeg: error mentions both failures
    let err = format!("{:#}", Audio::load_with(&weird, "definitely-not-ffmpeg-xyz").unwrap_err());
    assert!(err.contains("ffmpeg not found") && err.contains("native decoder failed"), "{err}");
    // missing file: plain error, no ffmpeg attempt
    let err = format!("{:#}", Audio::load_with(&dir.join("nope.mp3"), "definitely-not-ffmpeg-xyz").unwrap_err());
    assert!(!err.contains("ffmpeg"), "{err}");
    #[cfg(windows)]
    {
        // stub ffmpeg that "converts" by copying a prepared wav to its last argument
        let fixture = dir.join("fixture.wav");
        let src = Audio { rate: 22050, ch: vec![(0..2205).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()] };
        src.save_wav(&fixture, 32).unwrap();
        let stub = dir.join("fake_ffmpeg.bat");
        std::fs::write(&stub, format!("@echo off\r\n:loop\r\nif \"%~2\"==\"\" goto done\r\nshift\r\ngoto loop\r\n:done\r\ncopy /Y \"{}\" %1 >nul\r\n", fixture.display())).unwrap();
        let a = Audio::load_with(&weird, stub.to_str().unwrap()).unwrap();
        assert_eq!(a.rate, 22050);
        assert_eq!(a.frames(), 2205);
        assert!((a.ch[0][100] - src.ch[0][100]).abs() < 1e-6);
        let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("sensemcp-dec-") && e.file_name().to_string_lossy().ends_with(".wav") && e.file_name().to_string_lossy().contains(&format!("-{}-", std::process::id()))).count();
        assert_eq!(left, 0, "temp wav left behind");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Dominant frequency from zero crossings over the middle of the clip.
fn zc_freq(x: &[f32], rate: u32) -> f64 {
    let seg = &x[x.len() / 4..x.len() * 3 / 4];
    let crossings = seg.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
    crossings as f64 / (seg.len() as f64 / rate as f64)
}

#[test]
fn time_stretch_keeps_pitch_and_scales_length() {
    let rate = 44100u32;
    let tone: Vec<f32> = (0..rate as usize * 2).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin()).collect();
    let a = Audio { rate, ch: vec![tone.clone(), tone] };
    for f in [0.7, 1.0 + 1e-3, 1.5, 2.0] {
        let o = run(&a, EditOp::TimeStretch { factor: Some(f), to_duration: None, start: None, end: None });
        assert_eq!(o.frames(), (a.frames() as f64 * f).round() as usize, "factor {f}");
        let fr = zc_freq(&o.ch[0], rate);
        assert!((fr - 440.0).abs() < 440.0 * 0.01, "factor {f}: pitch {fr}");
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let m = o.frames() / 4..o.frames() * 3 / 4;
        assert!((rms(&o.ch[0][m.clone()]) / rms(&a.ch[0][..44100]) - 1.0).abs() < 0.12, "factor {f}: level");
        assert_eq!(o.ch[0], o.ch[1], "stereo channels must stay identical for identical input");
    }
    let d = run(&a, EditOp::TimeStretch { factor: None, to_duration: Some(3.0), start: None, end: None });
    assert!((d.duration() - 3.0).abs() < 1e-3);
    // region stretch: 1 s of a 2 s clip stretched to 2 s -> 3 s total
    let r = run(&a, EditOp::TimeStretch { factor: Some(2.0), to_duration: None, start: Some(0.5), end: Some(1.5) });
    assert!((r.duration() - 3.0).abs() < 1e-3);
    assert!(edit::apply(&a, &EditOp::TimeStretch { factor: Some(3.0), to_duration: None, start: None, end: None }, &|_| anyhow::bail!("x")).is_err());
    assert!(edit::apply(&a, &EditOp::TimeStretch { factor: None, to_duration: None, start: None, end: None }, &|_| anyhow::bail!("x")).is_err());
}

#[test]
fn pitch_shift_moves_pitch_keeps_duration() {
    let rate = 44100u32;
    let tone: Vec<f32> = (0..rate as usize * 2).map(|i| 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin()).collect();
    let a = Audio { rate, ch: vec![tone] };
    for st in [12.0f64, 7.0, -5.0, -12.0] {
        let o = run(&a, EditOp::PitchShift { semitones: st });
        assert_eq!(o.frames(), a.frames(), "semitones {st}");
        let want = 440.0 * 2f64.powf(st / 12.0);
        let got = zc_freq(&o.ch[0], rate);
        assert!((got - want).abs() < want * 0.015, "{st} st: wanted {want:.1} Hz, got {got:.1}");
    }
    assert!(edit::apply(&a, &EditOp::PitchShift { semitones: 20.0 }, &|_| anyhow::bail!("x")).is_err());
}

#[test]
fn time_stretch_keeps_drum_hits_on_the_new_grid() {
    let (a, times) = clicks(); // 120 BPM clicks, 10 s
    let o = run(&a, EditOp::TimeStretch { factor: Some(1.25), to_duration: None, start: None, end: None });
    let (ons, _, _) = analysis::onsets(&o, Band::Full, 0.5, 0.05);
    let want: Vec<f64> = times.iter().map(|t| t * 1.25).collect();
    let hit = want.iter().filter(|w| ons.iter().any(|x| (x.time - **w).abs() < 0.03)).count();
    assert!(hit >= want.len() - 2, "only {hit}/{} hits landed within 30 ms of the stretched grid", want.len());
    assert!(ons.len() <= want.len() + 2, "{} onsets for {} hits (smearing/doubling?)", ons.len(), want.len());
}

#[test]
fn flac_round_trip_is_lossless() {
    use sense_core::encode::export_flac;
    let rate = 44100u32;
    let n = rate as usize;
    let l: Vec<f32> = (0..n).map(|i| 0.6 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin()).collect();
    let r: Vec<f32> = (0..n).map(|i| 0.3 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / rate as f32).sin() + if i == 5000 { 1.7 } else { 0.0 }).collect(); // one over-range sample
    let a = Audio { rate, ch: vec![l, r] };
    let dir = std::env::temp_dir().join(format!("sensemcp-flac-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for bits in [16u16, 24] {
        let p = dir.join(format!("t{bits}.flac"));
        export_flac(&a, &p, bits).unwrap();
        let len = std::fs::metadata(&p).unwrap().len();
        assert!(len > 1000 && len < (n * 2 * (bits as usize / 8)) as u64, "{bits}-bit flac {len} bytes");
        let back = Audio::load_native(&p).unwrap();
        assert_eq!((back.rate, back.channels(), back.frames()), (rate, 2, n));
        let scale = ((1i64 << (bits - 1)) - 1) as f32;
        for c in 0..2 {
            for i in (0..n).step_by(7) {
                let want = (a.ch[c][i].clamp(-1.0, 1.0) * scale).round() / scale;
                assert!((back.ch[c][i] - want).abs() < 1.5 / scale, "{bits}-bit ch{c} sample {i}: {} vs {want}", back.ch[c][i]);
            }
        }
    }
    assert!(export_flac(&a, &dir.join("bad.flac"), 32).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn flac_loud_24bit_never_bigger_than_raw_and_lossless() {
    use sense_core::encode::export_flac;
    let n = 44100usize * 2;
    let mut seed = 99u32;
    // violent full-scale material: random sign flips between +/-0.95
    let x: Vec<f32> = (0..n).map(|_| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); if seed >> 31 == 1 { 0.95 } else { -0.95 } }).collect();
    let a = Audio { rate: 44100, ch: vec![x.clone(), x.iter().rev().cloned().collect()] };
    let p = std::env::temp_dir().join(format!("sensemcp-flac-loud-{}.flac", std::process::id()));
    export_flac(&a, &p, 24).unwrap();
    let len = std::fs::metadata(&p).unwrap().len() as usize;
    assert!(len <= n * 2 * 3 + 2000, "flac {len} bytes vs raw {}", n * 2 * 3);
    let back = Audio::load_native(&p).unwrap();
    let scale = ((1i64 << 23) - 1) as f32;
    for i in (0..n).step_by(11) {
        assert!((back.ch[0][i] - a.ch[0][i]).abs() < 1.5 / scale && (back.ch[1][i] - a.ch[1][i]).abs() < 1.5 / scale);
    }
    let _ = std::fs::remove_file(&p);
}

/// 120 BPM click train: the beat grid + phase ramp must be ~0 at every click and every AV series finite and in range.
#[test]
fn av_metrics_on_click_train() {
    use sense_core::{beat, kinetics, timbre};
    let rate = 22050u32;
    let mut x = vec![0f32; rate as usize * 12];
    let clicks: Vec<f64> = (0..23).map(|k| 0.25 + 0.5 * k as f64).collect();
    for &t in &clicks {
        let s = (t * rate as f64) as usize;
        for i in 0..(0.01 * rate as f64) as usize {
            x[s + i] = 0.8 * (2.0 * std::f32::consts::PI * 1500.0 * i as f32 / rate as f32).sin();
        }
    }
    let a = Audio { rate, ch: vec![x.clone(), x] };
    let (_, flux, hop) = analysis::onsets(&a, Band::Full, 0.5, 0.05);
    let grid = beat::beat_grid(&flux, hop, rate, a.duration(), (100.0, 140.0)).expect("tempo");
    let fps = 24.0;
    let n = (a.duration() * fps).ceil() as usize;
    let bp = beat::beat_phase(&grid, fps, n).unwrap();
    for &t in &clicks[2..21] {
        let p = bp[(t * fps).round() as usize].beat_phase;
        assert!(p.min(1.0 - p) < 0.13, "phase {p} at click {t}");
    }
    assert!(bp.iter().all(|b| (0.0..1.0).contains(&b.beat_phase)));
    let env = analysis::envelope(&a, fps, 80.0);
    for k in kinetics::kinetics(&env, fps) {
        assert!(k.level_vel.is_finite() && k.level_acc.is_finite() && k.high_acc.is_finite());
    }
    for s in kinetics::stereo(&a, fps, n) {
        assert!((-1.0..=1.0).contains(&s.corr) && s.width == 0.0);
    }
    for t in timbre::timbre(&a, fps, n) {
        assert!((0.0..=1.0).contains(&t.zcr) && (0.0..=rate as f32 / 2.0).contains(&t.centroid_hz) && (0.0..=1.0).contains(&t.centroid_norm));
        assert!(t.crest_db >= 0.0 && t.spec_crest >= 1.0 && (0.0..=1.0).contains(&t.flatness));
    }
}
