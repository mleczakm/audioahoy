//! Pairing and encryption.
//!
//! The six-digit code goes through SPAKE2, so someone recording the traffic
//! cannot guess it offline: every guess needs a live handshake, and the host
//! limits those. Packets are then sealed with ChaCha20-Poly1305.
use anyhow::{anyhow, ensure, Result};
use chacha20poly1305::{aead::AeadInPlace, ChaCha20Poly1305, KeyInit, Nonce, Tag};
use hkdf::Hkdf;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

pub const HEADER: usize = 13; // type, session id, counter
pub const TAG: usize = 16;

pub struct Pairing(Spake2<Ed25519Group>);

pub struct Keys {
    pub confirm: [u8; 32],
    client: [u8; 32],
    host: [u8; 32],
}

fn ids() -> (Identity, Identity) {
    (Identity::new(b"soundferry client v1"), Identity::new(b"soundferry host v1"))
}

impl Pairing {
    pub fn client(pin: &str) -> (Self, Vec<u8>) {
        let (a, b) = ids();
        let (s, m) = Spake2::<Ed25519Group>::start_a(&Password::new(pin.trim()), &a, &b);
        (Self(s), m)
    }
    pub fn host(pin: &str) -> (Self, Vec<u8>) {
        let (a, b) = ids();
        let (s, m) = Spake2::<Ed25519Group>::start_b(&Password::new(pin.trim()), &a, &b);
        (Self(s), m)
    }
    pub fn finish(self, peer: &[u8], session: u32) -> Result<Keys> {
        let secret = self.0.finish(peer).map_err(|_| anyhow!("bad pairing message"))?;
        let hk = Hkdf::<Sha256>::new(Some(&session.to_be_bytes()), &secret);
        let get = |label: &[u8]| {
            let mut k = [0u8; 32];
            hk.expand(label, &mut k).expect("32 bytes is a valid HKDF length");
            k
        };
        Ok(Keys { confirm: get(b"confirm"), client: get(b"client to host"), host: get(b"host to client") })
    }
}

/// Compares without leaking where the first difference is.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

impl Keys {
    pub fn split(&self, is_host: bool) -> (Sealer, Opener) {
        let (tx, rx) = if is_host { (&self.host, &self.client) } else { (&self.client, &self.host) };
        (Sealer(ChaCha20Poly1305::new(tx.into())), Opener { c: ChaCha20Poly1305::new(rx.into()), top: 0, seen: [0; WINDOW / 64] })
    }
}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    n.into()
}

pub struct Sealer(ChaCha20Poly1305);

impl Sealer {
    /// `buf` holds the header followed by plaintext; it is encrypted in place.
    /// Every call must use a counter never used before with this key.
    pub fn seal(&self, counter: u64, buf: &mut Vec<u8>) {
        let (head, body) = buf.split_at_mut(HEADER);
        let tag = self.0.encrypt_in_place_detached(&nonce(counter), head, body).expect("packet is small");
        buf.extend_from_slice(&tag);
    }
}

const WINDOW: usize = 4096;

pub struct Opener {
    c: ChaCha20Poly1305,
    top: u64,
    seen: [u64; WINDOW / 64],
}

impl Opener {
    /// Decrypts in place. Returns the plaintext and whether this is the newest
    /// packet so far. Forged, repeated and very old packets are refused.
    pub fn open<'a>(&mut self, counter: u64, pkt: &'a mut [u8]) -> Result<(&'a [u8], bool)> {
        ensure!(pkt.len() >= HEADER + TAG, "short packet");
        ensure!(counter.saturating_add(WINDOW as u64) > self.top && !(counter <= self.top && self.is_seen(counter)), "replayed packet");
        let n = pkt.len() - TAG;
        let (rest, tag) = pkt.split_at_mut(n);
        let (head, body) = rest.split_at_mut(HEADER);
        self.c.decrypt_in_place_detached(&nonce(counter), head, body, Tag::from_slice(tag)).map_err(|_| anyhow!("bad packet"))?;
        let newest = counter > self.top;
        if newest {
            if counter - self.top >= WINDOW as u64 {
                self.seen = [0; WINDOW / 64];
            } else {
                for c in self.top + 1..=counter {
                    self.seen[(c as usize % WINDOW) / 64] &= !(1 << (c % 64));
                }
            }
            self.top = counter;
        }
        self.seen[(counter as usize % WINDOW) / 64] |= 1 << (counter % 64);
        Ok((body, newest))
    }
    fn is_seen(&self, c: u64) -> bool {
        self.seen[(c as usize % WINDOW) / 64] >> (c % 64) & 1 == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(a: &str, b: &str) -> (Keys, Keys) {
        let (c, cm) = Pairing::client(a);
        let (h, hm) = Pairing::host(b);
        (c.finish(&hm, 7).unwrap(), h.finish(&cm, 7).unwrap())
    }

    #[test]
    fn pin_must_match() {
        let (c, h) = pair("123456", " 123456 ");
        assert!(same(&c.confirm, &h.confirm));
        let (c, h) = pair("123456", "123457");
        assert!(!same(&c.confirm, &h.confirm));
    }

    #[test]
    fn rejects_replay_and_tampering() {
        let (c, h) = pair("1", "1");
        let (tx, _) = c.split(false);
        let (_, mut rx) = h.split(true);
        let make = |n: u64| { let mut b = vec![9; HEADER]; b.extend(b"hello"); tx.seal(n, &mut b); b };
        for n in [1u64, 3, 2, 5000, 4999, 9100] {
            let p = make(n);
            assert_eq!(rx.open(n, &mut p.clone()).unwrap().0, b"hello");
            assert!(rx.open(n, &mut p.clone()).is_err(), "replay {n}");
        }
        assert!(rx.open(4, &mut make(4)).is_err(), "too old");
        for i in 0..make(9200).len() {
            let mut p = make(9200);
            p[i] ^= 1;
            assert!(rx.open(9200, &mut p).is_err());
        }
        assert!(rx.open(9200, &mut make(9200)).is_ok());
    }
}
