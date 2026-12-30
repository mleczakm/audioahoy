use rand::Rng;
use serde::{Deserialize, Serialize};
use soundferry_core::*;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: String,
    pub device_id: u64,
    pub known: Vec<Known>,
    pub auto_switch: bool,
    pub name: String,
    /// Ask others for `pin`. Off by default: this is meant for home networks.
    pub code_on: bool,
    pub pin: String,
    /// Off until the user turns it on, because no code is needed to listen.
    pub share_on: bool,
    pub share: CaptureSource,
    pub accept_on: bool,
    pub play: PlaybackTarget,
    pub addr: String,
    pub addr_pin: String,
    pub listen: bool,
    pub output: PlaybackTarget,
    pub talk: bool,
    pub talk_source: CaptureSource,
    pub quality: usize,
    pub latency: LatencyMode,
    pub volume: f32,
    pub web_on: bool,
    pub web: Option<WebIdentity>,
}

pub fn new_pin() -> String {
    format!("{:06}", rand::rngs::OsRng.gen_range(0..1_000_000))
}

impl Default for Settings {
    fn default() -> Self {
        let name = std::process::Command::new("hostname").output().ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().trim_end_matches(".local").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::tr("my_pc").into());
        Self {
            language: env!("BRAND_LOCALE").into(),
            device_id: new_device_id(),
            known: vec![],
            auto_switch: true,
            name,
            code_on: false,
            pin: new_pin(),
            share_on: false,
            share: CaptureSource::System,
            accept_on: false,
            play: if cfg!(target_os = "linux") { PlaybackTarget::VirtualMic } else { PlaybackTarget::Default },
            addr: String::new(),
            addr_pin: String::new(),
            listen: true,
            output: PlaybackTarget::Default,
            talk: false,
            talk_source: CaptureSource::Microphone,
            quality: DEFAULT_PRESET,
            latency: LatencyMode::Balanced,
            volume: 1.0,
            web_on: true,
            web: WebIdentity::generate(),
        }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        if cfg!(windows) {
            return Some(PathBuf::from(std::env::var_os("APPDATA")?).join(env!("BRAND_NAME")).join("settings.json"));
        }
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let base = if cfg!(target_os = "macos") {
            home.join("Library/Application Support")
        } else {
            std::env::var_os("XDG_CONFIG_HOME").map_or(home.join(".config"), PathBuf::from)
        };
        Some(base.join(env!("BRAND_SLUG")).join("settings.json"))
    }

    pub fn load() -> Self {
        let mut s: Self = Self::path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if s.web.is_none() {
            s.web = WebIdentity::generate();
        }
        s.save(); // keeps a freshly made code and browser key
        s
    }

    pub fn save(&self) {
        use std::io::Write;
        let Some(p) = Self::path() else { return };
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let tmp = p.with_extension("tmp");
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).truncate(true);
        // The file holds pairing codes, so keep it private to this user. On
        // Windows the AppData folder already is.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let r = open.open(&tmp)
            .and_then(|mut f| f.write_all(&serde_json::to_vec_pretty(self).unwrap()))
            .and_then(|_| std::fs::rename(&tmp, &p));
        if let Err(e) = r {
            eprintln!("could not save settings: {e}");
        }
    }

    pub fn node_config(&self) -> NodeConfig {
        NodeConfig {
            device_id: self.device_id,
            name: self.name.clone(),
            pin: if self.code_on { self.pin.clone() } else { String::new() },
            web: self.web.clone().filter(|_| self.web_on),
            host: HostConfig {
                share: self.share_on.then(|| self.share.clone()),
                play: self.accept_on.then(|| self.play.clone()),
                latency: self.latency,
            },
        }
    }

    pub fn request(&self) -> ConnectRequest {
        let cfg = preset(self.quality, self.latency.is_low());
        ConnectRequest {
            addr: self.addr.clone(),
            pin: self.addr_pin.clone(),
            listen: self.listen.then_some(cfg),
            playback: self.output.clone(),
            talk: self.talk.then(|| (cfg, self.talk_source.clone())),
            latency: self.latency,
            auto_switch: self.auto_switch,
        }
    }
}
