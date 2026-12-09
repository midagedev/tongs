//! Where the server is and the credential that reaches it, validated once (R8): the adapter's layer's own types, which
//! the core's `BaseUrl` and `Secret` replace when the adapter maps this layer onto the engine contract (design §4.1).

use std::fmt;

use hyper::Uri;
use hyper::header::HeaderValue;
use hyper::http::uri::{Authority, Scheme};

/// Why a transport could not be set up: the caller's endpoint or token is not usable, or TLS could not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupError {
    /// The base URL is not an absolute `http` or `https` URL a request can go to.
    Endpoint {
        /// The URL as given; a URL that carries credentials is not repeated.
        value: String,
        /// What is wrong with it.
        why: &'static str,
    },
    /// The bearer token cannot be a header value.
    Token {
        /// What is wrong with it; the token itself is never repeated.
        why: &'static str,
    },
    /// The TLS configuration could not be built: the crypto provider or the platform's certificate verifier failed to
    /// start.
    Tls {
        /// The cause, as rustls reports it.
        detail: String,
    },
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Endpoint { value, why } => write!(
                f,
                "bad_endpoint: {value} is not usable: {why} — give an absolute http or https URL such as http://127.0.0.1:8080"
            ),
            Self::Token { why } => write!(
                f,
                "bad_token: the bearer token is not usable: {why} — pass the token alone, without a `Bearer ` prefix"
            ),
            Self::Tls { detail } => write!(
                f,
                "tls_setup: the TLS configuration could not be built: {detail} — the platform's certificate store may be unreadable"
            ),
        }
    }
}

impl std::error::Error for SetupError {}

/// An absolute `http` or `https` base URL: scheme, authority and an optional path prefix, with no credentials, query
/// or fragment. Routes are appended to it: `{base}/v1/chat/completions` (design §4.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    scheme: Scheme,
    authority: Authority,
    /// The path before the routes, with no trailing slash; empty for a bare host.
    prefix: String,
}

impl Endpoint {
    /// Whether the endpoint is reached over TLS.
    pub(crate) fn is_https(&self) -> bool {
        self.scheme == Scheme::HTTPS
    }

    /// Reads and checks a base URL. A trailing slash is dropped.
    ///
    /// # Errors
    ///
    /// [`SetupError::Endpoint`] when `base` is not a URL, has no `http` or `https` scheme, has no host, or carries
    /// credentials, a query or a fragment.
    pub fn parse(base: &str) -> Result<Self, SetupError> {
        let refuse = |why: &'static str| SetupError::Endpoint {
            value: base.to_owned(),
            why,
        };
        let uri: Uri = base.parse().map_err(|_| refuse("it is not a URL"))?;
        let scheme = match uri.scheme() {
            Some(scheme) if *scheme == Scheme::HTTP || *scheme == Scheme::HTTPS => scheme.clone(),
            Some(_) => return Err(refuse("only http and https are served")),
            None => return Err(refuse("it has no scheme")),
        };
        let authority = uri
            .authority()
            .cloned()
            .ok_or_else(|| refuse("it has no host"))?;
        if authority.as_str().contains('@') {
            // The URL is not echoed: it holds a credential.
            return Err(SetupError::Endpoint {
                value: "<a URL with credentials>".to_owned(),
                why: "it carries credentials, which belong in the bearer token",
            });
        }
        if uri.query().is_some() || base.contains('#') {
            return Err(refuse("it has a query or a fragment"));
        }
        Ok(Self {
            scheme,
            authority,
            prefix: uri.path().trim_end_matches('/').to_owned(),
        })
    }

    /// The URL of `route`, a path that starts with `/`.
    ///
    /// # Errors
    ///
    /// [`SetupError::Endpoint`] when the result is not a URL.
    pub(crate) fn route(&self, route: &str) -> Result<Uri, SetupError> {
        let url = format!("{self}{route}");
        url.parse().map_err(|_| SetupError::Endpoint {
            value: url,
            why: "the route does not make a URL with it",
        })
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}{}", self.scheme, self.authority, self.prefix)
    }
}

/// A bearer token, as the `Authorization` header value. It never appears in a `Debug` or an error.
#[derive(Clone)]
pub struct Bearer(HeaderValue);

impl Bearer {
    /// A token as the server issued it, with no `Bearer ` prefix.
    ///
    /// # Errors
    ///
    /// [`SetupError::Token`] when it is empty, holds whitespace or a control character, or is not ASCII.
    pub fn new(token: &str) -> Result<Self, SetupError> {
        let refuse = |why: &'static str| SetupError::Token { why };
        if token.is_empty() {
            return Err(refuse("it is empty"));
        }
        if !token.is_ascii() {
            return Err(refuse("it is not ASCII"));
        }
        if token.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(refuse("it holds whitespace or a control character"));
        }
        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| refuse("it is not a valid header value"))?;
        // hyper keeps a sensitive value out of its own debug output.
        value.set_sensitive(true);
        Ok(Self(value))
    }

    /// The header value.
    pub(crate) fn header(&self) -> HeaderValue {
        self.0.clone()
    }
}

impl fmt::Debug for Bearer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Bearer(<redacted>)")
    }
}

#[cfg(test)]
mod tests;
