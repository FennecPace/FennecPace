//! Keys: what locks a user's data, and what unlocks that.
//!
//! Every account has a random key of its own ([`AccountKey`]); every record is encrypted with
//! it. The database holds that key only *locked*, once for each thing that may open it:
//!
//! - the password (Argon2id makes the lock and, apart from it, what a sign-in is checked by);
//! - the token of each signed-in device;
//! - the recovery code.
//!
//! None of these is in the database, only what they are recognised by. So a record can be read
//! while the server answers a request of its own user, and at no other time: not by an
//! administrator, and not from the database file or a backup of it. There is no key that opens
//! all accounts.

use argon2::{Algorithm, Argon2, Params, Version};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::{digest, hmac};

use crate::Error;

/// Bytes of every key.
const KEY_LEN: usize = 32;

/// Argon2id: 19 MiB, two passes, one lane. The recommended least; a Raspberry Pi manages it in
/// well under a second.
const ARGON_MEMORY_KIB: u32 = 19 * 1024;
const ARGON_PASSES: u32 = 2;

/// Random bytes from the system.
///
/// # Errors
///
/// The system has none.
pub fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Crypto)?;
    Ok(bytes)
}

/// The letters of codes a person types: no 0, 1, I, L, O, U.
const LETTERS: &[u8; 30] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A random code of `N` letters, about 4.9 bits each.
///
/// # Errors
///
/// As [`random`].
pub fn code<const N: usize>() -> Result<String, Error> {
    let mut text = String::with_capacity(N);
    while text.len() < N {
        for byte in random::<N>()? {
            // 240 is the largest multiple of 30 in a byte: every letter is as likely.
            if byte < 240 && text.len() < N {
                text.push(char::from(LETTERS[usize::from(byte) % LETTERS.len()]));
            }
        }
    }
    Ok(text)
}

/// A typed code as [`code`] made it: upper case, without spaces and dashes.
#[must_use]
pub fn typed_code(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// A key that locks something else. Has no `Debug`, as everything here that is secret.
pub struct Lock([u8; KEY_LEN]);

impl Lock {
    fn key(&self) -> Result<LessSafeKey, Error> {
        UnboundKey::new(&AES_256_GCM, &self.0)
            .map(LessSafeKey::new)
            .map_err(|_| Error::Crypto)
    }

    /// Encrypts `plain`. `place` says where the result belongs; it opens nowhere else.
    ///
    /// # Errors
    ///
    /// No random bytes.
    pub fn seal(&self, place: &str, plain: &[u8]) -> Result<Vec<u8>, Error> {
        let nonce = random::<NONCE_LEN>()?;
        let mut sealed = plain.to_vec();
        self.key()?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(place.as_bytes()),
                &mut sealed,
            )
            .map_err(|_| Error::Crypto)?;
        Ok([&nonce[..], &sealed].concat())
    }

    /// Decrypts what [`Lock::seal`] made for the same `place`.
    ///
    /// # Errors
    ///
    /// Another key, another place, or changed bytes.
    pub fn open(&self, place: &str, sealed: &[u8]) -> Result<Vec<u8>, Error> {
        let (nonce, body) = sealed.split_at_checked(NONCE_LEN).ok_or(Error::Crypto)?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| Error::Crypto)?;
        let mut body = body.to_vec();
        let plain = self
            .key()?
            .open_in_place(nonce, Aad::from(place.as_bytes()), &mut body)
            .map_err(|_| Error::Crypto)?;
        Ok(plain.to_vec())
    }
}

/// The key of one account's data.
pub struct AccountKey(Lock);

impl AccountKey {
    /// A new one.
    ///
    /// # Errors
    ///
    /// As [`random`].
    pub fn new() -> Result<Self, Error> {
        Ok(Self(Lock(random()?)))
    }

    /// This key, locked with `lock`.
    ///
    /// # Errors
    ///
    /// As [`Lock::seal`].
    pub fn locked(&self, lock: &Lock, account: i64) -> Result<Vec<u8>, Error> {
        lock.seal(&format!("key/{account}"), &self.0.0)
    }

    /// The key again.
    ///
    /// # Errors
    ///
    /// As [`Lock::open`].
    pub fn unlock(lock: &Lock, account: i64, locked: &[u8]) -> Result<Self, Error> {
        let key = lock.open(&format!("key/{account}"), locked)?;
        Ok(Self(Lock(key.try_into().map_err(|_| Error::Crypto)?)))
    }

    /// The account's data is sealed and opened with this.
    #[must_use]
    pub const fn data(&self) -> &Lock {
        &self.0
    }
}

/// What a password gives: the lock, and what the server recognises it by.
pub struct FromPassword {
    /// Locks the account's key.
    pub lock: Lock,
    /// Stored to check a sign-in. Says nothing about the lock.
    pub check: [u8; KEY_LEN],
}

/// Works out what a password gives. Slow on purpose.
///
/// # Errors
///
/// Not enough memory.
pub fn from_password(password: &str, salt: &[u8]) -> Result<FromPassword, Error> {
    let params =
        Params::new(ARGON_MEMORY_KIB, ARGON_PASSES, 1, Some(KEY_LEN)).map_err(|_| Error::Crypto)?;
    let mut root = [0; KEY_LEN];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut root)
        .map_err(|_| Error::Crypto)?;
    Ok(FromPassword {
        lock: Lock(derived(&root, "lock")),
        check: derived(&root, "check"),
    })
}

/// What a long random secret (a device's token, a recovery code) gives: its lock, and what the
/// server recognises it by. No slow function is needed: such a secret cannot be guessed.
#[must_use]
pub fn from_secret(secret: &str) -> FromPassword {
    FromPassword {
        lock: Lock(derived(secret.as_bytes(), "lock")),
        check: derived(secret.as_bytes(), "check"),
    }
}

fn derived(root: &[u8], what: &str) -> [u8; KEY_LEN] {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, root), what.as_bytes());
    let mut key = [0; KEY_LEN];
    key.copy_from_slice(tag.as_ref());
    key
}

/// Compares in a time that does not depend on where they differ.
#[must_use]
pub fn same(a: &[u8], b: &[u8]) -> bool {
    // Equal digests under a random key: comparing those tells nothing about the values.
    let Ok(key) = random::<KEY_LEN>() else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, &key);
    hmac::verify(&key, a, hmac::sign(&key, b).as_ref()).is_ok()
}

/// The SHA-256 of `bytes`.
#[must_use]
pub fn sha256(bytes: &[u8]) -> [u8; KEY_LEN] {
    let mut sum = [0; KEY_LEN];
    sum.copy_from_slice(digest::digest(&digest::SHA256, bytes).as_ref());
    sum
}

/// The code an authenticator app shows (RFC 6238: SHA-1, 30 seconds, 6 digits, which is what
/// every such app can do).
pub mod second_factor {
    use ring::hmac;

    use super::same;

    /// Seconds a code is shown.
    pub const STEP: u64 = 30;

    /// The code of a time step.
    #[must_use]
    pub fn code_at(secret: &[u8], step: u64) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
        let tag = hmac::sign(&key, &step.to_be_bytes());
        let tag = tag.as_ref();
        let at = usize::from(tag[19] & 0x0f);
        let number = u32::from_be_bytes([tag[at] & 0x7f, tag[at + 1], tag[at + 2], tag[at + 3]]);
        format!("{:06}", number % 1_000_000)
    }

    /// The time step `code` is right for: now, or the one before or after (clocks differ).
    /// `None`: wrong, or not newer than `last`, the step of the last code used: a code counts
    /// once.
    #[must_use]
    pub fn check(secret: &[u8], code: &str, now_ms: u64, last: u64) -> Option<u64> {
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        let now = now_ms / 1000 / STEP;
        (now.saturating_sub(1)..=now + 1)
            .find(|&step| step > last && same(code_at(secret, step).as_bytes(), code.as_bytes()))
    }

    /// The secret in base32, as authenticator apps take it.
    #[must_use]
    pub fn base32(secret: &[u8]) -> String {
        const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        let mut text = String::new();
        let (mut bits, mut held) = (0_u32, 0_u32);
        for &byte in secret {
            held = held << 8 | u32::from(byte);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                text.push(char::from(ALPHABET[(held >> bits & 31) as usize]));
            }
            held &= (1 << bits) - 1;
        }
        if bits > 0 {
            text.push(char::from(ALPHABET[(held << (5 - bits) & 31) as usize]));
        }
        text
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_codes_are_those_of_the_standard() {
            // RFC 6238, appendix B, cut to six digits.
            let secret = b"12345678901234567890";
            for (secs, code) in [
                (59, "287082"),
                (1_111_111_109, "081804"),
                (1_234_567_890, "005924"),
                (20_000_000_000, "353130"),
            ] {
                assert_eq!(check(secret, code, secs * 1000, 0), Some(secs / 30));
                // One step off is fine, two are not.
                assert!(check(secret, code, (secs + 30) * 1000, 0).is_some());
                assert!(check(secret, code, (secs + 60) * 1000, 0).is_none());
                assert!(
                    check(secret, code, secs * 1000, secs / 30).is_none(),
                    "once"
                );
            }
        }

        #[test]
        fn base32_is_that_of_the_standard() {
            for (plain, text) in [
                ("", ""),
                ("f", "MY"),
                ("fo", "MZXQ"),
                ("foo", "MZXW6"),
                ("foobar", "MZXW6YTBOI"),
            ] {
                assert_eq!(base32(plain.as_bytes()), text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::expect_used, reason = "test code")]
    use super::*;

    #[test]
    fn sealed_opens_only_with_its_key_in_its_place_and_unchanged() {
        let lock = Lock([7; KEY_LEN]);
        let sealed = lock.seal("1/run/a", b"run").expect("sealed");
        assert_eq!(lock.open("1/run/a", &sealed).expect("open"), b"run");
        assert!(lock.open("2/run/a", &sealed).is_err());
        assert!(Lock([8; KEY_LEN]).open("1/run/a", &sealed).is_err());
        for at in [0, NONCE_LEN, sealed.len() - 1] {
            let mut changed = sealed.clone();
            changed[at] ^= 1;
            assert!(lock.open("1/run/a", &changed).is_err(), "byte {at}");
        }
        for cut in [0, NONCE_LEN - 1, NONCE_LEN, sealed.len() - 1] {
            assert!(lock.open("1/run/a", &sealed[..cut]).is_err());
        }
        assert_ne!(sealed, lock.seal("1/run/a", b"run").expect("sealed"));
    }

    #[test]
    fn an_account_key_opens_with_what_locked_it_only() {
        let key = AccountKey::new().expect("key");
        let right = from_secret("token");
        let locked = key.locked(&right.lock, 1).expect("locked");
        let again = AccountKey::unlock(&right.lock, 1, &locked).expect("unlocked");
        assert_eq!(again.0.0, key.0.0);
        assert!(AccountKey::unlock(&from_secret("other").lock, 1, &locked).is_err());
        assert!(AccountKey::unlock(&right.lock, 2, &locked).is_err());
    }

    #[test]
    fn a_password_gives_the_same_again_and_its_check_is_not_its_lock() {
        let a = from_password("correct horse", b"salt salt salt s").expect("made");
        let b = from_password("correct horse", b"salt salt salt s").expect("made");
        assert!(same(&a.check, &b.check));
        assert_eq!(a.lock.0, b.lock.0);
        assert_ne!(a.lock.0, a.check);
        let salted = from_password("correct horse", b"other salt other").expect("made");
        assert!(!same(&a.check, &salted.check));
    }

    #[test]
    fn a_code_has_its_length_and_reads_back_as_typed() {
        let made = code::<10>().expect("code");
        assert_eq!(made.len(), 10);
        assert!(made.bytes().all(|b| LETTERS.contains(&b)));
        let typed = format!(" {}-{} ", made[..5].to_lowercase(), &made[5..]);
        assert_eq!(typed_code(&typed), made);
    }
}
