use std::sync::Arc;

use hyper_rustls::ConfigBuilderExt as _;
use rustls::crypto::CryptoProvider;
use rustls::{ClientConfig, RootCertStore};

use super::endpoint::{Endpoint, SetupError};

pub(crate) fn platform_config() -> Result<ClientConfig, SetupError> {
    Ok(ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|source| tls(&source))?
        .try_with_platform_verifier()
        .map_err(|source| tls(&source))?
        .with_no_client_auth())
}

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

pub(crate) fn provider() -> Arc<CryptoProvider> {
    #[expect(
        deprecated,
        reason = "ring is the provider design §4.1 and R35 choose; rustls offers no other constructor for it"
    )]
    let provider = rustls::crypto::ring::default_provider();
    Arc::new(provider)
}

fn tls(source: &rustls::Error) -> SetupError {
    SetupError::Tls {
        detail: source.to_string(),
    }
}
