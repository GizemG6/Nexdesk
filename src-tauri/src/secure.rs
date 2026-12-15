//! Connection security: TLS + SPAKE2 + channel binding.
//!
//! 1. **TLS** (rustls): encrypts all traffic. The Host generates a fresh
//!    self-signed certificate for every sharing session. Since there is no CA,
//!    the Viewer does not verify the certificate during TLS; step 3 does.
//! 2. **SPAKE2**: password-authenticated key exchange. An eavesdropper cannot
//!    guess the password offline, and an active attacker gets only a single
//!    guess per connection.
//! 3. **Channel binding**: both sides MAC the fingerprint of the TLS
//!    certificate they saw with the SPAKE2 key and verify each other's MAC.
//!    If someone in the middle presents their own certificate, the
//!    fingerprints differ and the connection is rejected.

use hmac::{Hmac, KeyInit, Mac};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::sync::Arc;
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// Fixed name used in the certificate and TLS SNI (not a real domain).
pub const TLS_SERVER_NAME: &str = "nexdesk.local";

const ID_VIEWER: &[u8] = b"nexdesk-viewer";
const ID_HOST: &[u8] = b"nexdesk-host";
const CONFIRM_VIEWER: &[u8] = b"nexdesk v1 confirm viewer";
const CONFIRM_HOST: &[u8] = b"nexdesk v1 confirm host";

pub type Fingerprint = [u8; 32];

// The `ring` provider is marked deprecated because it lacks post-quantum key
// exchange. The recommended `aws-lc-rs` needs CMake/NASM on Windows; we will
// switch to it before release (see the README roadmap).
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn fingerprint(cert: &CertificateDer<'_>) -> Fingerprint {
    Sha256::digest(cert.as_ref()).into()
}

// ---------------------------------------------------------------------------
// TLS
// ---------------------------------------------------------------------------

/// For the Host: generates a new certificate, returns the TLS acceptor and the certificate fingerprint.
pub fn host_tls() -> Result<(TlsAcceptor, Fingerprint), String> {
    let certified = rcgen::generate_simple_self_signed(vec![TLS_SERVER_NAME.to_string()])
        .map_err(|e| format!("Sertifika üretilemedi: {e}"))?;
    let cert = certified.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der()));
    let fp = fingerprint(&cert);

    let config = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(|e| format!("TLS yapılandırılamadı: {e}"))?;
    Ok((TlsAcceptor::from(Arc::new(config)), fp))
}

/// TLS connector for the Viewer. The certificate chain is not verified here (see the
/// module docs), but handshake signatures are still verified.
pub fn viewer_tls() -> Result<TlsConnector, String> {
    let provider = provider();
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(VerifiedByChannelBinding(provider)))
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

pub fn server_name() -> ServerName<'static> {
    ServerName::try_from(TLS_SERVER_NAME).expect("valid server name")
}

/// Verifier that accepts any certificate. This is safe because the real check
/// happens after the handshake, through password-bound channel binding.
#[derive(Debug)]
struct VerifiedByChannelBinding(Arc<CryptoProvider>);

impl ServerCertVerifier for VerifiedByChannelBinding {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

// ---------------------------------------------------------------------------
// SPAKE2 + channel binding
// ---------------------------------------------------------------------------

/// One side of SPAKE2. Created with `start_*`, completed with `finish` using the peer's message.
pub struct Pake {
    state: Spake2<Ed25519Group>,
}

impl Pake {
    /// Viewer side. The returned bytes are sent to the Host.
    pub fn start_viewer(password: &str) -> (Self, Vec<u8>) {
        let (state, msg) = Spake2::<Ed25519Group>::start_a(
            &Password::new(password.as_bytes()),
            &Identity::new(ID_VIEWER),
            &Identity::new(ID_HOST),
        );
        (Self { state }, msg)
    }

    /// Host side. The returned bytes are sent to the Viewer.
    pub fn start_host(password: &str) -> (Self, Vec<u8>) {
        let (state, msg) = Spake2::<Ed25519Group>::start_b(
            &Password::new(password.as_bytes()),
            &Identity::new(ID_VIEWER),
            &Identity::new(ID_HOST),
        );
        (Self { state }, msg)
    }

    /// Computes the shared session key. With different passwords the keys simply
    /// differ (no error here); the mismatch shows up in the confirmation step.
    pub fn finish(self, peer_msg: &[u8]) -> Result<SessionKey, String> {
        self.state
            .finish(peer_msg)
            .map(SessionKey)
            .map_err(|_| "Geçersiz anahtar değişimi mesajı".to_string())
    }
}

pub struct SessionKey(Vec<u8>);

impl SessionKey {
    fn mac(&self, label: &[u8], fp: &Fingerprint) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.0).expect("HMAC accepts keys of any length");
        mac.update(label);
        mac.update(fp);
        mac
    }

    /// Viewer confirmation: "I know the password and I saw this certificate".
    pub fn viewer_confirm(&self, fp: &Fingerprint) -> [u8; 32] {
        self.mac(CONFIRM_VIEWER, fp).finalize().into_bytes().into()
    }

    pub fn verify_viewer_confirm(&self, fp: &Fingerprint, tag: &[u8; 32]) -> bool {
        self.mac(CONFIRM_VIEWER, fp).verify_slice(tag).is_ok()
    }

    /// Host confirmation: proves to the Viewer that it is not talking to a fake Host.
    pub fn host_confirm(&self, fp: &Fingerprint) -> [u8; 32] {
        self.mac(CONFIRM_HOST, fp).finalize().into_bytes().into()
    }

    pub fn verify_host_confirm(&self, fp: &Fingerprint, tag: &[u8; 32]) -> bool {
        self.mac(CONFIRM_HOST, fp).verify_slice(tag).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(viewer_pw: &str, host_pw: &str) -> (SessionKey, SessionKey) {
        let (v, v_msg) = Pake::start_viewer(viewer_pw);
        let (h, h_msg) = Pake::start_host(host_pw);
        (v.finish(&h_msg).unwrap(), h.finish(&v_msg).unwrap())
    }

    #[test]
    fn same_password_and_certificate_confirms() {
        let fp = [7u8; 32];
        let (v, h) = exchange("123456", "123456");
        assert!(h.verify_viewer_confirm(&fp, &v.viewer_confirm(&fp)));
        assert!(v.verify_host_confirm(&fp, &h.host_confirm(&fp)));
    }

    #[test]
    fn wrong_password_fails() {
        let fp = [7u8; 32];
        let (v, h) = exchange("123456", "654321");
        assert!(!h.verify_viewer_confirm(&fp, &v.viewer_confirm(&fp)));
    }

    #[test]
    fn different_certificate_fails() {
        // Someone in the middle shows the Viewer their own certificate.
        let (v, h) = exchange("123456", "123456");
        assert!(!h.verify_viewer_confirm(&[1u8; 32], &v.viewer_confirm(&[2u8; 32])));
    }

    #[test]
    fn viewer_confirm_cannot_be_replayed_as_host_confirm() {
        let fp = [7u8; 32];
        let (v, _h) = exchange("123456", "123456");
        assert!(!v.verify_host_confirm(&fp, &v.viewer_confirm(&fp)));
    }
}
