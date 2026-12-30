//! SoundFerry core: everything except the OS audio APIs and the user interface.
pub mod audio;
pub mod codec;
pub mod crypto;
pub mod dsp;
pub mod jitter;
pub mod node;
mod session;

pub use audio::*;
pub use codec::{preset, Codec, StreamCfg, DEFAULT_PRESET, PRESETS};
pub use jitter::LatencyMode;
pub use node::*;
pub use session::SessionStatus;

pub const DEFAULT_PORT: u16 = 48800;
