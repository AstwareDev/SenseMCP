use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;

/// Reusable Hann-windowed magnitude FFT.
pub struct Stft {
    pub win: usize,
    window: Vec<f32>,
    plan: Arc<dyn RealToComplex<f32>>,
    inbuf: Vec<f32>,
    spec: Vec<realfft::num_complex::Complex<f32>>,
}

impl Stft {
    pub fn new(win: usize) -> Self {
        let plan = RealFftPlanner::<f32>::new().plan_fft_forward(win);
        let window = (0..win)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / win as f32).cos())
            .collect();
        Self { win, window, inbuf: plan.make_input_vec(), spec: plan.make_output_vec(), plan }
    }

    pub fn bins(&self) -> usize {
        self.win / 2 + 1
    }

    /// Magnitude spectrum of the window centred on `centre` (zero-padded outside the signal).
    /// Output is scaled so a full-scale sine reads ~1.0 at its bin.
    pub fn mag_at(&mut self, x: &[f32], centre: isize, out: &mut [f32]) {
        let start = centre - (self.win / 2) as isize;
        for i in 0..self.win {
            let j = start + i as isize;
            let s = if j >= 0 && (j as usize) < x.len() { x[j as usize] } else { 0.0 };
            self.inbuf[i] = s * self.window[i];
        }
        self.plan.process(&mut self.inbuf, &mut self.spec).expect("fft size mismatch");
        let norm = 4.0 / self.win as f32; // Hann coherent gain 0.5, one-sided x2
        for (o, c) in out.iter_mut().zip(&self.spec) {
            *o = c.norm() * norm;
        }
    }
}
