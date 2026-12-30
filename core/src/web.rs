//! Lets a web page listen to, or speak through, this device.
//!
//! Browsers can't send plain UDP, but they can open a WebRTC connection
//! straight to a local address, even from an https page. No signalling server is
//! needed, because the page already knows everything it would have to say: the
//! address, this device's certificate fingerprint and a secret token all come
//! from the link behind the QR code.
//!
//! The token is the ICE password. A page without it gets no answer at all, which
//! matters: otherwise any website could try local addresses and listen in. The
//! fingerprint lets the browser make sure it reached the right device.
use crate::audio_io::{AudioIo, LocalIo, SendFn};
use crate::codec::{Codec, StreamCfg};
use crate::jitter::LatencyMode;
use crate::node::{Shared, WebIdentity};
use crate::session::SessionStatus;
use anyhow::{Context, Result};
use hmac::{Hmac, Mac};
use parking_lot::Mutex;
use serde::Deserialize;
use sha2::Digest;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use str0m::channel::{ChannelConfig, ChannelId, Reliability};
use str0m::ice::IceCreds;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcConfig};

/// ICE user name. Not a secret; it only tells our packets from stray ones.
const UFRAG: &str = "soundferry";
const MAX_CLIENTS: usize = 8;
const PAGE: &str = "https://mleczakm.github.io/aplikacje/soundferry/app/";

impl WebIdentity {
    pub fn generate() -> Option<Self> {
        let c = str0m::crypto::from_feature_flags().dtls_provider.generate_certificate()?;
        let token = (0..32).map(|_| rand::Rng::sample(&mut rand::rngs::OsRng, rand::distributions::Alphanumeric) as char).collect();
        Some(Self { cert: c.certificate, key: c.private_key, token })
    }

    /// What the QR code holds. The part after `#` never leaves the browser.
    pub fn link(&self, ip: IpAddr, port: u16) -> String {
        let print: String = sha2::Sha256::digest(&self.cert).iter().map(|b| format!("{b:02x}")).collect();
        format!("{PAGE}#{ip}:{port},{print},{}", self.token)
    }
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum Request {
    Start { name: String, listen: bool, talk: bool },
    Ping { n: f64 },
    Bye,
}

struct Client {
    rtc: Rtc,
    from: SocketAddr,
    to: SocketAddr,
    control: ChannelId,
    data: ChannelId,
    began: Instant,
    last_rx: Instant,
    next: Instant,
    link: Option<Arc<Link>>,
}

/// The part of a client that the sound threads and the window look at.
struct Link {
    name: String,
    from: SocketAddr,
    audio: AudioIo,
    io: LocalIo,
    down: Option<StreamCfg>,
    up: Option<StreamCfg>,
    /// Encoded audio on its way to the network thread.
    out: Mutex<std::collections::VecDeque<Vec<u8>>>,
    seq: std::sync::atomic::AtomicU32,
    closed: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Link {
    fn sync(self: &Arc<Self>, shared: &Arc<Shared>) {
        if self.closed.load(Relaxed) {
            return self.audio.stop();
        }
        let weak = Arc::downgrade(self);
        let send = move || -> SendFn {
            let weak = weak.clone();
            Box::new(move |payload| {
                let Some(l) = weak.upgrade() else { return false };
                let mut p = l.seq.fetch_add(1, Relaxed).to_be_bytes().to_vec();
                p.extend_from_slice(payload);
                let mut q = l.out.lock();
                if q.len() > 400 {
                    q.pop_front();
                }
                q.push_back(p);
                true
            })
        };
        let s = shared.clone();
        *self.error.lock() = self.audio.sync(&*shared.backend, &self.io, self.down, self.up, send, move || s.volume());
        if self.closed.load(Relaxed) {
            self.audio.stop();
        }
    }
}

type Links = Arc<Mutex<Vec<Arc<Link>>>>;

pub struct WebHost {
    port: u16,
    shared: Arc<Shared>,
    links: Links,
    drop_all: Arc<AtomicBool>,
}

impl WebHost {
    pub(crate) fn start(shared: Arc<Shared>, stopping: Arc<AtomicBool>) -> Result<Self> {
        // Always the next one up, so that browsers find it again after a restart.
        let port = shared.socket.local_addr()?.port().checked_add(1).unwrap_or(0);
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))
            .or_else(|_| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)))
            .context("opening the port for browsers")?;
        let _ = socket2::SockRef::from(&socket).set_send_buffer_size(1 << 20);
        let host = Self { port: socket.local_addr()?.port(), shared: shared.clone(), links: Default::default(), drop_all: Default::default() };
        let mut run = Run { socket, shared, stopping, links: host.links.clone(), drop_all: host.drop_all.clone(), clients: vec![] };
        std::thread::Builder::new().name("sf-web".into()).spawn(move || run.run())?;
        Ok(host)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn drop_clients(&self) {
        self.drop_all.store(true, Relaxed);
    }

    pub fn restart_audio(&self) {
        for l in self.links.lock().iter().cloned() {
            l.audio.reopen();
            let s = self.shared.clone();
            self.shared.audio_job(move || l.sync(&s));
        }
    }

    pub fn status(&self) -> Vec<SessionStatus> {
        self.links.lock().iter().map(|l| SessionStatus {
            peer: l.name.clone(),
            address: l.from.to_string(),
            is_host: true,
            live: true,
            receiving: l.up,
            sending: l.down,
            player: l.audio.stats(),
            send_peak: l.audio.peak(),
            rtt_ms: 0.0,
            resent: 0,
            restarts: l.audio.restarts(),
            error: l.error.lock().clone(),
        }).collect()
    }
}

struct Run {
    socket: UdpSocket,
    shared: Arc<Shared>,
    stopping: Arc<AtomicBool>,
    links: Links,
    drop_all: Arc<AtomicBool>,
    clients: Vec<Client>,
}

impl Run {
    fn run(&mut self) {
        let mut buf = vec![0u8; 2048];
        let mut slow = Instant::now();
        while !self.stopping.load(Relaxed) {
            // Short waits only while there is audio to pass on.
            let wait = if self.clients.is_empty() { 200 } else { 3 };
            let _ = self.socket.set_read_timeout(Some(Duration::from_millis(wait)));
            let mut got = self.socket.recv_from(&mut buf);
            let _ = self.socket.set_nonblocking(true);
            for _ in 0..64 {
                let Ok((n, from)) = got else { break };
                self.on_packet(&buf[..n], from);
                got = self.socket.recv_from(&mut buf);
            }
            let _ = self.socket.set_nonblocking(false);
            if self.drop_all.swap(false, Relaxed) {
                self.clients.iter_mut().for_each(|c| {
                    say(c, r#"{"t":"bye"}"#);
                    c.last_rx = Instant::now() - Duration::from_secs(3600);
                });
            }
            for i in 0..self.clients.len() {
                self.drive(i);
            }
            let (links, shared) = (&self.links, &self.shared);
            self.clients.retain(|c| {
                // An unfinished connection gets ten seconds. A finished one may
                // be quiet for as long as it takes to change access points.
                let limit = if c.link.is_some() { 20 } else { 10 };
                let since = if c.link.is_some() { c.last_rx } else { c.began.max(c.last_rx - Duration::from_secs(1)) };
                let keep = c.rtc.is_alive() && since.elapsed() < Duration::from_secs(limit);
                if let (false, Some(l)) = (keep, &c.link) {
                    l.closed.store(true, Relaxed);
                    links.lock().retain(|x| !Arc::ptr_eq(x, l));
                    let (l, s) = (l.clone(), shared.clone());
                    shared.audio_job(move || l.sync(&s));
                }
                keep
            });
            if slow.elapsed() > Duration::from_secs(1) {
                slow = Instant::now();
                for l in self.links.lock().iter().cloned() {
                    let s = self.shared.clone();
                    self.shared.audio_job(move || l.sync(&s));
                }
            }
        }
    }

    fn on_packet(&mut self, p: &[u8], from: SocketAddr) {
        let now = Instant::now();
        let known = self.clients.iter().find(|c| c.from == from).map(|c| c.to);
        let port = self.socket.local_addr().map_or(0, |a| a.port());
        let Some(to) = known.or_else(|| local_address_for(from).map(|ip| SocketAddr::new(ip, port))) else { return };
        let Ok(contents) = p.try_into() else { return };
        let input = Input::Receive(now, Receive { proto: Protocol::Udp, source: from, destination: to, contents });
        let found = self.clients.iter().position(|c| c.rtc.accepts(&input));
        let i = match found {
            Some(i) => i,
            None => {
                let Some(id) = self.shared.config.lock().web.clone() else { return };
                let Some(theirs) = check_hello(p, &id.token) else { return };
                if self.clients.len() >= MAX_CLIENTS {
                    return;
                }
                let Some(c) = new_client(&id, theirs, to, from) else { return };
                self.clients.push(c);
                self.clients.len() - 1
            }
        };
        let c = &mut self.clients[i];
        c.last_rx = now;
        c.from = from;
        c.to = to;
        if c.rtc.handle_input(input).is_err() {
            c.rtc.disconnect();
        }
        self.drive(i);
    }

    /// Lets one connection do whatever it has to do now.
    fn drive(&mut self, i: usize) {
        let now = Instant::now();
        let mut requests = vec![];
        {
            let c = &mut self.clients[i];
            if let Some(l) = c.link.clone() {
                let batch: Vec<_> = l.out.lock().drain(..).collect();
                if let Some(mut ch) = c.rtc.channel(c.data) {
                    for p in batch {
                        let _ = ch.write(true, &p); // full means too slow: drop
                    }
                }
                c.next = now;
            }
            if now >= c.next && c.rtc.handle_input(Input::Timeout(now)).is_err() {
                c.rtc.disconnect();
            }
            loop {
                match c.rtc.poll_output() {
                    Ok(Output::Transmit(t)) => drop(self.socket.send_to(&t.contents, t.destination)),
                    Ok(Output::Timeout(t)) => {
                        c.next = t;
                        break;
                    }
                    Ok(Output::Event(Event::ChannelData(d))) => {
                        if d.id == c.control {
                            requests.extend(serde_json::from_slice::<Request>(&d.data).ok());
                        } else if let (Some(p), true) = (c.link.as_ref().and_then(|l| l.audio.player()), d.data.len() > 4) {
                            let seq = u32::from_be_bytes(d.data[..4].try_into().unwrap());
                            p.lock().insert(seq as u64, &d.data[4..], now);
                        }
                    }
                    Ok(Output::Event(_)) => {}
                    Err(_) => {
                        c.rtc.disconnect();
                        break;
                    }
                }
            }
        }
        for r in requests {
            self.on_request(i, r);
        }
    }

    fn on_request(&mut self, i: usize, r: Request) {
        let c = &mut self.clients[i];
        match r {
            Request::Ping { n } => {
                // A browser can't search the network, so keep it informed of every
                // address where it may find us later.
                let port = self.socket.local_addr().map_or(0, |a| a.port());
                let at: Vec<_> = own_addresses().map(|ip| format!("{ip}:{port}")).collect();
                say(c, &serde_json::json!({ "t": "pong", "n": n, "at": at }).to_string());
            }
            Request::Bye => c.rtc.disconnect(),
            Request::Start { .. } if c.link.is_some() => {}
            Request::Start { name, listen, talk } => {
                let cfg = self.shared.config.lock().clone();
                let refuse = match () {
                    _ if listen && cfg.host.share.is_none() => Some("not-sharing"),
                    _ if talk && cfg.host.play.is_none() => Some("not-accepting"),
                    _ if !listen && !talk => Some("nothing"),
                    _ => None,
                };
                if let Some(code) = refuse {
                    return say(c, &format!(r#"{{"t":"error","code":"{code}"}}"#));
                }
                // The page plays plain PCM, so both ways are lossless.
                let pcm = StreamCfg::new(Codec::Pcm24, 48_000, 0, false);
                let l = Arc::new(Link {
                    name: name.chars().filter(|c| !c.is_control()).take(64).collect(),
                    from: c.from,
                    audio: AudioIo::new(),
                    io: LocalIo { capture: cfg.host.share.filter(|_| listen), playback: cfg.host.play.filter(|_| talk), latency: LatencyMode::Balanced },
                    down: listen.then_some(pcm),
                    up: talk.then_some(pcm),
                    out: Default::default(),
                    seq: Default::default(),
                    closed: AtomicBool::new(false),
                    error: Mutex::new(None),
                });
                c.link = Some(l.clone());
                self.links.lock().push(l.clone());
                let hello = serde_json::json!({ "t": "ok", "name": cfg.name, "frame": pcm.frame, "rate": pcm.rate });
                say(c, &hello.to_string());
                let s = self.shared.clone();
                self.shared.audio_job(move || l.sync(&s));
            }
        }
    }
}

fn say(c: &mut Client, json: &str) {
    if let Some(mut ch) = c.rtc.channel(c.control) {
        let _ = ch.write(false, json.as_bytes());
    }
    // Sent by the next `drive`.
    c.next = Instant::now();
}

fn new_client(id: &WebIdentity, theirs: String, to: SocketAddr, from: SocketAddr) -> Option<Client> {
    let now = Instant::now();
    let mut rtc = RtcConfig::new()
        .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
        .set_dtls_cert(str0m::config::DtlsCert { certificate: id.cert.clone(), private_key: id.key.clone() })
        .set_ice_lite(true)
        // The browser proved itself with the token; its certificate is new
        // every time and tells us nothing.
        .set_fingerprint_verification(false)
        .set_local_ice_credentials(IceCreds { ufrag: UFRAG.into(), pass: id.token.clone() })
        .build(now);
    rtc.add_local_candidate(Candidate::host(to, "udp").ok()?);
    let mut api = rtc.direct_api();
    // This side only answers checks, so it never needs the browser's password.
    api.set_remote_ice_credentials(IceCreds { ufrag: theirs, pass: "unused-by-an-ice-lite-agent".into() });
    api.set_ice_controlling(false);
    // Required, but not compared with anything; see above.
    api.set_remote_fingerprint("sha-256 00:00".parse().ok()?);
    api.start_dtls(false).ok()?;
    api.start_sctp(false);
    let control = api.create_data_channel(ChannelConfig { label: "control".into(), negotiated: Some(1), ..Default::default() });
    let data = api.create_data_channel(ChannelConfig {
        label: "audio".into(),
        ordered: false,
        // Long enough to resend a lost packet once or twice.
        reliability: Reliability::MaxPacketLifetime { lifetime: 200 },
        negotiated: Some(2),
        ..Default::default()
    });
    Some(Client { rtc, from, to, control, data, began: now, last_rx: now, next: now, link: None })
}

fn own_addresses() -> impl Iterator<Item = Ipv4Addr> {
    if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter_map(|i| match i.ip() {
        IpAddr::V4(a) if a.is_private() || a.is_link_local() => Some(a),
        _ => None,
    }).take(6)
}

/// Which of our addresses a packet from `peer` arrived at.
fn local_address_for(peer: SocketAddr) -> Option<IpAddr> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect(peer).ok()?;
    Some(s.local_addr().ok()?.ip())
}

/// Accepts a STUN binding request signed with our token, and returns the
/// browser's ICE user name. Anything else must not cost us any work or memory.
fn check_hello(p: &[u8], token: &str) -> Option<String> {
    if p.len() < 20 || p[..2] != [0, 1] || p[4..8] != [0x21, 0x12, 0xA4, 0x42] {
        return None;
    }
    let (mut at, mut user) = (20, None);
    while at + 4 <= p.len() {
        let kind = u16::from_be_bytes([p[at], p[at + 1]]);
        let len = u16::from_be_bytes([p[at + 2], p[at + 3]]) as usize;
        let body = p.get(at + 4..at + 4 + len)?;
        match kind {
            0x0006 => user = std::str::from_utf8(body).ok()?.strip_prefix(UFRAG)?.strip_prefix(':').map(str::to_string),
            0x0008 => {
                // The signature covers everything before it, with the length
                // field counting up to and including the signature.
                let mut mac = Hmac::<sha1::Sha1>::new_from_slice(token.as_bytes()).ok()?;
                mac.update(&p[..2]);
                mac.update(&((at - 20 + 24) as u16).to_be_bytes());
                mac.update(&p[4..at]);
                mac.verify_slice(body).ok()?;
                return user;
            }
            _ => {}
        }
        at += 4 + len.div_ceil(4) * 4;
    }
    None
}
