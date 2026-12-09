//! The TLS configuration of an `https` endpoint: rustls with the ring provider passed explicitly and the platform's
//! certificate verifier. Nothing is installed process-wide (R18), and neither aws-lc nor a bundled root list is linked
//! (R35).

use std::sync::Arc;

use hyper_rustls::ConfigBuilderExt as _;
use rustls::crypto::CryptoProvider;
use rustls::{ClientConfig, RootCertStore};

use super::endpoint::{Endpoint, SetupError};

/// The client configuration for the platform's trust: ring's provider, the default protocol versions (TLS 1.2 and 1.3)
/// and the verifier of the operating system (Security on macOS, the system store on Linux, `CryptoAPI` on Windows).
///
/// Built in a plain function, not an async one: starting the verifier may read the system's certificate store, which is
/// blocking I/O (R19), and a caller builds a transport once, before it runs.
///
/// # Errors
///
/// [`SetupError::Tls`] when the provider rejects the default versions or the platform verifier cannot start.
pub(crate) fn platform_config() -> Result<ClientConfig, SetupError> {
    Ok(ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|source| tls(&source))?
        .try_with_platform_verifier()
        .map_err(|source| tls(&source))?
        .with_no_client_auth())
}

/// The configuration for `endpoint`: the platform's trust for an `https` one, and for an `http` one a configuration that
/// trusts nothing and is never consulted. A plain-`http` endpoint (the usual local engine) must not depend on the
/// operating system having a certificate store: on a host with none, the platform verifier refuses to start.
///
/// `platform` builds the platform's configuration; it is called only for `https`.
///
/// # Errors
///
/// [`SetupError::Tls`] when `platform` fails for an `https` endpoint, or the provider rejects the default versions.
pub(crate) fn config_for(
    endpoint: &Endpoint,
    platform: impl FnOnce() -> Result<ClientConfig, SetupError>,
) -> Result<ClientConfig, SetupError> {
    if endpoint.is_https() {
        platform()
    } else {
        Ok(ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|source| tls(&source))?
            .with_root_certificates(RootCertStore::empty())
            .with_no_client_auth())
    }
}

/// The ring provider, passed to every configuration built here and never installed as the process default.
pub(crate) fn provider() -> Arc<CryptoProvider> {
    // rustls deprecated this constructor in 0.23.48 because ring has no post-quantum key exchange. The design chose ring
    // anyway (design §4.1, R35: aws-lc-rs's licence is not on the list) and `Ring`, the provider's inner type, is
    // private, so this constructor is the only way to build the provider.
    #[expect(
        deprecated,
        reason = "ring is the provider design §4.1 and R35 choose; rustls offers no other constructor for it"
    )]
    let provider = rustls::crypto::ring::default_provider();
    Arc::new(provider)
}

/// A rustls error as a [`SetupError`].
fn tls(source: &rustls::Error) -> SetupError {
    SetupError::Tls {
        detail: source.to_string(),
    }
}
