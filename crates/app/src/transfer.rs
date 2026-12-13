//! Phone transfer: one device offers the user's data file once on the local network, another
//! fetches it. Started by a QR code on the offering device's screen (feature `phone-transfer`).
//!
//! What travels is exactly the data file of [`crate::backup::export`], byte for byte, and what
//! arrives goes through [`crate::backup::parse`] and the ordinary import with its confirmation
//! (see [`crate::model::transfer`]). Nothing here writes a file or touches a treadmill.
//!
//! # Threat model
//!
//! The link in the QR code ([`link`]) is the only thing the two devices share. It holds the
//! offering device's local address and port and a fresh random 256-bit secret. Whoever can
//! read the screen can read the data; nobody else can.
//!
//! **Someone on the same network, without the secret**
//!
//! - cannot read the data: every byte is sealed with a key derived from the secret;
//! - cannot fetch it: the sender hands out nothing before the client has proved that it knows
//!   the secret, and learns nothing about the secret from a failed or recorded attempt;
//! - cannot change it or cut it short unnoticed: every frame is authenticated with its place
//!   in the stream, the total length is authenticated, and the stream has an authenticated
//!   end; a recorded stream of another session does not verify (both sides add a fresh nonce);
//! - *can* deny the service: connect and fail a few times ([`send::Limits::max_failures`]) and
//!   the offer ends, or drop the packets. The user sees "failed" and starts again.
//!
//! **A hostile QR code or link** (printed, on a web page, sent by another app)
//!
//! - cannot change anything by being opened: the app shows where the link points, asks before
//!   it connects, shows what the fetched file holds, and asks again before the import; each
//!   refusal of the ordinary import applies (never with a treadmill connected, a run open or a
//!   check in progress);
//! - cannot make the app connect anywhere but a private, link-local or loopback address
//!   written as a number, on a port from 1024 up ([`link::allowed`]): no public address, no
//!   host name, no redirect (the protocol has none); the app sends nothing before the other
//!   side has sent the protocol's greeting;
//! - *can* offer data of the attacker's own making from a device on the same network. It is
//!   then a data file like one the user picks for "Import data": checked as a whole, shown
//!   with its counts, its settings clamped as at every start, and imported only on the user's
//!   tap. The confirmation says that settings and workouts are replaced;
//! - cannot feed the app more than [`MAX_TRANSFER_BYTES`], nor keep it waiting beyond
//!   [`receive::Limits`].
//!
//! **Out of scope**: a compromised phone or computer (it has the data anyway), someone who
//! watches the screen or photographs the code (they hold the secret; the offer is short-lived
//! and ends with the first complete transfer), traffic analysis (sizes and times are visible).
//!
//! # Protocol
//!
//! One TCP connection, sender listening, no HTTP. `S` is the 32-byte secret of the link.
//!
//! ```text
//! sender   -> receiver   "FPT1" | Ns                       Ns: 16 random bytes
//! receiver -> sender     "FPT1" | Nc | proof               Nc: 16 random bytes
//! sender   -> receiver   frames: head, data..., end
//! receiver -> sender     ack
//! ```
//!
//! Keys (HKDF-SHA256, RFC 5869; `ring::hkdf`): `PRK = Extract(salt = Ns | Nc, ikm = S)`, then
//! one `Expand` per key with the info strings `"fennecpace transfer v1 proof"` (HMAC-SHA256
//! key), `"fennecpace transfer v1 ack"` (HMAC-SHA256 key) and `"fennecpace transfer v1 data"`
//! (ChaCha20-Poly1305 key). Every session has its own keys because both nonces are fresh.
//!
//! - `proof = HMAC(k_proof, "FPT1" | Ns | Nc)`. The sender checks it in constant time and
//!   closes the connection without a word if it is wrong.
//! - A frame is `kind (1 byte) | n (4 bytes, big endian) | n bytes`, the bytes being
//!   ChaCha20-Poly1305 output (ciphertext and 16-byte tag) under `k_data`, with the nonce
//!   `0x00000000 | counter (8 bytes, big endian)`, the counter counting the frames of the
//!   session from 0, and the kind as associated data. The head (kind 0) holds the total
//!   length as 8 bytes; data frames (kind 1) hold at most 64 KiB each; the end (kind 2) is
//!   empty and comes after exactly the announced number of bytes. `n` is checked against the
//!   frame size before anything is allocated.
//! - `ack = HMAC(k_ack, "FPT1" | Ns | Nc)`, sent once the end frame verified: only then does
//!   the sender show "done".
//!
//! The offer ends with the first transfer that was written out in full (acknowledged or not),
//! with [`send::Limits::max_failures`] connections that did not get that far, after
//! [`send::Limits::lifetime`], or when the user closes the sheet. The listener is bound to the
//! one local address that is in the link, never to all interfaces, and is closed at the end.
//!
//! Nothing but the data file leaves the device, and only to the peer that proved the secret.
//! The secret is never logged: [`link::Secret`], [`link::Link`] and [`link::LinkText`] print
//! without it.

pub mod link;
pub mod qr;
pub mod receive;
pub mod send;
mod wire;

#[cfg(test)]
mod tests;

/// Largest data file sent or accepted: 128 MiB. An export of 500 one-hour runs (the run bound)
/// is 30 to 60 MB; the phone's document picker has the same limit.
pub const MAX_TRANSFER_BYTES: u64 = 128 * 1024 * 1024;

/// Fetches the data file the device behind `link` offers and checks all of it, as a picked
/// file is checked. Nothing is written. `stop`: raised from another thread, it ends the fetch.
///
/// # Errors
///
/// Why nothing usable arrived, for the user: the fetch failed ([`receive::FetchError`]), or
/// what arrived is not a data file this app reads ([`crate::backup::parse`]).
pub fn receive_data_file(
    link: &link::Link,
    limits: &receive::Limits,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<crate::backup::DataFile, String> {
    let bytes = receive::fetch(link, limits, stop).map_err(|why| why.to_string())?;
    let unusable = |why: &dyn std::fmt::Display| format!("The data cannot be imported: {why}.");
    let text = String::from_utf8(bytes).map_err(|_| unusable(&"it is not text"))?;
    crate::backup::parse(&text).map_err(|why| unusable(&why))
}
