//! Wire formats: Opus, and uncompressed PCM at 16, 24 or 32-bit float.
use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};
use unsafe_libopus as opus;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Codec {
    Opus,
    Pcm16,
    Pcm24,
    PcmF32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamCfg {
    pub codec: Codec,
    pub rate: u32,
    /// Bits per second, Opus only.
    pub bitrate: u32,
    /// Stereo frames per packet.
    pub frame: u16,
}

/// Payload ceiling that keeps a whole packet inside a normal Wi-Fi/Ethernet MTU.
const MAX_PAYLOAD: usize = 1200;

impl StreamCfg {
    pub fn new(codec: Codec, rate: u32, bitrate: u32, low_latency: bool) -> Self {
        let (rate, frame) = match codec {
            Codec::Opus => (48_000, if low_latency { 240 } else { 480 }),
            _ => {
                let fit = MAX_PAYLOAD / (codec.sample_bytes() * 2);
                let five_ms = rate as usize / 200;
                (rate, (fit.min(five_ms) & !7) as u16)
            }
        };
        Self { codec, rate, bitrate: bitrate.clamp(32_000, 510_000), frame }
    }

    /// The other side of the network chose these values, so check them.
    pub fn validate(&self) -> Result<()> {
        ensure!([44_100, 48_000, 88_200, 96_000, 192_000].contains(&self.rate), "unsupported sample rate");
        match self.codec {
            Codec::Opus => {
                ensure!(self.rate == 48_000, "Opus runs at 48 kHz");
                ensure!([120, 240, 480].contains(&self.frame), "bad Opus frame size");
                ensure!((6_000..=510_000).contains(&self.bitrate), "bad Opus bitrate");
            }
            c => ensure!(
                self.frame >= 32 && self.frame as usize * c.sample_bytes() * 2 <= MAX_PAYLOAD,
                "bad PCM frame size"
            ),
        }
        Ok(())
    }

    pub fn payload_kbps(&self) -> u32 {
        match self.codec {
            Codec::Opus => self.bitrate / 1000,
            c => self.rate * 2 * c.sample_bytes() as u32 * 8 / 1000,
        }
    }
}

impl Codec {
    pub fn sample_bytes(self) -> usize {
        match self {
            Codec::Opus => 0,
            Codec::Pcm16 => 2,
            Codec::Pcm24 => 3,
            Codec::PcmF32 => 4,
        }
    }
}

/// Quality choices offered in every app, best first.
pub struct Preset {
    pub label: &'static str,
    codec: Codec,
    rate: u32,
    bitrate: u32,
}

pub const PRESETS: &[Preset] = &[
    Preset { label: "Hi-res lossless, 24-bit 96 kHz", codec: Codec::Pcm24, rate: 96_000, bitrate: 0 },
    Preset { label: "Lossless, 24-bit 48 kHz", codec: Codec::Pcm24, rate: 48_000, bitrate: 0 },
    Preset { label: "CD lossless, 16-bit 44.1 kHz", codec: Codec::Pcm16, rate: 44_100, bitrate: 0 },
    Preset { label: "Opus, 320 kbps", codec: Codec::Opus, rate: 48_000, bitrate: 320_000 },
    Preset { label: "Opus, 192 kbps", codec: Codec::Opus, rate: 48_000, bitrate: 192_000 },
    Preset { label: "Opus, 96 kbps", codec: Codec::Opus, rate: 48_000, bitrate: 96_000 },
];
pub const DEFAULT_PRESET: usize = 1;

/// Out-of-range indexes fall back to the default preset.
pub fn preset(index: usize, low_latency: bool) -> StreamCfg {
    let p = PRESETS.get(index).unwrap_or(&PRESETS[DEFAULT_PRESET]);
    StreamCfg::new(p.codec, p.rate, p.bitrate, low_latency)
}

pub struct Encoder {
    cfg: StreamCfg,
    opus: *mut opus::OpusEncoder,
}
// The raw pointer is owned exclusively by this value.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new(cfg: StreamCfg) -> Result<Self> {
        cfg.validate()?;
        let mut st = std::ptr::null_mut();
        if cfg.codec == Codec::Opus {
            let mut err = 0;
            unsafe {
                st = opus::opus_encoder_create(48_000, 2, opus::OPUS_APPLICATION_RESTRICTED_LOWDELAY, &mut err);
                if st.is_null() || err != opus::OPUS_OK {
                    bail!("Opus encoder failed to start ({err})");
                }
                opus::opus_encoder_ctl!(st, opus::OPUS_SET_BITRATE_REQUEST, cfg.bitrate as i32);
                opus::opus_encoder_ctl!(st, opus::OPUS_SET_COMPLEXITY_REQUEST, 9i32);
            }
        }
        Ok(Self { cfg, opus: st })
    }

    /// Encodes exactly `cfg.frame` stereo frames, appending to `out`.
    pub fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<()> {
        ensure!(pcm.len() == self.cfg.frame as usize * 2, "wrong frame length");
        match self.cfg.codec {
            Codec::Opus => {
                let start = out.len();
                out.resize(start + MAX_PAYLOAD, 0);
                let n = unsafe {
                    opus::opus_encode_float(self.opus, pcm.as_ptr(), self.cfg.frame as i32,
                        out[start..].as_mut_ptr(), MAX_PAYLOAD as i32)
                };
                out.truncate(start + n.max(0) as usize);
                ensure!(n > 0, "Opus encode error {n}");
            }
            Codec::Pcm16 => out.extend(pcm.iter().flat_map(|s| to_int(*s, 32_768.0).to_le_bytes().into_iter().take(2))),
            Codec::Pcm24 => out.extend(pcm.iter().flat_map(|s| to_int(*s, 8_388_608.0).to_le_bytes().into_iter().take(3))),
            Codec::PcmF32 => out.extend(pcm.iter().flat_map(|s| s.to_le_bytes())),
        }
        Ok(())
    }
}

fn to_int(s: f32, scale: f64) -> i32 {
    (s as f64 * scale).round().clamp(-scale, scale - 1.0) as i32
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if !self.opus.is_null() {
            unsafe { opus::opus_encoder_destroy(self.opus) }
        }
    }
}

pub struct Decoder {
    cfg: StreamCfg,
    opus: *mut opus::OpusDecoder,
    last: Vec<f32>,
    conceal_gain: f32,
}
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(cfg: StreamCfg) -> Result<Self> {
        cfg.validate()?;
        let mut st = std::ptr::null_mut();
        if cfg.codec == Codec::Opus {
            let mut err = 0;
            st = unsafe { opus::opus_decoder_create(48_000, 2, &mut err) };
            if st.is_null() || err != opus::OPUS_OK {
                bail!("Opus decoder failed to start ({err})");
            }
        }
        Ok(Self { cfg, opus: st, last: vec![0.0; cfg.frame as usize * 2], conceal_gain: 1.0 })
    }

    /// Decodes one packet into `out` (`frame * 2` samples). `None`, or a
    /// malformed packet, produces concealment audio instead.
    pub fn decode(&mut self, data: Option<&[u8]>, out: &mut [f32]) {
        debug_assert_eq!(out.len(), self.cfg.frame as usize * 2);
        if self.cfg.codec == Codec::Opus {
            let run = |d: Option<&[u8]>, out: &mut [f32]| unsafe {
                let (p, n) = d.map_or((std::ptr::null(), 0), |d| (d.as_ptr(), d.len() as i32));
                opus::opus_decode_float(self.opus, p, n, out.as_mut_ptr(), self.cfg.frame as i32, 0)
            };
            let n = run(data.filter(|d| !d.is_empty()), out);
            if n != self.cfg.frame as i32 && run(None, out) != self.cfg.frame as i32 {
                out.fill(0.0);
            }
            return;
        }
        let w = self.cfg.codec.sample_bytes();
        match data {
            Some(d) if d.len() == out.len() * w => {
                let it = out.iter_mut().zip(d.chunks_exact(w));
                match self.cfg.codec {
                    Codec::Pcm16 => it.for_each(|(o, b)| *o = i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0),
                    Codec::Pcm24 => it.for_each(|(o, b)| {
                        *o = (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0
                    }),
                    _ => it.for_each(|(o, b)| {
                        let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                        *o = if v.is_finite() { v } else { 0.0 };
                    }),
                }
                if self.conceal_gain < 1.0 {
                    // Coming back from a gap: ramp in rather than click.
                    let n = (out.len() / 2) as f32;
                    let g0 = self.conceal_gain;
                    for (i, f) in out.chunks_exact_mut(2).enumerate() {
                        let g = g0 + (1.0 - g0) * i as f32 / n;
                        f[0] *= g;
                        f[1] *= g;
                    }
                    self.conceal_gain = 1.0;
                }
                self.last.copy_from_slice(out);
            }
            _ => {
                // Play the previous packet backwards while fading out. Reversing
                // keeps the waveform continuous at the join.
                let n = self.cfg.frame as usize;
                let g0 = self.conceal_gain;
                let g1 = (g0 - 0.5).max(0.0);
                for i in 0..n {
                    let g = g0 + (g1 - g0) * i as f32 / n as f32;
                    out[2 * i] = self.last[2 * (n - 1 - i)] * g;
                    out[2 * i + 1] = self.last[2 * (n - 1 - i) + 1] * g;
                }
                // Remember the unfaded, reversed block so repeats keep joining up.
                for i in 0..n / 2 {
                    self.last.swap(2 * i, 2 * (n - 1 - i));
                    self.last.swap(2 * i + 1, 2 * (n - 1 - i) + 1);
                }
                self.conceal_gain = g1;
            }
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if !self.opus.is_null() {
            unsafe { opus::opus_decoder_destroy(self.opus) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(codec: Codec, pcm: &[f32]) -> Vec<f32> {
        let cfg = StreamCfg::new(codec, 48_000, 256_000, true);
        let (mut e, mut d) = (Encoder::new(cfg).unwrap(), Decoder::new(cfg).unwrap());
        let mut out = vec![];
        for c in pcm.chunks_exact(cfg.frame as usize * 2) {
            let mut b = vec![];
            e.encode(c, &mut b).unwrap();
            assert!(b.len() <= MAX_PAYLOAD);
            let mut o = vec![0.0; c.len()];
            d.decode(Some(&b), &mut o);
            out.extend(o);
        }
        out
    }

    #[test]
    fn pcm_is_bit_exact() {
        let s16: Vec<f32> = (0..96_000).map(|i| ((i * 7919) % 65_536 - 32_768) as f32 / 32_768.0).collect();
        let o = roundtrip(Codec::Pcm16, &s16);
        assert_eq!(o[..], s16[..o.len()]);
        let s24: Vec<f32> = (0..96_000i64).map(|i| ((i * 7_919_993) % 16_777_216 - 8_388_608) as f32 / 8_388_608.0).collect();
        let o = roundtrip(Codec::Pcm24, &s24);
        assert_eq!(o[..], s24[..o.len()]);
        let o = roundtrip(Codec::PcmF32, &s24);
        assert_eq!(o[..], s24[..o.len()]);
    }

    #[test]
    fn opus_sounds_like_the_input() {
        let sine: Vec<f32> = (0..48_000)
            .flat_map(|i| { let s = (i as f32 * 997.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5; [s, -s] })
            .collect();
        let o = roundtrip(Codec::Opus, &sine);
        let delay = 120; // 2.5 ms look-ahead
        let (mut sig, mut err) = (0.0f64, 0.0f64);
        for i in 4_800..40_000 {
            let (a, b) = (sine[2 * i] as f64, o[2 * (i + delay)] as f64);
            sig += a * a;
            err += (a - b) * (a - b);
        }
        let snr = 10.0 * (sig / err).log10();
        assert!(snr > 25.0, "snr {snr}");
    }

    #[test]
    fn hostile_input_does_not_crash() {
        for codec in [Codec::Opus, Codec::Pcm16, Codec::Pcm24, Codec::PcmF32] {
            let cfg = StreamCfg::new(codec, 48_000, 128_000, true);
            let mut d = Decoder::new(cfg).unwrap();
            let mut o = vec![0.0; cfg.frame as usize * 2];
            let mut x = 1u32;
            for len in 0..1_300 {
                let junk: Vec<u8> = (0..len).map(|_| { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (x >> 24) as u8 }).collect();
                d.decode(Some(&junk), &mut o);
                d.decode(None, &mut o);
            }
        }
    }
}
