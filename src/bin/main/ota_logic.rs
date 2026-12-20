//! Decisions of the OTA updater: what the firmware reports at boot, the verdict of its self-test,
//! the check of an ESP image header, and the byte counter of a download.
//!
//! This file uses `core` only, so `rustc --test` runs its tests on the Mac. `ota.rs` uses it.

/// First byte of every ESP image.
const MAGIC: u8 = 0xE9;

/// Number of leading bytes of an image that `check_header` needs.
const HEADER_LEN: usize = 14;

/// Chip id that an ESP32-S3 image holds in bytes 12 and 13, little-endian.
const CHIP_ESP32S3: u16 = 9;

/// Seconds that the new firmware has to pass its self-test before it is declared invalid.
pub const VERIFY_SECS: u64 = 90;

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
    fn percent_does_not_overflow() {
        let mut writer = Writer::new(u32::MAX);
        writer.accept(2_000_000_000).unwrap();
        assert_eq!(writer.percent(), 46);
    }
}
