//! Pure logic of the persistence: the header of the saved microphone clip, its checksum, the
//! encoding of the volume, and the delay before a changed volume is saved.
//!
//! This file uses `core` only, so `cargo test` in `model/` runs its tests on the Mac.

/// Bytes of the header that starts a saved clip.
pub const HEADER_BYTES: usize = 20;

/// Bytes of an encoded volume record.
pub const VOLUME_BYTES: usize = 2;

/// Identifier that starts every clip file.
const MAGIC: [u8; 4] = *b"BREC";

/// Version of the clip format.
const CLIP_VERSION: u8 = 1;

/// Version of the volume record.
const VOLUME_VERSION: u8 = 1;

/// Milliseconds without a change before a new volume is saved.
const SAVE_DELAY_MS: u64 = 2000;

/// Offset basis of FNV-1a, 32 bits.
const FNV_OFFSET: u32 = 0x811c_9dc5;

/// Prime of FNV-1a, 32 bits.
const FNV_PRIME: u32 = 0x0100_0193;

/// FNV-1a checksum of `data`, 32 bits.
pub fn checksum(data: &[u8]) -> u32 {
    data.iter().fold(FNV_OFFSET, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(FNV_PRIME)
    })
}

/// Reads the little-endian word at `at` in a header.
fn word(header: &[u8; HEADER_BYTES], at: usize) -> u32 {
    u32::from_le_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]])
}

/// Header of a clip: identifier, version, zeros, sample rate, data length and checksum of the
/// data, the numbers in little-endian.
pub fn encode_header(rate: u32, data: &[u8]) -> [u8; HEADER_BYTES] {
    let mut header = [0; HEADER_BYTES];
    header[..4].copy_from_slice(&MAGIC);
    header[4] = CLIP_VERSION;
    header[8..12].copy_from_slice(&rate.to_le_bytes());
    header[12..16].copy_from_slice(&(data.len() as u32).to_le_bytes());
    header[16..20].copy_from_slice(&checksum(data).to_le_bytes());
    header
}

/// Result of the check of a saved clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipCheck {
    Ok,
    Unreadable,
}

/// Checks a whole clip file: header, sample rate, length, frame alignment, size limit and
/// checksum. Gives `Ok` only when every one of them is right.
pub fn check_clip(file: &[u8], rate: u32, max_bytes: usize) -> ClipCheck {
    let Some(header) = file.first_chunk::<HEADER_BYTES>() else {
        return ClipCheck::Unreadable;
    };
    let data = &file[HEADER_BYTES..];
    let announced = word(header, 12) as usize;
    let valid = identifies_clip(header, rate)
        && announced == data.len()
        && fits_frames(announced, max_bytes)
        && word(header, 16) == checksum(data);
    if valid {
        ClipCheck::Ok
    } else {
        ClipCheck::Unreadable
    }
}

/// Checks the identifier, the version and the sample rate of a clip header.
fn identifies_clip(header: &[u8; HEADER_BYTES], rate: u32) -> bool {
    header[..4] == MAGIC && header[4] == CLIP_VERSION && word(header, 8) == rate
}

/// Checks that a data length is not empty, is a whole number of 4-byte frames, and does not
/// exceed `max_bytes`.
fn fits_frames(len: usize, max_bytes: usize) -> bool {
    len != 0 && len % 4 == 0 && len <= max_bytes
}

/// Encodes a volume level as a record: version, then level.
pub fn encode_volume(level: u8) -> [u8; VOLUME_BYTES] {
    [VOLUME_VERSION, level]
}

/// Decodes a volume record. Gives `None` for another length, another version, or a level above
/// `max`.
pub fn decode_volume(record: &[u8], max: u8) -> Option<u8> {
    match *record {
        [VOLUME_VERSION, level] if level <= max => Some(level),
        _ => None,
    }
}

/// Tells whether a finished take is copied for saving. It must have played to its end, must not come
/// from the coexistence test (which presses the button itself and would replace the saved take), and
/// the storage must be available to take it.
#[cfg(not(feature = "nlms"))]
pub fn keeps_take(played_to_end: bool, from_test: bool, storage_available: bool) -> bool {
    played_to_end && !from_test && storage_available
}

/// Decides when a changed volume is saved. The caller reports the level on every tick, and the
/// saver gives the level to save once it has stayed unchanged for `SAVE_DELAY_MS`.
#[derive(Default)]
pub struct VolumeSaver {
    /// Level in flash, or in the boot record when it was restored.
    saved: Option<u8>,
    /// Level that differs from `saved`, and the time of its last change.
    pending: Option<(u8, u64)>,
}

impl VolumeSaver {
    pub const fn new() -> Self {
        Self {
            saved: None,
            pending: None,
        }
    }

    /// Marks `level` as already stored, so that restoring it at boot saves nothing.
    pub fn restored(&mut self, level: u8) {
        self.saved = Some(level);
        self.pending = None;
    }

    /// Reports the current `level` at `now_ms`. Gives `Some(level)` once, when `level` differs
    /// from the saved level and has not changed for `SAVE_DELAY_MS`. The level given back becomes
    /// the saved level even if its write fails afterwards, so each change is tried once.
    pub fn step(&mut self, level: u8, now_ms: u64) -> Option<u8> {
        if self.saved == Some(level) {
            self.pending = None;
            return None;
        }
        let since = match self.pending {
            Some((pending, since)) if pending == level => since,
            _ => now_ms,
        };
        self.pending = Some((level, since));
        if now_ms.saturating_sub(since) < SAVE_DELAY_MS {
            return None;
        }
        self.saved = Some(level);
        self.pending = None;
        Some(level)
    }

    /// Gives `level` at once when it differs from the saved one, whatever the time since its last
    /// change. Used before a reset, so a change still inside its delay is not lost. Before the boot
    /// restore, nothing is saved.
    pub fn flush(&mut self, level: u8) -> Option<u8> {
        let restored = self.saved.is_some();
        self.pending = None;
        if !restored || self.saved == Some(level) {
            return None;
        }
        self.saved = Some(level);
        Some(level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;
    const DATA: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

    /// Header followed by `data`, in a buffer of 64 bytes, with the length of the file.
    fn clip(rate: u32, data: &[u8]) -> ([u8; 64], usize) {
        let mut file = [0; 64];
        file[..HEADER_BYTES].copy_from_slice(&encode_header(rate, data));
        let end = HEADER_BYTES + data.len();
        file[HEADER_BYTES..end].copy_from_slice(data);
        (file, end)
    }

    #[test]
    fn header_round_trip() {
        let header = encode_header(RATE, &DATA);
        assert_eq!(&header[..5], b"BREC\x01");
        assert_eq!(&header[5..8], &[0, 0, 0]);
        assert_eq!(&header[8..12], &RATE.to_le_bytes());
        assert_eq!(&header[12..16], &8u32.to_le_bytes());
        let (file, len) = clip(RATE, &DATA);
        assert_eq!(check_clip(&file[..len], RATE, 64), ClipCheck::Ok);
    }

    #[test]
    fn check_rejects_short_header() {
        let (file, _) = clip(RATE, &DATA);
        assert_eq!(
            check_clip(&file[..HEADER_BYTES - 1], RATE, 64),
            ClipCheck::Unreadable
        );
        assert_eq!(check_clip(&[], RATE, 64), ClipCheck::Unreadable);
    }

    #[test]
    fn check_rejects_bad_magic() {
        let (mut file, len) = clip(RATE, &DATA);
        file[0] = b'X';
        assert_eq!(check_clip(&file[..len], RATE, 64), ClipCheck::Unreadable);
    }

    #[test]
    fn check_rejects_bad_version() {
        let (mut file, len) = clip(RATE, &DATA);
        file[4] = 2;
        assert_eq!(check_clip(&file[..len], RATE, 64), ClipCheck::Unreadable);
    }

    #[test]
    fn check_rejects_other_rate() {
        let (file, len) = clip(16_000, &DATA);
        assert_eq!(check_clip(&file[..len], 8_000, 64), ClipCheck::Unreadable);
    }

    #[test]
    fn check_rejects_length_mismatch() {
        let (file, len) = clip(RATE, &DATA);
        assert_eq!(
            check_clip(&file[..len - 1], RATE, 64),
            ClipCheck::Unreadable
        );
        assert_eq!(
            check_clip(&file[..len + 1], RATE, 64),
            ClipCheck::Unreadable
        );
    }

    #[test]
    fn check_rejects_empty() {
        let (file, len) = clip(RATE, &[]);
        assert_eq!(len, HEADER_BYTES);
        assert_eq!(check_clip(&file[..len], RATE, 64), ClipCheck::Unreadable);
    }

    #[test]
    fn check_rejects_odd_frames() {
        let (file, len) = clip(RATE, &DATA[..6]);
        assert_eq!(check_clip(&file[..len], RATE, 64), ClipCheck::Unreadable);
    }

    #[test]
    fn check_rejects_too_long() {
        let (file, len) = clip(RATE, &DATA);
        assert_eq!(check_clip(&file[..len], RATE, 4), ClipCheck::Unreadable);
        assert_eq!(check_clip(&file[..len], RATE, 8), ClipCheck::Ok);
    }

    #[test]
    fn check_rejects_bad_checksum() {
        let (mut file, len) = clip(RATE, &DATA);
        file[HEADER_BYTES] ^= 0xff;
        assert_eq!(check_clip(&file[..len], RATE, 64), ClipCheck::Unreadable);
    }

    #[test]
    fn checksum_known_value() {
        assert_eq!(checksum(b""), 0x811c_9dc5);
        assert_eq!(checksum(b"a"), 0xe40c_292c);
    }

    #[test]
    fn volume_round_trip() {
        for level in 0..=4 {
            assert_eq!(decode_volume(&encode_volume(level), 4), Some(level));
        }
    }

    #[test]
    fn decode_volume_rejects() {
        assert_eq!(decode_volume(&[1], 4), None);
        assert_eq!(decode_volume(&[2, 3], 4), None);
        assert_eq!(decode_volume(&[1, 5], 4), None);
    }

    #[test]
    fn burst_saves_once() {
        let mut saver = VolumeSaver::new();
        saver.restored(1);
        assert_eq!(saver.step(2, 0), None);
        assert_eq!(saver.step(3, 500), None);
        assert_eq!(saver.step(4, 1500), None);
        assert_eq!(saver.step(4, 3499), None);
        assert_eq!(saver.step(4, 3500), Some(4));
        assert_eq!(saver.step(4, 9000), None);
    }

    #[test]
    fn restored_level_is_not_saved() {
        let mut saver = VolumeSaver::new();
        saver.restored(3);
        assert_eq!(saver.step(3, 0), None);
        assert_eq!(saver.step(3, 10_000), None);
    }

    #[test]
    fn keeps_only_a_finished_take_outside_the_test() {
        assert!(keeps_take(true, false, true));
        assert!(!keeps_take(false, false, true));
        assert!(!keeps_take(true, true, true));
        assert!(!keeps_take(true, false, false));
        assert!(!keeps_take(false, true, false));
    }

    #[test]
    fn flush_saves_a_change_inside_its_delay() {
        let mut saver = VolumeSaver::new();
        saver.restored(1);
        assert_eq!(saver.step(3, 0), None);
        assert_eq!(saver.flush(3), Some(3));
        assert_eq!(saver.step(3, 10_000), None);
    }

    #[test]
    fn flush_skips_the_saved_level_and_the_unrestored_saver() {
        let mut saver = VolumeSaver::new();
        assert_eq!(saver.flush(2), None);
        saver.restored(2);
        assert_eq!(saver.flush(2), None);
        assert_eq!(saver.flush(4), Some(4));
    }

    #[test]
    fn change_back_saves_nothing() {
        let mut saver = VolumeSaver::new();
        saver.restored(3);
        assert_eq!(saver.step(4, 0), None);
        assert_eq!(saver.step(3, 1_999), None);
        assert_eq!(saver.step(3, 4_000), None);
    }
}
