// No console window behind the app on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg_attr(target_os = "linux", path = "audio_linux.rs")]
#[cfg_attr(not(target_os = "linux"), path = "audio_cpal.rs")]
mod audio;
mod gui;

const PLAYER: &str = concat!("https://mleczakm.github.io/aplikacje/", env!("BRAND_SLUG"), "/app/");

fn tr(en: &'static str, pl: &'static str) -> &'static str {
    if env!("BRAND_LOCALE") == "pl" { pl } else { en }
}
mod settings;

use anyhow::{bail, Context, Result};
use settings::Settings;
use soundferry_core::*;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

const HELP: &str = "{name}: send sound between your devices over the local network

  {cmd}                    open the window
  {cmd} host               let other devices connect
      --share system|silent|mic|none|DEVICE   what they hear (default: system)
      --play default|mic|none|DEVICE          where their audio goes (default: none)
      --pin CODE                ask for a code (default: none needed)
      --web yes|no              let browsers connect by link (default: yes)
  {cmd} connect ADDRESS
      --pin CODE                if the other device asks for one
      --listen yes|no           hear the other device (default: yes)
      --output default|mic|DEVICE
      --talk mic|system|silent|DEVICE         send this computer's audio too
      --switch yes|no           if it goes away, move to another source used before
                                (default: yes)
      --quality 1-6             see '{cmd} devices' (default: 2)
  {cmd} scan               find devices on this network
  {cmd} devices            list audio devices and quality levels

  Options for host and connect:
      --latency low|balanced|stable|roaming   (default: balanced)
      --name NAME   --port N   --stats

In --play and --output, 'mic' is a virtual microphone other apps can use (Linux).";

fn source(s: &str) -> Option<CaptureSource> {
    match s {
        "none" => None,
        "system" => Some(CaptureSource::System),
        "silent" => Some(CaptureSource::SystemSilent),
        "mic" => Some(CaptureSource::Microphone),
        d => Some(CaptureSource::Device(d.into())),
    }
}

fn target(s: &str) -> Option<PlaybackTarget> {
    match s {
        "none" => None,
        "default" => Some(PlaybackTarget::Default),
        "mic" => Some(PlaybackTarget::VirtualMic),
        d => Some(PlaybackTarget::Device(d.into())),
    }
}

/// Lets the commands print when run from a terminal.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    const PARENT: u32 = u32::MAX;
    unsafe { AttachConsole(PARENT) };
}

fn main() -> Result<()> {
    #[cfg(windows)]
    attach_console();
    let mut args = std::env::args().skip(1);
    let cmd = args.next();
    let help = || HELP.replace("{name}", env!("BRAND_NAME")).replace("{cmd}", env!("BRAND_SLUG"));
    let backend: Arc<dyn AudioBackend> = match cmd.as_deref() {
        Some("-h" | "--help" | "help") => {
            println!("{}", help());
            return Ok(());
        }
        Some("--version") => {
            println!("{} {}", env!("BRAND_SLUG"), env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        None | Some("host" | "connect" | "scan" | "devices") => Arc::new(audio::Backend::new()),
        Some(c) => bail!("unknown command '{c}'\n\n{}", help()),
    };
    let Some(cmd) = cmd else {
        return gui::run(backend);
    };

    let mut s = Settings::load();
    // The command line starts from fixed defaults, not from the window's state.
    s.share_on = cmd == "host";
    s.share = CaptureSource::System;
    s.accept_on = false;
    s.code_on = false;
    s.addr_pin.clear();
    s.listen = true;
    s.talk = false;
    s.output = PlaybackTarget::Default;
    s.quality = DEFAULT_PRESET;
    s.latency = LatencyMode::Balanced;
    let (mut port, mut stats) = (if cmd == "host" { DEFAULT_PORT } else { 0 }, false);
    while let Some(a) = args.next() {
        if a == "--stats" {
            stats = true;
            continue;
        }
        if !a.starts_with("--") && cmd == "connect" {
            s.addr = a;
            continue;
        }
        let v = args.next().with_context(|| format!("{a} needs a value"))?;
        match a.as_str() {
            "--share" => (s.share_on, s.share) = source(&v).map_or((false, CaptureSource::System), |x| (true, x)),
            "--play" => (s.accept_on, s.play) = target(&v).map_or((false, PlaybackTarget::Default), |x| (true, x)),
            "--output" => s.output = target(&v).context("--output can't be none")?,
            "--listen" => s.listen = v == "yes",
            "--talk" => (s.talk, s.talk_source) = (true, source(&v).context("--talk can't be none")?),
            "--quality" => s.quality = v.parse::<usize>().ok().filter(|q| (1..=PRESETS.len()).contains(q)).context("--quality is 1 to 6")? - 1,
            "--latency" => s.latency = match v.as_str() {
                "low" => LatencyMode::Low,
                "balanced" => LatencyMode::Balanced,
                "stable" => LatencyMode::Stable,
                "roaming" => LatencyMode::Roaming,
                _ => bail!("--latency is low, balanced, stable or roaming"),
            },
            "--pin" => { s.code_on = true; s.pin = v.clone(); s.addr_pin = v }
            "--switch" => s.auto_switch = v == "yes",
            "--web" => s.web_on = v == "yes",
            "--name" => s.name = v,
            "--port" => port = v.parse().context("--port needs a number")?,
            _ => bail!("unknown option {a}\n\n{}", help()),
        }
    }

    if cmd == "devices" {
        println!("Inputs");
        backend.capture_sources().iter().for_each(|(c, l)| println!("  {l}{}", if let CaptureSource::Device(d) = c { format!("\n      {d}") } else { String::new() }));
        println!("\nOutputs");
        backend.playback_targets().iter().for_each(|(c, l)| println!("  {l}{}", if let PlaybackTarget::Device(d) = c { format!("\n      {d}") } else { String::new() }));
        println!("\nQuality");
        PRESETS.iter().enumerate().for_each(|(i, p)| println!("  {}  {}", i + 1, p.label));
        return Ok(());
    }

    let node = Node::start(backend, s.node_config(), port)?;
    node.set_known(s.known.clone());
    if cmd == "scan" {
        for _ in 0..3 {
            node.scan();
            std::thread::sleep(Duration::from_millis(500));
        }
        let peers = node.status().peers;
        if peers.is_empty() {
            println!("No devices found.");
        }
        peers.iter().for_each(|p| println!("{}  {}", p.addr, p.name));
        return Ok(());
    }
    let quit = Arc::new(AtomicBool::new(false));
    let q = quit.clone();
    ctrlc::set_handler(move || q.store(true, Relaxed))?;
    if cmd == "host" {
        println!("{} is ready on port {}. {}", s.name, node.port(), if s.code_on { format!("Code: {}", s.pin) } else { "No code needed".into() });
        if let (Some(id), Some(port), Some(ip)) = (s.node_config().web, node.status().web_port, local_ip()) {
            println!("In a browser: {}", id.link(PLAYER, ip, port));
        }
    } else {
        node.connect(s.request())?;
    }
    let mut shown = None;
    let mut result = Ok(());
    while !quit.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(500));
        let st = node.status();
        if st.known != s.known {
            // Load again first: the window may have saved changes meanwhile.
            s.known = st.known.clone();
            let mut saved = Settings::load();
            saved.known = s.known.clone();
            saved.save();
        }
        if cmd == "connect" && shown != Some(st.link) {
            shown = Some(st.link);
            println!("{:?}", st.link);
            if st.link == LinkState::Failed {
                result = Err(anyhow::anyhow!(st.message.clone().unwrap_or_default()));
                break;
            }
        }
        if stats {
            println!("{}", serde_json::to_string(&st.sessions)?);
        }
    }
    node.shutdown();
    std::thread::sleep(Duration::from_millis(50));
    result
}
