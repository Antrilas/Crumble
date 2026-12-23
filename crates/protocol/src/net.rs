//! QUIC-Einstellungen, Prüfung des Servers und Übertragung der Steuernachrichten.

use std::any::Any;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::digest;
use quinn::congestion::{Controller, ControllerFactory, CubicConfig};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{IdleTimeout, RecvStream, SendStream, TransportConfig};
use quinn_proto::RttEstimator;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::ALPN;
use crate::identity::Identity;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Name im Zertifikat. Der Client prüft den Fingerabdruck, nicht den Namen.
pub const SERVER_NAME: &str = "claudecord";

const MAX_MESSAGE: usize = 64 * 1024;

/// SHA-256 des Serverzertifikats.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    pub fn of(cert: &CertificateDer<'_>) -> Self {
        let digest = digest::digest(&digest::SHA256, cert);
        Self(digest.as_ref().try_into().expect("SHA-256 hat 32 Byte"))
    }
}

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl std::str::FromStr for Fingerprint {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("The server key consists of 64 hexadecimal characters".into());
        }
        let mut out = [0; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16)?;
        }
        Ok(Self(out))
    }
}

/// Prüfung der Handshake-Signaturen, für beide Seiten gleich.
macro_rules! signature_checks {
    () => {
        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            let algorithms = &self.provider.signature_verification_algorithms;
            verify_tls12_signature(message, cert, dss, algorithms)
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            let algorithms = &self.provider.signature_verification_algorithms;
            verify_tls13_signature(message, cert, dss, algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.provider
                .signature_verification_algorithms
                .supported_schemes()
        }
    };
}

/// Akzeptiert genau ein Zertifikat, beim ersten Kontakt mit einem Server jedes.
#[derive(Debug)]
struct Pinned {
    fingerprint: Option<Fingerprint>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self
            .fingerprint
            .is_none_or(|known| known == Fingerprint::of(cert))
        {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::CertificateError::ApplicationVerificationFailure.into())
        }
    }

    signature_checks!();
}

/// Verlangt vom Client irgendein Zertifikat samt Beweis, dass er den Schlüssel dazu besitzt.
/// Ob das Gerät zugelassen ist, entscheidet der Server erst bei der Anmeldung.
#[derive(Debug)]
struct AnyDevice {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for AnyDevice {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _cert: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    signature_checks!();
}

/// Fingerabdruck des Zertifikats, mit dem sich die Gegenseite ausgewiesen hat.
pub fn peer_fingerprint(connection: &quinn::Connection) -> Option<Fingerprint> {
    let certs = connection.peer_identity()?;
    let certs = certs.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    certs.first().map(Fingerprint::of)
}

/// Cubic mit einer Untergrenze. Cubic selbst drosselt bei Paketverlust bis auf zwei Pakete im
/// Umlauf, dann staut sich Sprache, obwohl sie kaum Bandbreite braucht.
struct VoiceFriendly;

/// Genügt für fünf Sprecher bei 200 ms Laufzeit.
const MIN_WINDOW: u64 = 32 * 1024;

impl ControllerFactory for VoiceFriendly {
    fn build(self: Arc<Self>, now: Instant, mtu: u16) -> Box<dyn Controller> {
        Box::new(Floor(Arc::new(CubicConfig::default()).build(now, mtu)))
    }
}

struct Floor(Box<dyn Controller>);

impl Controller for Floor {
    fn on_sent(&mut self, now: Instant, bytes: u64, last_packet_number: u64) {
        self.0.on_sent(now, bytes, last_packet_number);
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.0.on_ack(now, sent, bytes, app_limited, rtt);
    }

    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        app_limited: bool,
        largest_packet_num_acked: Option<u64>,
    ) {
        self.0
            .on_end_acks(now, in_flight, app_limited, largest_packet_num_acked);
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        sent: Instant,
        is_persistent_congestion: bool,
        lost_bytes: u64,
    ) {
        self.0
            .on_congestion_event(now, sent, is_persistent_congestion, lost_bytes);
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.0.on_mtu_update(new_mtu);
    }

    fn window(&self) -> u64 {
        self.0.window().max(MIN_WINDOW)
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self(self.0.clone_box()))
    }

    fn initial_window(&self) -> u64 {
        self.0.initial_window().max(MIN_WINDOW)
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// So viele Dateien überträgt eine Verbindung gleichzeitig.
const MAX_TRANSFERS: u32 = 6;
/// Dateien warten, solange Nachrichten zu senden sind. Sprache geht ohnehin vor.
pub const FILE_PRIORITY: i32 = -1;

/// Hält beim Übertragen von Dateien eine Geschwindigkeit ein. Ohne Bremse füllte sich die
/// Warteschlange im Router, und die Sprache käme zu spät.
#[derive(Default)]
pub struct Pace {
    /// Frühester Zeitpunkt für das nächste Stück.
    next: Option<Instant>,
}

impl Pace {
    /// Nach jedem Stück aufrufen, mit der Grenze in Bytes pro Sekunde.
    pub async fn wait(&mut self, bytes: usize, limit: Option<u32>) {
        let Some(limit) = limit else {
            self.next = None;
            return;
        };
        let now = Instant::now();
        let next = self.next.unwrap_or(now).max(now);
        let next = next + Duration::from_secs_f64(bytes as f64 / limit as f64);
        self.next = Some(next);
        tokio::time::sleep_until(next.into()).await;
    }
}

fn transport() -> TransportConfig {
    let mut t = TransportConfig::default();
    t.max_idle_timeout(Some(
        IdleTimeout::try_from(Duration::from_secs(10)).expect("passt"),
    ))
    .keep_alive_interval(Some(Duration::from_secs(3)))
    // Veraltete Sprache ist wertlos: Staut es sich, fällt das Älteste weg.
    .datagram_send_buffer_size(8 * 1024)
    .congestion_controller_factory(Arc::new(VoiceFriendly))
    .datagram_receive_buffer_size(Some(64 * 1024))
    .max_concurrent_uni_streams(0u32.into())
    .max_concurrent_bidi_streams((1 + MAX_TRANSFERS).into());
    t
}

pub fn server_config((cert, key): Identity) -> Result<quinn::ServerConfig, Error> {
    let provider = provider();
    let mut tls = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(AnyDevice { provider }))
        .with_single_cert(vec![cert], key)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    config.transport_config(Arc::new(transport()));
    Ok(config)
}

/// Für die Statusseite im Browser, mit demselben Zertifikat.
pub fn https_config((cert, key): Identity) -> Result<rustls::ServerConfig, Error> {
    Ok(rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)?)
}

/// Ohne `server` gilt jedes Zertifikat. Der Aufrufer muss es sich dann für später merken.
pub fn client_config(
    server: Option<Fingerprint>,
    (cert, key): Identity,
) -> Result<quinn::ClientConfig, Error> {
    let provider = provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned {
            fingerprint: server,
            provider,
        }))
        .with_client_auth_cert(vec![cert], key)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(Arc::new(transport()));
    Ok(config)
}

/// Der Server hat ein anderes Zertifikat als erwartet.
pub fn is_wrong_server(reason: &quinn::ConnectionError) -> bool {
    // So meldet rustls die Ablehnung durch `Pinned`.
    let access_denied = quinn_proto::TransportErrorCode::crypto(49);
    matches!(reason, quinn::ConnectionError::TransportError(e) if e.code == access_denied)
}

/// Client und Server sprechen verschiedene Versionen des Protokolls.
pub fn is_version_mismatch(reason: &quinn::ConnectionError) -> bool {
    let no_common_alpn = quinn_proto::TransportErrorCode::crypto(120);
    match reason {
        quinn::ConnectionError::ConnectionClosed(c) => c.error_code == no_common_alpn,
        quinn::ConnectionError::TransportError(e) => e.code == no_common_alpn,
        _ => false,
    }
}

/// UDP-Port des Servers, wenn keiner angegeben ist.
pub const DEFAULT_PORT: u16 = 47800;

/// Sendet eine Nachricht mit vorangestellter Länge (4 Byte, Little Endian).
pub async fn write_message(stream: &mut SendStream, message: &impl Serialize) -> Result<(), Error> {
    let mut data = postcard::to_extend(message, vec![0; 4])?;
    let len = data.len() - 4;
    if len > MAX_MESSAGE {
        return Err("Message too large".into());
    }
    data[..4].copy_from_slice(&(len as u32).to_le_bytes());
    stream.write_all(&data).await?;
    Ok(())
}

/// Liest eine Nachricht. Nicht abbruchsicher: Ein Abbruch mittendrin verliert Daten.
pub async fn read_message<T: DeserializeOwned>(stream: &mut RecvStream) -> Result<T, Error> {
    let mut len = [0; 4];
    stream.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err("Message too large".into());
    }
    let mut data = vec![0; len];
    stream.read_exact(&mut data).await?;
    Ok(postcard::from_bytes(&data)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_text_roundtrip() {
        let fp = Fingerprint::of(&CertificateDer::from(vec![1, 2, 3]));
        assert_eq!(fp.to_string().parse::<Fingerprint>().unwrap(), fp);
        assert!("abc".parse::<Fingerprint>().is_err());
        assert!("ä".repeat(32).parse::<Fingerprint>().is_err());
    }
}
