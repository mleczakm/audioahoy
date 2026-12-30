//! SoundFerry core: everything except the OS audio APIs and the user interface.
pub mod audio;
mod audio_io;
pub mod codec;
pub mod crypto;
pub mod dsp;
pub mod jitter;
pub mod node;
mod session;
#[cfg(feature = "web")]
pub mod web;

pub use audio::*;
pub use codec::{preset, Codec, StreamCfg, DEFAULT_PRESET, PRESETS};
pub use jitter::LatencyMode;
pub use node::*;
pub use session::SessionStatus;

pub const DEFAULT_PORT: u16 = 48800;
pub const DEFAULT_WEB_PORT: u16 = 48801;
