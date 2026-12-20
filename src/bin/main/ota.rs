//! Over-the-air update from the latest GitHub release of the project.
//!
//! `check` reads the latest release from the GitHub API. `install` downloads its firmware into the
//! inactive OTA slot, selects that slot and restarts. At boot, `read_boot` reports what the
//! bootloader left behind (a self-test waiting for its verdict, or a rollback), and `confirm`
//! writes the verdict of the self-test. While a self-test waits, the RWDT is armed, so that a
//! firmware which stops before its verdict resets the board; `confirm` disarms it once the verdict
//! is valid.
//!
//! The network task calls these functions. The parts that need no hardware live in `release`,
//! `http` and `ota_logic`, which the host tests cover.

use core::{
    cell::{Cell, RefCell},
    sync::atomic::AtomicBool,
};

use alloc::{string::String, vec::Vec};
use embassy_net::Stack;
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_tls::CryptoRngCore;
use esp_bootloader_esp_idf::{
    ota::OtaImageState,
    ota_updater::OtaUpdater,
    partitions::{AppPartitionSubType, AutoFlashRegion},
};
use esp_hal::rtc_cntl::{Rwdt, RwdtStage, RwdtStageAction};
use log::{error, info, warn};
use sha2::{Digest, Sha256};

use crate::{
    http,
    https::{self, Anchor, HttpsError, Sink},
    https_time,
    ota_logic::{self, BootReport, SlotState, UpdateFailure, VERIFY_SECS, WriteError, Writer},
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
/// Head of an image that `read_boot` reads from a rolled-back slot. The application descriptor
/// ends well before this length.
const IMAGE_HEAD_BYTES: usize = 256;
/// Seconds that the RWDT allows a self-test beyond `VERIFY_SECS`. The verdict, not the watchdog,
/// ends a self-test that runs to its deadline. The control task reads the verdict between two
/// Wi-Fi steps, and one chain of steps (association, DHCP, clock, each bounded by 30 s, plus a
/// disconnection) can last about 100 s. The margin stays above it, so that the watchdog only
/// catches a hang and never a healthy image that waits for a slow access point.
const WATCHDOG_MARGIN_SECS: u64 = 120;
/// Version of the running firmware, read from `Cargo.toml` when the firmware is compiled. A version
/// that `release::parse_const` refuses fails the build.
const CURRENT: Version = match release::parse_const(env!("CARGO_PKG_VERSION")) {
    Some(version) => version,
    None => panic!("Cargo.toml holds a version that the updater cannot read"),
};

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
    /// The release of this version was rolled back, so it is not offered. The bootloader keeps
    /// the rolled-back slot selected in `otadata` until the next update, so this holds at every
    /// boot until a newer release is installed or the board is flashed by cable.
    Rejected(Version),
}

/// What the bootloader started, as `read_boot` found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootInfo {
    /// Version of the running firmware.
    pub version: Version,
    /// Number of the running OTA slot: 0 for `ota_0`, 1 for `ota_1`.
    pub slot: u8,
    /// True when the bootloader rolled back a failed update.
    pub rolled_back: bool,
    /// Version of the release that the bootloader rolled back, when it could be read.
    pub rejected: Option<Version>,
}

static STATUS: Mutex<CriticalSectionRawMutex, Cell<UpdateStatus>> =
    Mutex::new(Cell::new(UpdateStatus::Idle));
static BOOT: Mutex<CriticalSectionRawMutex, Cell<BootInfo>> = Mutex::new(Cell::new(BootInfo {
    version: CURRENT,
    slot: 0,
    rolled_back: false,
    rejected: None,
}));
/// Report of the last `read_boot`. `confirm` acts only when it is `PendingVerify`, and `install`
/// refuses while it is.
static REPORT: Mutex<CriticalSectionRawMutex, Cell<BootReport>> =
    Mutex::new(Cell::new(BootReport::Normal));
/// The RWDT, kept from `keep_watchdog`. `read_boot` arms it and `confirm` disarms it. Nothing else
/// feeds it, so an armed RWDT resets the board unless the self-test ends first.
static WATCHDOG: Mutex<CriticalSectionRawMutex, RefCell<Option<Rwdt>>> =
    Mutex::new(RefCell::new(None));

/// State of the update.
pub fn status() -> UpdateStatus {
    STATUS.lock(|cell| cell.get())
}

/// Report of the last `read_boot`, as `confirm` leaves it.
fn report() -> BootReport {
    REPORT.lock(|cell| cell.get())
}

/// True while the running image waits for its self-test. The flag clears once a verdict is written.
pub fn awaiting_verdict() -> bool {
    report() == BootReport::PendingVerify
}

/// What the bootloader started, as `read_boot` found it.
pub fn boot_info() -> BootInfo {
    BOOT.lock(|cell| cell.get())
}

/// True when `version` is the release that the bootloader rolled back. The rejection lasts until
/// the next update, as `UpdateStatus::Rejected` explains.
pub fn is_rejected(version: Version) -> bool {
    boot_info().rejected == Some(version)
}

/// Keeps the RWDT of the chip, so that `read_boot` can arm it and `confirm` can disarm it. It stays
/// disarmed until a self-test waits. Call it before `read_boot`.
pub fn keep_watchdog(rwdt: Rwdt) {
    WATCHDOG.lock(|cell| *cell.borrow_mut() = Some(rwdt));
}

/// Runs `action` on the RWDT, when `keep_watchdog` gave it. Returns whether it did.
fn with_watchdog(action: impl FnOnce(&mut Rwdt)) -> bool {
    WATCHDOG.lock(|cell| match cell.borrow_mut().as_mut() {
        Some(rwdt) => {
            action(rwdt);
            true
        }
        None => false,
    })
}

/// Arms the RWDT for a self-test. When no verdict comes in time, the board resets, and the
/// bootloader then selects the previous image, since the image has not been confirmed.
fn arm_watchdog() {
    let armed = with_watchdog(|rwdt| {
        let timeout = esp_hal::time::Duration::from_secs(VERIFY_SECS + WATCHDOG_MARGIN_SECS);
        rwdt.set_timeout(RwdtStage::Stage0, timeout);
        rwdt.set_stage_action(RwdtStage::Stage0, RwdtStageAction::ResetSystem);
        rwdt.enable();
        // The counter may hold time from before; ESP-IDF also feeds the RWDT once it is armed.
        rwdt.feed();
    });
    if armed {
        info!("OTA: watchdog armed for the self-test");
    } else {
        warn!("OTA: no watchdog for the self-test");
    }
}

/// Disarms the RWDT once the verdict is valid.
fn disarm_watchdog() {
    with_watchdog(Rwdt::disable);
}

/// Reads what the bootloader left at boot, and records the running version and slot for
/// `boot_info`. A rolled-back boot also gives the version of the release it rolled back, and a
/// self-test that waits arms the RWDT. Call it once, before the self-test starts.
pub fn read_boot(store: &mut Store) -> BootReport {
    let booted = store.booted_slot().unwrap_or_else(|err| {
        warn!("OTA: running partition unknown: {err:?}");
        None
    });
    let (report, selected) = read_report(store, booted);
    let rejected = match (report, selected) {
        (BootReport::RolledBack, Some(slot)) => rolled_back_version(store, slot),
        _ => None,
    };
    if report == BootReport::PendingVerify {
        arm_watchdog();
    }
    let slot = match booted {
        Some(AppPartitionSubType::Ota0) => 0,
        Some(AppPartitionSubType::Ota1) => 1,
        _ => {
            warn!("OTA: the running image is not in ota_0 or ota_1");
            0
        }
    };
    match report {
        BootReport::PendingVerify => info!("OTA: {CURRENT} waits for its self-test"),
        BootReport::RolledBack => warn!("OTA: the bootloader rolled back a failed update"),
        BootReport::Normal => info!("OTA: {CURRENT} booted"),
    }
    let info = BootInfo {
        version: CURRENT,
        slot,
        rolled_back: report == BootReport::RolledBack,
        rejected,
    };
    BOOT.lock(|cell| cell.set(info));
    REPORT.lock(|cell| cell.set(report));
    report
}

/// Reads the report of the bootloader, and the slot that `otadata` selects. Without an OTA layout
/// the boot is read as normal, and no slot is selected.
fn read_report(
    store: &mut Store,
    booted: Option<AppPartitionSubType>,
) -> (BootReport, Option<AppPartitionSubType>) {
    match store.updater() {
        Ok(mut updater) => {
            let selected = updater.selected_partition().ok();
            let state = updater
                .current_ota_state()
                .map_or(SlotState::Blank, slot_state);
            let report = ota_logic::boot_report(selected.is_some() && selected == booted, state);
            (report, selected)
        }
        Err(err) => {
            warn!("OTA: no OTA layout ({err:?}), the boot is read as normal");
            (BootReport::Normal, None)
        }
    }
}

/// Version of the release that the rolled-back `slot` holds. `None` when the flash refuses the
/// read, or when the image has no readable version.
fn rolled_back_version(store: &mut Store, slot: AppPartitionSubType) -> Option<Version> {
    let mut head = [0u8; IMAGE_HEAD_BYTES];
    if let Err(err) = store.read_app_head(slot, &mut head) {
        warn!("OTA: rolled-back image unreadable: {err:?}");
        return None;
    }
    match ota_logic::app_version(&head) {
        Some((major, minor, patch)) => Some(Version {
            major,
            minor,
            patch,
        }),
        None => {
            warn!("OTA: rolled-back image has no readable version");
            None
        }
    }
}

/// Writes the verdict of the self-test into the running slot. It acts only after `read_boot`
/// reported `PendingVerify`. Returns `true` when the verdict is written or when there is nothing to
/// write, and `false` when the write fails, so that the caller can retry it. An invalid verdict
/// restarts the device whatever the write did, and the bootloader then selects the previous image.
/// A valid verdict that is written disarms the RWDT.
pub fn confirm(store: &mut Store, valid: bool) -> bool {
    if report() != BootReport::PendingVerify {
        warn!("OTA: no self-test waits for a verdict");
        return true;
    }
    let state = if valid {
        OtaImageState::Valid
    } else {
        OtaImageState::Invalid
    };
    let written = match store
        .updater()
        .and_then(|mut updater| updater.set_current_ota_state(state))
    {
        Ok(()) => {
            REPORT.lock(|cell| cell.set(BootReport::Normal));
            if valid {
                disarm_watchdog();
            }
            info!(
                "OTA: self-test verdict written (valid: {valid}) after {} s",
                Instant::now().as_secs()
            );
            true
        }
        Err(err) => {
            error!("OTA: verdict not written: {err:?}");
            false
        }
    };
    if !valid {
        // The bootloader sees the slot still pending or invalid after the reset, and rolls back.
        warn!("OTA: self-test failed, restarting for the rollback");
        esp_hal::system::software_reset();
    }
    written
}

/// Reads the latest release from the GitHub API, and publishes whether it is newer than the
/// running firmware. The network time must be known, since the certificate dates depend on it.
pub async fn check(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
) -> Result<Release, UpdateFailure> {
    set_status(UpdateStatus::Checking);
    match fetch_latest(stack, rng).await {
        Ok(release) => {
            if is_rejected(release.version) {
                info!(
                    "OTA: release {} was rolled back, not offered",
                    release.version
                );
                set_status(UpdateStatus::Rejected(release.version));
            } else if release.version > CURRENT {
                info!("OTA: release {} is available", release.version);
                set_status(UpdateStatus::Available(release.version));
            } else {
                info!("OTA: up to date at {CURRENT}");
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
    check_install(release)?;
    set_status(UpdateStatus::Downloading(0));
    let (host, path) = asset_target(stack, rng, release.version).await?;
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
    download_image(stack, rng, region, release, &host, &path).await?;
    select_slot(&mut updater, previous)
}

/// Refuses an install that cannot run now: the running image waits for its self-test, the network
/// time is not known, or the release is not newer than the running firmware.
fn check_install(release: &Release) -> Result<(), UpdateFailure> {
    if !ota_logic::install_allowed(report()) {
        warn!("OTA: the running image waits for its self-test, no install before its verdict");
        return Err(UpdateFailure::NotReady);
    }
    require_clock()?;
    if release.version <= CURRENT {
        warn!(
            "OTA: release {} is not newer than {CURRENT}",
            release.version
        );
        return Err(UpdateFailure::Release);
    }
    Ok(())
}

/// Host and path of the firmware asset of `version`, as github.com names them. The path has no
/// `#` fragment, which never goes to the server.
async fn asset_target(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
    version: Version,
) -> Result<(String, Vec<u8>), UpdateFailure> {
    let location = redirect(stack, rng, version).await?;
    let (host, path) = http::asset_location(&location).ok_or_else(|| {
        warn!("OTA: the redirect does not name a GitHub asset host");
        UpdateFailure::Http
    })?;
    // `asset_location` admits only letters, digits, `-` and `.` in the host, so it is UTF-8.
    let host = core::str::from_utf8(host).map_err(|_| UpdateFailure::Http)?;
    Ok((String::from(host), without_fragment(path).to_vec()))
}

/// Downloads the image of `release` from `host` and `path` into `region`, the inactive slot. The
/// size and the digest are checked at the end, as `Download::finish` checks them.
async fn download_image(
    stack: Stack<'static>,
    rng: &mut impl CryptoRngCore,
    region: AutoFlashRegion<'_, '_>,
    release: &Release,
    host: &str,
    path: &[u8],
) -> Result<(), UpdateFailure> {
    let started = Instant::now();
    let mut download = Download::new(region, release.size);
    match https::get(stack, rng, host, path, ANY, &ASSET_ANCHORS, &mut download).await {
        Ok(()) => {}
        Err(HttpsError::Sink) => return Err(download.failure.unwrap_or(UpdateFailure::Http)),
        Err(err) => return Err(failure(err)),
    }
    download.finish(&release.digest)?;
    info!(
        "OTA: downloaded {} bytes in {} ms",
        release.size,
        started.elapsed().as_millis()
    );
    Ok(())
}

/// Selects the inactive slot for the next boot, then marks it `New`, so that the bootloader sends
/// the image to its self-test. When the mark fails, `previous` is selected again.
fn select_slot(
    updater: &mut OtaUpdater<'_, '_>,
    previous: Option<AppPartitionSubType>,
) -> Result<(), UpdateFailure> {
    updater.activate_next_partition().map_err(|err| {
        error!("OTA: slot selection failed: {err:?}");
        UpdateFailure::Flash
    })?;
    // Between the two writes, `otadata` designates the new slot, whose state is not `New` yet. A
    // reset in that window boots the new image without the self-test that the `New` mark starts,
    // so the mark follows at once.
    if let Err(err) = updater.set_current_ota_state(OtaImageState::New) {
        error!("OTA: image state not written: {err:?}");
        revert_selection(updater, previous);
        return Err(UpdateFailure::Flash);
    }
    Ok(())
}

/// Selects `previous` again, after a failed `New` mark. A failure here is only logged: the
/// caller already reports the failure of the update.
fn revert_selection(updater: &mut OtaUpdater<'_, '_>, previous: Option<AppPartitionSubType>) {
    let Some(previous) = previous else {
        return;
    };
    let reverted = updater
        .ota_data()
        .and_then(|mut ota| ota.set_current_app_partition(previous));
    if let Err(err) = reverted {
        error!("OTA: selection not reverted: {err:?}");
    }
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
