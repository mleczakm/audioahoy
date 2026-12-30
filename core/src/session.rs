//! One encrypted link between two devices, carrying audio in either direction.
use crate::audio::*;
use crate::codec::{Encoder, StreamCfg};
use crate::crypto::{Keys, Opener, Sealer, HEADER, TAG};
use crate::dsp::Resampler;
use crate::jitter::{LatencyMode, Player, PlayerStats};
use crate::node::{Shared, T_DATA};
use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

// Message kinds inside an encrypted packet.
const M_AUDIO: u8 = 0;
const M_START: u8 = 1;
const M_ACK: u8 = 2;
const M_NACK: u8 = 3;
const M_PING: u8 = 4;
const M_PONG: u8 = 5;
const M_BYE: u8 = 6;

/// Sent by the client once the encrypted channel is up. Directions are named
/// from the host's point of view: `down` is host to client.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Start {
    pub name: String,
    pub down: Option<StreamCfg>,
    pub up: Option<StreamCfg>,
    pub low_latency: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Ack {
    name: String,
    #[serde(default)]
    device: u64,
    error: Option<String>,
}

/// What this end does locally with each direction.
#[derive(Clone, Debug)]
pub(crate) struct LocalIo {
    pub capture: Option<CaptureSource>,
    pub playback: Option<PlaybackTarget>,
    pub latency: LatencyMode,
}

struct Missing {
    asked: Instant,
    tries: u8,
}

/// Notices when an open stream has quietly died: still open and no error, but
/// no longer delivering anything. This happens on every desktop system after
/// sleep, Bluetooth reconnects and driver hiccups, and used to be the user's
/// cue to press "refresh".
struct Watchdog {
    /// Milliseconds since the session began.
    beat: Arc<AtomicU64>,
    sound: Arc<AtomicU64>,
    opened: u64,
    stall_tries: u32,
    silence_tries: u32,
}

impl Watchdog {
    fn new() -> Self {
        Self { beat: Default::default(), sound: Default::default(), opened: 0, stall_tries: 0, silence_tries: 0 }
    }

    /// Call when the stream is (re)opened. Old callbacks keep the old counters.
    fn opened(&mut self, now: u64) -> (Arc<AtomicU64>, Arc<AtomicU64>) {
        self.beat = Arc::new(AtomicU64::new(0));
        self.sound = Arc::new(AtomicU64::new(0));
        self.opened = now;
        (self.beat.clone(), self.sound.clone())
    }

    /// Whether to reopen the stream now. `silence_counts` also treats a long run
    /// of pure digital silence as a possible fault. Reopening then costs nothing,
    /// because there is nothing to interrupt. Waits grow if it doesn't help, since
    /// the likelier explanation is that nothing is playing.
    fn stuck(&mut self, now: u64, silence_counts: bool) -> bool {
        let beat = self.beat.load(Relaxed);
        if beat > self.opened + 1_000 {
            self.stall_tries = 0;
        }
        if now.saturating_sub(beat.max(self.opened)) > 2_000 << self.stall_tries.min(4) {
            self.stall_tries += 1;
            return true;
        }
        let sound = self.sound.load(Relaxed);
        if sound > 0 {
            self.silence_tries = 0;
        }
        if silence_counts && now.saturating_sub(sound.max(self.opened)) > 10_000 << self.silence_tries.min(3) {
            self.silence_tries += 1;
            return true;
        }
        false
    }
}

/// Recently sent audio, kept so lost packets can be sent again.
struct SentRing(Vec<(u64, Vec<u8>)>);
/// More than the longest buffer, even at the highest packet rate, so that a
/// whole outage can be filled in afterwards.
const RING: usize = 4096;
/// Without word from the peer for this long, start looking for it.
const QUIET: Duration = Duration::from_millis(1200);
/// How long the encrypted link outlives a silent network.
const GIVE_UP: Duration = Duration::from_secs(60);

pub(crate) struct Session {
    pub id: u32,
    pub is_host: bool,
    pub peer: Mutex<SocketAddr>,
    pub peer_name: Mutex<String>,
    pub peer_device: Mutex<u64>,
    pub closed: AtomicBool,
    pub error: Mutex<Option<String>>,
    /// Client: the host accepted. Host: the client asked to start.
    pub live: AtomicBool,
    shared: Arc<Shared>,
    sealer: Sealer,
    opener: Mutex<Opener>,
    counter: AtomicU64,
    start: Mutex<Option<Start>>,
    start_sent: Mutex<Option<Instant>>,
    io: Mutex<LocalIo>,
    last_search: Mutex<Instant>,
    sent: Mutex<SentRing>,
    tx_seq: AtomicU64,
    tx_peak: AtomicU32,
    player: Mutex<Option<Arc<Mutex<Player>>>>,
    capture: Mutex<Option<Capture>>,
    playback: Mutex<Option<Box<dyn AudioStream>>>,
    capture_watch: Mutex<Watchdog>,
    playback_watch: Mutex<Watchdog>,
    /// Set after sleep, when streams can't be trusted.
    reopen: AtomicBool,
    restarts: AtomicU64,
    missing: Mutex<(u64, BTreeMap<u64, Missing>)>,
    last_rx: Mutex<Instant>,
    last_ping: Mutex<Instant>,
    epoch: Instant,
    /// Smoothed round trip in microseconds.
    rtt_us: AtomicU32,
    resent: AtomicU64,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionStatus {
    pub peer: String,
    pub address: String,
    pub is_host: bool,
    pub live: bool,
    pub receiving: Option<StreamCfg>,
    pub sending: Option<StreamCfg>,
    pub player: Option<PlayerStats>,
    pub send_peak: f32,
    pub rtt_ms: f32,
    pub resent: u64,
    /// Times a sound device was reopened automatically.
    pub restarts: u64,
    pub error: Option<String>,
}

impl Session {
    pub fn new(shared: Arc<Shared>, id: u32, is_host: bool, peer: SocketAddr, keys: &Keys, start: Option<Start>, io: LocalIo) -> Arc<Self> {
        let (sealer, opener) = keys.split(is_host);
        let now = Instant::now();
        Arc::new(Self {
            id,
            is_host,
            peer: Mutex::new(peer),
            peer_name: Mutex::new(String::new()),
            peer_device: Mutex::new(0),
            closed: AtomicBool::new(false),
            error: Mutex::new(None),
            live: AtomicBool::new(false),
            shared,
            sealer,
            opener: Mutex::new(opener),
            counter: AtomicU64::new(1),
            start: Mutex::new(start),
            start_sent: Mutex::new(None),
            io: Mutex::new(io),
            last_search: Mutex::new(now),
            sent: Mutex::new(SentRing(vec![(u64::MAX, vec![]); RING])),
            tx_seq: AtomicU64::new(0),
            tx_peak: AtomicU32::new(0),
            player: Mutex::new(None),
            capture: Mutex::new(None),
            playback: Mutex::new(None),
            capture_watch: Mutex::new(Watchdog::new()),
            playback_watch: Mutex::new(Watchdog::new()),
            reopen: AtomicBool::new(false),
            restarts: AtomicU64::new(0),
            missing: Mutex::new((0, BTreeMap::new())),
            last_rx: Mutex::new(now),
            last_ping: Mutex::new(now),
            epoch: now,
            rtt_us: AtomicU32::new(0),
            resent: AtomicU64::new(0),
        })
    }

    fn rx_cfg(&self) -> Option<StreamCfg> {
        self.start.lock().as_ref().and_then(|s| if self.is_host { s.up } else { s.down })
    }
    fn tx_cfg(&self) -> Option<StreamCfg> {
        self.start.lock().as_ref().and_then(|s| if self.is_host { s.down } else { s.up })
    }

    fn seal(&self, kind: u8, body: &[u8]) -> Vec<u8> {
        let n = self.counter.fetch_add(1, Relaxed);
        let mut b = Vec::with_capacity(HEADER + 1 + body.len() + TAG);
        b.push(T_DATA);
        b.extend(self.id.to_be_bytes());
        b.extend(n.to_be_bytes());
        b.push(kind);
        b.extend_from_slice(body);
        self.sealer.seal(n, &mut b);
        b
    }

    fn send(&self, kind: u8, body: &[u8]) {
        let pkt = self.seal(kind, body);
        let _ = self.shared.socket.send_to(&pkt, *self.peer.lock());
    }

    fn send_audio(&self, payload: &[u8]) {
        let seq = self.tx_seq.fetch_add(1, Relaxed);
        let mut body = Vec::with_capacity(8 + payload.len());
        body.extend(seq.to_be_bytes());
        body.extend_from_slice(payload);
        let pkt = self.seal(M_AUDIO, &body);
        // Keep recording into the ring during an outage, but don't flood a
        // network where nobody is listening.
        if self.quiet_for() < Duration::from_secs(4) {
            let _ = self.shared.socket.send_to(&pkt, *self.peer.lock());
        }
        self.sent.lock().0[seq as usize % RING] = (seq, pkt);
    }

    fn quiet_for(&self) -> Duration {
        self.last_rx.lock().elapsed()
    }

    pub fn is_quiet(&self) -> bool {
        self.quiet_for() > QUIET
    }

    /// Finds the peer again after either side, or both, changed address. A ping
    /// goes to the last known address and to the whole local network. Only the
    /// real peer can decrypt it, and its answer tells us where it is now.
    pub fn search(&self) {
        *self.last_search.lock() = Instant::now();
        let ping = self.seal(M_PING, &(self.epoch.elapsed().as_micros() as u64).to_be_bytes());
        let peer = *self.peer.lock();
        let _ = self.shared.socket.send_to(&ping, peer);
        let mut ports = vec![peer.port()];
        if peer.port() != crate::DEFAULT_PORT {
            ports.push(crate::DEFAULT_PORT);
        }
        for p in ports {
            let _ = self.shared.socket.send_to(&ping, (Ipv4Addr::BROADCAST, p));
        }
    }

    /// Handles one packet. Returns false if it was not genuine.
    pub fn receive(self: &Arc<Self>, counter: u64, pkt: &mut [u8], from: SocketAddr) -> bool {
        let now = Instant::now();
        let (body, newest) = {
            let mut op = self.opener.lock();
            match op.open(counter, pkt) {
                Ok(v) => v,
                Err(_) => return false,
            }
        };
        if newest {
            *self.peer.lock() = from; // follows the peer across Wi-Fi changes
            *self.last_rx.lock() = now;
        }
        let Some((&kind, body)) = body.split_first() else { return true };
        match kind {
            M_AUDIO if body.len() > 8 => {
                let seq = u64::from_be_bytes(body[..8].try_into().unwrap());
                self.on_audio(seq, &body[8..], now);
            }
            M_START if self.is_host => self.on_start(body),
            M_ACK if !self.is_host => self.on_ack(body),
            M_NACK => {
                let sent = self.sent.lock();
                for s in body.chunks_exact(8).take(64) {
                    let s = u64::from_be_bytes(s.try_into().unwrap());
                    let slot = &sent.0[s as usize % RING];
                    if slot.0 == s {
                        let _ = self.shared.socket.send_to(&slot.1, from);
                        self.resent.fetch_add(1, Relaxed);
                    }
                }
            }
            M_PING => self.send(M_PONG, body),
            M_PONG if body.len() == 8 => {
                let sent = u64::from_be_bytes(body.try_into().unwrap());
                let rtt = (self.epoch.elapsed().as_micros() as u64).saturating_sub(sent) as u32;
                let old = self.rtt_us.load(Relaxed);
                self.rtt_us.store(if old == 0 { rtt } else { old - old / 8 + rtt / 8 }, Relaxed);
            }
            M_BYE => self.closed.store(true, Relaxed),
            _ => {}
        }
        true
    }

    fn on_audio(&self, seq: u64, payload: &[u8], now: Instant) {
        let Some(player) = self.player.lock().clone() else { return };
        let playhead = {
            let mut p = player.lock();
            p.insert(seq, payload, now);
            p.next_seq().unwrap_or(0)
        };
        let mut m = self.missing.lock();
        let (high, gaps) = &mut *m;
        gaps.remove(&seq);
        if seq > *high {
            if *high > 0 && seq - *high >= 200 && seq - *high < RING as u64 {
                // Back after an outage. `tick` asks for these a few at a time so
                // that the catch-up doesn't choke the network.
                let due = now.checked_sub(Duration::from_secs(1)).unwrap_or(now);
                for s in (*high + 1..seq).filter(|s| *s >= playhead) {
                    gaps.insert(s, Missing { asked: due, tries: 0 });
                }
            }
            // Ask for anything skipped straight away; there may only be a few
            // milliseconds before it is needed.
            if *high > 0 && seq - *high < 200 {
                let mut ask = vec![];
                for s in (*high + 1..seq).filter(|s| *s >= playhead) {
                    gaps.insert(s, Missing { asked: now, tries: 1 });
                    ask.extend(s.to_be_bytes());
                }
                for c in ask.chunks(64 * 8) {
                    self.send(M_NACK, c);
                }
            }
            *high = seq;
        }
    }

    fn on_start(self: &Arc<Self>, body: &[u8]) {
        let error = if self.live.load(Relaxed) {
            None // a repeat; the first answer was lost
        } else {
            match serde_json::from_slice::<Start>(body) {
                Err(_) => Some("The apps are different versions".to_string()),
                Ok(s) => self.accept(s).err().map(|e| format!("{e:#}")),
            }
        };
        if error.is_none() {
            self.live.store(true, Relaxed);
        }
        let ack = Ack { name: self.shared.config.lock().name.clone(), device: self.shared.device_id, error };
        self.send(M_ACK, &serde_json::to_vec(&ack).unwrap());
    }

    fn accept(self: &Arc<Self>, s: Start) -> Result<()> {
        for c in [s.down, s.up].iter().flatten() {
            c.validate()?;
        }
        let host = self.shared.config.lock().host.clone();
        anyhow::ensure!(s.down.is_none() || host.share.is_some(), "The other device is not sharing its audio");
        anyhow::ensure!(s.up.is_none() || host.play.is_some(), "The other device is not accepting audio");
        *self.peer_name.lock() = s.name.chars().take(64).collect();
        *self.io.lock() = LocalIo {
            capture: host.share.filter(|_| s.down.is_some()),
            playback: host.play.filter(|_| s.up.is_some()),
            latency: if s.low_latency { LatencyMode::Low } else { host.latency },
        };
        *self.start.lock() = Some(s);
        self.shared.wake_audio(self);
        Ok(())
    }

    fn on_ack(self: &Arc<Self>, body: &[u8]) {
        if self.live.load(Relaxed) {
            return;
        }
        let Ok(a) = serde_json::from_slice::<Ack>(body) else { return };
        *self.peer_name.lock() = a.name.chars().take(64).collect();
        *self.peer_device.lock() = a.device;
        if let Some(e) = a.error {
            *self.error.lock() = Some(e);
            self.closed.store(true, Relaxed);
        } else {
            self.live.store(true, Relaxed);
            self.shared.wake_audio(self);
        }
    }

    /// Opens, or reopens, the sound devices. Runs on the audio-control thread
    /// because device calls can block for a long time.
    pub fn sync_audio(self: &Arc<Self>) {
        if self.closed.load(Relaxed) {
            self.stop_audio();
            return;
        }
        if !self.live.load(Relaxed) {
            return;
        }
        let io = self.io.lock().clone();
        let now = self.epoch.elapsed().as_millis() as u64;
        let all = self.reopen.swap(false, Relaxed);
        let mut problem = None;
        if let (Some(cfg), Some(src)) = (self.tx_cfg(), &io.capture) {
            let mut cap = self.capture.lock();
            let mut dog = self.capture_watch.lock();
            let had = cap.is_some();
            if cap.as_ref().map_or(true, |c| all || c.stream.needs_restart() || dog.stuck(now, *src == CaptureSource::System)) {
                self.restarts.fetch_add(had as u64, Relaxed);
                *cap = None;
                match Capture::open(self, cfg, src, io.latency, dog.opened(now)) {
                    Ok(c) => *cap = Some(c),
                    Err(e) => problem = Some(format!("Can't record: {e:#}")),
                }
            }
        }
        if let (Some(cfg), Some(dst)) = (self.rx_cfg(), &io.playback) {
            let mut pb = self.playback.lock();
            let mut dog = self.playback_watch.lock();
            let had = pb.is_some();
            if pb.as_ref().map_or(true, |p| all || p.needs_restart() || dog.stuck(now, false)) {
                self.restarts.fetch_add(had as u64, Relaxed);
                *pb = None;
                match self.open_playback(cfg, dst, io.latency, dog.opened(now).0) {
                    Ok(p) => *pb = Some(p),
                    Err(e) => problem = Some(format!("Can't play: {e:#}")),
                }
            }
        }
        *self.error.lock() = problem;
        if self.closed.load(Relaxed) {
            self.stop_audio();
        }
    }

    fn open_playback(&self, cfg: StreamCfg, dst: &PlaybackTarget, mode: LatencyMode, beat: Arc<AtomicU64>) -> Result<Box<dyn AudioStream>> {
        // Reopening the speaker must not throw away what is already buffered.
        let kept = self.player.lock().clone();
        let player = match kept {
            Some(p) => p,
            None => Arc::new(Mutex::new(Player::new(cfg, mode)?)),
        };
        let (p, shared, epoch) = (player.clone(), self.shared.clone(), self.epoch);
        let s = self.shared.backend.open_playback(dst, cfg.rate, mode.is_low(), Box::new(move |out, rate| {
            beat.store(epoch.elapsed().as_millis() as u64, Relaxed);
            p.lock().pull(out, rate, shared.volume());
        }))?;
        *self.player.lock() = Some(player);
        Ok(s)
    }

    /// Reopens every sound device on this link.
    pub fn restart_audio(self: &Arc<Self>) {
        self.reopen.store(true, Relaxed);
        self.shared.wake_audio(self);
    }

    pub fn stop_audio(&self) {
        *self.capture.lock() = None;
        *self.playback.lock() = None;
        *self.player.lock() = None;
    }

    pub fn close(&self) {
        if !self.closed.swap(true, Relaxed) {
            for _ in 0..3 {
                self.send(M_BYE, &[]);
            }
        }
    }

    /// Called every few milliseconds.
    pub fn tick(self: &Arc<Self>, now: Instant) {
        let quiet = now.saturating_duration_since(*self.last_rx.lock());
        // Before the first answer there is nothing worth holding on to.
        if quiet > if self.live.load(Relaxed) { GIVE_UP } else { Duration::from_secs(5) } {
            *self.error.lock() = Some("Connection lost".into());
            self.closed.store(true, Relaxed);
            return;
        }
        if !self.is_host && !self.live.load(Relaxed) {
            let mut at = self.start_sent.lock();
            if at.map_or(true, |t| now.duration_since(t) > Duration::from_millis(250)) {
                *at = Some(now);
                let body = serde_json::to_vec(&*self.start.lock()).unwrap();
                self.send(M_START, &body);
            }
        }
        {
            let mut at = self.last_ping.lock();
            if now.duration_since(*at) > Duration::from_millis(500) {
                *at = now;
                self.send(M_PING, &(self.epoch.elapsed().as_micros() as u64).to_be_bytes());
            }
        }
        if quiet > QUIET && now.saturating_duration_since(*self.last_search.lock()) > Duration::from_millis(300) {
            self.search();
        }
        // Repeat requests for packets that still have not turned up.
        let playhead = self.player.lock().as_ref().and_then(|p| p.lock().next_seq()).unwrap_or(0);
        let wait = Duration::from_micros((self.rtt_us.load(Relaxed) as u64 * 5 / 4).clamp(6_000, 80_000));
        let mut ask = vec![];
        {
            let mut m = self.missing.lock();
            m.1.retain(|s, g| *s >= playhead && g.tries < 8);
            for (s, g) in m.1.iter_mut().filter(|(_, g)| now.saturating_duration_since(g.asked) > wait).take(16) {
                g.asked = now;
                g.tries += 1;
                ask.extend(s.to_be_bytes());
            }
        }
        if !ask.is_empty() && quiet < QUIET {
            self.send(M_NACK, &ask);
        }
    }

    pub fn status(&self) -> SessionStatus {
        SessionStatus {
            peer: self.peer_name.lock().clone(),
            address: self.peer.lock().to_string(),
            is_host: self.is_host,
            live: self.live.load(Relaxed),
            receiving: self.rx_cfg(),
            sending: self.tx_cfg(),
            player: self.player.lock().as_ref().map(|p| p.lock().stats),
            send_peak: f32::from_bits(self.tx_peak.load(Relaxed)),
            rtt_ms: self.rtt_us.load(Relaxed) as f32 / 1000.0,
            resent: self.resent.load(Relaxed),
            restarts: self.restarts.load(Relaxed),
            error: self.error.lock().clone(),
        }
    }
}

/// Capture stream plus the thread that encodes and sends it.
struct Capture {
    stream: Box<dyn AudioStream>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(w) = self.worker.take() {
            w.thread().unpark();
            let _ = w.join();
        }
    }
}

impl Capture {
    fn open(session: &Arc<Session>, cfg: StreamCfg, src: &CaptureSource, mode: LatencyMode, (beat, sound): (Arc<AtomicU64>, Arc<AtomicU64>)) -> Result<Self> {
        let epoch = session.epoch;
        let mut enc = Encoder::new(cfg)?;
        // A quarter of a second at the highest rate we accept.
        let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(192_000 / 4 * 2);
        let rate_in = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (weak, stop2, rate2) = (Arc::downgrade(session), stop.clone(), rate_in.clone());
        let worker = std::thread::Builder::new().name("sf-encode".into()).spawn(move || {
            let need = cfg.frame as usize * 2;
            let (mut acc, mut block, mut payload) = (Vec::<f32>::new(), Vec::<f32>::new(), Vec::<u8>::new());
            let mut rs: Option<(u32, Resampler)> = None;
            while !stop2.load(Relaxed) {
                let n = rx.slots() & !1;
                if n == 0 {
                    std::thread::park_timeout(Duration::from_millis(20));
                    continue;
                }
                block.clear();
                if let Ok(c) = rx.read_chunk(n) {
                    let (a, b) = c.as_slices();
                    block.extend_from_slice(a);
                    block.extend_from_slice(b);
                    c.commit_all();
                }
                let rate = rate2.load(Relaxed);
                if rate == cfg.rate {
                    acc.extend_from_slice(&block); // untouched: bit-exact path
                } else {
                    let step = rate as f64 / cfg.rate as f64;
                    if rs.as_ref().map_or(true, |r| r.0 != rate) {
                        rs = Some((rate, Resampler::new(step)));
                    }
                    let r = &mut rs.as_mut().unwrap().1;
                    r.push(&block);
                    while let Some(f) = r.next(step) {
                        acc.extend_from_slice(&f);
                    }
                    r.compact();
                }
                let Some(s) = weak.upgrade() else { return };
                let peak = acc.iter().fold(0.0f32, |p, x| p.max(x.abs()));
                s.tx_peak.store(peak.max(f32::from_bits(s.tx_peak.load(Relaxed)) * 0.95).to_bits(), Relaxed);
                let mut used = 0;
                while acc.len() - used >= need {
                    payload.clear();
                    if enc.encode(&acc[used..used + need], &mut payload).is_ok() {
                        s.send_audio(&payload);
                    }
                    used += need;
                }
                acc.drain(..used);
            }
        }).context("starting encoder thread")?;
        let wake = worker.thread().clone();
        let stream = session.shared.backend.open_capture(src, cfg.rate, mode.is_low(), Box::new(move |pcm, rate| {
            rate_in.store(rate, Relaxed);
            let t = epoch.elapsed().as_millis() as u64;
            beat.store(t, Relaxed);
            if pcm.iter().any(|s| *s != 0.0) {
                sound.store(t, Relaxed);
            }
            // If the encoder has stalled this long, dropping is the right thing.
            let n = pcm.len().min(tx.slots()) & !1;
            if let Ok(c) = tx.write_chunk_uninit(n) {
                c.fill_from_iter(pcm[..n].iter().copied());
            }
            wake.unpark();
        }));
        match stream {
            Ok(stream) => Ok(Self { stream, stop, worker: Some(worker) }),
            Err(e) => {
                stop.store(true, Relaxed);
                worker.thread().unpark();
                Err(e)
            }
        }
    }
}
