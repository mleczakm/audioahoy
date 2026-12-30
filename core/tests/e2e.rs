//! Two real nodes talking over UDP on this machine, with pretend sound cards
//! and, in some tests, a deliberately bad network in between.
use parking_lot::Mutex;
use soundferry_core::*;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Fake {
    heard: Arc<Mutex<Vec<f32>>>,
    /// While set, open streams go quiet without reporting an error. Streams
    /// opened afterwards work.
    freeze: Arc<Mutex<Option<Instant>>>,
}

fn frozen(f: &Mutex<Option<Instant>>, opened: Instant) -> bool {
    f.lock().is_some_and(|t| opened < t)
}
struct Handle(Arc<AtomicBool>);
impl AudioStream for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        self.0.store(true, Relaxed);
    }
}

/// Calls `f` with a frame count at real-time pace until stopped.
fn paced(rate: u32, block: usize, mut f: impl FnMut(usize) + Send + 'static) -> Box<dyn AudioStream> {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    std::thread::spawn(move || {
        let (t0, mut done) = (Instant::now(), 0usize);
        while !s.load(Relaxed) {
            let due = (t0.elapsed().as_secs_f64() * rate as f64) as usize;
            while done + block <= due {
                f(block);
                done += block;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    Box::new(Handle(stop))
}

impl AudioBackend for Fake {
    fn open_capture(&self, src: &CaptureSource, rate: u32, _: bool, mut cb: CaptureFn) -> anyhow::Result<Box<dyn AudioStream>> {
        let hz = if *src == CaptureSource::Microphone { 440.0 } else { 1000.0 };
        let mut n = 0u64;
        let (freeze, opened) = (self.freeze.clone(), Instant::now());
        Ok(paced(rate, 240, move |frames| {
            if frozen(&freeze, opened) { return; }
            let b: Vec<f32> = (0..frames).flat_map(|_| {
                let v = (n as f64 * hz * std::f64::consts::TAU / rate as f64).sin() as f32 * 0.5;
                n += 1;
                [v, v]
            }).collect();
            cb(&b, rate);
        }))
    }
    fn open_playback(&self, _: &PlaybackTarget, _: u32, _: bool, mut cb: PlaybackFn) -> anyhow::Result<Box<dyn AudioStream>> {
        let heard = self.heard.clone();
        let (freeze, opened) = (self.freeze.clone(), Instant::now());
        Ok(paced(48_000, 192, move |frames| {
            if frozen(&freeze, opened) { return; }
            let mut b = vec![0.0; frames * 2];
            cb(&mut b, 48_000);
            heard.lock().extend(b);
        }))
    }
    fn capture_sources(&self) -> Vec<(CaptureSource, String)> { vec![] }
    fn playback_targets(&self) -> Vec<(PlaybackTarget, String)> { vec![] }
}

fn node(name: &str, pin: &str, host: bool) -> (Arc<Node>, Arc<Mutex<Vec<f32>>>) {
    let (n, h, _) = node_with_freeze(name, pin, host);
    (n, h)
}

type Freeze = Arc<Mutex<Option<Instant>>>;

fn node_with_freeze(name: &str, pin: &str, host: bool) -> (Arc<Node>, Arc<Mutex<Vec<f32>>>, Freeze) {
    let b = Fake::default();
    let freeze = b.freeze.clone();
    let heard = b.heard.clone();
    let host = HostConfig {
        share: host.then_some(CaptureSource::System),
        play: host.then_some(PlaybackTarget::Default),
        latency: LatencyMode::Balanced,
    };
    (Node::start(Arc::new(b), NodeConfig { name: name.into(), pin: pin.into(), host, web: None }, 0).unwrap(), heard, freeze)
}

fn request(port: u16, pin: &str, codec: Codec, mode: LatencyMode) -> ConnectRequest {
    ConnectRequest {
        addr: format!("127.0.0.1:{port}"),
        pin: pin.into(),
        listen: Some(StreamCfg::new(codec, 48_000, 256_000, mode.is_low())),
        playback: PlaybackTarget::Default,
        talk: None,
        latency: mode,
    }
}

fn wait(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(secs), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Dominant pitch by counting rising zero crossings.
fn pitch(b: &[f32]) -> f64 {
    let l: Vec<f32> = b.iter().step_by(2).copied().collect();
    l.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64 / (l.len() as f64 / 48_000.0)
}

/// Forwards UDP both ways, dropping a share of packets and delaying the rest.
fn bad_network(to: u16, loss: f64, delay_ms: std::ops::Range<u64>) -> (u16, Arc<AtomicBool>) {
    let front = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
    let back = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
    let port = front.local_addr().unwrap().port();
    let client: Arc<Mutex<Option<SocketAddr>>> = Default::default();
    let cut = Arc::new(AtomicBool::new(false));
    for down in [false, true] {
        let (rx, tx) = if down { (back.clone(), front.clone()) } else { (front.clone(), back.clone()) };
        let (client, cut, delay) = (client.clone(), cut.clone(), delay_ms.clone());
        let q: Arc<Mutex<Vec<(Instant, Vec<u8>)>>> = Default::default();
        let q2 = q.clone();
        let c2 = client.clone();
        std::thread::spawn(move || {
            let mut b = [0u8; 2048];
            loop {
                let Ok((n, from)) = rx.recv_from(&mut b) else { continue };
                if !down { *client.lock() = Some(from); }
                if cut.load(Relaxed) || rand::random::<f64>() < loss { continue; }
                let d = Duration::from_micros(rand::random::<u64>() % ((delay.end - delay.start) * 1000) + delay.start * 1000);
                q.lock().push((Instant::now() + d, b[..n].to_vec()));
            }
        });
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_micros(300));
            let now = Instant::now();
            let mut q = q2.lock();
            let mut i = 0;
            while i < q.len() {
                if q[i].0 <= now {
                    let (_, p) = q.remove(i);
                    let dst = if down { c2.lock().unwrap() } else { ([127, 0, 0, 1], to).into() };
                    let _ = tx.send_to(&p, dst);
                } else { i += 1; }
            }
        });
    }
    (port, cut)
}

#[test]
fn every_codec_plays() {
    for codec in [Codec::Opus, Codec::Pcm16, Codec::Pcm24, Codec::PcmF32] {
        let (h, _) = node("Host", "123456", true);
        let (c, heard) = node("Phone", "", false);
        c.connect(request(h.port(), "123456", codec, LatencyMode::Low)).unwrap();
        wait("connect", 3, || c.status().link == LinkState::Connected);
        std::thread::sleep(Duration::from_millis(2500));
        let st = c.status();
        assert_eq!(st.sessions[0].peer, "Host");
        assert_eq!(h.status().sessions[0].peer, "Phone");
        let b = heard.lock().clone();
        let hz = pitch(&b[b.len() - 96_000..]);
        assert!((hz - 1000.0).abs() < 4.0, "{codec:?} {hz} {:?}", st.sessions[0]);
        c.disconnect();
        wait("host notices", 2, || h.status().sessions.is_empty());
        h.shutdown();
        c.shutdown();
    }
}

#[test]
fn both_directions_at_once() {
    let (h, h_heard) = node("Host", "1", true);
    let (c, c_heard) = node("Phone", "", false);
    let mut r = request(h.port(), "1", Codec::Opus, LatencyMode::Balanced);
    r.talk = Some((StreamCfg::new(Codec::Opus, 48_000, 96_000, false), CaptureSource::Microphone));
    c.connect(r).unwrap();
    wait("connect", 3, || c.status().link == LinkState::Connected);
    std::thread::sleep(Duration::from_secs(3));
    for (heard, want) in [(h_heard, 440.0), (c_heard, 1000.0)] {
        let b = heard.lock().clone();
        let hz = pitch(&b[b.len() - 96_000..]);
        assert!((hz - want).abs() < 4.0, "{hz} vs {want}");
    }
    h.shutdown();
    c.shutdown();
}

#[test]
fn wrong_code_is_refused_then_locked_out() {
    let (h, _) = node("Host", "123456", true);
    let (c, _) = node("Phone", "", false);
    let mut msg = String::new();
    for i in 0..11 {
        c.connect(request(h.port(), &format!("{i}"), Codec::Opus, LatencyMode::Low)).unwrap();
        wait("failure", 5, || c.status().link == LinkState::Failed);
        msg = c.status().message.unwrap();
        if i == 0 { assert_eq!(msg, "Wrong code"); }
    }
    assert!(msg.contains("refusing"), "{msg}");
    assert!(h.status().sessions.is_empty());
    h.shutdown();
    c.shutdown();
}

#[test]
fn not_sharing_is_explained() {
    let (h, _) = node("Host", "1", false);
    let (c, _) = node("Phone", "", false);
    c.connect(request(h.port(), "1", Codec::Opus, LatencyMode::Low)).unwrap();
    wait("failure", 5, || c.status().link == LinkState::Failed);
    assert_eq!(c.status().message.unwrap(), "The other device is not sharing its audio");
    h.shutdown();
    c.shutdown();
}

#[test]
fn lost_packets_are_recovered() {
    let (h, _) = node("Host", "1", true);
    let (c, heard) = node("Phone", "", false);
    let (port, _) = bad_network(h.port(), 0.05, 1..6);
    c.connect(request(port, "1", Codec::Pcm24, LatencyMode::Balanced)).unwrap();
    wait("connect", 5, || c.status().link == LinkState::Connected);
    std::thread::sleep(Duration::from_secs(10));
    let p = c.status().sessions[0].player.unwrap();
    println!("{p:?} resent {}", h.status().sessions[0].resent);
    assert!(h.status().sessions[0].resent > 50);
    assert!((p.lost as f64) < p.packets as f64 * 0.01, "{p:?}");
    let b = heard.lock().clone();
    assert!((pitch(&b[b.len() - 96_000..]) - 1000.0).abs() < 4.0);
    h.shutdown();
    c.shutdown();
}

#[test]
fn reconnects_after_an_outage() {
    let (h, _) = node("Host", "1", true);
    let (c, heard) = node("Phone", "", false);
    let (port, cut) = bad_network(h.port(), 0.0, 1..2);
    c.connect(request(port, "1", Codec::Opus, LatencyMode::Low)).unwrap();
    wait("connect", 5, || c.status().link == LinkState::Connected);
    cut.store(true, Relaxed);
    wait("drop", 8, || c.status().link == LinkState::Reconnecting);
    cut.store(false, Relaxed);
    wait("reconnect", 10, || c.status().link == LinkState::Connected);
    // Shared build machines stall now and then, so look for one clean second
    // instead of expecting it at a fixed moment.
    let from = heard.lock().len();
    wait("clean sound", 10, || {
        let b = heard.lock();
        b.len() > from + 96_000 && (pitch(&b[b.len() - 96_000..]) - 1000.0).abs() < 4.0
    });
    h.shutdown();
    c.shutdown();
}

/// A network that goes away for a while in mid-song.
fn roam(mode: LatencyMode, gap: Duration) -> (PlayerCount, PlayerCount, bool) {
    let (h, _) = node("Host", "1", true);
    let (c, heard) = node("Phone", "", false);
    let (a, cut_a) = bad_network(h.port(), 0.0, 1..2);
    c.connect(request(a, "1", Codec::Pcm24, mode)).unwrap();
    wait("connect", 5, || c.status().link == LinkState::Connected);
    std::thread::sleep(Duration::from_secs(5));
    let count = |c: &Node| c.status().sessions.first().and_then(|s| s.player).map(|p| (p.lost, p.underruns)).unwrap();
    let before = count(&c);
    cut_a.store(true, Relaxed);
    std::thread::sleep(gap);
    cut_a.store(false, Relaxed);
    std::thread::sleep(Duration::from_secs(5));
    let after = count(&c);
    let b = heard.lock().clone();
    let ok = (pitch(&b[b.len() - 96_000..]) - 1000.0).abs() < 4.0 && c.status().link == LinkState::Connected;
    println!("{:?}", c.status().sessions[0].player);
    h.shutdown();
    c.shutdown();
    (before, after, ok)
}
type PlayerCount = (u64, u64);

#[test]
fn roaming_mode_hides_a_two_second_outage() {
    let (before, after, ok) = roam(LatencyMode::Roaming, Duration::from_secs(2));
    println!("{before:?} {after:?}");
    assert!(ok);
    assert_eq!(before, after, "nothing lost, no gap heard");
}

#[test]
fn low_delay_resumes_after_a_long_outage() {
    // Longer than the old five-second limit: the same link must carry on.
    let (_, _, ok) = roam(LatencyMode::Low, Duration::from_secs(8));
    assert!(ok);
}

#[test]
fn frozen_sound_devices_restart_by_themselves() {
    let (h, _, h_freeze) = node_with_freeze("Host", "1", true);
    let (c, heard, c_freeze) = node_with_freeze("Phone", "", false);
    c.connect(request(h.port(), "1", Codec::Pcm24, LatencyMode::Balanced)).unwrap();
    wait("connect", 5, || c.status().link == LinkState::Connected);
    for freeze in [h_freeze, c_freeze] {
        std::thread::sleep(Duration::from_secs(2));
        *freeze.lock() = Some(Instant::now());
        let from = heard.lock().len();
        wait("sound to come back", 12, || {
            let b = heard.lock();
            b.len() > from + 96_000 && (pitch(&b[b.len() - 96_000..]) - 1000.0).abs() < 4.0
        });
    }
    assert_eq!(h.status().sessions[0].restarts, 1);
    assert_eq!(c.status().sessions[0].restarts, 1);
    h.shutdown();
    c.shutdown();
}

#[test]
fn no_code_needed_unless_the_host_sets_one() {
    let (h, _) = node("Host", "", true);
    let (c, heard) = node("Phone", "", false);
    c.connect(request(h.port(), "", Codec::Pcm24, LatencyMode::Balanced)).unwrap();
    wait("connect", 3, || c.status().link == LinkState::Connected);
    std::thread::sleep(Duration::from_millis(2500));
    let b = heard.lock().clone();
    assert!((pitch(&b[b.len() - 96_000..]) - 1000.0).abs() < 4.0);
    h.shutdown();

    let expect = |host_pin: &str, typed: &str, want: &str| {
        let (h, _) = node("Host", host_pin, true);
        c.connect(request(h.port(), typed, Codec::Opus, LatencyMode::Low)).unwrap();
        wait("failure", 5, || c.status().link == LinkState::Failed);
        assert!(c.status().message.unwrap().contains(want));
        assert!(h.status().sessions.is_empty());
        h.shutdown();
    };
    expect("123456", "", "asks for a code");
    expect("", "123456", "doesn't use a code");
    c.shutdown();
}
