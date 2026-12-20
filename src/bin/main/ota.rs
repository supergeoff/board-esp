//! Over-the-air update from the latest GitHub release of the project.
//!
//! `check` reads the latest release from the GitHub API. `install` downloads its firmware into the
//! inactive OTA slot, selects that slot and restarts. At boot, `read_boot` reports what the
//! bootloader left behind (a self-test waiting for its verdict, or a rollback), and `confirm`
//! writes the verdict of the self-test.
//!
//! The network task calls these functions. The parts that need no hardware live in `release`,
//! `http` and `ota_logic`, which the host tests cover.

use core::{cell::Cell, sync::atomic::AtomicBool};

use alloc::vec::Vec;
use embassy_net::Stack;
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::{Duration, Timer, with_timeout};
use embedded_tls::CryptoRngCore;
use esp_bootloader_esp_idf::{
    ota::OtaImageState,
    partitions::{AppPartitionSubType, AutoFlashRegion},
};
use log::{error, info, warn};
use sha2::{Digest, Sha256};

use crate::{
    http,
    https::{self, Anchor, HttpsError, Sink},
    https_time,
    ota_logic::{self, BootReport, SlotState, WriteError, Writer},
    release::{self, Release, Version},
    store::Store,
};

const API_HOST: &str = "api.github.com";
const API_PATH: &[u8] = b"/repos/supergeoff/board-esp/releases/latest";
const WEB_HOST: &str = "github.com";
/// `Accept` header of the API calls.
const JSON: &str = "application/vnd.github+json";
/// `Accept` header of the downloads.
const ANY: &str = "*/*";
/// Longest API response that `check` keeps, head and body together.
const API_BYTES: usize = 64 * 1024;
/// Time allowed for an answer of github.com. The download itself has no total deadline.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Time that the restart message stays on screen before the reset.
const RESTART_DELAY: Duration = Duration::from_millis(500);
/// Size of a flash sector, which is also the size of the buffer that a download fills.
const SECTOR: u32 = 4096;
const CHUNK_BYTES: usize = 4096;
/// Flash takes its writes in whole words.
const WORD_BYTES: usize = 4;

/// Roots of `api.github.com` and `github.com`. Their chain ends with Sectigo E46, which USERTrust
/// ECC cross-signs. embedded-tls checks the anchor against the last certificate that the server
/// sends, so USERTrust comes first, and Sectigo E46 is the fallback.
const GITHUB_ANCHORS: [Anchor; 2] = [
    (
        "USERTrust ECC",
        include_bytes!("../../../certs/usertrust-ecc.der"),
    ),
    (
        "Sectigo E46",
        include_bytes!("../../../certs/sectigo-e46.der"),
    ),
];

/// Roots of the release assets. Their chain ends with ISRG Root YR, which ISRG Root X1
/// cross-signs. The order follows the same rule as `GITHUB_ANCHORS`.
const ASSET_ANCHORS: [Anchor; 2] = [
    (
        "ISRG Root X1",
        include_bytes!("../../../certs/isrg-root-x1.der"),
    ),
    (
        "ISRG Root YR",
        include_bytes!("../../../certs/isrg-root-yr.der"),
    ),
];

/// Set by the screen once a frame has been sent. The self-test reads it.
pub static SCREEN_READY: AtomicBool = AtomicBool::new(false);
/// Set once the touch controller has answered. The self-test reads it.
pub static TOUCH_READY: AtomicBool = AtomicBool::new(false);

/// State of the update, as the screen shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    /// Nothing has been asked since the boot.
    Idle,
    /// The latest release is being read.
    Checking,
    /// The running firmware is the latest release, or a newer one.
    UpToDate,
    /// A release newer than the running firmware exists.
    Available(Version),
    /// The firmware is downloading. The value is the share received, in percent.
    Downloading(u8),
    /// The download is complete, and the SHA-256 of the received bytes is compared with the
    /// release digest. The flash is not read back; the bootloader checks the image's own hash.
    Verifying,
    /// The new image is selected, and the device restarts.
    Restarting,
    /// The update stopped. The running firmware and the flash map are unchanged.
    Failed(UpdateFailure),
}

/// Why an update stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateFailure {
    /// The network time is not known yet, so the certificate dates cannot be checked.
    NotReady,
    /// The DNS lookup or the TCP connection failed, or a request got no answer in time.
    Network,
    /// The handshake failed, or no pinned root verified the server.
    Tls,
    /// An answer is not the one that the update expects.
    Http,
    /// The release names no usable firmware.
    Release,
    /// The image does not fit the slot, is not built for this chip, or differs in size from the
    /// release.
    Image,
    /// The SHA-256 of the image differs from the digest of the release.
    Digest,
    /// The flash refused a read, an erase or a write.
    Flash,
}

/// What the bootloader started, as `read_boot` found it.
#[expect(dead_code, reason = "wired by Task 8")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootInfo {
    /// Version of the running firmware.
    pub version: Version,
    /// Number of the running OTA slot: 0 for `ota_0`, 1 for `ota_1`.
    pub slot: u8,
    /// True when the bootloader rolled back a failed update.
    pub rolled_back: bool,
}

static STATUS: Mutex<CriticalSectionRawMutex, Cell<UpdateStatus>> =
    Mutex::new(Cell::new(UpdateStatus::Idle));
static BOOT: Mutex<CriticalSectionRawMutex, Cell<BootInfo>> = Mutex::new(Cell::new(BootInfo {
    version: Version {
        major: 0,
        minor: 0,
        patch: 0,
    },
    slot: 0,
    rolled_back: false,
}));
/// Report of the last `read_boot`. `confirm` acts only when it is `PendingVerify`.
static REPORT: Mutex<CriticalSectionRawMutex, Cell<BootReport>> =
    Mutex::new(Cell::new(BootReport::Normal));

/// State of the update.
#[expect(dead_code, reason = "wired by Task 8")]
pub fn status() -> UpdateStatus {
    STATUS.lock(|cell| cell.get())
}

/// What the bootloader started, as `read_boot` found it.
#[expect(dead_code, reason = "wired by Task 8")]
pub fn boot_info() -> BootInfo {
    BOOT.lock(|cell| cell.get())
}

/// Reads what the bootloader left at boot, and records the running version and slot for
/// `boot_info`. Call it once, before the self-test starts.
#[expect(dead_code, reason = "wired by Task 8")]
pub fn read_boot(store: &mut Store) -> BootReport {
    let version = current_version();
    let booted = store.booted_slot().unwrap_or_else(|err| {
        warn!("OTA: running partition unknown: {err:?}");
        None
    });
    let report = match store.updater() {
        Ok(mut updater) => {
            let selected = updater.selected_partition().ok();
            let state = updater
                .current_ota_state()
                .map_or(SlotState::Blank, slot_state);
            ota_logic::boot_report(selected.is_some() && selected == booted, state)
        }
        Err(err) => {
            warn!("OTA: no OTA layout ({err:?}), the boot is read as normal");
            BootReport::Normal
        }
    };
    let slot = match booted {
        Some(AppPartitionSubType::Ota0) => 0,
        Some(AppPartitionSubType::Ota1) => 1,
        _ => {
            warn!("OTA: the running image is not in ota_0 or ota_1");
            0
        }
    };
    match report {
        BootReport::PendingVerify => info!("OTA: {version} waits for its self-test"),
        BootReport::RolledBack => warn!("OTA: the bootloader rolled back a failed update"),
        BootReport::Normal => info!("OTA: {version} booted"),
    }
    let info = BootInfo {
        version,
        slot,
        rolled_back: report == BootReport::RolledBack,
    };
    BOOT.lock(|cell| cell.set(info));
    REPORT.lock(|cell| cell.set(report));
    report
}

/// Writes the verdict of the self-test into the running slot. It acts only after `read_boot`
/// reported `PendingVerify`. An invalid verdict restarts the device, and the bootloader then
/// selects the previous image.
#[expect(dead_code, reason = "wired by Task 8")]
pub fn confirm(store: &mut Store, valid: bool) {
    if REPORT.lock(|cell| cell.get()) != BootReport::PendingVerify {
        warn!("OTA: no self-test waits for a verdict");
        return;
    }
    let state = if valid {
        OtaImageState::Valid
    } else {
        OtaImageState::Invalid
    };
    match store
        .updater()
        .and_then(|mut updater| updater.set_current_ota_state(state))
    {
        Ok(()) => {
            REPORT.lock(|cell| cell.set(BootReport::Normal));
            info!("OTA: self-test verdict written (valid: {valid})");
        }
        Err(err) => error!("OTA: verdict not written: {err:?}"),
    }
    if !valid {
        // The bootloader sees the slot still pending or invalid after the reset, and rolls back.
        warn!("OTA: self-test failed, restarting for the rollback");
        esp_hal::system::software_reset();
    }
}

/// Reads the latest release from the GitHub API, and publishes whether it is newer than the
/// running firmware. The network time must be known, since the certificate dates depend on it.
#[expect(dead_code, reason = "wired by Task 8")]
pub async fn check(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
) -> Result<Release, UpdateFailure> {
    set_status(UpdateStatus::Checking);
    match fetch_latest(stack, rng).await {
        Ok(release) => {
            let current = current_version();
            if release.version > current {
                info!("OTA: release {} is available", release.version);
                set_status(UpdateStatus::Available(release.version));
            } else {
                info!("OTA: up to date at {current}");
                set_status(UpdateStatus::UpToDate);
            }
            Ok(release)
        }
        Err(failure) => {
            warn!("OTA: check failed: {failure:?}");
            set_status(UpdateStatus::Failed(failure));
            Err(failure)
        }
    }
}

/// Downloads the firmware of `release` into the inactive slot, selects that slot and restarts.
/// The function returns only on failure. On failure the running firmware and the flash map are
/// unchanged.
#[expect(dead_code, reason = "wired by Task 8")]
pub async fn install(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
    store: &mut Store,
    release: &Release,
) -> Result<(), UpdateFailure> {
    if let Err(failure) = stage(stack, rng, store, release).await {
        warn!("OTA: install failed: {failure:?}");
        set_status(UpdateStatus::Failed(failure));
        return Err(failure);
    }
    set_status(UpdateStatus::Restarting);
    info!("OTA: release {} selected, restarting", release.version);
    Timer::after(RESTART_DELAY).await;
    esp_hal::system::software_reset()
}

/// Downloads and checks the image, then selects the inactive slot and marks it `New`. The first
/// write to the flash map is the selection, so every error before it leaves the map untouched.
async fn stage(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
    store: &mut Store,
    release: &Release,
) -> Result<(), UpdateFailure> {
    require_clock()?;
    let running = current_version();
    if release.version <= running {
        warn!(
            "OTA: release {} is not newer than {running}",
            release.version
        );
        return Err(UpdateFailure::Release);
    }
    set_status(UpdateStatus::Downloading(0));
    let location = redirect(stack, rng, release.version).await?;
    let (host, path) = http::asset_location(&location).ok_or_else(|| {
        warn!("OTA: the redirect does not name a GitHub asset host");
        UpdateFailure::Http
    })?;
    // `asset_location` admits only letters, digits, `-` and `.` in the host, so it is UTF-8.
    let host = core::str::from_utf8(host).map_err(|_| UpdateFailure::Http)?;
    let path = without_fragment(path);

    let mut updater = store.updater().map_err(|err| {
        error!("OTA: partition table unusable: {err:?}");
        UpdateFailure::Flash
    })?;
    let previous = updater.selected_partition().ok();
    let (region, slot) = updater.next_partition().map_err(|err| {
        error!("OTA: inactive slot unusable: {err:?}");
        UpdateFailure::Flash
    })?;
    info!("OTA: downloading {} into {slot:?}", release.version);
    let mut download = Download::new(region, release.size);
    match https::get(stack, rng, host, path, ANY, &ASSET_ANCHORS, &mut download).await {
        Ok(()) => {}
        Err(HttpsError::Sink) => return Err(download.failure.unwrap_or(UpdateFailure::Http)),
        Err(err) => return Err(failure(err)),
    }
    download.finish(&release.digest)?;

    updater.activate_next_partition().map_err(|err| {
        error!("OTA: slot selection failed: {err:?}");
        UpdateFailure::Flash
    })?;
    if let Err(err) = updater.set_current_ota_state(OtaImageState::New) {
        error!("OTA: image state not written: {err:?}");
        if let Some(previous) = previous {
            let reverted = updater
                .ota_data()
                .and_then(|mut ota| ota.set_current_app_partition(previous));
            if let Err(err) = reverted {
                error!("OTA: selection not reverted: {err:?}");
            }
        }
        return Err(UpdateFailure::Flash);
    }
    Ok(())
}

/// Reads the latest release from the API. A 404 means that the project has no release yet.
async fn fetch_latest(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
) -> Result<Release, UpdateFailure> {
    require_clock()?;
    let mut response = Collect {
        bytes: Vec::with_capacity(API_BYTES),
    };
    let request = https::get(
        stack,
        rng,
        API_HOST,
        API_PATH,
        JSON,
        &GITHUB_ANCHORS,
        &mut response,
    );
    match with_timeout(REQUEST_TIMEOUT, request).await {
        Ok(Ok(())) => {}
        Ok(Err(HttpsError::Sink)) => {
            warn!("OTA: the API response is longer than {API_BYTES} bytes");
            return Err(UpdateFailure::Release);
        }
        Ok(Err(err)) => return Err(failure(err)),
        Err(_) => {
            warn!("OTA: no answer from the GitHub API within 30 s");
            return Err(UpdateFailure::Network);
        }
    }
    let mut bytes = response.bytes;
    let end = http::head_end(&bytes).ok_or(UpdateFailure::Http)?;
    let (head, body) = bytes.split_at_mut(end);
    let status = http::status(head).ok_or(UpdateFailure::Http)?;
    match status {
        200 => {}
        404 => {
            warn!("OTA: the project has no release");
            return Err(UpdateFailure::Release);
        }
        other => {
            warn!("OTA: the GitHub API answered {other}");
            return Err(UpdateFailure::Http);
        }
    }
    // Chunked coding wins over Content-Length, as RFC 9112 requires.
    let len = if http::is_chunked(head) {
        http::dechunk(body).ok_or_else(|| {
            warn!("OTA: malformed chunked response");
            UpdateFailure::Http
        })?
    } else {
        body.len()
    };
    release::parse_release(&body[..len]).map_err(|err| {
        warn!("OTA: release unreadable: {err:?}");
        UpdateFailure::Release
    })
}

/// Keeps the whole API response, head and body, in one buffer of `API_BYTES` at most.
struct Collect {
    bytes: Vec<u8>,
}

impl Collect {
    fn push(&mut self, data: &[u8]) -> Result<(), ()> {
        if data.len() > API_BYTES - self.bytes.len() {
            return Err(());
        }
        self.bytes.extend_from_slice(data);
        Ok(())
    }
}

impl Sink for Collect {
    fn head(&mut self, head: &[u8]) -> Result<(), ()> {
        self.push(head)
    }

    fn body(&mut self, data: &[u8]) -> Result<(), ()> {
        self.push(data)
    }
}

/// Asks github.com where the firmware of `version` lives. The answer is a 302 whose `Location`
/// names the asset host. Returns the `Location` value.
async fn redirect(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
    version: Version,
) -> Result<Vec<u8>, UpdateFailure> {
    let path = download_path(version);
    let mut answer = Redirect::default();
    let request = https::get(
        stack,
        rng,
        WEB_HOST,
        &path,
        ANY,
        &GITHUB_ANCHORS,
        &mut answer,
    );
    match with_timeout(REQUEST_TIMEOUT, request).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(failure(err)),
        Err(_) => {
            warn!("OTA: no answer from github.com within 30 s");
            return Err(UpdateFailure::Network);
        }
    }
    if answer.status != Some(302) {
        warn!("OTA: github.com answered {:?}, expected 302", answer.status);
        return Err(UpdateFailure::Http);
    }
    answer.location.ok_or_else(|| {
        warn!("OTA: the redirect has no Location");
        UpdateFailure::Http
    })
}

/// Keeps the status and the `Location` of the answer of github.com. Its body is not needed.
#[derive(Default)]
struct Redirect {
    status: Option<u16>,
    location: Option<Vec<u8>>,
}

impl Sink for Redirect {
    fn head(&mut self, head: &[u8]) -> Result<(), ()> {
        self.status = http::status(head);
        self.location = http::header(head, "location").map(<[u8]>::to_vec);
        Ok(())
    }

    fn body(&mut self, _data: &[u8]) -> Result<(), ()> {
        Ok(())
    }
}

/// Writes the firmware into the inactive slot, one sector at a time, and hashes it as it goes.
/// It is the sink of the download request. The header is checked before the first write, so a
/// refused image writes nothing.
struct Download<'a, 'd> {
    region: AutoFlashRegion<'a, 'd>,
    writer: Writer,
    hash: Sha256,
    buffer: Vec<u8>,
    filled: usize,
    size: u32,
    capacity: u32,
    checked: bool,
    shown: u8,
    failure: Option<UpdateFailure>,
}

impl<'a, 'd> Download<'a, 'd> {
    fn new(region: AutoFlashRegion<'a, 'd>, size: u32) -> Self {
        let capacity = u32::try_from(region.partition_size()).unwrap_or(u32::MAX);
        Self {
            region,
            writer: Writer::new(size),
            hash: Sha256::new(),
            buffer: alloc::vec![0; CHUNK_BYTES],
            filled: 0,
            size,
            capacity,
            checked: false,
            shown: 0,
            failure: None,
        }
    }

    /// Writes the first `len` bytes of the buffer at the next offset of the image, then hashes
    /// them and publishes the share received.
    fn write(&mut self, len: usize) -> Result<(), UpdateFailure> {
        if !self.checked {
            ota_logic::check_header(&self.buffer[..len], self.size, self.capacity).map_err(
                |err| {
                    warn!("OTA: image refused: {err:?}");
                    UpdateFailure::Image
                },
            )?;
            self.checked = true;
        }
        let offset = self.writer.accept(len).map_err(|err| {
            warn!("OTA: image longer than announced: {err:?}");
            UpdateFailure::Image
        })?;
        self.region.erase(offset, offset + SECTOR).map_err(|err| {
            error!("OTA: erase failed: {err:?}");
            UpdateFailure::Flash
        })?;
        // The padding of a last chunk is erased bits, so it changes nothing in the flash.
        let padded = len.next_multiple_of(WORD_BYTES);
        self.buffer[len..padded].fill(0xFF);
        self.region
            .write(offset, &self.buffer[..padded])
            .map_err(|err| {
                error!("OTA: write failed: {err:?}");
                UpdateFailure::Flash
            })?;
        self.hash.update(&self.buffer[..len]);
        let percent = self.writer.percent();
        if percent != self.shown {
            self.shown = percent;
            set_status(UpdateStatus::Downloading(percent));
        }
        Ok(())
    }

    /// Writes the bytes that are still buffered, then checks the byte count and the digest.
    fn finish(mut self, digest: &[u8; 32]) -> Result<(), UpdateFailure> {
        if self.filled > 0 || !self.checked {
            let len = self.filled;
            self.write(len)?;
        }
        set_status(UpdateStatus::Verifying);
        let sum = self.hash.finalize();
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&sum);
        self.writer.finish(digest, hash).map_err(|err| {
            warn!("OTA: download refused: {err:?}");
            match err {
                WriteError::Digest => UpdateFailure::Digest,
                WriteError::TooLong | WriteError::TooShort => UpdateFailure::Image,
            }
        })
    }
}

impl Sink for Download<'_, '_> {
    fn head(&mut self, head: &[u8]) -> Result<(), ()> {
        let status = http::status(head);
        let length = http::content_length(head);
        if status == Some(200) && !http::is_chunked(head) && length == Some(self.size) {
            return Ok(());
        }
        warn!(
            "OTA: asset answered {status:?} with length {length:?}, expected 200 with {}",
            self.size
        );
        self.failure = Some(UpdateFailure::Http);
        Err(())
    }

    fn body(&mut self, mut data: &[u8]) -> Result<(), ()> {
        while !data.is_empty() {
            let take = (CHUNK_BYTES - self.filled).min(data.len());
            self.buffer[self.filled..self.filled + take].copy_from_slice(&data[..take]);
            self.filled += take;
            data = &data[take..];
            if self.filled == CHUNK_BYTES {
                if let Err(err) = self.write(CHUNK_BYTES) {
                    self.failure = Some(err);
                    return Err(());
                }
                self.filled = 0;
            }
        }
        Ok(())
    }
}

/// Path of the firmware asset of the release `version`, on github.com.
fn download_path(version: Version) -> Vec<u8> {
    let mut path =
        alloc::format!("/supergeoff/board-esp/releases/download/v{version}/").into_bytes();
    path.extend_from_slice(release::ASSET);
    path
}

/// The path without its `#` fragment, which never goes to the server.
fn without_fragment(path: &[u8]) -> &[u8] {
    match path.iter().position(|&byte| byte == b'#') {
        Some(at) => &path[..at],
        None => path,
    }
}

/// Refuses the request while the network time is unknown, because the certificate dates depend
/// on it.
fn require_clock() -> Result<(), UpdateFailure> {
    if https_time::now_unix().is_some() {
        Ok(())
    } else {
        warn!("OTA: the network time is not known yet");
        Err(UpdateFailure::NotReady)
    }
}

/// Version of the running firmware, as `Cargo.toml` gives it.
fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION").as_bytes()).expect("Cargo.toml holds a version")
}

/// Failure of a request, when no sink caused it.
fn failure(err: HttpsError) -> UpdateFailure {
    match err {
        HttpsError::Dns | HttpsError::Connect => UpdateFailure::Network,
        HttpsError::Tls => UpdateFailure::Tls,
        HttpsError::Http | HttpsError::Sink => UpdateFailure::Http,
    }
}

fn slot_state(state: OtaImageState) -> SlotState {
    match state {
        OtaImageState::New => SlotState::New,
        OtaImageState::PendingVerify => SlotState::PendingVerify,
        OtaImageState::Valid => SlotState::Valid,
        OtaImageState::Invalid => SlotState::Invalid,
        OtaImageState::Aborted => SlotState::Aborted,
        _ => SlotState::Undefined,
    }
}

fn set_status(status: UpdateStatus) {
    STATUS.lock(|cell| cell.set(status));
}
