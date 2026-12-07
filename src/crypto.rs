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
}
