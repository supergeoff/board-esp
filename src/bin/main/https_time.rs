//! Unix time from the `ts=` line of the Cloudflare trace, read over HTTPS and checked against
//! one of two pinned root certificates. The clock keeps the time for the certificate checks.

use core::cell::Cell;

use alloc::vec::Vec;
use embassy_net::Stack;
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::Instant;
use embedded_tls::{CryptoRngCore, TlsClock};
use log::{info, warn};

use crate::{
    clock::trace_ts,
    https::{self, Anchor, HttpsError, Sink},
};

const HOST: &str = "www.cloudflare.com";
const PATH: &[u8] = b"/cdn-cgi/trace";
/// Headers and body together, as the phase 11 buffer held them.
const RESPONSE_BYTES: usize = 4096;

/// Pinned roots, tried in order. The second one only runs when the first one rejects the chain.
const ANCHORS: [Anchor; 2] = [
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
pub struct NetClock;

impl TlsClock for NetClock {
    fn now() -> Option<u64> {
        now_unix()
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
    let mut trace = Trace::default();
    https::get(stack, rng, HOST, PATH, "*/*", &ANCHORS, &mut trace)
        .await
        .map_err(|err| match err {
            HttpsError::Dns => TimeError::Dns,
            HttpsError::Connect => TimeError::Connect,
            HttpsError::Tls => TimeError::Tls,
            HttpsError::Http | HttpsError::Sink => TimeError::Http,
        })?;
    info!("HTTPS: read {} bytes", trace.body.len());
    let unix = trace_ts(&trace.body).ok_or_else(|| {
        warn!("HTTPS: no ts= line in the {}-byte trace", trace.body.len());
        TimeError::NoTimestamp
    })?;
    Ok(unix)
}

/// Body of the trace. The head and the body together stop at `RESPONSE_BYTES`, as before.
#[derive(Default)]
struct Trace {
    room: usize,
    body: Vec<u8>,
}

impl Sink for Trace {
    fn head(&mut self, head: &[u8]) -> Result<(), ()> {
        if !is_ok_status(head) {
            warn!("HTTPS: status line is not HTTP/1.1 200");
            return Err(());
        }
        self.room = RESPONSE_BYTES.saturating_sub(head.len());
        Ok(())
    }

    fn body(&mut self, data: &[u8]) -> Result<(), ()> {
        let take = data.len().min(self.room);
        self.body.extend_from_slice(&data[..take]);
        self.room -= take;
        Ok(())
    }
}

fn is_ok_status(head: &[u8]) -> bool {
    head.starts_with(b"HTTP/1.1 200 ")
}
