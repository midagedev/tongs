//! The https path end to end: a handshake against a certificate of the test's own, and the refusal of one the platform
//! does not trust.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use rcgen::{CertificateParams, KeyPair, SanType};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{RootCertStore, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

use super::super::super::tls::{config_for, provider};
use super::super::super::{Endpoint, OpenAiError, SetupError, Sink, Timeouts};
use super::super::{ClientConfig, Transport};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A server certificate for 127.0.0.1 and the key that signs for it.
struct Identity {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
}

fn identity() -> Res<Identity> {
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params
        .subject_alt_names
        .push(SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    let cert = params.self_signed(&key)?;
    Ok(Identity {
        cert: cert.der().clone(),
        key: key.serialize_der(),
    })
}

/// A TLS server on loopback that answers each request on each connection with `answer`, and the task serving it.
async fn serve(identity: &Identity, answer: String) -> Res<(SocketAddr, JoinHandle<()>)> {
    let config = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![identity.cert.clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone())),
        )?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            let answer = answer.clone();
            tokio::spawn(async move {
                // A handshake that fails is the client refusing the certificate: the test reads that on its side.
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut seen = Vec::new();
                let mut buffer = [0_u8; 4096];
                while !seen.windows(4).any(|window| window == b"\r\n\r\n") {
                    match tls.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(read) => seen.extend_from_slice(buffer.get(..read).unwrap_or_default()),
                    }
                }
                // A failed write means the client has gone.
                tls.write_all(answer.as_bytes()).await.ok();
                tls.flush().await.ok();
                tokio::time::sleep(Duration::from_secs(5)).await;
            });
        }
    });
    Ok((addr, task))
}

/// A 200 answer with this type and body, its length computed here so the text cannot drift from it.
fn ok(content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn endpoint(addr: SocketAddr) -> Res<Endpoint> {
    Ok(Endpoint::parse(&format!("https://{addr}"))?)
}

fn short() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(5),
        first_byte: Duration::from_secs(5),
        ..Timeouts::default()
    }
}

#[tokio::test]
async fn a_certificate_in_the_trust_store_gives_an_https_answer() -> Res<()> {
    let identity = identity()?;
    let (addr, server) = serve(
        &identity,
        ok(
            "application/json",
            r#"{"object":"list","data":[{"id":"m1"}]}"#,
        ),
    )
    .await?;
    let mut roots = RootCertStore::empty();
    roots.add(identity.cert.clone())?;
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let transport = Transport::with_tls(&endpoint(addr)?, None, short(), config)?;
    assert_eq!(
        transport.models().await?,
        ["m1"],
        "the model list came over TLS 1.2 or 1.3 from the ring provider"
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn the_platforms_trust_refuses_a_certificate_it_does_not_know() -> Res<()> {
    let identity = identity()?;
    let (addr, server) = serve(
        &identity,
        ok(
            "application/json",
            r#"{"object":"list","data":[{"id":"m1"}]}"#,
        ),
    )
    .await?;
    // The default constructor: the operating system's verifier, which has never heard of this certificate.
    let transport = Transport::new(&endpoint(addr)?, None, short())?;
    let error = transport
        .models()
        .await
        .expect_err("an unknown certificate is not trusted");
    let OpenAiError::Connect { detail, .. } = &error else {
        panic!("a refused handshake is Connect, got {error:?}");
    };
    assert!(
        detail.to_lowercase().contains("certificate")
            || detail.to_lowercase().contains("handshake"),
        "the cause names the certificate: {detail}"
    );
    server.abort();
    Ok(())
}

/// Keeps the sink import honest: the chat path over TLS reads through the same stream type.
struct Count(usize);

impl Sink for Count {
    fn delta(&mut self, _delta: super::super::super::Delta<'_>) {
        self.0 += 1;
    }
}

#[tokio::test]
async fn a_chat_stream_reads_over_tls_as_over_tcp() -> Res<()> {
    const BODY: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"secure\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let identity = identity()?;
    let (addr, server) = serve(&identity, ok("text/event-stream", BODY)).await?;
    let mut roots = RootCertStore::empty();
    roots.add(identity.cert.clone())?;
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let transport = Transport::with_tls(&endpoint(addr)?, None, short(), config)?;
    let mut stream = transport
        .chat(bytes::Bytes::from_static(
            br#"{"stream":true,"messages":[{"role":"user","content":"x"}]}"#,
        ))
        .await?;
    let mut count = Count(0);
    let done = stream.read(&mut count).await?;
    assert_eq!(
        (done.answer.text.as_str(), count.0),
        ("secure", 1),
        "the answer and its one delta"
    );
    server.abort();
    Ok(())
}

#[test]
fn an_http_endpoint_never_starts_the_platform_verifier() -> Res<()> {
    // A host with no certificate store cannot start the verifier; a plain-http engine must still be reachable there.
    let refuses = || {
        Err(SetupError::Tls {
            detail: "no certificate store".to_owned(),
        })
    };
    let plain = Endpoint::parse("http://127.0.0.1:8080")?;
    config_for(&plain, refuses)?;
    let secure = Endpoint::parse("https://127.0.0.1:8443")?;
    let failure = config_for(&secure, refuses).expect_err("an https endpoint needs the verifier");
    assert_eq!(
        failure,
        SetupError::Tls {
            detail: "no certificate store".to_owned()
        },
        "and its failure is reported as it is"
    );
    Ok(())
}
