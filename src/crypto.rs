use rustls::SupportedCipherSuite;
use rustls::crypto::hash::{Context, HashAlgorithm};
use rustls::crypto::{CryptoProvider, GetRandomFailed};

pub struct Crypto;

impl Crypto {
    // rustls 0.23.48 deprecates the ring provider for lacking post-quantum key exchange.
    // Moving to aws-lc-rs changes the TLS handshake every phone sees, so it gets its own change.
    #[allow(deprecated)]
    pub fn provider() -> CryptoProvider {
        rustls::crypto::ring::default_provider()
    }

    pub fn fill(buf: &mut [u8]) -> Result<(), GetRandomFailed> {
        Self::provider().secure_random.fill(buf)
    }

    /// A streaming SHA-256 hasher backed by the same crypto provider as TLS.
    pub fn sha256() -> Box<dyn Context> {
        Self::provider()
            .cipher_suites
            .into_iter()
            .find_map(|suite| match suite {
                SupportedCipherSuite::Tls13(s)
                    if s.common.hash_provider.algorithm() == HashAlgorithm::SHA256 =>
                {
                    Some(s.common.hash_provider.start())
                }
                _ => None,
            })
            .expect("TLS 1.3 SHA-256 suite")
    }
}
