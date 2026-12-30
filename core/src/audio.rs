//! The interface each platform implements. All audio is interleaved stereo `f32`.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureSource {
    /// Everything the machine is playing.
    System,
    /// Everything the machine is playing, with its own speakers silenced (Linux).
    SystemSilent,
    /// Default microphone.
    Microphone,
    /// A specific device, by the backend's own identifier.
    Device(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackTarget {
    Default,
    /// Shows up as a microphone in other apps (Linux).
    VirtualMic,
    Device(String),
}

/// Called with interleaved stereo samples and their sample rate.
pub type CaptureFn = Box<dyn FnMut(&[f32], u32) + Send>;
/// Fills an interleaved stereo buffer, given the device sample rate.
pub type PlaybackFn = Box<dyn FnMut(&mut [f32], u32) + Send>;

/// An open stream. Dropping it stops the audio.
pub trait AudioStream: Send {
    /// True once the stream needs reopening: device unplugged, default device
    /// changed, audio server restarted. Polled about once a second.
    fn needs_restart(&self) -> bool {
        false
    }
}

pub trait AudioBackend: Send + Sync + 'static {
    /// `rate` is a preference; the callback is told the real one.
    fn open_capture(&self, src: &CaptureSource, rate: u32, low_latency: bool, cb: CaptureFn)
        -> anyhow::Result<Box<dyn AudioStream>>;
    fn open_playback(&self, dst: &PlaybackTarget, rate: u32, low_latency: bool, cb: PlaybackFn)
        -> anyhow::Result<Box<dyn AudioStream>>;
    fn capture_sources(&self) -> Vec<(CaptureSource, String)>;
    fn playback_targets(&self) -> Vec<(PlaybackTarget, String)>;
    /// Make a target visible to other apps before any stream is open.
    fn prepare_playback(&self, _dst: &PlaybackTarget) -> anyhow::Result<()> {
        Ok(())
    }
    /// Undo anything `prepare_playback` set up. Called when the app exits.
    fn shutdown(&self) {}
}
