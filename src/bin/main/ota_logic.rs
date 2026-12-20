//! Decisions of the OTA updater: what the firmware reports at boot, the verdict of its self-test,
//! the check of an ESP image header, the version of an image, and the byte counter of a download.
//!
//! This file uses `core` only, so `rustc --test` runs its tests on the Mac. `ota.rs` uses it.

// The firmware takes the version reader from the crate root. The host tests compile this file on
// its own, so they load the same file here.
#[cfg(not(test))]
use crate::digits::version_triplet;
#[cfg(test)]
#[allow(
    dead_code,
    reason = "digits.rs holds readers that this file does not use"
)]
#[path = "digits.rs"]
mod digits;
#[cfg(test)]
use digits::version_triplet;

/// First byte of every ESP image.
const MAGIC: u8 = 0xE9;

/// Number of leading bytes of an image that `check_header` needs.
const HEADER_LEN: usize = 14;

/// Chip id that an ESP32-S3 image holds in bytes 12 and 13, little-endian.
const CHIP_ESP32S3: u16 = 9;

/// Seconds that the new firmware has to pass its self-test before it is declared invalid.
pub const VERIFY_SECS: u64 = 90;

/// Seconds to wait before a failed update check is tried again.
pub const CHECK_RETRY_SECS: u64 = 600;

/// State of an OTA slot. `ota.rs` maps `esp_bootloader_esp_idf::ota::OtaImageState` to these
/// variants, and maps the absence of OTA data to `Blank`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    Blank,
    New,
    PendingVerify,
    Valid,
    Invalid,
    Aborted,
    Undefined,
}

/// What the firmware reports at boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootReport {
    /// Nothing to report.
    Normal,
    /// The running firmware waits for its self-test.
    PendingVerify,
    /// The bootloader rolled back a failed update.
    RolledBack,
}

/// Reports what the boot means. `selected_is_booted` tells whether the slot that the bootloader
/// selected is the slot that runs. A slot that runs and waits for its self-test gives
/// `PendingVerify`. A slot that is not running and is `Invalid` or `Aborted` gives `RolledBack`.
/// Every other case gives `Normal`, `Blank` included.
pub fn boot_report(selected_is_booted: bool, state: SlotState) -> BootReport {
    match (selected_is_booted, state) {
        (true, SlotState::PendingVerify) => BootReport::PendingVerify,
        (false, SlotState::Invalid | SlotState::Aborted) => BootReport::RolledBack,
        _ => BootReport::Normal,
    }
}

/// True when an update may write a new image. The bootloader refuses `esp_ota_begin` while the
/// running image waits for its self-test, so `PendingVerify` refuses the update.
pub fn install_allowed(report: BootReport) -> bool {
    report != BootReport::PendingVerify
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

/// Short French text that the update screen shows for a failure.
pub fn failure_text(failure: UpdateFailure) -> &'static str {
    match failure {
        UpdateFailure::NotReady => "Échec : pas encore prêt",
        UpdateFailure::Network => "Échec : réseau",
        UpdateFailure::Tls => "Échec : TLS",
        UpdateFailure::Http => "Échec : HTTP",
        UpdateFailure::Release => "Échec : release",
        UpdateFailure::Image => "Échec : image",
        UpdateFailure::Digest => "Échec : empreinte",
        UpdateFailure::Flash => "Échec : flash",
    }
}

/// Stage of the update, as the update screen shows it. It mirrors `ota::UpdateStatus` without the
/// version that `Available` carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading(u8),
    Verifying,
    Restarting,
    Failed(UpdateFailure),
    /// The release of this version was rolled back, so the update screen does not offer it.
    Rejected((u16, u16, u16)),
}

/// Longest line of the update screen, in bytes. Every text of this module fits.
const LINE_BYTES: usize = 48;

/// One line of the update screen. The module has no allocator, so the line is built in a fixed
/// buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Text {
    bytes: [u8; LINE_BYTES],
    len: usize,
}

impl Text {
    fn new() -> Text {
        Text {
            bytes: [0; LINE_BYTES],
            len: 0,
        }
    }

    fn push_str(&mut self, text: &str) {
        self.push_bytes(text.as_bytes());
    }

    /// Appends `bytes`. A text that does not fit is left out, so the line always holds whole texts.
    fn push_bytes(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        if end <= LINE_BYTES {
            self.bytes[self.len..end].copy_from_slice(bytes);
            self.len = end;
        }
    }

    /// Appends `number` in decimal.
    fn push_number(&mut self, mut number: u32) {
        let mut digits = [0u8; 10];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b'0' + (number % 10) as u8;
            number /= 10;
            if number == 0 {
                break;
            }
        }
        self.push_bytes(&digits[at..]);
    }

    /// Appends `version` as `major.minor.patch`.
    fn push_version(&mut self, (major, minor, patch): (u16, u16, u16)) {
        self.push_number(u32::from(major));
        self.push_str(".");
        self.push_number(u32::from(minor));
        self.push_str(".");
        self.push_number(u32::from(patch));
    }

    /// The text of the line. Only whole UTF-8 texts are pushed, so the bytes are UTF-8.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

/// Text of the « Dernière version » line. `latest` is the version of a newer release, as
/// `(major, minor, patch)`. A `Rejected` update names its cancelled version instead, whatever
/// `latest` holds. Without one, the text follows the stage of the update.
pub fn latest_line(latest: Option<(u16, u16, u16)>, state: UpdateState) -> Text {
    let mut line = Text::new();
    match (latest, state) {
        (_, UpdateState::Rejected(version)) => {
            line.push_str("Version ");
            line.push_version(version);
            line.push_str(" annulée");
        }
        (Some(version), _) => {
            line.push_str("Dernière version ");
            line.push_version(version);
        }
        (None, _) => line.push_str(match state {
            UpdateState::UpToDate => "À jour",
            UpdateState::Checking => "Recherche…",
            UpdateState::Idle => "Non recherchée",
            _ => "Dernière version inconnue",
        }),
    }
    line
}

/// Text of the progress line, and whether it reports a failure. A stage without a step to report
/// gives an empty line.
pub fn progress_line(state: UpdateState) -> (Text, bool) {
    let mut line = Text::new();
    let failed = match state {
        UpdateState::Downloading(percent) => {
            line.push_str("Téléchargement ");
            line.push_number(u32::from(percent));
            line.push_str(" %");
            false
        }
        UpdateState::Verifying => {
            line.push_str("Vérification");
            false
        }
        UpdateState::Restarting => {
            line.push_str("Redémarrage");
            false
        }
        UpdateState::Failed(failure) => {
            line.push_str(failure_text(failure));
            true
        }
        UpdateState::Idle
        | UpdateState::Checking
        | UpdateState::UpToDate
        | UpdateState::Available
        | UpdateState::Rejected(_) => false,
    };
    (line, failed)
}

/// « Installer » is enabled when a newer release exists, the release is not rejected, no step of
/// the update runs, and the running image is not waiting for its self-test. `newer` tells whether
/// such a release exists, and `pending` tells whether the running image waits for its self-test.
pub fn installable(newer: bool, state: UpdateState, pending: bool) -> bool {
    newer
        && !pending
        && !matches!(
            state,
            UpdateState::Checking
                | UpdateState::Downloading(_)
                | UpdateState::Verifying
                | UpdateState::Restarting
                | UpdateState::Rejected(_)
        )
}

/// Outcome of the self-test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Some check is missing and the time is not over yet.
    Wait,
    /// Every check passed, so the firmware keeps its slot.
    Valid,
    /// The time is over and some check is missing, so the firmware is rolled back.
    Invalid,
}

/// Verdict of the self-test. `screen`, `touch` and `time` tell whether each check passed, and
/// `elapsed_secs` counts the seconds since the start. When all three checks pass, the verdict is
/// `Valid` whatever the elapsed time. Otherwise it is `Invalid` once `VERIFY_SECS` have passed,
/// and `Wait` before that.
pub fn verdict(screen: bool, touch: bool, time: bool, elapsed_secs: u64) -> Verdict {
    if screen && touch && time {
        Verdict::Valid
    } else if elapsed_secs >= VERIFY_SECS {
        Verdict::Invalid
    } else {
        Verdict::Wait
    }
}

/// What the control task does after a wake-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// The verdict to write into the running slot: `Some(true)` confirms the image, `Some(false)`
    /// rejects it, and `None` keeps waiting or means that no self-test runs.
    pub confirm: Option<bool>,
    /// The first update check of the boot starts now.
    pub check: bool,
}

/// Decides what a wake-up of the control task does. `waiting` tells whether the self-test waits
/// for its verdict, and `screen`, `touch` and `time` tell whether each check passed. `elapsed_secs`
/// counts the seconds since boot. `check_at` is the second from which the update check may run:
/// `None` lets it run at once, and a later second postpones it until that second is reached.
/// `passed` tells whether the verdict was `Valid` once already: a confirmation whose write failed
/// is then retried as `Valid`, even if a check has dropped since (the network time leaves `Ready`
/// on a lost link or a time refresh).
pub fn self_test_step(
    waiting: bool,
    passed: bool,
    screen: bool,
    touch: bool,
    time: bool,
    elapsed_secs: u64,
    check_at: Option<u64>,
) -> Step {
    let outcome = if passed {
        Verdict::Valid
    } else {
        verdict(screen, touch, time, elapsed_secs)
    };
    let confirm = match (waiting, outcome) {
        (true, Verdict::Valid) => Some(true),
        (true, Verdict::Invalid) => Some(false),
        _ => None,
    };
    let check_reached = match check_at {
        None => true,
        Some(at) => elapsed_secs >= at,
    };
    Step {
        confirm,
        check: time && check_reached,
    }
}

/// Interval at which a waiting self-test is checked again, in microseconds.
pub const VERDICT_POLL_US: u64 = 1_000_000;

/// When the control task wakes up next without a command, in microseconds since boot. `now` is the
/// current time, `deadline` the phase timer and `verify_by` the self-test deadline, when they are
/// set. While the self-test waits, the task also wakes every `VERDICT_POLL_US`, so that its verdict
/// follows the checks. Once the self-test deadline has passed (a confirmation is being retried),
/// the task still wakes only every `VERDICT_POLL_US`, never in a busy loop. A `check_at` in the
/// future, in microseconds too, is a wake-up of its own, so that a postponed update check runs on
/// time. A `check_at` that has passed adds nothing.
pub fn wake_at(
    now: u64,
    deadline: Option<u64>,
    verify_by: Option<u64>,
    check_at: Option<u64>,
) -> Option<u64> {
    let next_poll = now.saturating_add(VERDICT_POLL_US);
    let poll = verify_by.map(|at| {
        if at > now {
            at.min(next_poll)
        } else {
            next_poll
        }
    });
    let check = check_at.filter(|&at| at > now);
    [deadline, poll, check].into_iter().flatten().min()
}

/// Why an image cannot be written to a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    /// The first byte is not `0xE9`, or `first` is too short to read the header.
    Magic,
    /// The chip id is not the one of the ESP32-S3.
    Chip,
    /// The image is larger than the slot.
    TooBig,
    /// The image has no bytes.
    Empty,
}

/// Checks an image of `size` bytes before it is written to a slot of `slot` bytes. `first` holds
/// the first bytes of the image. Fewer than `HEADER_LEN` of them cannot be checked, and give `Magic`.
pub fn check_header(first: &[u8], size: u32, slot: u32) -> Result<(), ImageError> {
    if size == 0 {
        return Err(ImageError::Empty);
    }
    if size > slot {
        return Err(ImageError::TooBig);
    }
    if first.len() < HEADER_LEN || first[0] != MAGIC {
        return Err(ImageError::Magic);
    }
    if u16::from_le_bytes([first[12], first[13]]) != CHIP_ESP32S3 {
        return Err(ImageError::Chip);
    }
    Ok(())
}

/// Offset of the `esp_app_desc_t` in an ESP image: the 24-byte image header, then the 8-byte header
/// of the first segment.
const APP_DESC: usize = 0x20;

/// Magic word that starts the `esp_app_desc_t`. It is stored little-endian.
const APP_DESC_MAGIC: u32 = 0xABCD_5432;

/// Offset of the version inside the `esp_app_desc_t`: after the magic word, the secure version and
/// two reserved words.
const APP_DESC_VERSION: usize = APP_DESC + 16;

/// Size of the version field of the `esp_app_desc_t`, a C string of up to 32 bytes.
const APP_DESC_VERSION_LEN: usize = 32;

/// Reads the version of an ESP image from its application descriptor, as `(major, minor, patch)`.
/// Returns `None` when the image is too short, when the magic word differs, or when the version is
/// not `x.y.z`. The version is a C string, so its text ends at the first NUL byte.
pub fn app_version(image: &[u8]) -> Option<(u16, u16, u16)> {
    let magic = image.get(APP_DESC..APP_DESC + 4)?;
    if u32::from_le_bytes(magic.try_into().ok()?) != APP_DESC_MAGIC {
        return None;
    }
    let field = image.get(APP_DESC_VERSION..APP_DESC_VERSION + APP_DESC_VERSION_LEN)?;
    let end = field
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(field.len());
    version_triplet(&field[..end])
}

/// Why a download does not match the image that the release announces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// More bytes arrived than the image holds, or a chunk would pass its end.
    TooLong,
    /// The download ended before all the bytes arrived.
    TooShort,
    /// The SHA-256 of the bytes differs from the announced digest.
    Digest,
}

/// Byte counter of a download of `size` bytes. It keeps no data and computes no hash: the caller
/// hashes the bytes and passes the digest to `finish`.
#[derive(Debug, PartialEq, Eq)]
pub struct Writer {
    size: u32,
    written: u32,
}

impl Writer {
    /// Counter for an image of `size` bytes, with no byte accepted yet.
    pub fn new(size: u32) -> Writer {
        Writer { size, written: 0 }
    }

    /// Accepts a chunk of `len` bytes and returns the offset where the chunk starts in the image.
    /// A chunk that would pass `size` is refused with `TooLong`, and the count does not change.
    pub fn accept(&mut self, len: usize) -> Result<u32, WriteError> {
        let len = u32::try_from(len).map_err(|_| WriteError::TooLong)?;
        // `written` never exceeds `size`, so the subtraction cannot underflow.
        if len > self.size - self.written {
            return Err(WriteError::TooLong);
        }
        let offset = self.written;
        self.written += len;
        Ok(offset)
    }

    /// Share of the image that has arrived, rounded down, from 0 to 100. An empty image gives 100.
    pub fn percent(&self) -> u8 {
        if self.size == 0 {
            return 100;
        }
        let share = u64::from(self.written) * 100 / u64::from(self.size);
        // `written` never exceeds `size`, so the share is at most 100 and fits in a `u8`.
        share as u8
    }

    /// Ends the download. `digest` is the SHA-256 that the release announces, and `hash` is the
    /// SHA-256 of the bytes that arrived. The size is checked before the digest.
    pub fn finish(self, digest: &[u8; 32], hash: [u8; 32]) -> Result<(), WriteError> {
        if self.written < self.size {
            return Err(WriteError::TooShort);
        }
        if hash != *digest {
            return Err(WriteError::Digest);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Header of a valid ESP32-S3 image. Bytes 1 to 11 are zero, byte 12 holds the chip id 9.
    const VALID_HEADER: [u8; 14] = [0xE9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9, 0];

    #[test]
    fn pending_verify_on_own_slot() {
        assert_eq!(
            boot_report(true, SlotState::PendingVerify),
            BootReport::PendingVerify
        );
    }

    #[test]
    fn rolled_back_is_reported() {
        assert_eq!(
            boot_report(false, SlotState::Aborted),
            BootReport::RolledBack
        );
        assert_eq!(
            boot_report(false, SlotState::Invalid),
            BootReport::RolledBack
        );
        assert_eq!(
            boot_report(false, SlotState::PendingVerify),
            BootReport::Normal
        );
    }

    #[test]
    fn blank_otadata_is_normal() {
        assert_eq!(boot_report(true, SlotState::Blank), BootReport::Normal);
        assert_eq!(boot_report(false, SlotState::Blank), BootReport::Normal);
    }

    #[test]
    fn other_states_are_normal() {
        assert_eq!(boot_report(true, SlotState::New), BootReport::Normal);
        assert_eq!(boot_report(true, SlotState::Valid), BootReport::Normal);
        assert_eq!(boot_report(false, SlotState::Valid), BootReport::Normal);
        assert_eq!(boot_report(true, SlotState::Invalid), BootReport::Normal);
        assert_eq!(boot_report(true, SlotState::Aborted), BootReport::Normal);
        assert_eq!(boot_report(true, SlotState::Undefined), BootReport::Normal);
        assert_eq!(boot_report(false, SlotState::Undefined), BootReport::Normal);
    }

    #[test]
    fn failure_texts() {
        assert_eq!(
            failure_text(UpdateFailure::NotReady),
            "Échec : pas encore prêt"
        );
        assert_eq!(failure_text(UpdateFailure::Network), "Échec : réseau");
        assert_eq!(failure_text(UpdateFailure::Tls), "Échec : TLS");
        assert_eq!(failure_text(UpdateFailure::Http), "Échec : HTTP");
        assert_eq!(failure_text(UpdateFailure::Release), "Échec : release");
        assert_eq!(failure_text(UpdateFailure::Image), "Échec : image");
        assert_eq!(failure_text(UpdateFailure::Digest), "Échec : empreinte");
        assert_eq!(failure_text(UpdateFailure::Flash), "Échec : flash");
    }

    #[test]
    fn failure_texts_are_distinct() {
        let all = [
            UpdateFailure::NotReady,
            UpdateFailure::Network,
            UpdateFailure::Tls,
            UpdateFailure::Http,
            UpdateFailure::Release,
            UpdateFailure::Image,
            UpdateFailure::Digest,
            UpdateFailure::Flash,
        ];
        for (index, failure) in all.iter().enumerate() {
            assert!(failure_text(*failure).starts_with("Échec : "));
            for other in &all[index + 1..] {
                assert_ne!(failure_text(*failure), failure_text(*other));
            }
        }
    }

    #[test]
    fn verdict_rules() {
        assert_eq!(verdict(true, true, true, 5), Verdict::Valid);
        assert_eq!(verdict(true, false, true, 5), Verdict::Wait);
        assert_eq!(verdict(true, true, false, 89), Verdict::Wait);
        assert_eq!(verdict(true, true, false, 90), Verdict::Invalid);
        assert_eq!(verdict(true, true, true, VERIFY_SECS), Verdict::Valid);
    }

    #[test]
    fn header_checks() {
        let slot = 1_000;
        assert_eq!(check_header(&VALID_HEADER, 500, slot), Ok(()));
        assert_eq!(check_header(&VALID_HEADER, slot, slot), Ok(()));

        let mut magic = VALID_HEADER;
        magic[0] = 0xE8;
        assert_eq!(check_header(&magic, 500, slot), Err(ImageError::Magic));

        let mut chip = VALID_HEADER;
        chip[12] = 5;
        assert_eq!(check_header(&chip, 500, slot), Err(ImageError::Chip));

        let mut chip_high = VALID_HEADER;
        chip_high[13] = 1;
        assert_eq!(check_header(&chip_high, 500, slot), Err(ImageError::Chip));

        assert_eq!(
            check_header(&VALID_HEADER, slot + 1, slot),
            Err(ImageError::TooBig)
        );
        assert_eq!(check_header(&VALID_HEADER, 0, slot), Err(ImageError::Empty));
        assert_eq!(
            check_header(&VALID_HEADER[..13], 500, slot),
            Err(ImageError::Magic)
        );
    }

    #[test]
    fn writer_rejects_overflow() {
        let mut writer = Writer::new(10);
        assert_eq!(writer.accept(6), Ok(0));
        assert_eq!(writer.accept(6), Err(WriteError::TooLong));
        // The refused chunk left the count unchanged, so the next one starts at 6.
        assert_eq!(writer.accept(4), Ok(6));
    }

    #[test]
    fn writer_rejects_short_and_digest() {
        let expected = [7u8; 32];
        let other = [8u8; 32];

        let mut short = Writer::new(10);
        short.accept(9).unwrap();
        assert_eq!(short.finish(&expected, expected), Err(WriteError::TooShort));

        let mut wrong = Writer::new(10);
        wrong.accept(10).unwrap();
        assert_eq!(wrong.finish(&expected, other), Err(WriteError::Digest));

        let mut whole = Writer::new(10);
        whole.accept(10).unwrap();
        assert_eq!(whole.finish(&expected, expected), Ok(()));
    }

    #[test]
    fn percent_rounds_down() {
        let mut writer = Writer::new(3);
        writer.accept(1).unwrap();
        assert_eq!(writer.percent(), 33);
        writer.accept(1).unwrap();
        assert_eq!(writer.percent(), 66);
        writer.accept(1).unwrap();
        assert_eq!(writer.percent(), 100);
        assert_eq!(Writer::new(0).percent(), 100);
    }

    #[test]
    fn install_refused_while_pending_verify() {
        assert!(!install_allowed(BootReport::PendingVerify));
        assert!(install_allowed(BootReport::Normal));
        assert!(install_allowed(BootReport::RolledBack));
    }

    #[test]
    fn installable_rule() {
        assert!(installable(true, UpdateState::Idle, false));
        assert!(installable(true, UpdateState::Available, false));
        assert!(installable(true, UpdateState::UpToDate, false));
        assert!(installable(
            true,
            UpdateState::Failed(UpdateFailure::Network),
            false
        ));
        assert!(!installable(false, UpdateState::Idle, false));
        assert!(!installable(true, UpdateState::Checking, false));
        assert!(!installable(true, UpdateState::Downloading(42), false));
        assert!(!installable(true, UpdateState::Verifying, false));
        assert!(!installable(true, UpdateState::Restarting, false));
    }

    #[test]
    fn installable_refused_while_pending() {
        // The running image waits for its self-test, so no new image may replace it yet.
        assert!(!installable(true, UpdateState::Idle, true));
        assert!(!installable(true, UpdateState::Available, true));
        assert!(installable(true, UpdateState::Idle, false));
    }

    #[test]
    fn latest_line_texts() {
        assert_eq!(
            latest_line(Some((0, 2, 1)), UpdateState::Idle).as_str(),
            "Dernière version 0.2.1"
        );
        assert_eq!(
            latest_line(Some((65_535, 0, 10)), UpdateState::Checking).as_str(),
            "Dernière version 65535.0.10"
        );
        assert_eq!(latest_line(None, UpdateState::UpToDate).as_str(), "À jour");
        assert_eq!(
            latest_line(None, UpdateState::Checking).as_str(),
            "Recherche…"
        );
        assert_eq!(
            latest_line(None, UpdateState::Idle).as_str(),
            "Non recherchée"
        );
        assert_eq!(
            latest_line(None, UpdateState::Verifying).as_str(),
            "Dernière version inconnue"
        );
        assert_eq!(
            latest_line(None, UpdateState::Failed(UpdateFailure::Network)).as_str(),
            "Dernière version inconnue"
        );
    }

    #[test]
    fn progress_line_texts() {
        let (line, failed) = progress_line(UpdateState::Downloading(42));
        assert_eq!(line.as_str(), "Téléchargement 42 %");
        assert!(!failed);
        assert_eq!(
            progress_line(UpdateState::Downloading(0)).0.as_str(),
            "Téléchargement 0 %"
        );
        assert_eq!(
            progress_line(UpdateState::Downloading(100)).0.as_str(),
            "Téléchargement 100 %"
        );
        let (line, failed) = progress_line(UpdateState::Verifying);
        assert_eq!(line.as_str(), "Vérification");
        assert!(!failed);
        let (line, failed) = progress_line(UpdateState::Restarting);
        assert_eq!(line.as_str(), "Redémarrage");
        assert!(!failed);
        let (line, failed) = progress_line(UpdateState::Failed(UpdateFailure::Digest));
        assert_eq!(line.as_str(), "Échec : empreinte");
        assert!(failed);
        for state in [
            UpdateState::Idle,
            UpdateState::Checking,
            UpdateState::UpToDate,
            UpdateState::Available,
        ] {
            assert_eq!(progress_line(state), (Text::new(), false));
        }
    }

    #[test]
    fn text_keeps_whole_texts() {
        let mut line = Text::new();
        line.push_bytes(&[b'a'; 40]);
        line.push_bytes(&[b'b'; 9]);
        assert_eq!(line.as_str().len(), 40);
        line.push_bytes(&[b'c'; 8]);
        assert_eq!(line.as_str().len(), 48);
    }

    #[test]
    fn self_test_step_rules() {
        // No self-test: no verdict, and the first update check starts with the network time.
        assert_eq!(
            self_test_step(false, false, true, true, true, 5, None),
            Step {
                confirm: None,
                check: true
            }
        );
        assert_eq!(
            self_test_step(false, false, true, true, true, 5, Some(u64::MAX)),
            Step {
                confirm: None,
                check: false
            }
        );
        assert_eq!(
            self_test_step(false, false, false, false, false, 200, None),
            Step {
                confirm: None,
                check: false
            }
        );
        // Waiting, every check passes: the image is confirmed.
        assert_eq!(
            self_test_step(true, false, true, true, true, 5, None),
            Step {
                confirm: Some(true),
                check: true
            }
        );
        // Waiting, a check is missing: the verdict waits until the time is over, then rejects.
        assert_eq!(
            self_test_step(true, false, true, false, true, 89, Some(u64::MAX)),
            Step {
                confirm: None,
                check: false
            }
        );
        assert_eq!(
            self_test_step(true, false, true, false, true, 90, Some(u64::MAX)),
            Step {
                confirm: Some(false),
                check: false
            }
        );
        // Without the network time, the update check does not start.
        assert_eq!(
            self_test_step(true, false, true, true, false, 10, None),
            Step {
                confirm: None,
                check: false
            }
        );
        // A verdict that was Valid once is retried as Valid after the deadline, even when the
        // network time has dropped since, and never turns into Invalid.
        assert_eq!(
            self_test_step(true, true, true, true, false, 200, Some(u64::MAX)),
            Step {
                confirm: Some(true),
                check: false
            }
        );
        // Without a waiting self-test, `passed` changes nothing.
        assert_eq!(
            self_test_step(false, true, true, true, true, 5, Some(u64::MAX)),
            Step {
                confirm: None,
                check: false
            }
        );
    }

    #[test]
    fn wake_at_rules() {
        assert_eq!(wake_at(0, None, None, None), None);
        assert_eq!(wake_at(10, Some(30), None, None), Some(30));
        // While the self-test waits, the task wakes each second, or at its deadline when that is first.
        assert_eq!(
            wake_at(0, None, Some(90_000_000), None),
            Some(VERDICT_POLL_US)
        );
        assert_eq!(wake_at(0, None, Some(500_000), None), Some(500_000));
        assert_eq!(
            wake_at(0, Some(200_000), Some(90_000_000), None),
            Some(200_000)
        );
        assert_eq!(
            wake_at(0, Some(3_000_000), Some(90_000_000), None),
            Some(VERDICT_POLL_US)
        );
        // Once the deadline has passed, a retried confirmation waits one poll interval.
        assert_eq!(
            wake_at(95_000_000, None, Some(90_000_000), None),
            Some(95_000_000 + VERDICT_POLL_US)
        );
        assert_eq!(
            wake_at(90_000_000, None, Some(90_000_000), None),
            Some(90_000_000 + VERDICT_POLL_US)
        );
        assert_eq!(
            wake_at(u64::MAX - 1, None, Some(u64::MAX), None),
            Some(u64::MAX)
        );
    }

    #[test]
    fn wake_at_includes_the_check_retry() {
        // A postponed check wakes the task at its retry instant, in microseconds.
        assert_eq!(wake_at(0, None, None, Some(600_000_000)), Some(600_000_000));
        assert_eq!(wake_at(0, Some(30), None, Some(600_000_000)), Some(30));
        assert_eq!(
            wake_at(0, None, Some(90_000_000), Some(600_000_000)),
            Some(VERDICT_POLL_US)
        );
        // A retry instant that has already passed adds no wake-up of its own.
        assert_eq!(wake_at(700_000_000, None, None, Some(600_000_000)), None);
        // A retry due right now is run by this pass of the loop, so it adds no wake-up.
        assert_eq!(wake_at(600_000_000, None, None, Some(600_000_000)), None);
    }

    #[test]
    fn check_retry_is_ten_minutes() {
        assert_eq!(CHECK_RETRY_SECS, 600);
    }

    #[test]
    fn check_waits_for_its_retry() {
        // The network time is known and no check ran yet: the check runs at once.
        assert!(self_test_step(false, false, false, false, true, 5, None).check);
        // A postponed check runs once its second is reached, and not before.
        assert!(
            !self_test_step(
                false,
                false,
                false,
                false,
                true,
                CHECK_RETRY_SECS - 1,
                Some(CHECK_RETRY_SECS)
            )
            .check
        );
        assert!(
            self_test_step(
                false,
                false,
                false,
                false,
                true,
                CHECK_RETRY_SECS,
                Some(CHECK_RETRY_SECS)
            )
            .check
        );
        // Without the network time, no check runs, due or not.
        assert!(!self_test_step(false, false, false, false, false, 1_000, None).check);
    }

    #[test]
    fn percent_does_not_overflow() {
        let mut writer = Writer::new(u32::MAX);
        writer.accept(2_000_000_000).unwrap();
        assert_eq!(writer.percent(), 46);
    }

    /// Image that holds the application descriptor, with `version` in its version field.
    fn image_with_version(version: &[u8]) -> [u8; APP_DESC_VERSION + APP_DESC_VERSION_LEN] {
        let mut image = [0; APP_DESC_VERSION + APP_DESC_VERSION_LEN];
        image[APP_DESC..APP_DESC + 4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
        image[APP_DESC_VERSION..APP_DESC_VERSION + version.len()].copy_from_slice(version);
        image
    }

    #[test]
    fn app_version_reads_the_descriptor() {
        assert_eq!(app_version(&image_with_version(b"0.2.1")), Some((0, 2, 1)));
        assert_eq!(
            app_version(&image_with_version(b"65535.0.10")),
            Some((65_535, 0, 10))
        );
    }

    #[test]
    fn app_version_needs_the_magic_word() {
        let mut image = image_with_version(b"0.2.1");
        image[APP_DESC] ^= 1;
        assert_eq!(app_version(&image), None);
        // The magic word is stored little-endian, so the big-endian bytes do not match.
        let mut big_endian = image_with_version(b"0.2.1");
        big_endian[APP_DESC..APP_DESC + 4].copy_from_slice(&APP_DESC_MAGIC.to_be_bytes());
        assert_eq!(app_version(&big_endian), None);
    }

    #[test]
    fn app_version_refuses_other_text() {
        for text in [
            b"v0.2.1".as_slice(),
            b"0.2".as_slice(),
            b"0.2.1-rc1".as_slice(),
            b"".as_slice(),
            b"0.2.1.4".as_slice(),
            b"65536.0.0".as_slice(),
            b"0..1".as_slice(),
            b"00.2.1".as_slice(),
            b"0.02.1".as_slice(),
        ] {
            assert_eq!(app_version(&image_with_version(text)), None, "{text:?}");
        }
    }

    #[test]
    fn app_version_ends_at_the_nul() {
        // The text after the first NUL byte is not part of the version.
        assert_eq!(
            app_version(&image_with_version(b"0.2.1\0junk")),
            Some((0, 2, 1))
        );
    }

    #[test]
    fn app_version_needs_the_whole_descriptor() {
        let image = image_with_version(b"0.2.1");
        assert_eq!(app_version(&image[..APP_DESC_VERSION - 1]), None);
        assert_eq!(app_version(&image[..APP_DESC + 3]), None);
    }

    #[test]
    fn rejected_release_is_not_offered() {
        let rejected = UpdateState::Rejected((0, 2, 1));
        // The line names the cancelled version, even when the check found the same version.
        assert_eq!(
            latest_line(Some((0, 2, 1)), rejected).as_str(),
            "Version 0.2.1 annulée"
        );
        assert_eq!(
            latest_line(None, rejected).as_str(),
            "Version 0.2.1 annulée"
        );
        assert!(!installable(true, rejected, false));
        assert_eq!(progress_line(rejected), (Text::new(), false));
    }
}
