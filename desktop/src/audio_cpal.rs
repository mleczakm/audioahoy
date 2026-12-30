//! macOS (Core Audio) and Windows (WASAPI) audio. Neither needs a driver to
//! capture system sound: macOS 14.6 or newer has process taps, and Windows has
//! loopback recording.
use anyhow::{bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, DeviceId, ErrorKind, SampleFormat, StreamConfig, SupportedBufferSize, SupportedStreamConfig};
use soundferry_core::*;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

const MAC: bool = cfg!(target_os = "macos");
/// Free third-party drivers that pass a playback device's sound to a microphone.
const CABLE: &str = if MAC { "BlackHole" } else { "CABLE Input" };

pub struct Backend;

impl Backend {
    pub fn new() -> Self {
        Self
    }
}

enum Follow {
    Nothing,
    DefaultOutput(Option<(DeviceId, u32)>),
    DefaultInput(Option<(DeviceId, u32)>),
}

// With the sample rate, because another app changing it can silence a stream.
fn default_out() -> Option<(DeviceId, u32)> {
    let d = cpal::default_host().default_output_device()?;
    Some((d.id().ok()?, d.default_output_config().ok()?.sample_rate()))
}
fn default_in() -> Option<(DeviceId, u32)> {
    let d = cpal::default_host().default_input_device()?;
    Some((d.id().ok()?, d.default_input_config().ok()?.sample_rate()))
}

struct Stream {
    _stream: cpal::Stream,
    lost: Arc<AtomicBool>,
    follow: Follow,
}

impl AudioStream for Stream {
    fn needs_restart(&self) -> bool {
        self.lost.load(Relaxed)
            || match &self.follow {
                Follow::Nothing => false,
                Follow::DefaultOutput(d) => *d != default_out(),
                Follow::DefaultInput(d) => *d != default_in(),
            }
    }
}

fn by_id(id: &str) -> Result<Device> {
    let id = id.parse().ok().context("bad device name")?;
    cpal::default_host().device_by_id(&id).context("that audio device is not connected")
}

fn label(d: &Device) -> Option<(String, String)> {
    Some((d.id().ok()?.to_string(), d.description().ok()?.name().to_string()))
}

fn config(c: &SupportedStreamConfig, low: bool) -> StreamConfig {
    let want = if low { 128 } else { 512 };
    let size = match c.buffer_size() {
        // Windows picks its own engine period, which is already short.
        _ if !MAC => BufferSize::Default,
        SupportedBufferSize::Range { min, max } => BufferSize::Fixed(want.clamp(*min, *max)),
        SupportedBufferSize::Unknown => BufferSize::Default,
    };
    StreamConfig { channels: c.channels(), sample_rate: c.sample_rate(), buffer_size: size }
}

fn on_error(lost: Arc<AtomicBool>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| {
        // These three leave the stream running.
        if !matches!(e.kind(), ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
            eprintln!("audio stream stopped: {e}");
            lost.store(true, Relaxed);
        }
    }
}

impl AudioBackend for Backend {
    fn open_capture(&self, src: &CaptureSource, _rate: u32, low: bool, mut cb: CaptureFn) -> Result<Box<dyn AudioStream>> {
        let host = cpal::default_host();
        let (dev, follow) = match src {
            CaptureSource::System => (host.default_output_device().context("there is no output device")?, Follow::DefaultOutput(default_out())),
            CaptureSource::SystemSilent => bail!("only available on Linux; turn this computer's volume down instead"),
            CaptureSource::Microphone => (host.default_input_device().context("there is no microphone")?, Follow::DefaultInput(default_in())),
            CaptureSource::Device(d) => (by_id(d)?, Follow::Nothing),
        };
        let system = *src == CaptureSource::System;
        if MAC && system && dev.supports_input() {
            // Core Audio would hand us this device's microphone instead of what
            // it is playing. Never send a microphone the user did not choose.
            bail!("the current output is also a microphone, so its sound can't be captured; switch the Mac's output to the built-in speakers or BlackHole");
        }
        let cfg = if system { dev.default_output_config() } else { dev.default_input_config() }.context("reading the device format")?;
        let sc = config(&cfg, low);
        let (ch, rate) = (sc.channels as usize, sc.sample_rate);
        let lost = Arc::new(AtomicBool::new(false));
        let mut buf = Vec::<f32>::with_capacity(8192);
        let run = move |data: &[f32], _: &cpal::InputCallbackInfo| {
            buf.clear();
            for f in data.chunks_exact(ch) {
                buf.push(f[0]);
                buf.push(f[if ch > 1 { 1 } else { 0 }]);
            }
            cb(&buf, rate);
        };
        if cfg.sample_format() != SampleFormat::F32 {
            bail!("unexpected device format {:?}", cfg.sample_format());
        }
        let stream = dev.build_input_stream(sc, run, on_error(lost.clone()), None)
            .context(if MAC {
                concat!("macOS refused; allow ", env!("BRAND_NAME"), " under System Settings > Privacy & Security (system sound needs macOS 14.6 or newer)")
            } else {
                "Windows refused; for a microphone, check Settings > Privacy & security > Microphone"
            })?;
        stream.play()?;
        Ok(Box::new(Stream { _stream: stream, lost, follow }))
    }

    fn open_playback(&self, dst: &PlaybackTarget, _rate: u32, low: bool, mut cb: PlaybackFn) -> Result<Box<dyn AudioStream>> {
        let host = cpal::default_host();
        let (dev, follow) = match dst {
            PlaybackTarget::Default => (host.default_output_device().context("there is no output device")?, Follow::DefaultOutput(default_out())),
            PlaybackTarget::VirtualMic => bail!("install {} and choose it as the output", if MAC { "BlackHole" } else { "VB-CABLE" }),
            PlaybackTarget::Device(d) => (by_id(d)?, Follow::Nothing),
        };
        let cfg = dev.default_output_config().context("reading the device format")?;
        let sc = config(&cfg, low);
        let (ch, rate) = (sc.channels as usize, sc.sample_rate);
        let lost = Arc::new(AtomicBool::new(false));
        let mut buf = Vec::<f32>::with_capacity(8192);
        let run = move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
            buf.resize(out.len() / ch * 2, 0.0);
            cb(&mut buf, rate);
            for (o, s) in out.chunks_exact_mut(ch).zip(buf.chunks_exact(2)) {
                if ch == 1 {
                    o[0] = ((s[0] + s[1]) * 0.5).clamp(-1.0, 1.0);
                } else {
                    o.fill(0.0);
                    o[0] = s[0].clamp(-1.0, 1.0);
                    o[1] = s[1].clamp(-1.0, 1.0);
                }
            }
        };
        let stream = dev.build_output_stream(sc, run, on_error(lost.clone()), None).context("opening the output")?;
        stream.play()?;
        Ok(Box::new(Stream { _stream: stream, lost, follow }))
    }

    fn capture_sources(&self) -> Vec<(CaptureSource, String)> {
        let mut v = vec![
            (CaptureSource::System, crate::tr("Everything this computer plays", "Dźwięk systemowy").to_string()),
            (CaptureSource::Microphone, crate::tr("Default microphone", "Domyślny mikrofon").to_string()),
        ];
        if let Ok(l) = cpal::default_host().input_devices() {
            v.extend(l.filter_map(|d| label(&d)).map(|(id, n)| (CaptureSource::Device(id), n)));
        }
        v
    }

    fn playback_targets(&self) -> Vec<(PlaybackTarget, String)> {
        let mut v = vec![(PlaybackTarget::Default, crate::tr("Default speakers", "Domyślne głośniki").to_string())];
        if let Ok(l) = cpal::default_host().output_devices() {
            v.extend(l.filter_map(|d| label(&d)).map(|(id, n)| {
                let n = if n.contains(CABLE) { format!("{n} (microphone for other apps)") } else { n };
                (PlaybackTarget::Device(id), n)
            }));
        }
        v
    }
}
