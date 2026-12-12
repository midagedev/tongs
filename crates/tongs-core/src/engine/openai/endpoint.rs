//! Where the server is and the credential that reaches it, validated once (R8): the adapter's layer's own types, which
//! the core's `BaseUrl` and `Secret` replace when the adapter maps this layer onto the engine contract (design §4.1).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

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
    /// The URL is a route of the API, not a base: it ends in a route tongs adds to the base itself, as when the URL of a
    /// documentation's example request is pasted. A new case because the next step is not the general one: the base to
    /// give is known.
    Route {
        /// The URL as given.
        value: String,
        /// The route it ends in.
        route: &'static str,
        /// The base the URL stands for: the same address without the route.
        base: String,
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
            Self::Route { value, route, base } => write!(
                f,
                "bad_endpoint: {value} is not usable: it ends in {route}, which tongs adds itself — give {base} instead"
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

/// The routes tongs adds to a base, which a base therefore does not end in.
const ROUTES: [&str; 2] = ["/chat/completions", "/models"];

/// An absolute `http` or `https` base URL: scheme, authority and an optional path prefix, with no credentials, query
/// or fragment. The API's routes follow it: `{base}/v1/chat/completions`, or `{base}/chat/completions` when the base
/// ends in a version, as a hosted API gives its own (`https://host/api/v4`; design §4.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    scheme: Scheme,
    authority: Authority,
    /// The path before the routes, with no trailing slash; empty for a bare host.
    prefix: String,
}

/// Where an endpoint's host is, as far as the address as written can say. No name is looked up: a lookup would leave this
/// machine to learn where the conversation goes, and its answer can change between the line that says it and the
/// request. So only an address written as numbers (`127.1` and `0x7f.0.0.1` too, as the resolver reads them) and the name
/// `localhost` are told; every other name is [`Reach::Elsewhere`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// This machine: `localhost` and every name below it (RFC 6761), a loopback address (`127.0.0.0/8`, `::1`, also
    /// written as an IPv4-mapped IPv6 address), and the unspecified address (`0.0.0.0`, `::`), which a connect reaches
    /// this machine with on Linux and macOS. Nothing leaves the machine.
    ThisMachine,
    /// An address in a private range: RFC 1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), link-local
    /// (`169.254.0.0/16`, `fe80::/10`), unique local (`fc00::/7`) or shared address space (`100.64.0.0/10`, which
    /// Tailscale uses). Another machine, on a network that is not the internet at large; whose it is, the address does not
    /// say.
    PrivateNetwork,
    /// Any other address, and every name but `localhost`: the text does not say whether it is a machine of the person's
    /// or a hosted service.
    Elsewhere,
}

impl Reach {
    /// The reach of `host`, the authority's host: an IPv6 address with or without its brackets, an IPv4 address or a name.
    fn of(host: &str) -> Self {
        let bare = host
            .strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .unwrap_or(host);
        let address = bare
            .parse::<IpAddr>()
            .ok()
            .or_else(|| numeric_v4(host).map(IpAddr::V4));
        match address.map(|address| address.to_canonical()) {
            Some(IpAddr::V4(v4)) => Self::of_v4(v4),
            Some(IpAddr::V6(v6)) => Self::of_v6(v6),
            None => {
                let name = host.trim_end_matches('.').to_ascii_lowercase();
                if name == "localhost" || name.ends_with(".localhost") {
                    Self::ThisMachine
                } else {
                    Self::Elsewhere
                }
            }
        }
    }

    fn of_v4(address: Ipv4Addr) -> Self {
        // 100.64.0.0/10: the first octet is 100 and the top two bits of the second are 01.
        let shared = address.octets()[0] == 100 && address.octets()[1] & 0b1100_0000 == 0b0100_0000;
        if address.is_loopback() || address.is_unspecified() {
            Self::ThisMachine
        } else if address.is_private() || address.is_link_local() || shared {
            Self::PrivateNetwork
        } else {
            Self::Elsewhere
        }
    }

    fn of_v6(address: Ipv6Addr) -> Self {
        if address.is_loopback() || address.is_unspecified() {
            Self::ThisMachine
        } else if address.is_unique_local() || address.is_unicast_link_local() {
            Self::PrivateNetwork
        } else {
            Self::Elsewhere
        }
    }
}

/// An IPv4 address written as the system's resolver reads one (`inet_aton`): one to four numbers joined by dots, each in
/// decimal or hexadecimal (`0x`), the last filling the bytes the others leave. `127.1` is `127.0.0.1` and `2130706433`
/// is too, and a connect to either goes there, so a host written so is told by what it is. A number with a leading zero
/// is left out: glibc reads it as octal and macOS as decimal, so the text does not say which address it is. Standard
/// `FromStr` takes only the four-part decimal form.
fn numeric_v4(host: &str) -> Option<Ipv4Addr> {
    let parts: Vec<u64> = host
        .split('.')
        .map(|part| {
            let (digits, radix) = match part.strip_prefix("0x").or_else(|| part.strip_prefix("0X"))
            {
                Some(hex) => (hex, 16),
                None if part.len() > 1 && part.starts_with('0') => return None,
                None => (part, 10),
            };
            // `from_str_radix` takes a sign; a part that has one is a name.
            if digits.starts_with(['+', '-']) {
                return None;
            }
            u64::from_str_radix(digits, radix).ok()
        })
        .collect::<Option<_>>()?;
    let (last, leading) = parts.split_last()?;
    if leading.len() > 3 || leading.iter().any(|&part| part > 0xff) {
        return None;
    }
    // The last number fills the remaining bytes: `a.b` is 8 + 24 bits, `a.b.c` 8 + 8 + 16, `a.b.c.d` four bytes.
    let room = 8 * (4 - u32::try_from(leading.len()).ok()?);
    if *last >= 1u64 << room {
        return None;
    }
    let mut value = *last;
    for (place, part) in leading.iter().enumerate() {
        value |= part << (24 - 8 * place);
    }
    Some(Ipv4Addr::from(u32::try_from(value).ok()?))
}

impl Endpoint {
    /// Whether the endpoint is reached over TLS.
    pub(crate) fn is_https(&self) -> bool {
        self.scheme == Scheme::HTTPS
    }

    /// The host and port as the URL wrote them (`10.0.3.7:8080`, `api.example.com`, `[::1]:8080`): where the requests
    /// go, with no credential, as [`Endpoint::parse`] refuses one.
    #[must_use]
    pub fn authority(&self) -> &str {
        self.authority.as_str()
    }

    /// Where the host is, as far as the address as written says ([`Reach`]); no name is looked up.
    #[must_use]
    pub fn reach(&self) -> Reach {
        Reach::of(self.authority.host())
    }

    /// Reads and checks a base URL. A trailing slash is dropped.
    ///
    /// # Errors
    ///
    /// [`SetupError::Endpoint`] when `base` is not a URL, has no `http` or `https` scheme, has no host, or carries
    /// credentials, a query or a fragment; [`SetupError::Route`] when it ends in a route of the API.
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
        let prefix = uri.path().trim_end_matches('/');
        if let Some((route, stem)) = ROUTES
            .iter()
            .find_map(|route| prefix.strip_suffix(route).map(|stem| (*route, stem)))
        {
            return Err(SetupError::Route {
                value: base.to_owned(),
                route,
                base: format!("{scheme}://{authority}{stem}"),
            });
        }
        Ok(Self {
            scheme,
            authority,
            prefix: prefix.to_owned(),
        })
    }

    /// The URL of `route`, a path that starts with `/`, after the base as given.
    ///
    /// # Errors
    ///
    /// [`SetupError::Endpoint`] when the result is not a URL.
    pub(crate) fn route(&self, route: &str) -> Result<Uri, SetupError> {
        self.url(&self.prefix, route)
    }

    /// The URL of an API route (`/chat/completions`, `/models`).
    ///
    /// A base that ends in a version (`https://host/api/v4`, `https://host/v1`) is the API's own base, as hosted
    /// services give it, and the route follows it. Any other base is a server's address, and its API is under `/v1`.
    ///
    /// # Errors
    ///
    /// [`SetupError::Endpoint`] when the result is not a URL.
    pub(crate) fn api(&self, route: &str) -> Result<Uri, SetupError> {
        if self.version().is_some() {
            self.route(route)
        } else {
            self.url(&self.prefix, &format!("/v1{route}"))
        }
    }

    /// The URL of `route` at the server's own address: the base without its version, so a llama-server behind
    /// `https://host/llm/v1` is asked for `https://host/llm/props`.
    ///
    /// # Errors
    ///
    /// [`SetupError::Endpoint`] when the result is not a URL.
    pub(crate) fn server(&self, route: &str) -> Result<Uri, SetupError> {
        let prefix = self
            .version()
            .map_or(self.prefix.as_str(), |(before, _)| before);
        self.url(prefix, route)
    }

    /// The base's path split at its last segment, when that segment is a version: `v` and a digit, then letters and
    /// digits (`v1`, `v4`, `v1beta`).
    fn version(&self) -> Option<(&str, &str)> {
        let (before, last) = self.prefix.rsplit_once('/')?;
        let mut rest = last.strip_prefix('v')?.chars();
        (rest.next().is_some_and(|c| c.is_ascii_digit()) && rest.all(|c| c.is_ascii_alphanumeric()))
            .then_some((before, last))
    }

    fn url(&self, prefix: &str, route: &str) -> Result<Uri, SetupError> {
        let url = format!("{}://{}{prefix}{route}", self.scheme, self.authority);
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
