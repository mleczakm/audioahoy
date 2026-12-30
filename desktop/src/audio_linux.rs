//! Linux audio over the PulseAudio protocol, which PipeWire also speaks.
//!
//! Streams always open at the device's own sample rate in 32-bit float, so the
//! sound server never resamples; the core does it once, at higher quality.
use anyhow::{bail, ensure, Context, Result};
use futures::executor::block_on;
use parking_lot::Mutex;
use pulseaudio::{protocol as pa, AsPlaybackSource, Client, PlaybackStream, RecordStream};
use soundferry_core::*;
use std::ffi::CString;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Weak};

const SPEAKER: &str = concat!(env!("BRAND_SLUG"), "_speaker");
const MIC_SINK: &str = concat!(env!("BRAND_SLUG"), "_mic_sink");
const MIC: &str = concat!(env!("BRAND_SLUG"), "_mic");

pub struct Backend {
    speaker: Mutex<Weak<SilentSpeaker>>,
    mic: Mutex<Option<Modules>>,
}

fn connect() -> Result<Client> {
    Client::from_env(std::ffi::CStr::from_bytes_with_nul(concat!(env!("BRAND_NAME"), "\0").as_bytes()).unwrap()).context("no PipeWire or PulseAudio server is running")
}

fn pactl(args: &[&str]) -> Result<String> {
    let o = Command::new("pactl").args(args).output().context("the 'pactl' command is missing (install pulseaudio-utils)")?;
    ensure!(o.status.success(), "pactl {}: {}", args[0], String::from_utf8_lossy(&o.stderr).trim());
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Loaded sound-server modules, unloaded on drop.
struct Modules(Vec<String>);

impl Modules {
    fn load(&mut self, args: &[&str]) -> Result<()> {
        let mut a = vec!["load-module"];
        a.extend(args);
        self.0.push(pactl(&a)?);
        Ok(())
    }
}

impl Drop for Modules {
    fn drop(&mut self) {
        // After a sound server restart these numbers may belong to other
        // modules, so check that each one is still ours.
        let list = pactl(&["list", "short", "modules"]).unwrap_or_default();
        let ours = |id: &str| list.lines().any(|l| l.split_whitespace().next() == Some(id) && l.contains(concat!(env!("BRAND_SLUG"), "_")));
        for id in self.0.iter().rev().filter(|id| ours(id)) {
            let _ = pactl(&["unload-module", id]);
        }
    }
}

/// A sink that goes nowhere, made the default while in use so that the
/// computer itself stays quiet.
struct SilentSpeaker {
    previous: String,
    _modules: Modules,
}

impl SilentSpeaker {
    fn new() -> Result<Self> {
        let previous = pactl(&["get-default-sink"])?;
        let mut m = Modules(vec![]);
        m.load(&["module-null-sink", &format!("sink_name={SPEAKER}"), "rate=48000", "channels=2", "format=float32le",
            concat!("sink_properties=device.description=", env!("BRAND_NAME"))])?;
        pactl(&["set-default-sink", SPEAKER])?;
        Ok(Self { previous, _modules: m })
    }
}

impl Drop for SilentSpeaker {
    fn drop(&mut self) {
        // Leave it alone if the user has since picked something else.
        if pactl(&["get-default-sink"]).is_ok_and(|d| d == SPEAKER) {
            let _ = pactl(&["set-default-sink", &self.previous]);
        }
    }
}

fn another_copy_running() -> bool {
    let me = std::process::id().to_string();
    std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|e| {
        let pid = e.file_name();
        pid.to_string_lossy().starts_with(|c: char| c.is_ascii_digit())
            && *pid != *me
            && std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == env!("BRAND_SLUG"))
    })
}

impl Backend {
    pub fn new() -> Self {
        // Clean up after a crash, unless the devices belong to another copy
        // that is still running.
        if let (false, Ok(list)) = (another_copy_running(), pactl(&["list", "short", "modules"])) {
            for l in list.lines().filter(|l| l.contains(concat!(env!("BRAND_SLUG"), "_"))).collect::<Vec<_>>().into_iter().rev() {
                if let Some(id) = l.split_whitespace().next() {
                    let _ = pactl(&["unload-module", id]);
                }
            }
        }
        Self { speaker: Mutex::new(Weak::new()), mic: Mutex::new(None) }
    }

    fn silent_speaker(&self) -> Result<Arc<SilentSpeaker>> {
        let mut w = self.speaker.lock();
        if let Some(s) = w.upgrade() {
            return Ok(s);
        }
        let s = Arc::new(SilentSpeaker::new()?);
        *w = Arc::downgrade(&s);
        Ok(s)
    }

    fn ensure_mic(&self) -> Result<()> {
        let mut mic = self.mic.lock();
        let there = connect().is_ok_and(|c| block_on(c.sink_info_by_name(cstr(MIC_SINK).unwrap())).is_ok());
        if mic.is_none() || !there {
            *mic = None;
            let mut m = Modules(vec![]);
            m.load(&["module-null-sink", &format!("sink_name={MIC_SINK}"), "rate=48000", "channels=2", "format=float32le",
                concat!("sink_properties=device.description=", env!("BRAND_NAME"), "-Input")])?;
            m.load(&["module-remap-source", &format!("master={MIC_SINK}.monitor"), &format!("source_name={MIC}"),
                concat!("source_properties=device.description=", env!("BRAND_NAME"), "-Microphone")])?;
            *mic = Some(m);
        }
        Ok(())
    }
}

enum Pulse {
    Record { _s: RecordStream },
    Play { _s: PlaybackStream },
}

struct Stream {
    _stream: Pulse,
    client: Client,
    /// The default sink when a "whatever is playing" capture was opened.
    follows: Option<Option<CString>>,
    lost: Arc<AtomicBool>,
    _speaker: Option<Arc<SilentSpeaker>>,
}

impl AudioStream for Stream {
    fn needs_restart(&self) -> bool {
        if self.lost.load(Relaxed) {
            return true;
        }
        match block_on(self.client.server_info()) {
            Err(_) => true, // the sound server went away
            Ok(i) => self.follows.as_ref().is_some_and(|d| *d != i.default_sink_name),
        }
    }
}

/// Sets a flag when dropped, which happens when the server kills the stream.
struct Alarm(Arc<AtomicBool>);
impl Drop for Alarm {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

fn spec(rate: u32) -> pa::SampleSpec {
    pa::SampleSpec { format: pa::SampleFormat::Float32Le, channels: 2, sample_rate: rate }
}

fn cstr(s: &str) -> Result<CString> {
    CString::new(s).context("bad device name")
}

impl AudioBackend for Backend {
    fn open_capture(&self, src: &CaptureSource, _rate: u32, low: bool, mut cb: CaptureFn) -> Result<Box<dyn AudioStream>> {
        let speaker = if *src == CaptureSource::SystemSilent { Some(self.silent_speaker()?) } else { None };
        let client = connect()?;
        let default_sink = block_on(client.server_info())?.default_sink_name;
        let (name, follows) = match src {
            CaptureSource::System => {
                let sink = default_sink.clone().context("there is no output device")?;
                (cstr(&format!("{}.monitor", sink.to_string_lossy()))?, Some(default_sink))
            }
            CaptureSource::SystemSilent => (cstr(&format!("{SPEAKER}.monitor"))?, None),
            CaptureSource::Microphone => (pa::DEFAULT_SOURCE.to_owned(), None),
            CaptureSource::Device(d) => (cstr(d)?, None),
        };
        let info = block_on(client.source_info_by_name(name)).context("input device not found")?;
        let rate = info.sample_spec.sample_rate;
        let frames = rate * if low { 5 } else { 10 } / 1000;
        let lost = Arc::new(AtomicBool::new(false));
        let alarm = Alarm(lost.clone());
        let mut buf = Vec::<f32>::with_capacity(8192);
        let mut partial = Vec::<u8>::new();
        let params = pa::RecordStreamParams {
            sample_spec: spec(rate),
            channel_map: pa::ChannelMap::stereo(),
            source_index: Some(info.index),
            cvolume: Some(pa::ChannelVolume::norm(2)),
            buffer_attr: pa::stream::BufferAttr {
                max_length: u32::MAX,
                fragment_size: frames * 8,
                ..Default::default()
            },
            // If this device goes away, end the stream so that it is reopened,
            // instead of letting the server move it to some other device.
            flags: pa::stream::StreamFlags { adjust_latency: true, no_move: true, ..Default::default() },
            ..Default::default()
        };
        let s = block_on(client.create_record_stream(params, move |data: &[u8]| {
            let _ = &alarm;
            buf.clear();
            // The server may split a frame across two deliveries.
            partial.extend_from_slice(data);
            let whole = partial.len() / 8 * 8;
            buf.extend(partial[..whole].chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())));
            partial.drain(..whole);
            cb(&buf, rate);
        })).context("opening the input")?;
        Ok(Box::new(Stream { _stream: Pulse::Record { _s: s }, client, follows, lost, _speaker: speaker }))
    }

    fn open_playback(&self, dst: &PlaybackTarget, _rate: u32, low: bool, mut cb: PlaybackFn) -> Result<Box<dyn AudioStream>> {
        self.prepare_playback(dst)?;
        let client = connect()?;
        let name = match dst {
            PlaybackTarget::Default => pa::DEFAULT_SINK.to_owned(),
            PlaybackTarget::VirtualMic => cstr(MIC_SINK)?,
            PlaybackTarget::Device(d) => cstr(d)?,
        };
        let info = block_on(client.sink_info_by_name(name.clone())).context("output device not found")?;
        let rate = info.sample_spec.sample_rate;
        let target = rate * if low { 12 } else { 30 } / 1000;
        let lost = Arc::new(AtomicBool::new(false));
        let alarm = Alarm(lost.clone());
        let mut buf = Vec::<f32>::with_capacity(16384);
        let params = pa::PlaybackStreamParams {
            sample_spec: spec(rate),
            channel_map: pa::ChannelMap::stereo(),
            sink_index: None,
            sink_name: Some(name),
            cvolume: Some(pa::ChannelVolume::norm(2)),
            buffer_attr: pa::stream::BufferAttr {
                max_length: u32::MAX,
                target_length: target * 8,
                pre_buffering: u32::MAX,
                minimum_request_length: target / 4 * 8,
                ..Default::default()
            },
            // A chosen device is kept to. "Default" follows the server's choice.
            flags: pa::stream::StreamFlags { adjust_latency: true, no_move: *dst != PlaybackTarget::Default, ..Default::default() },
            ..Default::default()
        };
        let source = move |out: &mut [u8]| {
            let _ = &alarm;
            let n = out.len() / 8 * 2;
            buf.resize(n, 0.0);
            cb(&mut buf, rate);
            for (o, s) in out.chunks_exact_mut(4).zip(&buf) {
                o.copy_from_slice(&s.clamp(-1.0, 1.0).to_le_bytes());
            }
            n * 4
        };
        let s = block_on(client.create_playback_stream(params, source.as_playback_source())).context("opening the output")?;
        Ok(Box::new(Stream { _stream: Pulse::Play { _s: s }, client, follows: None, lost, _speaker: None }))
    }

    fn capture_sources(&self) -> Vec<(CaptureSource, String)> {
        let mut v = vec![
            (CaptureSource::System, crate::tr("Everything this computer plays", "Dźwięk systemowy").to_string()),
            (CaptureSource::SystemSilent, crate::tr("Everything, and mute this computer", "Dźwięk systemowy z wyciszeniem komputera").to_string()),
            (CaptureSource::Microphone, crate::tr("Default microphone", "Domyślny mikrofon").to_string()),
        ];
        if let Ok(l) = connect().and_then(|c| Ok(block_on(c.list_sources())?)) {
            v.extend(l.into_iter().filter_map(|s| {
                let id = s.name.to_string_lossy().into_owned();
                let label = s.description.map_or(id.clone(), |d| d.to_string_lossy().into_owned());
                (!id.starts_with(concat!(env!("BRAND_SLUG"), "_"))).then(|| (CaptureSource::Device(id), label))
            }));
        }
        v
    }

    fn playback_targets(&self) -> Vec<(PlaybackTarget, String)> {
        let mut v = vec![
            (PlaybackTarget::Default, crate::tr("Default speakers", "Domyślne głośniki").to_string()),
            (PlaybackTarget::VirtualMic, crate::tr("Virtual microphone for other apps", "Wirtualny mikrofon dla aplikacji").to_string()),
        ];
        if let Ok(l) = connect().and_then(|c| Ok(block_on(c.list_sinks())?)) {
            v.extend(l.into_iter().filter_map(|s| {
                let id = s.name.to_string_lossy().into_owned();
                let label = s.description.map_or(id.clone(), |d| d.to_string_lossy().into_owned());
                (!id.starts_with(concat!(env!("BRAND_SLUG"), "_"))).then(|| (PlaybackTarget::Device(id), label))
            }));
        }
        v
    }

    fn shutdown(&self) {
        *self.mic.lock() = None;
    }

    fn prepare_playback(&self, dst: &PlaybackTarget) -> Result<()> {
        if *dst == PlaybackTarget::VirtualMic {
            if let Err(e) = self.ensure_mic() {
                bail!("creating the virtual microphone: {e:#}");
            }
        }
        Ok(())
    }
}
