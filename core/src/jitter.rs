//! Receive side: reorders packets, decides how much to buffer, hides gaps, and
//! matches the sender's clock to the local sound card.
use crate::codec::{Decoder, StreamCfg};
use crate::dsp::Resampler;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LatencyMode {
    /// Video, games, calls.
    Low,
    /// Everyday listening.
    Balanced,
    /// Lossless listening on weak Wi-Fi.
    Stable,
    /// Rides out the gap when a phone moves between mesh points or changes
    /// address, at the price of a three-second delay.
    Roaming,
}

impl LatencyMode {
    /// Range allowed for the jitter allowance, in seconds.
    fn bounds(self) -> (f64, f64) {
        match self {
            LatencyMode::Low => (0.004, 0.060),
            LatencyMode::Balanced => (0.020, 0.200),
            LatencyMode::Stable => (0.120, 0.600),
            LatencyMode::Roaming => (3.0, 3.0),
        }
    }
    pub fn is_low(self) -> bool {
        self == LatencyMode::Low
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct PlayerStats {
    pub packets: u64,
    /// Packets that never arrived in time and were concealed.
    pub lost: u64,
    pub underruns: u64,
    pub buffer_ms: f32,
    pub target_ms: f32,
    /// Speed correction currently applied, in parts per million.
    pub drift_ppm: f32,
    pub peak: [f32; 2],
}

pub struct Player {
    cfg: StreamCfg,
    mode: LatencyMode,
    dec: Decoder,
    queue: BTreeMap<u64, Vec<u8>>,
    next: Option<u64>,
    /// Playback jumped ahead to here after an outage.
    skipped_to: u64,
    scratch: Vec<f32>,
    rs: Resampler,
    rs_rate: u32,
    playing: bool,
    fade: f32,
    // Jitter estimate
    epoch: Instant,
    delays: Vec<f64>,
    delay_at: usize,
    last_arrival: f64,
    jitter: f64,
    penalty: f64,
    // Buffer level control
    level: f64,
    trim: f64,
    gain: f32,
    pub stats: PlayerStats,
}

const DELAY_SAMPLES: usize = 2000;
const FADE_FRAMES: f32 = 240.0;

impl Player {
    pub fn new(cfg: StreamCfg, mode: LatencyMode) -> Result<Self> {
        Ok(Self {
            dec: Decoder::new(cfg)?,
            cfg,
            mode,
            queue: BTreeMap::new(),
            next: None,
            skipped_to: 0,
            scratch: vec![0.0; cfg.frame as usize * 2],
            rs: Resampler::new(1.0),
            rs_rate: cfg.rate,
            playing: false,
            fade: 0.0,
            epoch: Instant::now(),
            delays: Vec::with_capacity(DELAY_SAMPLES),
            delay_at: 0,
            last_arrival: 0.0,
            jitter: mode.bounds().0,
            penalty: 0.0,
            level: 0.0,
            trim: 0.0,
            gain: 1.0,
            stats: PlayerStats::default(),
        })
    }

    pub fn next_seq(&self) -> Option<u64> {
        self.next
    }

    pub fn insert(&mut self, seq: u64, payload: &[u8], now: Instant) {
        // Leftovers from an outage longer than the buffer say nothing about
        // ordinary jitter, so keep them out of the estimate.
        if seq < self.skipped_to {
            return;
        }
        let t = now.duration_since(self.epoch).as_secs_f64();
        self.note_arrival(seq, t);
        self.stats.packets += 1;
        match self.next {
            Some(n) if seq < n => return, // too late, already concealed
            // A jump this large means the sender restarted its counter or
            // stalled for ages. Start afresh instead of concealing for minutes.
            Some(n) if seq > n + 4000 => self.restart(),
            _ => {}
        }
        self.queue.insert(seq, payload.to_vec());
        if self.queue.len() > 4000 {
            self.queue.pop_first();
        }
    }

    fn restart(&mut self) {
        self.queue.clear();
        self.next = None;
        self.skipped_to = 0;
        self.playing = false;
        self.rs.reset();
    }

    fn note_arrival(&mut self, seq: u64, t: f64) {
        let d = t - seq as f64 * self.frame_secs();
        // A pause in the stream (sender muted, laptop asleep) is not jitter.
        if t - self.last_arrival > 1.0 {
            self.delays.clear();
            self.delay_at = 0;
        }
        self.last_arrival = t;
        if self.delays.len() < DELAY_SAMPLES {
            self.delays.push(d);
        } else {
            self.delays[self.delay_at] = d;
        }
        self.delay_at = (self.delay_at + 1) % DELAY_SAMPLES;
        let every = (0.1 / self.frame_secs()) as usize + 1;
        if self.delay_at % every == 0 && self.delays.len() >= 16 {
            let mut v = self.delays.clone();
            v.sort_unstable_by(f64::total_cmp);
            // Worst delay in the window, ignoring the odd one-in-500 spike.
            let spread = v[(v.len() - 1) * 499 / 500] - v[0];
            let (lo, hi) = self.mode.bounds();
            self.penalty *= 0.995;
            let want = (spread + self.penalty).clamp(lo, hi);
            // Grow at once, shrink slowly.
            self.jitter = if want > self.jitter { want } else { self.jitter + (want - self.jitter) * 0.02 };
        }
    }

    fn frame_secs(&self) -> f64 {
        self.cfg.frame as f64 / self.cfg.rate as f64
    }

    /// Input frames available, assuming gaps will be filled or concealed.
    fn available(&self) -> f64 {
        let queued = match (self.next.or_else(|| self.queue.keys().next().copied()), self.queue.keys().next_back()) {
            (Some(n), Some(&h)) => (h + 1).saturating_sub(n),
            _ => 0,
        };
        queued as f64 * self.cfg.frame as f64 + self.rs.buffered()
    }

    fn decode_next(&mut self) -> bool {
        if self.queue.is_empty() {
            return false;
        }
        let n = *self.next.get_or_insert_with(|| *self.queue.keys().next().unwrap());
        let pkt = self.queue.remove(&n);
        if pkt.is_none() {
            self.stats.lost += 1;
        }
        self.dec.decode(pkt.as_deref(), &mut self.scratch);
        self.rs.push(&self.scratch);
        self.next = Some(n + 1);
        true
    }

    /// Called by the sound card.
    pub fn pull(&mut self, out: &mut [f32], out_rate: u32, volume: f32) {
        if out_rate != self.rs_rate {
            self.rs = Resampler::new(self.cfg.rate as f64 / out_rate as f64);
            self.rs_rate = out_rate;
        }
        let frames = out.len() / 2;
        let rate = self.cfg.rate as f64;
        let nominal = rate / out_rate as f64;
        let block = frames as f64 * nominal;
        // Enough for this callback, one packet in flight, the resampler's
        // look-ahead, and the jitter allowance.
        let target = block + self.cfg.frame as f64 + 32.0 + self.jitter * rate;
        let avail = self.available();
        let mut peak = [0.0f32; 2];

        if !self.playing {
            if avail >= target {
                self.playing = true;
                self.fade = 0.0;
                self.trim = 0.0;
                self.skip_to(target);
                self.level = self.available();
            } else {
                out.fill(0.0);
                self.level = avail;
            }
        }
        if self.playing {
            let dt = frames as f64 / out_rate as f64;
            self.level += (avail - self.level) * (dt / 0.4).min(1.0);
            let err = (self.level - target) / rate;
            if err > 0.08_f64.max(target / rate) && avail > target * 1.5 {
                // Far behind real time, for instance after a Wi-Fi stall.
                self.skip_to(target);
                self.level = self.available();
                self.fade = 0.0;
            }
            // Gentle: at most 0.4% speed change, and nearly always far less.
            // Smoothed twice so packet timing never becomes audible wobble.
            let want = (err * 0.12).clamp(-0.004, 0.004);
            self.trim += (want - self.trim) * (dt / 0.8).min(1.0);
            let step = nominal * (1.0 + self.trim);

            for f in out.chunks_exact_mut(2) {
                let s = loop {
                    if let Some(s) = self.rs.next(step) {
                        break s;
                    }
                    self.rs.compact();
                    if !self.decode_next() {
                        self.starve();
                        if let Some(s) = self.rs.next(step) {
                            break s;
                        }
                        break [0.0; 2];
                    }
                };
                self.gain += (volume - self.gain) * 0.002;
                self.fade = (self.fade + 1.0 / FADE_FRAMES).min(1.0);
                let g = self.gain * self.fade;
                f[0] = s[0] * g;
                f[1] = s[1] * g;
                peak[0] = peak[0].max(f[0].abs());
                peak[1] = peak[1].max(f[1].abs());
            }
            self.rs.compact();
        }
        for c in 0..2 {
            self.stats.peak[c] = peak[c].max(self.stats.peak[c] * 0.9);
        }
        self.stats.buffer_ms = (self.level / rate * 1000.0) as f32;
        self.stats.target_ms = (target / rate * 1000.0) as f32;
        self.stats.drift_ppm = (self.trim * 1e6) as f32;
    }

    /// The buffer ran dry in mid-playback. Fade the last sound out, then wait
    /// for the buffer to refill. Packets still on their way will be played.
    fn starve(&mut self) {
        if self.playing {
            self.playing = false;
            self.stats.underruns += 1;
            self.penalty = (self.penalty + 0.004).min(0.05);
            for _ in 0..2 {
                self.dec.decode(None, &mut self.scratch);
                self.rs.push(&self.scratch);
            }
            // The resampler now drains the fade; nothing more is decoded until
            // `pull` sees a full buffer again.
        }
    }

    fn skip_to(&mut self, target: f64) {
        let extra = ((self.available() - target) / self.cfg.frame as f64) as u64;
        if extra == 0 {
            return;
        }
        let from = self.next.or_else(|| self.queue.keys().next().copied()).unwrap_or(0);
        let to = from + extra;
        self.queue = self.queue.split_off(&to);
        self.next = Some(to);
        self.skipped_to = to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{Codec, Encoder};
    use std::time::Duration;

    struct Sim {
        jitter_ms: f64,
        loss: f64,
        ppm: f64,
        secs: f64,
        mode: LatencyMode,
        codec: Codec,
        out_rate: u32,
    }

    /// Runs a whole network and sound card in simulated time.
    fn run(s: Sim) -> (PlayerStats, Vec<f32>) {
        let cfg = StreamCfg::new(s.codec, 48_000, 256_000, s.mode.is_low());
        let mut p = Player::new(cfg, s.mode).unwrap();
        let mut enc = Encoder::new(cfg).unwrap();
        let t0 = p.epoch;
        let mut rng = 12_345u64;
        let mut rnd = || { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; (rng >> 11) as f64 / (1u64 << 53) as f64 };
        let fs = cfg.frame as f64 / 48_000.0 / (1.0 + s.ppm * 1e-6);
        let mut events = vec![];
        for seq in 0..(s.secs / fs) as u64 {
            let pcm: Vec<f32> = (0..cfg.frame as u64)
                .flat_map(|i| { let x = ((seq * cfg.frame as u64 + i) as f64 * 1000.0 * std::f64::consts::TAU / 48_000.0).sin() as f32 * 0.5; [x, x] })
                .collect();
            let mut b = vec![];
            enc.encode(&pcm, &mut b).unwrap();
            if rnd() >= s.loss {
                events.push(((seq + 1) as f64 * fs + 0.001 + rnd() * s.jitter_ms / 1000.0, seq, b));
            }
        }
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut ev = events.into_iter().peekable();
        let mut out = vec![];
        let block = 192;
        let mut t = 0.0;
        while t < s.secs {
            while ev.peek().is_some_and(|e| e.0 <= t) {
                let (at, seq, b) = ev.next().unwrap();
                p.insert(seq, &b, t0 + Duration::from_secs_f64(at));
            }
            let mut o = vec![0.0; block * 2];
            p.pull(&mut o, s.out_rate, 1.0);
            out.extend(o);
            t += block as f64 / s.out_rate as f64;
        }
        (p.stats, out)
    }

    /// Residual after removing the best-fit 1 kHz sine, block by block.
    fn purity_db(out: &[f32], rate: f64) -> f64 {
        let n = 480;
        let (mut sig, mut err) = (0.0f64, 0.0f64);
        for c in out.chunks_exact(n * 2) {
            let (mut a, mut b) = (0.0, 0.0);
            let w = 1000.0 * std::f64::consts::TAU / rate;
            for i in 0..n { a += c[2 * i] as f64 * (w * i as f64).sin(); b += c[2 * i] as f64 * (w * i as f64).cos(); }
            a *= 2.0 / n as f64; b *= 2.0 / n as f64;
            for i in 0..n {
                let m = a * (w * i as f64).sin() + b * (w * i as f64).cos();
                sig += m * m;
                err += (c[2 * i] as f64 - m).powi(2);
            }
        }
        10.0 * (sig / err).log10()
    }

    #[test]
    fn clean_network_is_low_latency_and_clean() {
        let (st, out) = run(Sim { jitter_ms: 1.0, loss: 0.0, ppm: 0.0, secs: 60.0, mode: LatencyMode::Low, codec: Codec::Pcm24, out_rate: 48_000 });
        println!("{st:?}");
        assert_eq!((st.lost, st.underruns), (0, 0));
        assert!(st.buffer_ms < 18.0, "{}", st.buffer_ms);
        let q = purity_db(&out[out.len() / 4 * 3 / 2 * 2..], 48_000.0);
        println!("purity {q:.1} dB");
        assert!(q > 75.0);
    }

    #[test]
    fn follows_clock_drift_both_ways() {
        for ppm in [-300.0, 300.0] {
            let (st, _) = run(Sim { jitter_ms: 3.0, loss: 0.0, ppm, secs: 180.0, mode: LatencyMode::Low, codec: Codec::Pcm16, out_rate: 48_000 });
            println!("{ppm} {st:?}");
            assert_eq!(st.underruns, 0);
            assert!((st.drift_ppm as f64 - ppm).abs() < 150.0, "{}", st.drift_ppm);
        }
    }

    #[test]
    fn survives_bad_wifi() {
        for codec in [Codec::Opus, Codec::Pcm24] {
            let (st, out) = run(Sim { jitter_ms: 40.0, loss: 0.02, ppm: 80.0, secs: 60.0, mode: LatencyMode::Balanced, codec, out_rate: 44_100 });
            println!("{codec:?} {st:?}");
            assert!(st.underruns <= 3, "{}", st.underruns);
            assert!(st.lost as f64 / (st.packets as f64) < 0.03);
            assert!(out.iter().all(|s| s.abs() < 1.2));
        }
    }
}
