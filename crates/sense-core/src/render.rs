//! Waveform and spectrogram rendering to PNG. Both share the same plot area
//! (x from `LEFT` to `width - RIGHT`) so stacked views line up in time.

use crate::analysis::db;
use crate::audio::Audio;
use crate::stft::Stft;
use anyhow::Result;
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

pub const LEFT: usize = 46;
pub const RIGHT: usize = 8;
const AXIS_H: usize = 22;

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    px: Vec<u8>,
}

type Rgb = [u8; 3];

impl Canvas {
    pub fn new(w: usize, h: usize, bg: Rgb) -> Self {
        let mut px = Vec::with_capacity(w * h * 3);
        for _ in 0..w * h {
            px.extend_from_slice(&bg);
        }
        Self { w, h, px }
    }

    fn set(&mut self, x: usize, y: usize, c: Rgb) {
        if x < self.w && y < self.h {
            let i = (y * self.w + x) * 3;
            self.px[i..i + 3].copy_from_slice(&c);
        }
    }

    fn rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, c: Rgb) {
        for y in y0..y1.min(self.h) {
            for x in x0..x1.min(self.w) {
                self.set(x, y, c);
            }
        }
    }

    fn vline(&mut self, x: usize, y0: usize, y1: usize, c: Rgb) {
        self.rect(x, y0, x + 1, y1, c);
    }

    fn hline(&mut self, y: usize, x0: usize, x1: usize, c: Rgb) {
        self.rect(x0, y, x1, y + 1, c);
    }

    /// Blend `c` over the existing pixel with opacity `alpha` (0..1): gridlines stay visible on dark
    /// backgrounds without blacking out bright image regions.
    fn blend(&mut self, x: usize, y: usize, c: Rgb, alpha: f32) {
        if x < self.w && y < self.h {
            let i = (y * self.w + x) * 3;
            for k in 0..3 {
                self.px[i + k] = (self.px[i + k] as f32 * (1.0 - alpha) + c[k] as f32 * alpha).round() as u8;
            }
        }
    }

    fn vline_blend(&mut self, x: usize, y0: usize, y1: usize, c: Rgb, alpha: f32) {
        for y in y0..y1.min(self.h) {
            self.blend(x, y, c, alpha);
        }
    }

    fn hline_blend(&mut self, y: usize, x0: usize, x1: usize, c: Rgb, alpha: f32) {
        for x in x0..x1.min(self.w) {
            self.blend(x, y, c, alpha);
        }
    }

    fn text(&mut self, x: usize, y: usize, s: &str, c: Rgb) {
        let mut cx = x;
        for ch in s.chars() {
            if let Some(g) = glyph(ch) {
                for (row, bits) in g.iter().enumerate() {
                    for col in 0..3 {
                        if bits >> (2 - col) & 1 == 1 {
                            self.rect(cx + col * 2, y + row * 2, cx + col * 2 + 2, y + row * 2 + 2, c);
                        }
                    }
                }
            }
            cx += 8;
        }
    }

    fn text_width(s: &str) -> usize {
        s.chars().count() * 8
    }

    pub fn stack(parts: Vec<Canvas>) -> Canvas {
        let w = parts.iter().map(|p| p.w).max().unwrap_or(0);
        let h = parts.iter().map(|p| p.h).sum();
        let mut out = Canvas::new(w, h, [0, 0, 0]);
        let mut y = 0;
        for p in parts {
            out.px[y * w * 3..(y * w + p.w * p.h) * 3].copy_from_slice(&p.px);
            y += p.h;
        }
        out
    }

    pub fn png(&self) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        PngEncoder::new(&mut buf).write_image(&self.px, self.w as u32, self.h as u32, ExtendedColorType::Rgb8)?;
        Ok(buf)
    }
}

fn glyph(c: char) -> Option<[u8; 5]> {
    Some(match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 1, 1],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        '.' => [0, 0, 0, 0, 2],
        ':' => [0, 2, 0, 2, 0],
        '-' => [0, 0, 7, 0, 0],
        's' => [3, 4, 2, 1, 6],
        'k' => [5, 5, 6, 5, 5],
        'H' => [5, 5, 7, 5, 5],
        'z' => [7, 1, 2, 4, 7],
        'd' => [1, 1, 7, 5, 7],
        'B' => [6, 5, 6, 5, 6],
        'm' => [0, 0, 7, 7, 5],
        ' ' => [0; 5],
        _ => return None,
    })
}

const BG: Rgb = [16, 18, 24];
const GRID: Rgb = [48, 52, 64];
const TEXT: Rgb = [170, 176, 190];

/// A 1/2/5 step giving at least `min_px` pixels between ticks.
fn nice_step(span: f64, plot_w: usize, min_px: f64) -> f64 {
    let raw = span / plot_w as f64 * min_px;
    let mag = 10f64.powf(raw.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if m * mag >= raw {
            return m * mag;
        }
    }
    10.0 * mag
}

fn fmt_time(t: f64, step: f64, long: bool) -> String {
    let decimals = if step >= 1.0 { 0 } else { (-step.log10().floor()) as usize };
    if long {
        let m = (t / 60.0).floor();
        let s = t - m * 60.0;
        let secs = format!("{s:.decimals$}");
        let secs = if s < 10.0 { format!("0{secs}") } else { secs };
        format!("{}:{secs}", m as u64)
    } else {
        format!("{t:.decimals$}s")
    }
}

fn time_axis(c: &mut Canvas, y: usize, start: f64, end: f64, grid_to: usize, grid_from: usize) {
    let pw = c.w - LEFT - RIGHT;
    let span = (end - start).max(1e-9);
    let step = nice_step(span, pw, 86.0);
    let long = end > 90.0;
    let mut t = (start / step).ceil() * step;
    while t <= end + 1e-9 {
        let x = LEFT + (((t - start) / span) * pw as f64) as usize;
        c.vline_blend(x, grid_from, grid_to, [255, 255, 255], 0.14);
        c.vline(x, y, y + 4, TEXT);
        let s = fmt_time(t, step, long);
        c.text(x.saturating_sub(Canvas::text_width(&s) / 2).max(2), y + 7, &s, TEXT);
        t += step;
    }
}

fn marker_lines(c: &mut Canvas, markers: &[f64], start: f64, end: f64, y0: usize, y1: usize) {
    let pw = c.w - LEFT - RIGHT;
    let span = (end - start).max(1e-9);
    for (i, &m) in markers.iter().enumerate() {
        if m < start || m > end {
            continue;
        }
        let x = LEFT + (((m - start) / span) * pw as f64) as usize;
        c.vline(x, y0, y1, [255, 80, 200]);
        c.text(x + 3, y0 + 2, &format!("{i}"), [255, 140, 220]);
    }
}

pub struct WaveOpts<'a> {
    pub start: f64,
    pub end: f64,
    pub width: usize,
    pub lane_height: usize,
    pub channel: Option<usize>,
    pub markers: &'a [f64],
}

pub fn waveform(a: &Audio, o: &WaveOpts) -> Canvas {
    let w = o.width.clamp(300, 2000);
    let lane = o.lane_height.clamp(60, 600);
    let chans: Vec<usize> = match o.channel {
        Some(c) if c < a.channels() => vec![c],
        _ => (0..a.channels().min(8)).collect(),
    };
    let pw = w - LEFT - RIGHT;
    let (s, e) = (a.time_to_frame(o.start), a.time_to_frame(o.end).max(a.time_to_frame(o.start) + 1));
    let h = lane * chans.len() + AXIS_H;
    let mut c = Canvas::new(w, h, BG);
    // decoded lossy audio can overshoot full scale; widen the axis so that stays visible
    let range_peak = chans
        .iter()
        .flat_map(|&ch| a.ch[ch][s..e.min(a.frames())].iter())
        .fold(1.0f32, |m, v| m.max(v.abs()));
    for (li, &ch) in chans.iter().enumerate() {
        let y0 = li * lane;
        let yc = y0 + lane / 2;
        let amp = (lane / 2 - 3) as f32 / range_peak;
        for frac in [0.5f32, -0.5] {
            c.hline((yc as f32 - frac * amp) as usize, LEFT, w - RIGHT, GRID);
        }
        c.hline(yc, LEFT, w - RIGHT, [70, 76, 92]);
        if range_peak > 1.001 {
            for sign in [1.0f32, -1.0] {
                c.hline((yc as f32 - sign * amp) as usize, LEFT, w - RIGHT, [120, 40, 40]);
            }
            c.text(4, y0 + 2, &format!("{range_peak:.1}"), [255, 120, 120]);
        } else {
            c.text(4, y0 + 2, "1", TEXT);
        }
        c.text(4, yc.saturating_sub(5), "0", TEXT);
        c.text(4, y0 + lane - 12, "-1", TEXT);
        if chans.len() > 1 || a.channels() > 1 {
            c.text(w - RIGHT - 24, y0 + 2, &format!("{}", ch + 1), [120, 200, 130]);
        }
        let data = &a.ch[ch];
        for x in 0..pw {
            let f0 = s + x * (e - s) / pw;
            let f1 = (s + (x + 1) * (e - s) / pw).max(f0 + 1).min(data.len());
            if f0 >= data.len() {
                break;
            }
            let hi_f = (f1 + 1).min(data.len());
            let (mut mn, mut mx) = (f32::MAX, f32::MIN);
            let mut clipped = 0usize;
            for &v in &data[f0..hi_f] {
                mn = mn.min(v);
                mx = mx.max(v);
                if v.abs() >= 0.999 {
                    clipped += 1;
                }
            }
            let ytop = (yc as f32 - mx * amp).round() as usize;
            let ybot = (yc as f32 - mn * amp).round() as usize;
            // blue -> red as the share of clipped samples in this column grows (10% = fully red)
            let t = (clipped as f32 / (hi_f - f0) as f32 * 10.0).min(1.0);
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
            let col = [mix(90, 255), mix(170, 70), mix(255, 70)];
            c.vline(LEFT + x, ytop, ybot.max(ytop) + 1, col);
        }
        marker_lines(&mut c, o.markers, o.start, o.end, y0, y0 + lane);
        c.hline(y0 + lane - 1, LEFT, w - RIGHT, [30, 33, 42]);
    }
    time_axis(&mut c, h - AXIS_H, o.start, o.end, h - AXIS_H, 0);
    c
}

pub struct SpecOpts<'a> {
    pub start: f64,
    pub end: f64,
    pub width: usize,
    pub height: usize,
    pub fmin: f64,
    pub fmax: f64,
    pub log: bool,
    pub window: usize,
    pub range_db: f32,
    pub channel: Option<usize>,
    pub markers: &'a [f64],
}

pub struct SpecInfo {
    pub peak_db: f32,
}

fn colormap(t: f32) -> Rgb {
    const S: [(f32, [f32; 3]); 6] = [
        (0.0, [0.0, 0.0, 0.0]),
        (0.2, [40.0, 10.0, 90.0]),
        (0.45, [150.0, 30.0, 110.0]),
        (0.7, [235.0, 90.0, 40.0]),
        (0.9, [252.0, 200.0, 50.0]),
        (1.0, [255.0, 255.0, 210.0]),
    ];
    let t = t.clamp(0.0, 1.0);
    for w in S.windows(2) {
        if t <= w[1].0 {
            let u = (t - w[0].0) / (w[1].0 - w[0].0);
            let l = |i: usize| (w[0].1[i] + (w[1].1[i] - w[0].1[i]) * u) as u8;
            return [l(0), l(1), l(2)];
        }
    }
    [255, 255, 210]
}

fn fmt_hz(f: f64) -> String {
    if f >= 1000.0 {
        let k = f / 1000.0;
        if (k - k.round()).abs() < 1e-6 { format!("{}k", k.round()) } else { format!("{k:.1}k") }
    } else {
        format!("{}", f.round())
    }
}

pub fn spectrogram(a: &Audio, o: &SpecOpts) -> (Canvas, SpecInfo) {
    let w = o.width.clamp(300, 2000);
    let ph = o.height.clamp(80, 800);
    let pw = w - LEFT - RIGHT;
    let nyq = a.rate as f64 / 2.0;
    let fmax = o.fmax.clamp(100.0, nyq);
    let fmin = o.fmin.clamp(if o.log { 20.0 } else { 0.0 }, fmax * 0.9);
    let win = o.window.next_power_of_two().clamp(256, 16384);
    let mono = match o.channel {
        Some(c) if c < a.channels() => a.ch[c].clone(),
        _ => a.mono(),
    };
    let mut st = Stft::new(win);
    let mut mag = vec![0f32; st.bins()];
    let span = (o.end - o.start).max(1e-9);
    let mut cols: Vec<Vec<f32>> = Vec::with_capacity(pw);
    let mut peak = -200f32;
    for x in 0..pw {
        let t = o.start + (x as f64 + 0.5) / pw as f64 * span;
        st.mag_at(&mono, (t * a.rate as f64) as isize, &mut mag);
        let col: Vec<f32> = mag.iter().map(|m| db(*m)).collect();
        peak = col.iter().cloned().fold(peak, f32::max);
        cols.push(col);
    }
    let h = ph + AXIS_H;
    let mut c = Canvas::new(w, h, BG);
    let bin_hz = a.rate as f64 / win as f64;
    let row_freq = |y: usize| -> f64 {
        let u = 1.0 - (y as f64 + 0.5) / ph as f64;
        if o.log { fmin * (fmax / fmin).powf(u) } else { fmin + (fmax - fmin) * u }
    };
    for y in 0..ph {
        let bpos = row_freq(y) / bin_hz;
        let (b0, fr) = (bpos.floor() as usize, (bpos - bpos.floor()) as f32);
        for (x, col) in cols.iter().enumerate() {
            let v0 = col[b0.min(col.len() - 1)];
            let v1 = col[(b0 + 1).min(col.len() - 1)];
            let v = v0 + (v1 - v0) * fr;
            c.set(LEFT + x, y, colormap((v - (peak - o.range_db)) / o.range_db));
        }
    }
    // frequency axis
    let ticks: Vec<f64> = if o.log {
        [50.0, 100.0, 200.0, 500.0, 1e3, 2e3, 5e3, 1e4, 2e4].into_iter().filter(|f| *f >= fmin && *f <= fmax).collect()
    } else {
        let step = nice_step(fmax - fmin, ph, 40.0);
        let mut v = Vec::new();
        let mut f = (fmin / step).ceil() * step;
        while f <= fmax {
            v.push(f);
            f += step;
        }
        v
    };
    for f in ticks {
        let u = if o.log { (f / fmin).ln() / (fmax / fmin).ln() } else { (f - fmin) / (fmax - fmin) };
        let y = ((1.0 - u) * ph as f64) as usize;
        c.hline(y.min(ph - 1), LEFT - 4, LEFT, TEXT);
        c.hline_blend(y.min(ph - 1), LEFT, w - RIGHT, [255, 255, 255], 0.2);
        let s = fmt_hz(f);
        c.text((LEFT - 6).saturating_sub(Canvas::text_width(&s)), y.saturating_sub(5).min(ph - 11), &s, TEXT);
    }
    marker_lines(&mut c, o.markers, o.start, o.end, 0, ph);
    time_axis(&mut c, ph, o.start, o.end, ph, ph);
    (c, SpecInfo { peak_db: peak })
}
