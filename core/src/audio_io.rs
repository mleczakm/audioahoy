//! The sound devices behind one connection: opening them, encoding what they
//! record, and reopening them when they fail.
use crate::audio::*;
use crate::codec::{Encoder, StreamCfg};
use crate::dsp::Resampler;
use crate::jitter::{LatencyMode, Player, PlayerStats};
use anyhow::{Context, Result};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Sends one encoded packet. Returns false once the connection is gone.
pub(crate) type SendFn = Box<dyn FnMut(&[u8]) -> bool + Send>;

/// What this end does locally with each direction.
#[derive(Clone, Debug)]
pub(crate) struct LocalIo {
    pub capture: Option<CaptureSource>,
    pub playback: Option<PlaybackTarget>,
    pub latency: LatencyMode,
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

pub(crate) struct AudioIo {
    epoch: Instant,
    player: Mutex<Option<Arc<Mutex<Player>>>>,
    capture: Mutex<Option<Capture>>,
    playback: Mutex<Option<Box<dyn AudioStream>>>,
    capture_watch: Mutex<Watchdog>,
    playback_watch: Mutex<Watchdog>,
    /// Set after sleep, when streams can't be trusted.
    reopen: AtomicBool,
    restarts: AtomicU64,
    tx_peak: Arc<AtomicU32>,
}

impl AudioIo {
    pub fn new() -> Self {
        Self {
            epoch: Instant::now(),
            player: Mutex::new(None),
            capture: Mutex::new(None),
            playback: Mutex::new(None),
            capture_watch: Mutex::new(Watchdog::new()),
            playback_watch: Mutex::new(Watchdog::new()),
            reopen: AtomicBool::new(false),
            restarts: AtomicU64::new(0),
            tx_peak: Default::default(),
        }
    }

    /// Opens, or reopens, whatever should be running. Returns a message if a
    /// device can't be opened. Device calls can block for a long time.
    pub fn sync(
        &self,
        backend: &dyn AudioBackend,
        io: &LocalIo,
        tx: Option<StreamCfg>,
        rx: Option<StreamCfg>,
        send: impl Fn() -> SendFn,
        volume: impl Fn() -> f32 + Clone + Send + 'static,
    ) -> Option<String> {
        let now = self.epoch.elapsed().as_millis() as u64;
        let all = self.reopen.swap(false, Relaxed);
        let mut problem = None;
        if let (Some(cfg), Some(src)) = (tx, &io.capture) {
            let mut cap = self.capture.lock();
            let mut dog = self.capture_watch.lock();
            let had = cap.is_some();
            if cap.as_ref().map_or(true, |c| all || c.stream.needs_restart() || dog.stuck(now, *src == CaptureSource::System)) {
                self.restarts.fetch_add(had as u64, Relaxed);
                *cap = None;
                match Capture::open(backend, self.epoch, self.tx_peak.clone(), send(), cfg, src, io.latency, dog.opened(now)) {
                    Ok(c) => *cap = Some(c),
                    Err(e) => problem = Some(format!("Can't record: {e:#}")),
                }
            }
        }
        if let (Some(cfg), Some(dst)) = (rx, &io.playback) {
            let mut pb = self.playback.lock();
            let mut dog = self.playback_watch.lock();
            let had = pb.is_some();
            if pb.as_ref().map_or(true, |p| all || p.needs_restart() || dog.stuck(now, false)) {
                self.restarts.fetch_add(had as u64, Relaxed);
                *pb = None;
                match self.open_playback(backend, cfg, dst, io.latency, dog.opened(now).0, volume) {
                    Ok(p) => *pb = Some(p),
                    Err(e) => problem = Some(format!("Can't play: {e:#}")),
                }
            }
        }
        problem
    }

    fn open_playback(
        &self,
        backend: &dyn AudioBackend,
        cfg: StreamCfg,
        dst: &PlaybackTarget,
        mode: LatencyMode,
        beat: Arc<AtomicU64>,
        volume: impl Fn() -> f32 + Send + 'static,
    ) -> Result<Box<dyn AudioStream>> {
        // Reopening the speaker must not throw away what is already buffered.
        let kept = self.player();
        let player = match kept {
            Some(p) => p,
            None => Arc::new(Mutex::new(Player::new(cfg, mode)?)),
        };
        let (p, epoch) = (player.clone(), self.epoch);
        let s = backend.open_playback(dst, cfg.rate, mode.is_low(), Box::new(move |out, rate| {
            beat.store(epoch.elapsed().as_millis() as u64, Relaxed);
            p.lock().pull(out, rate, volume());
        }))?;
        *self.player.lock() = Some(player);
        Ok(s)
    }

    pub fn player(&self) -> Option<Arc<Mutex<Player>>> {
        self.player.lock().clone()
    }
    pub fn stats(&self) -> Option<PlayerStats> {
        self.player().map(|p| p.lock().stats)
    }
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.tx_peak.load(Relaxed))
    }
    pub fn restarts(&self) -> u64 {
        self.restarts.load(Relaxed)
    }
    /// Reopens everything at the next `sync`.
    pub fn reopen(&self) {
        self.reopen.store(true, Relaxed);
    }
    pub fn stop(&self) {
        *self.capture.lock() = None;
        *self.playback.lock() = None;
        *self.player.lock() = None;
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
    fn open(backend: &dyn AudioBackend, epoch: Instant, tx_peak: Arc<AtomicU32>, mut send: SendFn, cfg: StreamCfg, src: &CaptureSource, mode: LatencyMode, (beat, sound): (Arc<AtomicU64>, Arc<AtomicU64>)) -> Result<Self> {
        let mut enc = Encoder::new(cfg)?;
        // A quarter of a second at the highest rate we accept.
        let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(192_000 / 4 * 2);
        let rate_in = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (stop2, rate2) = (stop.clone(), rate_in.clone());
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
                let peak = acc.iter().fold(0.0f32, |p, x| p.max(x.abs()));
                tx_peak.store(peak.max(f32::from_bits(tx_peak.load(Relaxed)) * 0.95).to_bits(), Relaxed);
                let mut used = 0;
                while acc.len() - used >= need {
                    payload.clear();
                    if enc.encode(&acc[used..used + need], &mut payload).is_ok() && !send(&payload) {
                        return;
                    }
                    used += need;
                }
                acc.drain(..used);
            }
        }).context("starting encoder thread")?;
        let wake = worker.thread().clone();
        let stream = backend.open_capture(src, cfg.rate, mode.is_low(), Box::new(move |pcm, rate| {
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
