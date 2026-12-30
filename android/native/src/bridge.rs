//! Functions called from `app.soundferry.Native`. Settings and status travel
//! as JSON; only audio samples are passed as arrays.
use crate::audio::{push_system, Backend};
use anyhow::{Context, Result};
use jni::objects::{JClass, JFloatArray, JString};
use jni::sys::{jfloat, jint, jstring};
use jni::JNIEnv;
use parking_lot::Mutex;
use serde::Deserialize;
use soundferry_core::*;
use std::cell::RefCell;
use std::sync::Arc;

static NODE: Mutex<Option<Arc<Node>>> = Mutex::new(None);

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    System,
    Mic,
}

impl From<Source> for CaptureSource {
    fn from(s: Source) -> Self {
        match s {
            Source::System => CaptureSource::System,
            Source::Mic => CaptureSource::Microphone,
        }
    }
}

#[derive(Deserialize)]
struct Host {
    device: u64,
    name: String,
    pin: String,
    share: Option<Source>,
    accept: bool,
    latency: LatencyMode,
}

#[derive(Deserialize)]
struct Connect {
    addr: String,
    pin: String,
    listen: bool,
    talk: Option<Source>,
    quality: usize,
    latency: LatencyMode,
    switch: bool,
    known: Vec<Known>,
}

fn text(env: &mut JNIEnv, s: &JString) -> Result<String> {
    Ok(env.get_string(s)?.into())
}

/// Success is a null string; a failure returns the message to show.
fn report(env: &mut JNIEnv, r: Result<()>) -> jstring {
    match r {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => string(env, &format!("{e:#}")),
    }
}

fn string(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map_or(std::ptr::null_mut(), |s| s.into_raw())
}

/// Starts the node on first use, then applies the settings.
#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_configure(mut env: JNIEnv, _: JClass, json: JString) -> jstring {
    let r = (|| {
        let h: Host = serde_json::from_str(&text(&mut env, &json)?)?;
        let cfg = NodeConfig {
            device_id: h.device,
            name: h.name,
            pin: h.pin,
            web: None,
            host: HostConfig {
                share: h.share.map(Into::into),
                play: h.accept.then_some(PlaybackTarget::Default),
                latency: h.latency,
            },
        };
        let mut node = NODE.lock();
        match &*node {
            Some(n) if n.config() == cfg => Ok(()),
            Some(n) => n.set_config(cfg),
            None => {
                *node = Some(Node::start(Arc::new(Backend), cfg, DEFAULT_PORT)?);
                Ok(())
            }
        }
    })();
    report(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_connect(mut env: JNIEnv, _: JClass, json: JString) -> jstring {
    let r = (|| {
        let c: Connect = serde_json::from_str(&text(&mut env, &json)?)?;
        let cfg = preset(c.quality, c.latency.is_low());
        let node = NODE.lock().clone().context("not started")?;
        node.set_known(c.known);
        node.connect(ConnectRequest {
            addr: c.addr,
            pin: c.pin,
            listen: c.listen.then_some(cfg),
            playback: PlaybackTarget::Default,
            talk: c.talk.map(|s| (cfg, s.into())),
            latency: c.latency,
            auto_switch: c.switch,
        })
    })();
    report(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_disconnect(_: JNIEnv, _: JClass) {
    if let Some(n) = NODE.lock().clone() {
        n.disconnect();
    }
}

#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_scan(_: JNIEnv, _: JClass) {
    if let Some(n) = NODE.lock().clone() {
        n.scan();
    }
}

#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_networkChanged(_: JNIEnv, _: JClass) {
    if let Some(n) = NODE.lock().clone() {
        n.network_changed();
    }
}

/// -1 before the core has started. The core keeps ownership.
#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_socketFd(_: JNIEnv, _: JClass) -> jint {
    NODE.lock().as_ref().map_or(-1, |n| n.socket_fd())
}

#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_status(mut env: JNIEnv, _: JClass) -> jstring {
    let s = NODE.lock().clone().and_then(|n| serde_json::to_string(&n.status()).ok());
    string(&mut env, s.as_deref().unwrap_or("{}"))
}

#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_presets(mut env: JNIEnv, _: JClass) -> jstring {
    string(&mut env, &PRESETS.iter().map(|p| p.label).collect::<Vec<_>>().join("\n"))
}

#[no_mangle]
pub extern "system" fn Java_app_soundferry_Native_pushSystemAudio(env: JNIEnv, _: JClass, pcm: JFloatArray, samples: jint, rate: jint) {
    thread_local!(static BUF: RefCell<Vec<jfloat>> = const { RefCell::new(Vec::new()) });
    BUF.with_borrow_mut(|b| {
        b.resize(samples.max(0) as usize & !1, 0.0);
        if env.get_float_array_region(&pcm, 0, b).is_ok() {
            push_system(b, rate as u32);
        }
    });
}
