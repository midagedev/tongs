use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use hyper::Uri;
use hyper::header::HeaderValue;
use hyper::http::uri::{Authority, Scheme};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupError {
    Endpoint {
        value: String,
        why: &'static str,
    },
    Route {
        value: String,
        route: &'static str,
        base: String,
    },
    Token {
        why: &'static str,
    },
    Tls {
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

const ROUTES: [&str; 2] = ["/chat/completions", "/models"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    scheme: Scheme,
    authority: Authority,
    prefix: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    ThisMachine,
    PrivateNetwork,
    Elsewhere,
}

impl Reach {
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
    // WHY: the last number fills the remaining bytes: `a.b` is 8 + 24 bits, `a.b.c` 8 + 8 + 16, `a.b.c.d` four bytes.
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
    pub(crate) fn is_https(&self) -> bool {
        self.scheme == Scheme::HTTPS
    }

    #[must_use]
    pub fn authority(&self) -> &str {
        self.authority.as_str()
    }

    #[must_use]
    pub fn reach(&self) -> Reach {
        Reach::of(self.authority.host())
    }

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

    pub(crate) fn route(&self, route: &str) -> Result<Uri, SetupError> {
        self.url(&self.prefix, route)
    }

    pub(crate) fn api(&self, route: &str) -> Result<Uri, SetupError> {
        if self.version().is_some() {
            self.route(route)
        } else {
            self.url(&self.prefix, &format!("/v1{route}"))
        }
    }

    pub(crate) fn server(&self, route: &str) -> Result<Uri, SetupError> {
        let prefix = self
            .version()
            .map_or(self.prefix.as_str(), |(before, _)| before);
        self.url(prefix, route)
    }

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

#[derive(Clone)]
pub struct Bearer(HeaderValue);

impl Bearer {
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
        value.set_sensitive(true);
        Ok(Self(value))
    }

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
