//! AAudio playback and microphone capture. Sound from other apps comes from
//! Kotlin, because only the Java MediaProjection API can record it.
use anyhow::{bail, Context, Result};
use ndk::audio::*;
use parking_lot::Mutex;
use soundferry_core::{AudioBackend, AudioStream as Handle, CaptureFn, CaptureSource, PlaybackFn, PlaybackTarget};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock};

static SYSTEM: LazyLock<Mutex<HashMap<u64, CaptureFn>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Interleaved stereo captured by Kotlin.
pub fn push_system(pcm: &[f32], rate: u32) {
    SYSTEM.lock().values_mut().for_each(|f| f(pcm, rate));
}

struct SystemHandle(u64);
impl Handle for SystemHandle {}
impl Drop for SystemHandle {
    fn drop(&mut self) {
        SYSTEM.lock().remove(&self.0);
    }
}

struct Stream {
    s: AudioStream,
    lost: Arc<AtomicBool>,
}
// AAudio streams may be stopped and closed from any thread, as long as it is
// not one of the stream's own callbacks. The core uses a dedicated thread.
unsafe impl Send for Stream {}

impl Handle for Stream {
    /// AAudio disconnects streams when headphones are plugged in or removed.
    fn needs_restart(&self) -> bool {
        self.lost.load(Relaxed)
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.s.request_stop();
    }
}

fn builder(low: bool, lost: &Arc<AtomicBool>) -> Result<AudioStreamBuilder> {
    let lost = lost.clone();
    // The rate is left alone on purpose: the device's own rate avoids
    // Android's resampler, and the core converts at higher quality.
    Ok(AudioStreamBuilder::new()?
        .format(AudioFormat::PCM_Float)
        .sharing_mode(if low { AudioSharingMode::Exclusive } else { AudioSharingMode::Shared })
        .performance_mode(if low { AudioPerformanceMode::LowLatency } else { AudioPerformanceMode::None })
        .error_callback(Box::new(move |_, _| lost.store(true, Relaxed))))
}

pub struct Backend;

impl AudioBackend for Backend {
    fn open_capture(&self, src: &CaptureSource, _rate: u32, _low: bool, mut cb: CaptureFn) -> Result<Box<dyn Handle>> {
        if *src == CaptureSource::System {
            let id = NEXT.fetch_add(1, Relaxed);
            SYSTEM.lock().insert(id, cb);
            return Ok(Box::new(SystemHandle(id)));
        }
        if *src != CaptureSource::Microphone {
            bail!("not available on Android");
        }
        let lost = Arc::new(AtomicBool::new(false));
        let mut buf = Vec::<f32>::with_capacity(8192);
        let s = builder(true, &lost)?
            .direction(AudioDirection::Input)
            // The preset with the least processing that every phone supports.
            .input_preset(AudioInputPreset::VoiceRecognition)
            .data_callback(Box::new(move |s, data, frames| {
                let ch = s.channel_count().max(1) as usize;
                let pcm = unsafe { std::slice::from_raw_parts(data as *const f32, frames as usize * ch) };
                buf.clear();
                for f in pcm.chunks_exact(ch) {
                    buf.extend([f[0], f[ch.min(2) - 1]]);
                }
                cb(&buf, s.sample_rate() as u32);
                AudioCallbackResult::Continue
            }))
            .open_stream()
            .context("opening the microphone")?;
        s.request_start().context("starting the microphone")?;
        Ok(Box::new(Stream { s, lost }))
    }

    fn open_playback(&self, dst: &PlaybackTarget, _rate: u32, low: bool, mut cb: PlaybackFn) -> Result<Box<dyn Handle>> {
        if *dst != PlaybackTarget::Default {
            bail!("not available on Android");
        }
        let lost = Arc::new(AtomicBool::new(false));
        let mut xruns = 0;
        let s = builder(low, &lost)?
            .direction(AudioDirection::Output)
            .channel_count(2)
            .usage(AudioUsage::Media)
            .content_type(AudioContentType::Music)
            .data_callback(Box::new(move |s, data, frames| {
                let out = unsafe { std::slice::from_raw_parts_mut(data as *mut f32, frames as usize * 2) };
                cb(out, s.sample_rate() as u32);
                out.iter_mut().for_each(|x| *x = x.clamp(-1.0, 1.0));
                // Each glitch buys one more burst of safety.
                let n = s.x_run_count();
                if n > xruns {
                    xruns = n;
                    let _ = s.set_buffer_size_in_frames(s.buffer_size_in_frames() + s.frames_per_burst());
                }
                AudioCallbackResult::Continue
            }))
            .open_stream()
            .context("opening the speaker")?;
        if low {
            let _ = s.set_buffer_size_in_frames(s.frames_per_burst() * 2);
        }
        s.request_start().context("starting the speaker")?;
        Ok(Box::new(Stream { s, lost }))
    }

    fn capture_sources(&self) -> Vec<(CaptureSource, String)> {
        vec![]
    }
    fn playback_targets(&self) -> Vec<(PlaybackTarget, String)> {
        vec![]
    }
}
