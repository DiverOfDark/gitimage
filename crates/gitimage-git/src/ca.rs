//! Certificate authorities trusted for https on top of the system's (`spec.caBundle`).

use std::fmt;
use std::sync::Arc;

/// Extra CA certificates for https remotes; empty by default. Added to the system roots, never
/// in their place.
#[derive(Clone, Default)]
pub struct CaBundle {
    /// The PEM text and its parsed certificates; `None` when empty.
    inner: Option<Arc<(String, Vec<reqwest::Certificate>)>>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CaBundleError {
    #[error("CA bundle is not UTF-8 PEM")]
    NotUtf8,
    #[error("CA bundle holds no PEM certificate")]
    Empty,
    #[error("CA bundle: {0}")]
    Invalid(String),
    #[error("read {0}: {1}")]
    Read(String, String),
}

impl CaBundle {
    /// Parses a PEM bundle: one or more `CERTIFICATE` blocks, other text ignored.
    pub fn from_pem(pem: &[u8]) -> Result<Self, CaBundleError> {
        let text = std::str::from_utf8(pem).map_err(|_| CaBundleError::NotUtf8)?;
        let certs = reqwest::Certificate::from_pem_bundle(pem)
            .map_err(|e| CaBundleError::Invalid(crate::gix_client::chain(&e)))?;
        if certs.is_empty() {
            return Err(CaBundleError::Empty);
        }
        Ok(Self {
            inner: Some(Arc::new((text.to_owned(), certs))),
        })
    }

    /// Reads a PEM bundle from a file, such as a mounted ConfigMap or Secret key.
    pub fn from_file(path: &std::path::Path) -> Result<Self, CaBundleError> {
        let pem = std::fs::read(path)
            .map_err(|e| CaBundleError::Read(path.display().to_string(), e.to_string()))?;
        Self::from_pem(&pem)
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_none()
    }

    /// The PEM text, empty when there is none.
    pub(crate) fn pem(&self) -> &str {
        self.inner.as_ref().map_or("", |i| i.0.as_str())
    }

    fn certs(&self) -> Vec<reqwest::Certificate> {
        self.inner.as_ref().map_or_else(Vec::new, |i| i.1.clone())
    }

    /// Trusts the bundle in an async client, on top of the system roots.
    pub(crate) fn apply(&self, b: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        if self.is_empty() {
            return b;
        }
        b.tls_certs_merge(self.certs())
    }

    /// Trusts the bundle in a blocking client (gix's https transport), on top of the system
    /// roots.
    pub(crate) fn apply_blocking(
        &self,
        b: reqwest::blocking::ClientBuilder,
    ) -> reqwest::blocking::ClientBuilder {
        if self.is_empty() {
            return b;
        }
        b.tls_certs_merge(self.certs())
    }
}

impl PartialEq for CaBundle {
    fn eq(&self, other: &Self) -> bool {
        self.pem() == other.pem()
    }
}

impl Eq for CaBundle {}

impl fmt::Debug for CaBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.inner {
            None => f.write_str("CaBundle(none)"),
            Some(i) => write!(f, "CaBundle({} certificates)", i.1.len()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A self-signed CA certificate (P-256, `CN=gitimage-test-ca`), for parsing only.
    pub(crate) const CA_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBbTCCARKgAwIBAgIUWDfybZFCiDk7uvuHe/fObnTpzEwwCgYIKoZIzj0EAwIw
GzEZMBcGA1UEAwwQZ2l0aW1hZ2UtdGVzdC1jYTAgFw0yNjEyMTUxNzE5MDZaGA8y
MTI2MTEyMTE3MTkwNlowGzEZMBcGA1UEAwwQZ2l0aW1hZ2UtdGVzdC1jYTBZMBMG
ByqGSM49AgEGCCqGSM49AwEHA0IABFqSzFHLm29LrK4UUdzRYE4T6hJ7M6rAL9p8
hJVBH7WwCBMWdxUj8swJMYLXHgr2LsyHmyd608eEA6QKoPKtm0WjMjAwMB0GA1Ud
DgQWBBTgu8FBag/dCywBZGI6MzXHGjy8fzAPBgNVHRMBAf8EBTADAQH/MAoGCCqG
SM49BAMCA0kAMEYCIQDE6NZ6nzq6/U7WpsxB3vdPaGSyWk0XFmXiEOcav7sykAIh
APpVqBOyROMFOZ5NF53t27xn7vrEpFT+dhNai8rDe1J8
-----END CERTIFICATE-----
";

    #[test]
    fn parses_a_bundle() {
        let two = format!("# a comment\n{CA_PEM}{CA_PEM}");
        let ca = CaBundle::from_pem(two.as_bytes()).unwrap();
        assert!(!ca.is_empty());
        assert_eq!(format!("{ca:?}"), "CaBundle(2 certificates)");
        assert_eq!(ca.pem(), two);
        assert!(CaBundle::default().is_empty());
    }

    #[test]
    fn refuses_what_is_no_bundle() {
        assert_eq!(
            CaBundle::from_pem(b"not a certificate"),
            Err(CaBundleError::Empty)
        );
        assert_eq!(CaBundle::from_pem(b""), Err(CaBundleError::Empty));
        assert_eq!(
            CaBundle::from_pem(&[0xff, 0xfe]),
            Err(CaBundleError::NotUtf8)
        );
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(
            CaBundle::from_file(&d.path().join("missing")),
            Err(CaBundleError::Read(..))
        ));
    }
}
