//! A windowed-sinc resampler whose ratio can change on every sample. It is used
//! for plain rate conversion and for tracking the drift between two sound cards.

const TAPS: usize = 64;
const HALF: usize = TAPS / 2;
const PHASES: usize = 512;

pub struct Resampler {
    table: Vec<f32>, // (PHASES + 1) * TAPS
    l: Vec<f32>,
    r: Vec<f32>,
    /// Read position in input frames, relative to the start of `l`/`r`.
    pos: f64,
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-12 * sum {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

impl Resampler {
    /// `ratio` is the nominal input/output rate ratio.
    pub fn new(ratio: f64) -> Self {
        // Leave room for the transition band; narrow further when downsampling.
        let cutoff = 0.925 / ratio.max(1.0);
        let beta = 9.0;
        let mut table = vec![0.0; (PHASES + 1) * TAPS];
        for p in 0..=PHASES {
            let row = &mut table[p * TAPS..(p + 1) * TAPS];
            let frac = p as f64 / PHASES as f64;
            let mut sum = 0.0;
            for (i, c) in row.iter_mut().enumerate() {
                let x = i as f64 - (HALF as f64 - 1.0) - frac;
                let a = std::f64::consts::PI * x * cutoff;
                let sinc = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                let w = 1.0 - (x / HALF as f64).powi(2);
                let v = if w > 0.0 { sinc * bessel_i0(beta * w.sqrt()) } else { 0.0 };
                *c = v as f32;
                sum += v;
            }
            row.iter_mut().for_each(|c| *c = (*c as f64 / sum) as f32);
        }
        let mut s = Self { table, l: Vec::with_capacity(8192), r: Vec::with_capacity(8192), pos: 0.0 };
        s.reset();
        s
    }

    pub fn reset(&mut self) {
        for c in [&mut self.l, &mut self.r] {
            c.clear();
            c.resize(HALF - 1, 0.0);
        }
        self.pos = (HALF - 1) as f64;
    }

    pub fn push(&mut self, interleaved: &[f32]) {
        for f in interleaved.chunks_exact(2) {
            self.l.push(f[0]);
            self.r.push(f[1]);
        }
    }

    /// Input frames held but not yet consumed.
    pub fn buffered(&self) -> f64 {
        (self.l.len() as f64 - self.pos).max(0.0)
    }

    /// Produces one stereo frame and advances by `step` input frames, or
    /// returns `None` if more input is needed first.
    #[inline]
    pub fn next(&mut self, step: f64) -> Option<[f32; 2]> {
        let i = self.pos as usize;
        if i + HALF >= self.l.len() {
            return None;
        }
        let start = i + 1 - HALF;
        let ph = (self.pos - i as f64) * PHASES as f64;
        let p = ph as usize;
        let f = (ph - p as f64) as f32;
        let (a, b) = self.table[p * TAPS..(p + 2) * TAPS].split_at(TAPS);
        let (l, r) = (&self.l[start..start + TAPS], &self.r[start..start + TAPS]);
        // Eight independent accumulators so the compiler can vectorise.
        let (mut sl, mut sr) = ([0.0f32; 8], [0.0f32; 8]);
        for (((a, b), l), r) in a.chunks_exact(8).zip(b.chunks_exact(8)).zip(l.chunks_exact(8)).zip(r.chunks_exact(8)) {
            for k in 0..8 {
                let c = a[k] + (b[k] - a[k]) * f;
                sl[k] += l[k] * c;
                sr[k] += r[k] * c;
            }
        }
        self.pos += step;
        Some([sl.iter().sum(), sr.iter().sum()])
    }

    /// Discards consumed history. Call once per block.
    pub fn compact(&mut self) {
        let drop = (self.pos as usize + 1).saturating_sub(HALF).min(self.l.len());
        if drop > 0 {
            self.l.drain(..drop);
            self.r.drain(..drop);
            self.pos -= drop as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_snr(rate_in: f64, rate_out: f64, freq: f64) -> f64 {
        let step = rate_in / rate_out;
        let mut rs = Resampler::new(step);
        let input: Vec<f32> = (0..rate_in as usize)
            .flat_map(|i| { let s = (i as f64 * freq * std::f64::consts::TAU / rate_in).sin() as f32 * 0.8; [s, s] })
            .collect();
        rs.push(&input);
        let (mut sig, mut err, mut n) = (0.0, 0.0, 0usize);
        while let Some([l, _]) = rs.next(step) {
            if n > 200 {
                let want = (n as f64 * freq * std::f64::consts::TAU / rate_out).sin() * 0.8;
                sig += want * want;
                err += (want - l as f64).powi(2);
            }
            n += 1;
        }
        10.0 * (sig / err).log10()
    }

    #[test]
    fn transparent() {
        for (i, o, f) in [(48e3, 48.01e3, 1e3), (48e3, 48.05e3, 15e3), (44.1e3, 48e3, 10e3), (96e3, 48e3, 10e3), (48e3, 96e3, 15e3)] {
            let snr = sine_snr(i, o, f);
            println!("{i} -> {o} @ {f}: {snr:.1} dB");
            assert!(snr > 88.0, "{i}->{o} @{f}: {snr}");
        }
    }
}
