//! What goes over the connection: the greeting, the keys of a session, the proof, the sealed
//! frames and the acknowledgement. The construction is stated in [`super`]; this is the one
//! place that implements it, for both sides. Ciphers, key derivation and random numbers are
//! `ring`'s.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use ring::aead::{self, Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use ring::{hkdf, hmac};

use super::link::{SECRET_LEN, Secret};

/// What both sides say first: the protocol and its version.
pub const MAGIC: [u8; 4] = *b"FPT1";

/// Bytes of each side's nonce.
pub const NONCE_LEN: usize = 16;

/// Bytes of the proof and of the acknowledgement (HMAC-SHA256).
pub const MAC_LEN: usize = 32;

/// The sender's greeting: [`MAGIC`] and its nonce.
pub const GREETING_LEN: usize = MAGIC.len() + NONCE_LEN;

/// The receiver's answer: [`MAGIC`], its nonce and the proof.
pub const ANSWER_LEN: usize = MAGIC.len() + NONCE_LEN + MAC_LEN;

/// Most data in one frame.
pub const CHUNK: usize = 64 * 1024;

/// Bytes the cipher adds to a frame.
pub const TAG_LEN: usize = 16;

/// Bytes in front of a frame's sealed part: kind and length.
const FRAME_HEAD: usize = 5;

const INFO_PROOF: &[u8] = b"fennecpace transfer v1 proof";
const INFO_ACK: &[u8] = b"fennecpace transfer v1 ack";
const INFO_DATA: &[u8] = b"fennecpace transfer v1 data";

/// What a frame is; authenticated with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The total length, 8 bytes.
    Head = 0,
    /// Up to [`CHUNK`] bytes of the file.
    Data = 1,
    /// Nothing: the file is complete.
    End = 2,
}

/// Why a frame was not taken.
#[derive(Debug)]
pub enum FrameError {
    /// The connection failed, ended early or was too slow.
    Io(io::Error),
    /// The frame is not the one expected here, has an impossible length, or does not verify.
    Invalid,
}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Fresh random bytes from the system.
///
/// # Errors
///
/// The system has none to give.
pub fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0_u8; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("the system gave no random numbers"))?;
    Ok(bytes)
}

/// A fresh secret for an offer.
///
/// # Errors
///
/// The system has no random numbers to give.
pub fn new_secret() -> io::Result<Secret> {
    random::<SECRET_LEN>().map(Secret::from_bytes)
}

/// The keys of one session, and what the two authentication codes are made over.
pub struct Keys {
    proof: hmac::Key,
    ack: hmac::Key,
    data: LessSafeKey,
    transcript: [u8; MAGIC.len() + 2 * NONCE_LEN],
}

impl Keys {
    /// The keys for the secret and both sides' nonces.
    ///
    /// # Errors
    ///
    /// The key derivation failed (it does not for these lengths).
    pub fn derive(
        secret: &Secret,
        sender: &[u8; NONCE_LEN],
        receiver: &[u8; NONCE_LEN],
    ) -> io::Result<Self> {
        let failed = |_| io::Error::other("key derivation failed");
        let mut salt = [0_u8; 2 * NONCE_LEN];
        salt[..NONCE_LEN].copy_from_slice(sender);
        salt[NONCE_LEN..].copy_from_slice(receiver);
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt).extract(secret.bytes());
        let proof = hmac::Key::from(
            prk.expand(&[INFO_PROOF], hmac::HMAC_SHA256)
                .map_err(failed)?,
        );
        let ack = hmac::Key::from(prk.expand(&[INFO_ACK], hmac::HMAC_SHA256).map_err(failed)?);
        let data = UnboundKey::from(
            prk.expand(&[INFO_DATA], &CHACHA20_POLY1305)
                .map_err(failed)?,
        );
        let mut transcript = [0_u8; MAGIC.len() + 2 * NONCE_LEN];
        transcript[..MAGIC.len()].copy_from_slice(&MAGIC);
        transcript[MAGIC.len()..].copy_from_slice(&salt);
        Ok(Self {
            proof,
            ack,
            data: LessSafeKey::new(data),
            transcript,
        })
    }

    /// The receiver's proof that it knows the secret.
    pub fn proof(&self) -> [u8; MAC_LEN] {
        mac(&self.proof, &self.transcript)
    }

    /// Whether `proof` is this session's, compared in constant time.
    pub fn proof_holds(&self, proof: &[u8]) -> bool {
        hmac::verify(&self.proof, &self.transcript, proof).is_ok()
    }

    /// The receiver's word that the whole file arrived and verified.
    pub fn ack(&self) -> [u8; MAC_LEN] {
        mac(&self.ack, &self.transcript)
    }

    /// Whether `ack` is this session's, compared in constant time.
    pub fn ack_holds(&self, ack: &[u8]) -> bool {
        hmac::verify(&self.ack, &self.transcript, ack).is_ok()
    }

    /// Writes frame number `counter` of this session.
    ///
    /// # Errors
    ///
    /// The connection failed or was too slow.
    pub fn write_frame<W: Write>(
        &self,
        out: &mut W,
        counter: u64,
        kind: Kind,
        plain: &[u8],
    ) -> io::Result<()> {
        let mut sealed = Vec::with_capacity(FRAME_HEAD + plain.len() + TAG_LEN);
        sealed.push(kind as u8);
        let length =
            u32::try_from(plain.len() + TAG_LEN).map_err(|_| io::Error::other("frame too long"))?;
        sealed.extend_from_slice(&length.to_be_bytes());
        let mut body = plain.to_vec();
        self.data
            .seal_in_place_append_tag(nonce(counter), Aad::from([kind as u8]), &mut body)
            .map_err(|_| io::Error::other("sealing failed"))?;
        sealed.extend_from_slice(&body);
        out.write_all(&sealed)
    }

    /// Reads frame number `counter`, which must be of `kind` and hold at most `max` bytes.
    ///
    /// # Errors
    ///
    /// The connection failed, or the frame is another one, too long, or does not verify.
    pub fn read_frame<R: Read>(
        &self,
        from: &mut R,
        counter: u64,
        kind: Kind,
        max: usize,
    ) -> Result<Vec<u8>, FrameError> {
        let mut head = [0_u8; FRAME_HEAD];
        from.read_exact(&mut head)?;
        let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
        let length = usize::try_from(length).map_err(|_| FrameError::Invalid)?;
        // Checked before a byte of it is read or allocated.
        if head[0] != kind as u8 || length < TAG_LEN || length > max + TAG_LEN {
            return Err(FrameError::Invalid);
        }
        let mut body = vec![0_u8; length];
        from.read_exact(&mut body)?;
        let plain = self
            .data
            .open_in_place(nonce(counter), Aad::from([kind as u8]), &mut body)
            .map_err(|_| FrameError::Invalid)?
            .len();
        body.truncate(plain);
        Ok(body)
    }
}

fn mac(key: &hmac::Key, over: &[u8]) -> [u8; MAC_LEN] {
    let mut out = [0_u8; MAC_LEN];
    out.copy_from_slice(hmac::sign(key, over).as_ref());
    out
}

/// The nonce of frame `counter`: four zero bytes and the counter, big endian. A session's key
/// is used for that session only and its counter never repeats, so no nonce does.
fn nonce(counter: u64) -> Nonce {
    let mut bytes = [0_u8; aead::NONCE_LEN];
    bytes[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::assume_unique_for_key(bytes)
}

/// A connection whose every read and write must finish by a deadline: the socket's own
/// timeout is set to what is left before each call, so a peer that trickles bytes cannot keep
/// it open longer.
pub struct Timed<'a> {
    stream: &'a TcpStream,
    deadline: Instant,
}

impl<'a> Timed<'a> {
    /// `stream`, usable for `within` from now.
    pub fn new(stream: &'a TcpStream, within: Duration) -> Self {
        Self {
            stream,
            deadline: Instant::now() + within,
        }
    }

    /// Moves the deadline to `within` from now.
    pub fn extend(&mut self, within: Duration) {
        self.deadline = Instant::now() + within;
    }

    fn left(&self) -> io::Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(left)
        }
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        let mut stream = self.stream;
        stream.read(buf).map_err(timed_out)
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        let mut stream = self.stream;
        stream.write(buf).map_err(timed_out)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut stream = self.stream;
        stream.flush()
    }
}

/// A socket timeout shows as "would block" on some systems: one kind for both.
fn timed_out(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::WouldBlock {
        io::ErrorKind::TimedOut.into()
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::io::Cursor;

    use super::*;

    fn keys(secret: u8, sender: u8, receiver: u8) -> Keys {
        Keys::derive(
            &Secret::from_bytes([secret; SECRET_LEN]),
            &[sender; NONCE_LEN],
            &[receiver; NONCE_LEN],
        )
        .expect("keys")
    }

    fn frame(keys: &Keys, counter: u64, kind: Kind, plain: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        keys.write_frame(&mut out, counter, kind, plain)
            .expect("written");
        out
    }

    #[test]
    fn a_frame_opens_with_the_same_keys_counter_and_kind() {
        let k = keys(1, 2, 3);
        let sealed = frame(&k, 7, Kind::Data, b"hello");
        assert_eq!(sealed.len(), FRAME_HEAD + 5 + TAG_LEN);
        assert!(
            !sealed.windows(5).any(|w| w == b"hello"),
            "sealed, not plain"
        );
        let plain = k
            .read_frame(&mut Cursor::new(&sealed), 7, Kind::Data, CHUNK)
            .expect("opens");
        assert_eq!(plain, b"hello");
    }

    #[test]
    fn an_empty_frame_and_a_full_one_open() {
        let k = keys(1, 2, 3);
        let empty = frame(&k, 0, Kind::End, b"");
        assert_eq!(
            k.read_frame(&mut Cursor::new(&empty), 0, Kind::End, 0)
                .expect("opens"),
            b""
        );
        let full = vec![0xa5_u8; CHUNK];
        let sealed = frame(&k, 1, Kind::Data, &full);
        assert_eq!(
            k.read_frame(&mut Cursor::new(&sealed), 1, Kind::Data, CHUNK)
                .expect("opens"),
            full
        );
    }

    #[test]
    fn another_counter_kind_secret_or_nonce_does_not_open() {
        let k = keys(1, 2, 3);
        let sealed = frame(&k, 7, Kind::Data, b"hello");
        let open = |keys: &Keys, counter, kind| {
            keys.read_frame(&mut Cursor::new(&sealed), counter, kind, CHUNK)
        };
        // A frame moved to another place in the stream.
        assert!(matches!(open(&k, 8, Kind::Data), Err(FrameError::Invalid)));
        // A frame read as another kind (its kind byte says Data).
        assert!(matches!(open(&k, 7, Kind::End), Err(FrameError::Invalid)));
        // Another secret, another session of the sender, another session of the receiver.
        for other in [keys(9, 2, 3), keys(1, 9, 3), keys(1, 2, 9)] {
            assert!(matches!(
                open(&other, 7, Kind::Data),
                Err(FrameError::Invalid)
            ));
        }
    }

    #[test]
    fn a_relabelled_frame_does_not_open() {
        let k = keys(1, 2, 3);
        let mut sealed = frame(&k, 3, Kind::Data, b"");
        // An empty data frame passed off as the end of the file.
        sealed[0] = Kind::End as u8;
        assert!(matches!(
            k.read_frame(&mut Cursor::new(&sealed), 3, Kind::End, 0),
            Err(FrameError::Invalid)
        ));
    }

    #[test]
    fn every_flipped_bit_is_noticed() {
        let k = keys(1, 2, 3);
        let sealed = frame(&k, 0, Kind::Data, b"speed cap 12.0");
        for at in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[at] ^= 0x01;
            let result = k.read_frame(&mut Cursor::new(&bad), 0, Kind::Data, CHUNK);
            assert!(result.is_err(), "byte {at}");
        }
    }

    #[test]
    fn an_impossible_length_is_refused_before_it_is_read() {
        let k = keys(1, 2, 3);
        // Kind Data, 4 GiB announced, nothing behind it: refused as invalid, not as a short
        // read, so nothing of that size was allocated or waited for.
        let huge = [Kind::Data as u8, 0xff, 0xff, 0xff, 0xff];
        assert!(matches!(
            k.read_frame(&mut Cursor::new(&huge), 0, Kind::Data, CHUNK),
            Err(FrameError::Invalid)
        ));
        // One byte more than the frame may hold.
        let over = u32::try_from(CHUNK + TAG_LEN + 1).expect("fits");
        let mut head = vec![Kind::Data as u8];
        head.extend_from_slice(&over.to_be_bytes());
        assert!(matches!(
            k.read_frame(&mut Cursor::new(&head), 0, Kind::Data, CHUNK),
            Err(FrameError::Invalid)
        ));
        // Shorter than the cipher's tag.
        let short = [Kind::Data as u8, 0, 0, 0, 15];
        assert!(matches!(
            k.read_frame(&mut Cursor::new(&short), 0, Kind::Data, CHUNK),
            Err(FrameError::Invalid)
        ));
    }

    #[test]
    fn a_frame_cut_short_is_an_early_end() {
        let k = keys(1, 2, 3);
        let sealed = frame(&k, 0, Kind::Data, b"hello");
        for keep in [0, 1, FRAME_HEAD, sealed.len() - 1] {
            let result = k.read_frame(&mut Cursor::new(&sealed[..keep]), 0, Kind::Data, CHUNK);
            assert!(
                matches!(&result, Err(FrameError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof),
                "{keep} bytes"
            );
        }
    }

    #[test]
    fn the_proof_and_the_ack_hold_for_their_session_only() {
        let k = keys(1, 2, 3);
        assert!(k.proof_holds(&k.proof()));
        assert!(k.ack_holds(&k.ack()));
        // One is not the other.
        assert!(!k.proof_holds(&k.ack()));
        assert!(!k.ack_holds(&k.proof()));
        // Another secret or another nonce of either side.
        for other in [keys(9, 2, 3), keys(1, 9, 3), keys(1, 2, 9)] {
            assert!(!k.proof_holds(&other.proof()));
            assert!(!k.ack_holds(&other.ack()));
        }
        // Cut short, or nothing.
        assert!(!k.proof_holds(&k.proof()[..MAC_LEN - 1]));
        assert!(!k.proof_holds(&[]));
    }

    #[test]
    fn random_bytes_differ() {
        let a: [u8; NONCE_LEN] = random().expect("random");
        let b: [u8; NONCE_LEN] = random().expect("random");
        assert_ne!(a, b);
        assert_ne!(
            new_secret().expect("secret").bytes(),
            new_secret().expect("secret").bytes()
        );
    }
}
