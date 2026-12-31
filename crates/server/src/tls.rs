//! The server's own certificate, made at the first start. No authority signed it: the app
//! knows the server by the certificate's SHA-256, which is in every QR code the server or a
//! signed-in device shows. Behind a reverse proxy with a certificate of its own none is
//! needed.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use fennecpace_sync::link::Fingerprint;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

use crate::keys::sha256;

/// File names in the data folder.
const CERTIFICATE: &str = "certificate.pem";
const KEY: &str = "certificate-key.pem";

/// The files that make this server the one its devices know.
pub const FILES: [&str; 2] = [CERTIFICATE, KEY];

/// The certificate and its key, ready to serve.
pub struct Identity {
    /// For the listener.
    pub config: Arc<rustls::ServerConfig>,
    /// What the app knows it by.
    pub fingerprint: Fingerprint,
}

fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

/// Reads the certificate in `dir`, or makes one there. It is valid for good: the app looks at
/// the certificate itself, not at a date, and a new one would lock every device out.
///
/// # Errors
///
/// The files cannot be read or written, or hold no certificate and key.
#[expect(
    deprecated,
    reason = "ring everywhere, as in the app: the other provider needs a C build system"
)]
pub fn identity(dir: &Path) -> io::Result<Identity> {
    let (certificate, key) = (dir.join(CERTIFICATE), dir.join(KEY));
    // Both or neither: a half-written pair is made anew only if no certificate was ever shown.
    if !certificate.exists() {
        let made =
            rcgen::generate_simple_self_signed(vec!["fennecpace".to_owned()]).map_err(other)?;
        write_private(&key, &made.signing_key.serialize_pem())?;
        fs::write(&certificate, made.cert.pem())?;
    }
    let certificate = CertificateDer::from_pem_file(&certificate).map_err(other)?;
    let key = PrivateKeyDer::from_pem_file(&key).map_err(other)?;
    let fingerprint = Fingerprint(sha256(&certificate));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(other)?
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .map_err(other)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Identity {
        config: Arc::new(config),
        fingerprint,
    })
}

/// Writes a file only this user can read.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write as _;
    create_private(path)?.write_all(text.as_bytes())
}

/// Makes an empty file only this user can read.
pub(crate) fn create_private(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}
