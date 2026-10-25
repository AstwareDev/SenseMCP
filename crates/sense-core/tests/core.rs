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
