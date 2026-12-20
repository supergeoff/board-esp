//! Generic HTTPS client over TLS 1.3. One `GET` per call: the response head goes to a `Sink`
//! first, then the body in pieces until the server closes the connection.
//!
//! Each pinned root gets its own connection. Only a certificate error lets the next root run.

use alloc::{boxed::Box, vec::Vec};
use embassy_net::{IpAddress, IpEndpoint, Stack, dns::DnsQueryType, tcp::TcpSocket};
use embassy_time::{Duration, Instant, with_timeout};
use embedded_tls::{
    Aes128GcmSha256, Certificate, CryptoProvider, CryptoRngCore, TlsConfig, TlsConnection,
    TlsContext, TlsError, TlsVerifier, pki::CertVerifier,
};
use log::{debug, error, info, warn};

use crate::{http, https_time::NetClock};

/// Name of a pinned root for the logs, and the DER bytes of its certificate.
pub type Anchor = (&'static str, &'static [u8]);

const HTTPS_PORT: u16 = 443;
/// Connect timeout, and the longest silence tolerated on the socket.
const TIMEOUT: Duration = Duration::from_secs(10);
/// embedded-tls warns below 16640 bytes (16384 + 256 overhead) at `record_reader.rs:29`.
const TLS_READ_BUFFER_BYTES: usize = 16_640;
/// embedded-tls only asserts it exceeds 128 bytes at `write_buffer.rs:31`.
const TLS_WRITE_BUFFER_BYTES: usize = 16_384;
const TCP_BUFFER_BYTES: usize = 4096;
/// Room for the certificate list of the server, which embedded-tls copies whole and refuses with
/// `OutOfMemory` when it is longer. On 2026-12-20 `openssl s_client -msg` showed a Certificate
/// message of 2748 bytes for api.github.com and github.com, and of 4142 bytes for
/// release-assets.githubusercontent.com. The margin covers renewals.
const CERTIFICATE_BYTES: usize = 8192;
/// Longest response head that `get` collects before it gives up.
const HEAD_BYTES: usize = 8192;
/// Size of the buffer that each TLS read of the body fills.
const BODY_READ_BYTES: usize = 4096;
/// Longest request path. The signed URL of a release asset is about 1 KiB.
const PATH_BYTES: usize = 2048;

/// Why a request failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpsError {
    /// The host name does not resolve.
    Dns,
    /// The TCP connection fails or times out.
    Connect,
    /// The handshake or the transfer fails, or no anchor verifies the server certificate.
    Tls,
    /// The request path is not printable ASCII or is too long, the response head is malformed
    /// or longer than `HEAD_BYTES`, or the server closes before the head ends.
    Http,
    /// The sink refused the head or a piece of the body.
    Sink,
}

/// Receives the response: its head once, then the body in pieces, in order. An `Err` from either
/// method stops the transfer, and `get` returns `HttpsError::Sink`.
pub trait Sink {
    /// The response head, from the status line up to and including the blank line.
    fn head(&mut self, head: &[u8]) -> Result<(), ()>;
    /// The next piece of the body. The pieces come in the order of the response.
    fn body(&mut self, data: &[u8]) -> Result<(), ()>;
}

/// Sends `GET path` to `host` over TLS 1.3 and gives the response to `sink`.
///
/// `accept` is the value of the `Accept` header. `anchors` are tried in order, and each one gets a
/// new connection. The first anchor whose certificate verifies carries the request. The per-read
/// timeout is `TIMEOUT`, and the transfer has no total deadline.
pub async fn get(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
    host: &str,
    path: &[u8],
    accept: &str,
    anchors: &[Anchor],
    sink: &mut impl Sink,
) -> Result<(), HttpsError> {
    let request = request(host, path, accept)?;
    for &(name, anchor) in anchors {
        match attempt(stack, &mut *rng, host, name, anchor, &request, &mut *sink).await {
            Ok(()) => return Ok(()),
            Err(Attempt::Certificate) => warn!("HTTPS: {name} rejected the certificate"),
            Err(Attempt::Failed(err)) => return Err(err),
        }
    }
    error!("HTTPS: no pinned root verified the certificate");
    Err(HttpsError::Tls)
}

/// Outcome of a failed attempt. Only a certificate error lets the next anchor run.
enum Attempt {
    Certificate,
    Failed(HttpsError),
}

/// Builds the request bytes. A path that holds a byte outside printable ASCII, or that is longer
/// than `PATH_BYTES`, is refused before anything leaves the device.
fn request(host: &str, path: &[u8], accept: &str) -> Result<Vec<u8>, HttpsError> {
    if path.len() > PATH_BYTES || !path.iter().all(|byte| (0x21..0x7F).contains(byte)) {
        warn!("HTTPS: request path refused");
        return Err(HttpsError::Http);
    }
    let mut request = Vec::with_capacity(path.len() + 256);
    request.extend_from_slice(b"GET ");
    request.extend_from_slice(path);
    request.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(b"\r\nUser-Agent: board-esp/");
    request.extend_from_slice(env!("CARGO_PKG_VERSION").as_bytes());
    request.extend_from_slice(b"\r\nAccept: ");
    request.extend_from_slice(accept.as_bytes());
    request.extend_from_slice(b"\r\nConnection: close\r\n\r\n");
    Ok(request)
}

async fn attempt(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
    host: &str,
    name: &str,
    anchor: &'static [u8],
    request: &[u8],
    sink: &mut impl Sink,
) -> Result<(), Attempt> {
    let address = resolve(stack, host).await.map_err(Attempt::Failed)?;
    let mut tcp_rx = alloc::vec![0u8; TCP_BUFFER_BYTES];
    let mut tcp_tx = alloc::vec![0u8; TCP_BUFFER_BYTES];
    let mut socket = TcpSocket::new(stack, &mut tcp_rx, &mut tcp_tx);
    match with_timeout(
        TIMEOUT,
        socket.connect(IpEndpoint::new(address, HTTPS_PORT)),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            warn!("HTTPS: TCP connect failed: {err:?}");
            return Err(Attempt::Failed(HttpsError::Connect));
        }
        Err(_) => {
            warn!("HTTPS: TCP connect timed out");
            return Err(Attempt::Failed(HttpsError::Connect));
        }
    }
    // The socket gives up on connect and on unacknowledged data after `TIMEOUT`; reads have
    // their own deadline in `read_some`.
    socket.set_timeout(Some(TIMEOUT));

    let mut read_buf = alloc::vec![0u8; TLS_READ_BUFFER_BYTES];
    let mut write_buf = alloc::vec![0u8; TLS_WRITE_BUFFER_BYTES];
    // The connection borrows the socket, so that a failed read can still abort it below.
    let mut tls = TlsConnection::new(&mut socket, &mut read_buf, &mut write_buf);
    let config = TlsConfig::new().with_server_name(host);
    let started = Instant::now();
    let provider = NetProvider::new(&mut *rng, anchor);
    if let Err(err) = tls.open(TlsContext::new(&config, provider)).await {
        warn!("HTTPS: handshake with {name} failed: {err:?}");
        return Err(if is_certificate_error(err) {
            Attempt::Certificate
        } else {
            Attempt::Failed(HttpsError::Tls)
        });
    }
    info!(
        "HTTPS: handshake with {name} took {} ms",
        started.elapsed().as_millis()
    );

    send(&mut tls, request).await.map_err(|err| {
        warn!("HTTPS: request failed: {err:?}");
        Attempt::Failed(HttpsError::Tls)
    })?;
    if let Err(err) = receive(&mut tls, sink).await {
        // A read that times out, or a response that stops the transfer, must not leave the
        // connection open on the server side. `abort` asks the stack to reset it, but embassy-net
        // sends that reset only on a later poll of the stack, so this is a best effort. `tls` is
        // dropped first, since it holds the socket.
        drop(tls);
        socket.abort();
        return Err(Attempt::Failed(err));
    }

    // Send our close_notify, then our FIN. The peer has already closed, so a failure here does
    // not change the result.
    let closed = match tls.close().await {
        Ok(socket) => socket,
        Err((socket, err)) => {
            debug!("HTTPS: close failed: {err:?}");
            socket
        }
    };
    closed.close();
    Ok(())
}

/// Reads the response. The head is collected up to `HEAD_BYTES` and given to the sink in one
/// call. The bytes that follow it in the same read, and every later read, go to the sink as the
/// body, until the peer closes the stream.
async fn receive(
    tls: &mut TlsConnection<'_, &mut TcpSocket<'_>, Aes128GcmSha256>,
    sink: &mut impl Sink,
) -> Result<(), HttpsError> {
    let mut head = alloc::vec![0u8; HEAD_BYTES];
    let mut filled = 0;
    let head_len = loop {
        let read = read_some(tls, &mut head[filled..]).await?;
        if read == 0 {
            warn!("HTTPS: the peer closed inside the response head");
            return Err(HttpsError::Http);
        }
        filled += read;
        if let Some(end) = http::head_end(&head[..filled]) {
            break end;
        }
        if filled == HEAD_BYTES {
            warn!("HTTPS: response head longer than {HEAD_BYTES} bytes");
            return Err(HttpsError::Http);
        }
    };
    sink.head(&head[..head_len])
        .map_err(|()| HttpsError::Sink)?;
    if filled > head_len {
        sink.body(&head[head_len..filled])
            .map_err(|()| HttpsError::Sink)?;
    }

    let mut body = alloc::vec![0u8; BODY_READ_BYTES];
    loop {
        let read = read_some(tls, &mut body).await?;
        if read == 0 {
            return Ok(());
        }
        sink.body(&body[..read]).map_err(|()| HttpsError::Sink)?;
    }
}

async fn resolve(stack: Stack<'static>, host: &str) -> Result<IpAddress, HttpsError> {
    let addresses = stack
        .dns_query(host, DnsQueryType::A)
        .await
        .map_err(|err| {
            error!("HTTPS: DNS lookup failed: {err:?}");
            HttpsError::Dns
        })?;
    addresses.first().copied().ok_or_else(|| {
        error!("HTTPS: DNS lookup returned no address");
        HttpsError::Dns
    })
}

async fn send(
    tls: &mut TlsConnection<'_, &mut TcpSocket<'_>, Aes128GcmSha256>,
    mut data: &[u8],
) -> Result<(), TlsError> {
    while !data.is_empty() {
        let written = tls.write(data).await?;
        if written == 0 {
            return Err(TlsError::IoError);
        }
        data = &data[written..];
    }
    tls.flush().await
}

/// One read of the TLS stream. Returns 0 once the peer has closed the stream.
async fn read_some(
    tls: &mut TlsConnection<'_, &mut TcpSocket<'_>, Aes128GcmSha256>,
    buf: &mut [u8],
) -> Result<usize, HttpsError> {
    // smoltcp's socket timeout does not bound a read that waits for data once the request is
    // acknowledged, so each read gets its own deadline: a silent server or a lost Wi-Fi link
    // must end the transfer instead of blocking the network task.
    match with_timeout(TIMEOUT, tls.read(buf)).await {
        Ok(Ok(read)) => Ok(read),
        Ok(Err(TlsError::ConnectionClosed)) => Ok(0),
        Ok(Err(err)) => {
            warn!("HTTPS: read failed: {err:?}");
            Err(HttpsError::Tls)
        }
        Err(_) => {
            warn!("HTTPS: no data for {} s", TIMEOUT.as_secs());
            Err(HttpsError::Connect)
        }
    }
}

/// Crypto provider for one anchor attempt: the RNG, and a verifier that trusts only `anchor`.
struct NetProvider<'rng, Rng> {
    rng: &'rng mut Rng,
    verifier: Box<CertVerifier<'static, Aes128GcmSha256, NetClock, CERTIFICATE_BYTES>>,
}

impl<'rng, Rng: CryptoRngCore> NetProvider<'rng, Rng> {
    fn new(rng: &'rng mut Rng, anchor: &'static [u8]) -> Self {
        Self {
            rng,
            verifier: Box::new(CertVerifier::new(Certificate::X509(anchor))),
        }
    }
}

impl<Rng: CryptoRngCore> CryptoProvider for NetProvider<'_, Rng> {
    type CipherSuite = Aes128GcmSha256;
    // No client certificate is sent, so no signature is ever produced.
    type Signature = [u8; 0];

    fn rng(&mut self) -> impl CryptoRngCore {
        &mut *self.rng
    }

    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Aes128GcmSha256>, TlsError> {
        Ok(&mut *self.verifier)
    }
}

/// Errors that a different root can cure. A chain that does not end at this root fails as
/// `InvalidCertificate`, or as `DecodeError` when the root's key type does not match the
/// signature algorithm.
fn is_certificate_error(err: TlsError) -> bool {
    matches!(
        err,
        TlsError::InvalidCertificate
            | TlsError::DecodeError
            | TlsError::InvalidSignature
            | TlsError::InvalidSignatureScheme
    )
}
