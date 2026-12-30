//! One device on the network: finds others, pairs with them, runs the sessions.
//!
//! Everything goes through a single UDP socket. Plaintext packets are limited
//! to discovery and the pairing handshake.
use crate::audio::*;
use crate::codec::StreamCfg;
use crate::crypto::{same, Keys, Pairing, HEADER, TAG};
use crate::jitter::LatencyMode;
use crate::audio_io::LocalIo;
use crate::session::{Session, SessionStatus, Start};
use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Weak};
use std::time::{Duration, Instant, SystemTime};

const MAGIC: &[u8; 4] = b"SFr2";
/// Length of a SPAKE2 message.
const SPAKE: usize = 33;
const T_PROBE: u8 = 0;
const T_HERE: u8 = 1;
const T_HELLO: u8 = 2;
const T_REPLY: u8 = 3;
pub(crate) const T_DATA: u8 = 4;
const T_REFUSE: u8 = 5;

/// Unfinished pairings allowed per minute before the host stops answering.
const MAX_BAD_PAIRINGS: usize = 10;
const MAX_SESSIONS: usize = 16;

/// What this device offers to others.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostConfig {
    /// Audio others may listen to. `None` refuses.
    pub share: Option<CaptureSource>,
    /// Where audio sent by others plays. `None` refuses.
    pub play: Option<PlaybackTarget>,
    pub latency: LatencyMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeConfig {
    pub name: String,
    /// Stays the same for good, so that others recognise this device whatever its
    /// address. Two computers sharing a docking station can even get the same one.
    pub device_id: u64,
    /// Code others must enter. Empty lets anyone on the local network connect.
    pub pin: String,
    pub host: HostConfig,
    /// Lets web browsers connect, when built with the `web` feature.
    #[serde(default)]
    pub web: Option<WebIdentity>,
}

/// Proves this device to browsers, and paired browsers to this device. Both
/// travel in the link behind the QR code.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct WebIdentity {
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
    pub token: String,
}

impl std::fmt::Debug for WebIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebIdentity(..)") // never print the secret
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectRequest {
    /// `address` or `address:port`.
    pub addr: String,
    pub pin: String,
    /// Receive the other device's audio in this format...
    pub listen: Option<StreamCfg>,
    /// ...and play it here.
    pub playback: PlaybackTarget,
    /// Send this device's audio.
    pub talk: Option<(StreamCfg, CaptureSource)>,
    pub latency: LatencyMode,
    /// If this source goes away, move to another one used before.
    pub auto_switch: bool,
}

/// A device this one has connected to before. Only these are switched to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub id: u64,
    pub name: String,
    pub pin: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Peer {
    pub id: u64,
    pub name: String,
    pub addr: String,
    pub needs_code: bool,
    /// Whether it lets others listen.
    pub shares: bool,
    /// Whether it plays what others send.
    pub accepts: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum LinkState {
    Idle,
    Connecting,
    Connected,
    Reconnecting,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub link: LinkState,
    pub message: Option<String>,
    pub sessions: Vec<SessionStatus>,
    pub peers: Vec<Peer>,
    /// Most recently used first. Save this and hand it to `set_known`.
    pub known: Vec<Known>,
    pub port: u16,
    /// Port for browsers, if they may connect.
    pub web_port: Option<u16>,
}

pub(crate) struct Shared {
    pub socket: UdpSocket,
    pub backend: Arc<dyn AudioBackend>,
    pub config: Mutex<NodeConfig>,
    volume: AtomicU32,
    audio_tx: Mutex<mpsc::Sender<AudioJob>>,
}

/// Work for the thread that is allowed to block on sound devices.
type AudioJob = Box<dyn FnOnce() + Send>;

impl Shared {
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Relaxed))
    }
    pub fn audio_job(&self, f: impl FnOnce() + Send + 'static) {
        let _ = self.audio_tx.lock().send(Box::new(f));
    }
    pub fn wake_audio(&self, s: &Arc<Session>) {
        let s = s.clone();
        self.audio_job(move || s.sync_audio());
    }
    fn stop_audio(&self, s: &Arc<Session>) {
        let s = s.clone();
        self.audio_job(move || s.stop_audio());
    }
}

/// Client side of a connection, kept across reconnects.
struct Link {
    req: ConnectRequest,
    addr: SocketAddr,
    phase: Phase,
    next_try: Instant,
    ever_connected: bool,
    /// Who we were connected to, for finding it at a new address.
    device: Option<(u64, String)>,
    failures: u32,
    /// Since when the source has been out of reach, and whether it said goodbye.
    lost: Option<(Instant, bool)>,
    last_scan: Instant,
    /// Since when another usable source has answered while ours has not.
    other_heard: Option<Instant>,
    /// Sources that turned us away, not to be tried again before this time.
    shunned: HashMap<u64, Instant>,
    /// We picked this source, not the user.
    switched: bool,
}

enum Phase {
    Waiting,
    Pairing { id: u32, pairing: Option<Pairing>, hello: Vec<u8>, sent: Instant, began: Instant },
    Running(Arc<Session>),
}

/// Host side of a handshake that has not been confirmed yet.
struct Pending {
    keys: Keys,
    reply: Vec<u8>,
    began: Instant,
}

pub struct Node {
    shared: Arc<Shared>,
    port: u16,
    sessions: Mutex<HashMap<u32, Arc<Session>>>,
    pending: Mutex<HashMap<u32, Pending>>,
    bad_pairings: Mutex<Vec<Instant>>,
    link: Mutex<Option<Link>>,
    failure: Mutex<Option<String>>,
    peers: Mutex<HashMap<u64, (Peer, Instant)>>,
    known: Mutex<Vec<Known>>,
    /// Closed connections. If the other side was asleep and missed the goodbye,
    /// it gets another one when it wakes up and carries on sending.
    retired: Mutex<std::collections::VecDeque<Arc<Session>>>,
    stopping: Arc<AtomicBool>,
    #[cfg(feature = "web")]
    web: Option<crate::web::WebHost>,
}

impl Link {
    /// Tries often at first, then every 15 seconds for as long as it takes.
    fn retry(&mut self, now: Instant) {
        self.failures += 1;
        self.phase = Phase::Waiting;
        self.next_try = now + Duration::from_secs((self.failures as u64).min(15));
    }
}

fn remember(known: &mut Vec<Known>, k: Known) {
    known.retain(|x| x.id != k.id);
    known.insert(0, k);
    known.truncate(16);
}

/// A permanent identity for a new installation. Kept within 53 bits so that it
/// survives JSON in every language.
pub fn new_device_id() -> u64 {
    rand::random::<u64>() >> 11 | 1
}

/// Private, link-local and carrier-grade NAT addresses, plus this machine.
fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_private() || a.is_loopback() || a.is_link_local() || (a.octets()[0] == 100 && a.octets()[1] & 0xC0 == 64),
        IpAddr::V6(a) => a.is_loopback(),
    }
}

/// This device's address on its main network. Sends nothing.
pub fn local_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|a| !a.is_unspecified())
}

impl Node {
    /// Binds `port`, or any free port if it is taken. Port 0 always picks one.
    pub fn start(backend: Arc<dyn AudioBackend>, config: NodeConfig, port: u16) -> Result<Arc<Self>> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))
            .or_else(|_| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)))
            .context("opening the network port")?;
        socket.set_broadcast(true)?;
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
        {
            let s = socket2::SockRef::from(&socket);
            let _ = s.set_recv_buffer_size(1 << 20);
            let _ = s.set_send_buffer_size(1 << 20);
            let _ = s.set_tos(46 << 2); // "expedited": Wi-Fi treats it as voice
        }
        let port = socket.local_addr()?.port();
        let (audio_tx, audio_rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            socket,
            backend,
            config: Mutex::new(config),
            volume: AtomicU32::new(1.0f32.to_bits()),
            audio_tx: Mutex::new(audio_tx),
        });
        let stopping = Arc::new(AtomicBool::new(false));
        let node = Arc::new(Self {
            shared: shared.clone(),
            port,
            sessions: Default::default(),
            pending: Default::default(),
            bad_pairings: Default::default(),
            link: Default::default(),
            failure: Default::default(),
            peers: Default::default(),
            known: Default::default(),
            retired: Default::default(),
            stopping: stopping.clone(),
            #[cfg(feature = "web")]
            web: crate::web::WebHost::start(shared.clone(), stopping).map_err(|e| eprintln!("browsers can't connect: {e:#}")).ok(),
        });
        let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| std::thread::Builder::new().name(name.into()).spawn(f);
        let n = node.clone();
        spawn("sf-net", Box::new(move || n.receive_loop()))?;
        let w = Arc::downgrade(&node);
        spawn("sf-tick", Box::new(move || Self::tick_loop(w)))?;
        spawn("sf-audio", Box::new(move || {
            while let Ok(j) = audio_rx.recv() {
                j();
            }
        }))?;
        node.announce();
        let host = node.shared.config.lock().host.clone();
        if let Some(p) = &host.play {
            node.shared.backend.prepare_playback(p)?;
        }
        Ok(node)
    }

    pub fn port(&self) -> u16 {
        self.port
    }
    /// The network socket, for platforms that must tie it to one network.
    #[cfg(unix)]
    pub fn socket_fd(&self) -> i32 {
        std::os::fd::AsRawFd::as_raw_fd(&self.shared.socket)
    }
    pub fn backend(&self) -> &Arc<dyn AudioBackend> {
        &self.shared.backend
    }
    pub fn config(&self) -> NodeConfig {
        self.shared.config.lock().clone()
    }

    /// Applies new settings. Connected listeners are dropped if what is shared
    /// changed; they reconnect by themselves within a second or two.
    pub fn set_config(&self, new: NodeConfig) -> Result<()> {
        let old = std::mem::replace(&mut *self.shared.config.lock(), new.clone());
        #[cfg(feature = "web")]
        if let Some(w) = self.web.as_ref().filter(|_| old.host != new.host || old.web != new.web) {
            w.drop_clients();
        }
        if old.host != new.host || old.pin != new.pin {
            self.pending.lock().clear();
            let hosted: Vec<_> = self.sessions.lock().values().filter(|s| s.is_host).cloned().collect();
            hosted.iter().for_each(|s| s.close());
        }
        if old.host != new.host {
            self.announce();
        }
        if let (true, Some(p)) = (old.host.play != new.host.play, &new.host.play) {
            self.shared.backend.prepare_playback(p)?;
        }
        Ok(())
    }

    /// Restores the devices used in earlier runs.
    pub fn set_known(&self, k: Vec<Known>) {
        *self.known.lock() = k;
    }

    pub fn set_volume(&self, v: f32) {
        self.shared.volume.store(v.clamp(0.0, 2.0).to_bits(), Relaxed);
    }

    /// Asks every device on the local network to identify itself.
    pub fn scan(&self) {
        let mut p = vec![T_PROBE];
        p.extend(MAGIC);
        p.extend(self.shared.config.lock().device_id.to_be_bytes());
        let _ = self.shared.socket.send_to(&p, (Ipv4Addr::BROADCAST, crate::DEFAULT_PORT));
    }

    /// What this device tells others about itself, if it offers anything.
    fn introduction(&self) -> Option<Vec<u8>> {
        let c = self.shared.config.lock();
        let (share, play) = (c.host.share.is_some(), c.host.play.is_some());
        if !share && !play {
            return None;
        }
        let mut r = vec![T_HERE];
        r.extend(MAGIC);
        r.extend(c.device_id.to_be_bytes());
        r.push(!c.pin.is_empty() as u8 | (share as u8) << 1 | (play as u8) << 2);
        r.extend(c.name.bytes().take(64));
        Some(r)
    }

    /// Tells everyone we are here, so that those who lost us need not wait.
    fn announce(&self) {
        if let Some(r) = self.introduction() {
            let _ = self.shared.socket.send_to(&r, (Ipv4Addr::BROADCAST, crate::DEFAULT_PORT));
        }
    }

    /// Connects, replacing any existing outgoing connection.
    pub fn connect(&self, req: ConnectRequest) -> Result<()> {
        self.disconnect();
        anyhow::ensure!(req.listen.is_some() || req.talk.is_some(), "Choose listen, send, or both");
        let a = req.addr.trim();
        let addr = if a.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) { a.to_string() } else { format!("{a}:{}", crate::DEFAULT_PORT) };
        let addr = addr.to_socket_addrs().ok().and_then(|mut l| l.find(|a| a.is_ipv4())).context("That address could not be found")?;
        *self.link.lock() = Some(Link { req, addr, phase: Phase::Waiting, next_try: Instant::now(), ever_connected: false, device: None, failures: 0, lost: None, last_scan: Instant::now(), other_heard: None, shunned: HashMap::new(), switched: false });
        Ok(())
    }

    pub fn disconnect(&self) {
        *self.failure.lock() = None;
        if let Some(Link { phase: Phase::Running(s), .. }) = self.link.lock().take() {
            s.close();
        }
    }

    pub fn status(&self) -> Status {
        let failure = self.failure.lock().clone();
        let (link, message) = match &*self.link.lock() {
            None if failure.is_some() => (LinkState::Failed, failure),
            None => (LinkState::Idle, None),
            Some(l) => match &l.phase {
                Phase::Running(s) if s.live.load(Relaxed) && !s.is_quiet() => (LinkState::Connected, None),
                _ if l.ever_connected => (LinkState::Reconnecting, None),
                _ => (LinkState::Connecting, None),
            },
        };
        let mut sessions: Vec<_> = self.sessions.lock().values().map(|s| s.status()).collect();
        #[cfg(feature = "web")]
        let web_port = self.web.as_ref().map(|w| {
            sessions.extend(w.status());
            w.port()
        });
        #[cfg(not(feature = "web"))]
        let web_port = None;
        sessions.sort_by(|a, b| a.address.cmp(&b.address));
        let mut peers: Vec<_> = self.peers.lock().values().map(|p| p.0.clone()).collect();
        peers.sort_by(|a, b| (&a.name, &a.addr).cmp(&(&b.name, &b.addr)));
        Status { link, message, sessions, peers, known: self.known.lock().clone(), port: self.port, web_port }
    }

    /// Call when the device joins a network or its address changes, to look for
    /// lost peers now instead of at the next scheduled try.
    pub fn network_changed(&self) {
        let all: Vec<_> = self.sessions.lock().values().cloned().collect();
        all.iter().for_each(|s| s.search());
        self.scan();
        self.announce();
        if let Some(l) = self.link.lock().as_mut() {
            l.next_try = Instant::now();
            l.failures = 0;
        }
    }

    /// After sleep, sound devices often look open but are dead.
    fn woke_up(&self) {
        self.sessions.lock().values().for_each(|s| s.restart_audio());
        #[cfg(feature = "web")]
        if let Some(w) = &self.web {
            w.restart_audio();
        }
        self.network_changed();
    }

    /// Stops everything. The node cannot be used afterwards.
    pub fn shutdown(&self) {
        self.disconnect();
        for (_, s) in self.sessions.lock().drain() {
            s.close();
            s.stop_audio();
        }
        #[cfg(feature = "web")]
        if let Some(w) = &self.web {
            w.drop_clients();
            std::thread::sleep(Duration::from_millis(30)); // let the goodbyes out
        }
        self.stopping.store(true, Relaxed);
        self.shared.backend.shutdown();
    }

    fn receive_loop(self: Arc<Self>) {
        let mut buf = [0u8; 2048];
        while !self.stopping.load(Relaxed) {
            let Ok((n, from)) = self.shared.socket.recv_from(&mut buf) else { continue };
            self.on_packet(&mut buf[..n], from);
        }
    }

    fn on_packet(&self, p: &mut [u8], from: SocketAddr) {
        if p.len() >= HEADER + TAG && p[0] == T_DATA {
            let id = u32::from_be_bytes(p[1..5].try_into().unwrap());
            let counter = u64::from_be_bytes(p[5..13].try_into().unwrap());
            let known = self.sessions.lock().get(&id).cloned();
            match known {
                Some(s) => drop(s.receive(counter, p, from)),
                None if self.retired.lock().iter().any(|s| s.id == id) => {
                    let s = self.retired.lock().iter().find(|s| s.id == id).cloned();
                    if let Some(s) = s {
                        s.goodbye_again(counter, p, from);
                    }
                }
                None => self.promote(id, counter, p, from),
            }
            return;
        }
        let Some((&kind, rest)) = p.split_first() else { return };
        let Some(rest) = rest.strip_prefix(MAGIC) else { return };
        match kind {
            T_PROBE if rest.len() == 8 && rest != self.shared.config.lock().device_id.to_be_bytes() => {
                if let Some(r) = self.introduction() {
                    let _ = self.shared.socket.send_to(&r, from);
                }
            }
            T_HERE if rest.len() >= 9 => {
                let id = u64::from_be_bytes(rest[..8].try_into().unwrap());
                let name = String::from_utf8_lossy(&rest[9..]).chars().filter(|c| !c.is_control()).collect();
                if id == self.shared.config.lock().device_id {
                    return; // our own announcement
                }
                let mut peers = self.peers.lock();
                if peers.len() < 64 || peers.contains_key(&id) {
                    peers.insert(id, (Peer { id, name, addr: from.to_string(), needs_code: rest[8] & 1 != 0, shares: rest[8] & 2 != 0, accepts: rest[8] & 4 != 0 }, Instant::now()));
                }
            }
            T_HELLO if rest.len() > 4 => self.on_hello(rest, from),
            T_REPLY if rest.len() == 4 + 32 + SPAKE + 1 => self.on_reply(rest),
            T_REFUSE if rest.len() >= 4 => {
                let id = u32::from_be_bytes(rest[..4].try_into().unwrap());
                let ours = matches!(&*self.link.lock(), Some(Link { phase: Phase::Pairing { id: i, .. }, .. }) if *i == id);
                if ours && !self.turned_away() {
                    self.fail("The other device is refusing new pairings for a minute after too many wrong codes");
                }
            }
            _ => {}
        }
    }

    // ---- Host side of pairing ----

    fn on_hello(&self, rest: &[u8], from: SocketAddr) {
        let (id, msg) = rest.split_at(4);
        let id_n = u32::from_be_bytes(id.try_into().unwrap());
        if self.sessions.lock().contains_key(&id_n) {
            return;
        }
        let mut pending = self.pending.lock();
        if let Some(p) = pending.get(&id_n) {
            let _ = self.shared.socket.send_to(&p.reply, from);
            return;
        }
        let mut bad = self.bad_pairings.lock();
        bad.retain(|t| t.elapsed() < Duration::from_secs(60));
        let pin = self.shared.config.lock().pin.clone();
        // Without a code the network itself is the only gate, so hold it shut to
        // anything from outside. There is also nothing to guess.
        if pin.is_empty() && !is_local(from.ip()) {
            return;
        }
        let full = if pin.is_empty() { pending.len() >= 64 } else { bad.len() + pending.len() >= MAX_BAD_PAIRINGS };
        if full || self.sessions.lock().len() >= MAX_SESSIONS {
            let mut r = vec![T_REFUSE];
            r.extend(MAGIC);
            r.extend(id);
            let _ = self.shared.socket.send_to(&r, from);
            return;
        }
        let (pairing, ours) = Pairing::host(&pin);
        let Ok(keys) = pairing.finish(msg, id_n) else { return };
        let mut reply = vec![T_REPLY];
        reply.extend(MAGIC);
        reply.extend(id);
        reply.extend(keys.confirm);
        reply.extend(ours);
        // Only for a helpful message; nothing trusts it.
        reply.push(!pin.is_empty() as u8);
        let _ = self.shared.socket.send_to(&reply, from);
        pending.insert(id_n, Pending { keys, reply, began: Instant::now() });
    }

    /// The first packet that decrypts proves the client knew the code.
    fn promote(&self, id: u32, counter: u64, p: &mut [u8], from: SocketAddr) {
        let mut pending = self.pending.lock();
        let Some(w) = pending.get(&id) else { return };
        let io = LocalIo { capture: None, playback: None, latency: LatencyMode::Balanced };
        let s = Session::new(self.shared.clone(), id, true, from, &w.keys, None, io);
        // Listed first so replies triggered inside `receive` find it.
        self.sessions.lock().insert(id, s.clone());
        if s.receive(counter, p, from) {
            pending.remove(&id);
        } else {
            self.sessions.lock().remove(&id);
        }
    }

    // ---- Client side of pairing ----

    fn on_reply(&self, rest: &[u8]) {
        let id = u32::from_be_bytes(rest[..4].try_into().unwrap());
        let mut link = self.link.lock();
        let Some(l) = link.as_mut() else { return };
        let Phase::Pairing { id: want, pairing, .. } = &mut l.phase else { return };
        if *want != id {
            return;
        }
        let Some(p) = pairing.take() else { return };
        let ok = p.finish(&rest[36..36 + SPAKE], id).ok().filter(|k| same(&k.confirm, &rest[4..36]));
        let Some(keys) = ok else {
            if l.switched {
                drop(link);
                self.turned_away();
                return;
            }
            if l.ever_connected && l.failures > 0 {
                // Another device may have taken over the old address, so keep
                // looking for the right one.
                l.retry(Instant::now());
                return;
            }
            // Never retry without the code on the other side's say-so: that is
            // just what an impostor would ask for.
            let why = match (rest[36 + SPAKE] != 0, l.req.pin.trim().is_empty()) {
                (true, true) => "This device asks for a code. Enter the one shown on it",
                (true, false) => "Wrong code",
                (false, _) => "This device doesn't use a code. Clear the code and try again",
            };
            drop(link);
            self.fail(why);
            return;
        };
        let start = Start {
            name: self.shared.config.lock().name.clone(),
            down: l.req.listen,
            up: l.req.talk.as_ref().map(|t| t.0),
            low_latency: l.req.latency.is_low(),
        };
        let io = LocalIo {
            capture: l.req.talk.as_ref().map(|t| t.1.clone()),
            playback: l.req.listen.map(|_| l.req.playback.clone()),
            latency: l.req.latency,
        };
        let s = Session::new(self.shared.clone(), id, false, l.addr, &keys, Some(start), io);
        l.phase = Phase::Running(s.clone());
        self.sessions.lock().insert(id, s.clone());
        s.tick(Instant::now());
    }

    /// Looks a device up in the latest scan: by identity, or by name if the app
    /// was restarted there. A wrong match only fails to pair.
    fn locate(&self, device: &Option<(u64, String)>) -> Option<SocketAddr> {
        let (id, name) = device.as_ref()?;
        let peers = self.peers.lock();
        let mut named = peers.values().filter(|p| p.0.name == *name);
        let p = peers.get(id).or_else(|| named.next().filter(|_| named.next().is_none()))?;
        p.0.addr.parse().ok()
    }

    /// A source we switched to by ourselves refused us. Leave it alone for a while
    /// instead of bothering the user, who never asked for it.
    fn turned_away(&self) -> bool {
        let mut link = self.link.lock();
        let Some(l) = link.as_mut().filter(|l| l.switched) else { return false };
        if let Some((id, _)) = &l.device {
            l.shunned.insert(*id, Instant::now() + Duration::from_secs(120));
        }
        l.retry(Instant::now());
        true
    }

    /// Keeps the link on a source that works. The rule: stay with the current one
    /// for as long as it can be reached at any address, and move to another known
    /// one only when it can't. Never move back unasked.
    fn follow_source(&self, l: &mut Link, now: Instant) {
        let healthy = matches!(&l.phase, Phase::Running(s) if !s.is_quiet() && !s.closed.load(Relaxed));
        if !l.ever_connected || healthy {
            l.lost = None;
            l.other_heard = None;
            return;
        }
        let left = matches!(&l.phase, Phase::Running(s) if s.said_bye());
        let (since, bye) = *l.lost.get_or_insert((now, false));
        if left && !bye {
            l.lost = Some((since, true));
        }
        let gone_for = now.duration_since(since);
        // Look around often at first, then sparingly.
        let every = Duration::from_millis(if gone_for < Duration::from_secs(60) { 400 } else { 2000 });
        if now.duration_since(l.last_scan) > every {
            l.last_scan = now;
            self.scan();
        }
        let Some((current, _)) = l.device.clone() else { return };
        let usable = |p: &Peer| (l.req.listen.is_none() || p.shares) && (l.req.talk.is_none() || p.accepts);
        let peers = self.peers.lock();
        let shunned = |id: &u64| l.shunned.get(id).is_some_and(|t| *t > now);
        // Answers to scans made since we lost it. Older ones prove nothing.
        let seen = |id: &u64| peers.get(id).filter(|(p, at)| *at > since && now.duration_since(*at) < Duration::from_secs(3) && usable(p) && !shunned(id));
        if seen(&current).is_some() {
            l.other_heard = None;
            // It is there but the link is dead, so the app was restarted.
            let dead = matches!(&l.phase, Phase::Running(s) if s.is_quiet()) && now.duration_since(since) > Duration::from_millis(2500);
            if dead {
                if let Phase::Running(s) = &l.phase {
                    s.close();
                }
                l.phase = Phase::Waiting;
                l.next_try = now;
            } else if matches!(l.phase, Phase::Waiting) && l.failures > 0 {
                l.next_try = l.next_try.min(now + Duration::from_millis(200));
            }
            return;
        }
        // Changing networks takes a computer a few seconds. A goodbye doesn't.
        let patience = Duration::from_millis(if l.lost.is_some_and(|x| x.1) { 1200 } else { 5000 });
        let next = self.known.lock().iter().filter(|k| k.id != current).find_map(|k| seen(&k.id).map(|(p, _)| (k.clone(), p.clone())));
        // Silence proves nothing while this device itself is offline, and just
        // after it returns the first to answer is only the quickest. So hear the
        // other source for a while before concluding that ours is gone.
        let Some((k, p)) = next else {
            l.other_heard = None;
            return;
        };
        let alone = now.duration_since(*l.other_heard.get_or_insert(now));
        if !l.req.auto_switch || gone_for < patience || alone < patience.min(Duration::from_millis(1600)) {
            return;
        }
        let Ok(addr) = p.addr.parse() else { return };
        drop(peers);
        if let Phase::Running(s) = &l.phase {
            s.close();
        }
        l.req.pin = k.pin;
        l.addr = addr;
        l.device = Some((k.id, p.name));
        l.phase = Phase::Waiting;
        l.next_try = now;
        l.failures = 0;
        l.switched = true;
        l.other_heard = None;
        l.lost = Some((now, false)); // a fresh start for the new one
    }

    fn fail(&self, why: &str) {
        *self.link.lock() = None;
        *self.failure.lock() = Some(why.into());
    }

    fn tick_loop(node: Weak<Self>) {
        let mut last_slow = Instant::now();
        let (mut last_addr, mut addr) = (Instant::now(), local_ip());
        let mut wall = SystemTime::now();
        loop {
            std::thread::sleep(Duration::from_millis(5));
            let Some(n) = node.upgrade() else { return };
            if n.stopping.load(Relaxed) {
                return;
            }
            let now = Instant::now();
            // The clock on the wall runs on during sleep, but this loop doesn't.
            let w = SystemTime::now();
            if w.duration_since(wall).is_ok_and(|d| d > Duration::from_secs(4)) {
                n.woke_up();
            }
            wall = w;
            // Covers systems that don't report changes.
            if now.duration_since(last_addr) > Duration::from_secs(1) {
                last_addr = now;
                let a = local_ip();
                if a.is_some() && a != addr {
                    n.network_changed();
                }
                addr = a; // `None` while offline, so rejoining counts too
            }
            n.tick_link(now);
            let all: Vec<_> = n.sessions.lock().values().cloned().collect();
            for s in &all {
                s.tick(now);
                if s.closed.load(Relaxed) {
                    n.sessions.lock().remove(&s.id);
                    let mut r = n.retired.lock();
                    r.push_front(s.clone());
                    r.truncate(8);
                    drop(r);
                    n.shared.stop_audio(s);
                }
            }
            if now.duration_since(last_slow) > Duration::from_secs(1) {
                last_slow = now;
                all.iter().for_each(|s| n.shared.wake_audio(s));
                n.peers.lock().retain(|_, p| p.1.elapsed() < Duration::from_secs(12));
                // Lock order matches `on_hello`.
                let mut pending = n.pending.lock();
                let mut bad = n.bad_pairings.lock();
                pending.retain(|_, p| {
                    let keep = p.began.elapsed() < Duration::from_secs(5);
                    if !keep {
                        bad.push(p.began);
                    }
                    keep
                });
            }
        }
    }

    fn tick_link(&self, now: Instant) {
        let mut link = self.link.lock();
        let Some(l) = link.as_mut() else { return };
        self.follow_source(l, now);
        let mut fatal = None;
        match &mut l.phase {
            Phase::Waiting if now >= l.next_try => {
                l.addr = self.locate(&l.device).unwrap_or(l.addr);
                let id: u32 = rand::random();
                let (pairing, msg) = Pairing::client(&l.req.pin);
                let mut hello = vec![T_HELLO];
                hello.extend(MAGIC);
                hello.extend(id.to_be_bytes());
                hello.extend(msg);
                let _ = self.shared.socket.send_to(&hello, l.addr);
                l.phase = Phase::Pairing { id, pairing: Some(pairing), hello, sent: now, began: now };
            }
            Phase::Waiting => {}
            Phase::Pairing { hello, sent, began, .. } => {
                if now.duration_since(*began) > Duration::from_secs(4) {
                    if l.ever_connected {
                        l.retry(now);
                        self.scan();
                    } else {
                        fatal = Some("No answer. Check that SoundFerry is open there, sharing is on, and both devices are on the same network".to_string());
                    }
                } else if now.duration_since(*sent) > Duration::from_millis(300) {
                    *sent = now;
                    let _ = self.shared.socket.send_to(hello, l.addr);
                }
            }
            Phase::Running(s) => {
                let live = s.live.load(Relaxed);
                if live {
                    l.ever_connected = true;
                    l.failures = 0;
                    l.addr = *s.peer.lock();
                    let (id, name) = (*s.peer_device.lock(), s.peer_name.lock().clone());
                    if self.known.lock().first().map(|k| k.id) != Some(id) {
                        remember(&mut self.known.lock(), Known { id, name: name.clone(), pin: l.req.pin.clone() });
                    }
                    l.device = Some((id, name));
                }
                if s.closed.load(Relaxed) {
                    if live {
                        l.phase = Phase::Waiting;
                        l.next_try = now + Duration::from_millis(500);
                        self.scan();
                    } else {
                        fatal = Some(s.error.lock().clone().unwrap_or_else(|| "The other device closed the connection".into()));
                    }
                }
            }
        }
        if let Some(e) = fatal {
            drop(link);
            self.fail(&e);
        }
    }
}
