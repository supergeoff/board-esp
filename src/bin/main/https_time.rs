//! Unix time from the `ts=` line of the Cloudflare trace, read over HTTPS and checked against
//! one of two pinned root certificates.

use core::cell::Cell;

use alloc::boxed::Box;
use embassy_net::{IpAddress, IpEndpoint, Stack, dns::DnsQueryType, tcp::TcpSocket};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::{Duration, Instant, with_timeout};
use embedded_tls::{
    Aes128GcmSha256, Certificate, CryptoProvider, CryptoRngCore, TlsClock, TlsConfig,
    TlsConnection, TlsContext, TlsError, TlsVerifier, pki::CertVerifier,
};
use log::{debug, error, info, warn};

use crate::clock::trace_ts;

const HOST: &str = "www.cloudflare.com";
const HTTPS_PORT: u16 = 443;
const REQUEST: &[u8] =
    b"GET /cdn-cgi/trace HTTP/1.1\r\nHost: www.cloudflare.com\r\nConnection: close\r\n\r\n";
/// Connect timeout, and the longest silence tolerated on the socket.
const TIMEOUT: Duration = Duration::from_secs(10);
/// embedded-tls warns below 16640 bytes (16384 + 256 overhead) at `record_reader.rs:29`.
const TLS_READ_BUFFER_BYTES: usize = 16_640;
/// embedded-tls only asserts it exceeds 128 bytes at `write_buffer.rs:31`.
const TLS_WRITE_BUFFER_BYTES: usize = 16_384;
const TCP_BUFFER_BYTES: usize = 4096;
/// Room for the certificate messages of the server, the root included.
const CERTIFICATE_BYTES: usize = 4096;
/// Headers and body together. The body holds the `ts=` line, after the headers.
const RESPONSE_BYTES: usize = 4096;

/// Pinned roots, tried in order. The second one only runs when the first one rejects the chain.
const ANCHORS: [(&str, &[u8]); 2] = [
    (
        "GlobalSign Root CA",
        include_bytes!("../../../certs/globalsign-root-ca.der"),
    ),
    (
        "GTS Root R4",
        include_bytes!("../../../certs/gts-root-r4.der"),
    ),
];

/// Why the time could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeError {
    Dns,
    Connect,
    Tls,
    Http,
    NoTimestamp,
}

/// Outcome of a failed anchor attempt. Only a certificate error lets the next anchor run.
enum Attempt {
    Certificate,
    Failed(TimeError),
}

/// Unix time and the instant it was read. `None` until the first time is set.
static CLOCK: Mutex<CriticalSectionRawMutex, Cell<Option<(u64, Instant)>>> =
    Mutex::new(Cell::new(None));

/// Records the Unix time read now, so that `now_unix` counts from it.
pub fn set_clock(unix: u64) {
    CLOCK.lock(|cell| cell.set(Some((unix, Instant::now()))));
}

/// Current Unix time in whole seconds, or `None` before `set_clock` ran.
pub fn now_unix() -> Option<u64> {
    CLOCK.lock(|cell| {
        cell.get().map(|(unix, read_at)| {
            unix.saturating_add(Instant::now().duration_since(read_at).as_secs())
        })
    })
}

/// Time source of the certificate verifier. While `now_unix` is `None`, embedded-tls skips the
/// validity period check.
struct NetClock;

impl TlsClock for NetClock {
    fn now() -> Option<u64> {
        now_unix()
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

/// Reads the Unix time from `www.cloudflare.com` over TLS 1.3.
///
/// Each anchor attempt resolves the host, connects, and runs a TLS handshake from scratch.
/// `set_clock` is not called here: the caller stores the returned time.
pub async fn fetch_unix(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
) -> Result<u64, TimeError> {
    let mut response = alloc::vec![0u8; RESPONSE_BYTES];
    let len = fetch_response(stack, rng, &mut response).await?;
    let unix = trace_ts(body(&response[..len])).ok_or_else(|| {
        warn!("HTTPS: no ts= line in the {len}-byte trace");
        TimeError::NoTimestamp
    })?;
    Ok(unix)
}

async fn fetch_response(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
    response: &mut [u8],
) -> Result<usize, TimeError> {
    for (name, anchor) in ANCHORS {
        match fetch_once(stack, name, anchor, &mut *rng, response).await {
            Ok(len) => return Ok(len),
            Err(Attempt::Certificate) => warn!("HTTPS: {name} rejected the certificate"),
            Err(Attempt::Failed(err)) => return Err(err),
        }
    }
    error!("HTTPS: no pinned root verified the certificate");
    Err(TimeError::Tls)
}

async fn fetch_once(
    stack: Stack<'static>,
    name: &str,
    anchor: &'static [u8],
    rng: &mut impl CryptoRngCore,
    response: &mut [u8],
) -> Result<usize, Attempt> {
    let address = resolve(stack).await.map_err(Attempt::Failed)?;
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
            return Err(Attempt::Failed(TimeError::Connect));
        }
        Err(_) => {
            warn!("HTTPS: TCP connect timed out");
            return Err(Attempt::Failed(TimeError::Connect));
        }
    }
    socket.set_timeout(Some(TIMEOUT));

    let mut read_buf = alloc::vec![0u8; TLS_READ_BUFFER_BYTES];
    let mut write_buf = alloc::vec![0u8; TLS_WRITE_BUFFER_BYTES];
    let mut tls = TlsConnection::new(socket, &mut read_buf, &mut write_buf);
    let config = TlsConfig::new().with_server_name(HOST);
    let started = Instant::now();
    let provider = NetProvider::new(rng, anchor);
    if let Err(err) = tls.open(TlsContext::new(&config, provider)).await {
        warn!("HTTPS: handshake with {name} failed: {err:?}");
        return Err(if is_certificate_error(err) {
            Attempt::Certificate
        } else {
            Attempt::Failed(TimeError::Tls)
        });
    }
    info!(
        "HTTPS: handshake with {name} took {} ms",
        started.elapsed().as_millis()
    );

    send(&mut tls, REQUEST).await.map_err(|err| {
        warn!("HTTPS: request failed: {err:?}");
        Attempt::Failed(TimeError::Tls)
    })?;
    let len = read_response(&mut tls, response).await.map_err(|err| {
        warn!("HTTPS: response read failed: {err:?}");
        Attempt::Failed(TimeError::Tls)
    })?;
    if len == response.len() {
        warn!("HTTPS: the {RESPONSE_BYTES}-byte buffer filled before the peer closed");
    }
    if !is_ok_status(&response[..len]) {
        warn!("HTTPS: status line is not HTTP/1.1 200");
        return Err(Attempt::Failed(TimeError::Http));
    }
    info!("HTTPS: read {len} bytes");

    // Send our close_notify, then our FIN. The peer has already closed, so a failure here does
    // not change the result.
    let mut socket = match tls.close().await {
        Ok(socket) => socket,
        Err((socket, err)) => {
            debug!("HTTPS: close failed: {err:?}");
            socket
        }
    };
    socket.close();
    Ok(len)
}

async fn resolve(stack: Stack<'static>) -> Result<IpAddress, TimeError> {
    let addresses = stack
        .dns_query(HOST, DnsQueryType::A)
        .await
        .map_err(|err| {
            error!("HTTPS: DNS lookup failed: {err:?}");
            TimeError::Dns
        })?;
    addresses.first().copied().ok_or_else(|| {
        error!("HTTPS: DNS lookup returned no address");
        TimeError::Dns
    })
}

async fn send(
    tls: &mut TlsConnection<'_, TcpSocket<'_>, Aes128GcmSha256>,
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

/// Reads until the peer sends close_notify or the buffer is full.
async fn read_response(
    tls: &mut TlsConnection<'_, TcpSocket<'_>, Aes128GcmSha256>,
    response: &mut [u8],
) -> Result<usize, TlsError> {
    let mut len = 0;
    while len < response.len() {
        match tls.read(&mut response[len..]).await {
            Ok(0) => break,
            Ok(read) => len += read,
            Err(TlsError::ConnectionClosed) => break,
            Err(err) => return Err(err),
        }
    }
    Ok(len)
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

fn is_ok_status(response: &[u8]) -> bool {
    response.starts_with(b"HTTP/1.1 200 ")
}

/// Bytes after the first blank line. Empty when the blank line is missing from the buffer.
fn body(response: &[u8]) -> &[u8] {
    let Some(end) = response.windows(4).position(|window| window == b"\r\n\r\n") else {
        return &[];
    };
    &response[end + 4..]
}
