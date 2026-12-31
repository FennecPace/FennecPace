//! The requests to a sync server: JSON over HTTPS, as [`fennecpace_sync::protocol`] says.
//!
//! A server at home makes its own certificate, which nobody else vouches for. The link that adds
//! a device carries the SHA-256 of it, and then exactly that certificate is accepted, whatever
//! name or address it is reached by. Without one the certificate is checked as browsers do. In
//! both cases the check is over before the first byte of a request leaves, so an impostor learns
//! neither a password nor a token.

use std::fmt;
use std::io::{BufReader, Read, Write as _};
use std::marker::PhantomData;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fennecpace_sync::link::Fingerprint;
use fennecpace_sync::protocol::{BASE, ErrorCode, MAX_MESSAGE_BYTES, Refusal};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde::Deserializer as _;
use serde::Serialize;
use serde::de::{DeserializeOwned, SeqAccess, Visitor};
use sha2::{Digest as _, Sha256};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, TcpConnector, Transport,
    TransportAdapter,
};

use super::{Failure, Place, Secret};
use crate::update::http;

/// Whole-request limit of the small requests.
const QUICK: Duration = Duration::from_secs(30);

/// Whole-request limit of those with the user's data, on a slow line.
const LONG: Duration = Duration::from_secs(10 * 60);

/// Longest answer read: a page is at most [`MAX_MESSAGE_BYTES`] of content, which JSON writes
/// in up to twice as much.
const MAX_ANSWER: u64 = 2 * MAX_MESSAGE_BYTES as u64;

/// Longest list of deleted records, all with their content. It is read one by one, never held
/// whole.
const MAX_TRASH: u64 = 512 * 1024 * 1024;

/// How much a request may move, and how long it may take.
#[derive(Debug, Clone, Copy)]
pub enum Size {
    /// A sign-in, a code, a list of devices.
    Small,
    /// A page of changes.
    Page,
    /// Everything deleted lately.
    Trash,
}

impl Size {
    /// The longest answer read.
    const fn most(self) -> u64 {
        match self {
            Self::Small | Self::Page => MAX_ANSWER,
            Self::Trash => MAX_TRASH,
        }
    }
}

/// A server. Its connection is kept for the next request.
#[derive(Debug)]
pub struct Client {
    place: Place,
    agent: ureq::Agent,
    pinned: Arc<Pinned>,
}

impl Client {
    /// The server at `place`. Nothing is sent yet.
    #[must_use]
    pub fn new(place: Place) -> Self {
        let pinned = Arc::new(Pinned::new(place.fingerprint));
        let config = http::config(user_agent());
        let agent = if place.fingerprint.is_some() {
            pinned_agent(&pinned)
        } else {
            config.into()
        };
        Self {
            place,
            agent,
            pinned,
        }
    }

    /// The server's place.
    #[must_use]
    pub const fn place(&self) -> &Place {
        &self.place
    }

    /// Sends `request` to `path` and reads the answer.
    ///
    /// # Errors
    ///
    /// See [`Failure`].
    pub fn post<A: DeserializeOwned>(
        &self,
        path: &str,
        token: Option<&Secret>,
        request: &impl Serialize,
        size: Size,
    ) -> Result<A, Failure> {
        let body = serde_json::to_vec(request).map_err(|_| Failure::Broken)?;
        self.post_bytes(path, token, &body, size)
    }

    /// As [`Self::post`], with the request as JSON already.
    ///
    /// # Errors
    ///
    /// See [`Failure`].
    pub fn post_bytes<A: DeserializeOwned>(
        &self,
        path: &str,
        token: Option<&Secret>,
        body: &[u8],
        size: Size,
    ) -> Result<A, Failure> {
        let mut answer = self.send(path, token, body, size)?;
        let text = answer
            .body_mut()
            .with_config()
            .limit(size.most())
            .read_to_string()
            .map_err(|error| match error {
                ureq::Error::BodyExceedsLimit(_) => Failure::NoServer,
                _ => Failure::Offline,
            })?;
        if answer.status().is_success() {
            serde_json::from_str(&text).map_err(|_| Failure::NoServer)
        } else {
            Err(refusal(&text))
        }
    }

    /// As [`Self::post`], for an answer that is a long list: `each` gets its entries one after
    /// the other.
    ///
    /// # Errors
    ///
    /// See [`Failure`]; `each` may have had some entries by then.
    pub fn post_for_each<A: DeserializeOwned>(
        &self,
        path: &str,
        token: Option<&Secret>,
        request: &impl Serialize,
        each: impl FnMut(A),
    ) -> Result<(), Failure> {
        let body = serde_json::to_vec(request).map_err(|_| Failure::Broken)?;
        let mut answer = self.send(path, token, &body, Size::Trash)?;
        let ok = answer.status().is_success();
        let read = answer
            .body_mut()
            .with_config()
            .limit(if ok { MAX_TRASH } else { MAX_ANSWER })
            .reader();
        if ok {
            return for_each(BufReader::new(read), each);
        }
        let mut text = String::new();
        let mut read = read;
        read.read_to_string(&mut text)
            .map_err(|_| Failure::Offline)?;
        Err(refusal(&text))
    }

    fn send(
        &self,
        path: &str,
        token: Option<&Secret>,
        body: &[u8],
        size: Size,
    ) -> Result<ureq::http::Response<ureq::Body>, Failure> {
        // `link::address` lets nothing else through; the token must never go out readable.
        if !self.place.address.starts_with("https://") {
            return Err(Failure::NoServer);
        }
        let limit = match size {
            Size::Small => QUICK,
            Size::Page | Size::Trash => LONG,
        };
        let mut call = self
            .agent
            .post(format!("{}{BASE}{path}", self.place.address))
            .header("Content-Type", "application/json");
        if let Some(token) = token {
            call = call.header("Authorization", format!("Bearer {}", token.expose()));
        }
        call.config()
            .timeout_global(Some(limit))
            .build()
            .send(body)
            .map_err(|error| self.failure(&error))
    }

    /// Why no answer came. Said in few words: what the libraries say goes nowhere, it could
    /// quote a request.
    fn failure(&self, error: &ureq::Error) -> Failure {
        if self.place.fingerprint.is_some() {
            return match self.pinned.seen() {
                Some(seen) if Some(seen) != self.place.fingerprint => Failure::WrongCertificate,
                _ => Failure::Offline,
            };
        }
        if !is_certificate(error) {
            return Failure::Offline;
        }
        // Not one browsers accept: which one is it? A handshake that is broken off as soon as
        // the certificate is there.
        let look = Arc::new(Pinned::new(None));
        let _ = pinned_agent(&look)
            .get(&self.place.address)
            .config()
            .timeout_global(Some(QUICK))
            .build()
            .call();
        look.seen().map_or(Failure::Offline, Failure::Unknown)
    }
}

/// The server's reason in an answer that is none.
fn refusal(text: &str) -> Failure {
    serde_json::from_str::<Refusal>(text)
        .map_or(Failure::NoServer, |refusal| Failure::Refused(refusal.error))
}

/// Reads a JSON list and hands its entries on one by one, so that only one is in memory.
fn for_each<A: DeserializeOwned>(from: impl Read, each: impl FnMut(A)) -> Result<(), Failure> {
    struct Entries<A, F>(F, PhantomData<A>);

    impl<'de, A: DeserializeOwned, F: FnMut(A)> Visitor<'de> for Entries<A, F> {
        type Value = ();

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list")
        }

        fn visit_seq<S: SeqAccess<'de>>(mut self, mut list: S) -> Result<(), S::Error> {
            while let Some(entry) = list.next_element()? {
                (self.0)(entry);
            }
            Ok(())
        }
    }

    serde_json::Deserializer::from_reader(from)
        .deserialize_seq(Entries(each, PhantomData))
        .map_err(|error| {
            if error.is_io() {
                Failure::Offline
            } else {
                Failure::NoServer
            }
        })
}

/// The client names the app and nothing else.
fn user_agent() -> String {
    format!("FennecPace/{}", env!("CARGO_PKG_VERSION"))
}

/// Whether the request ended at the server's certificate.
fn is_certificate(error: &ureq::Error) -> bool {
    let tls = match error {
        ureq::Error::Rustls(error) => Some(error),
        ureq::Error::Io(error) => error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>()),
        _ => None,
    };
    matches!(tls, Some(rustls::Error::InvalidCertificate(_)))
}

fn pinned_agent(pinned: &Arc<Pinned>) -> ureq::Agent {
    // A proxy of the system would be asked for a server at home, which it does not know.
    let config = ureq::Agent::config_builder()
        .user_agent(user_agent())
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .proxy(None)
        .build();
    ureq::Agent::with_parts(
        config,
        TcpConnector::default().chain(PinnedConnector(Arc::clone(pinned))),
        DefaultResolver::default(),
    )
}

/// Accepts one certificate, by its SHA-256, or none at all. It keeps the last one it saw.
struct Pinned {
    expected: Option<Fingerprint>,
    seen: Mutex<Option<Fingerprint>>,
    provider: Arc<CryptoProvider>,
}

impl fmt::Debug for Pinned {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pinned")
            .field("expected", &self.expected)
            .finish_non_exhaustive()
    }
}

impl Pinned {
    // rustls marks its ring provider deprecated in favour of one that needs a C build system.
    #[allow(
        deprecated,
        reason = "ring everywhere, as in `update::http`: the other provider needs a C build system"
    )]
    fn new(expected: Option<Fingerprint>) -> Self {
        Self {
            expected,
            seen: Mutex::new(None),
            provider: Arc::new(rustls::crypto::ring::default_provider()),
        }
    }

    fn seen(&self) -> Option<Fingerprint> {
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let is = Fingerprint(Sha256::digest(end_entity).into());
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(is);
        if self.expected == Some(is) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    // That the server holds the key of that certificate is checked as always.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// TLS on top of the connection, with [`Pinned`] in place of the usual check. Otherwise as the
/// HTTP library's own.
struct PinnedConnector(Arc<Pinned>);

impl fmt::Debug for PinnedConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<In: Transport> Connector<In> for PinnedConnector {
    type Out = PinnedTransport;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let Some(transport) = chained.filter(|_| details.needs_tls()) else {
            return Err(ureq::Error::Tls("no connection to secure"));
        };
        let config = ClientConfig::builder_with_provider(Arc::clone(&self.0.provider))
            .with_protocol_versions(rustls::ALL_VERSIONS)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::clone(&self.0) as Arc<dyn ServerCertVerifier>)
            .with_no_client_auth();
        let host = details.uri.host().unwrap_or_default();
        let name = ServerName::try_from(host.trim_matches(['[', ']']).to_owned())
            .map_err(|_| ureq::Error::Tls("no server name"))?;
        let mut conn = ClientConnection::new(Arc::new(config), name)?;
        let mut sock = TransportAdapter::new(transport.boxed(), details.current_time.clone());
        sock.set_timeout(details.timeout);
        // The whole handshake, and with it the check, before anything of the request.
        while conn.is_handshaking() {
            conn.complete_io(&mut sock)?;
        }
        Ok(Some(PinnedTransport {
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
            stream: StreamOwned::new(conn, sock),
        }))
    }
}

struct PinnedTransport {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl fmt::Debug for PinnedTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PinnedTransport")
    }
}

impl Transport for PinnedTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let output = self.buffers.output().get(..amount).unwrap_or_default();
        self.stream.write_all(output)?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let amount = self.stream.read(self.buffers.input_append_buf())?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

impl From<ErrorCode> for Failure {
    fn from(code: ErrorCode) -> Self {
        Self::Refused(code)
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use serde::de::IgnoredAny;

    use super::*;

    #[test]
    fn a_long_list_is_handed_on_one_by_one() {
        let read = |text: &str| {
            let mut got: Vec<u32> = Vec::new();
            let result = for_each(text.as_bytes(), |n| got.push(n));
            (got, result)
        };
        assert_eq!(read("[]"), (vec![], Ok(())));
        assert_eq!(read("[1,2]"), (vec![1, 2], Ok(())));
        assert_eq!(read("[1,2").0, [1, 2], "cut off");
        assert_eq!(read("[1,2").1, Err(Failure::NoServer));
        assert_eq!(read("{}").1, Err(Failure::NoServer));
        assert_eq!(read("").1, Err(Failure::NoServer));
    }

    const CERTIFICATE: [u8; 4] = [1, 2, 3, 4];

    fn print() -> Fingerprint {
        Fingerprint(Sha256::digest(CERTIFICATE).into())
    }

    fn client(address: &str, fingerprint: Option<Fingerprint>) -> Client {
        Client::new(Place {
            address: address.to_owned(),
            fingerprint,
        })
    }

    fn accepts(pinned: &Pinned, certificate: &[u8]) -> bool {
        pinned
            .verify_server_cert(
                &CertificateDer::from(certificate.to_vec()),
                &[],
                &ServerName::try_from("nas.local").expect("a name"),
                &[],
                UnixTime::since_unix_epoch(Duration::ZERO),
            )
            .is_ok()
    }

    #[test]
    fn nothing_goes_out_without_https() {
        // Nobody listens there: a request that went out would be `Offline`.
        for address in ["http://127.0.0.1:1", "127.0.0.1:1", ""] {
            for fingerprint in [None, Some(print())] {
                let answer = client(address, fingerprint).post::<IgnoredAny>(
                    "/changes",
                    Some(&Secret::new("token")),
                    &(),
                    Size::Small,
                );
                assert_eq!(answer.err(), Some(Failure::NoServer), "{address:?}");
            }
        }
    }

    #[test]
    fn only_the_certificate_with_the_fingerprint_is_accepted() {
        let pinned = Pinned::new(Some(print()));
        assert_eq!(pinned.seen(), None);
        assert!(accepts(&pinned, &CERTIFICATE));
        assert_eq!(pinned.seen(), Some(print()));
        assert!(!accepts(&pinned, &[1, 2, 3, 5]));
        assert_ne!(pinned.seen(), Some(print()), "the last one seen");
        assert!(!accepts(&pinned, &[]));
    }

    #[test]
    fn a_fingerprint_with_one_wrong_byte_accepts_nothing() {
        for at in [0, 31] {
            let mut wrong = print();
            wrong.0[at] ^= 1;
            assert!(!accepts(&Pinned::new(Some(wrong)), &CERTIFICATE), "{at}");
        }
    }

    #[test]
    fn without_a_fingerprint_the_certificate_is_only_looked_at() {
        let look = Pinned::new(None);
        assert!(!accepts(&look, &CERTIFICATE));
        assert_eq!(look.seen(), Some(print()));
    }

    #[test]
    fn a_failure_is_the_certificates_only_if_another_one_was_seen() {
        let error = ureq::Error::HostNotFound;
        let client = client("https://nas.local", Some(print()));
        assert_eq!(client.failure(&error), Failure::Offline, "none seen");
        accepts(&client.pinned, &CERTIFICATE);
        assert_eq!(client.failure(&error), Failure::Offline, "the right one");
        accepts(&client.pinned, &[]);
        assert_eq!(client.failure(&error), Failure::WrongCertificate);
    }

    #[test]
    fn a_refused_certificate_is_told_from_other_errors() {
        let refused = || rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert!(is_certificate(&ureq::Error::Rustls(refused())));
        assert!(is_certificate(&ureq::Error::Io(std::io::Error::other(
            refused()
        ))));
        assert!(!is_certificate(&ureq::Error::Rustls(
            rustls::Error::DecryptError
        )));
        assert!(!is_certificate(&ureq::Error::Io(
            std::io::ErrorKind::ConnectionRefused.into()
        )));
        assert!(!is_certificate(&ureq::Error::HostNotFound));
    }
}
