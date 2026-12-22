//! Pure logic of the BLE link: it reads a volume written by the phone, derives the static random
//! address from the efuse MAC, and gives the status text of the main screen.
//!
//! This file uses `core` only, so `cargo test` in `model/` runs its tests on the Mac.

/// Reason why `parse_volume` refuses a written value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    /// The value is not exactly one byte long.
    Length,
    /// The byte is above the highest level.
    Range,
}

/// Reads a volume that the phone wrote: exactly one byte, no greater than `max`.
pub fn parse_volume(data: &[u8], max: u8) -> Result<u8, Reject> {
    match data {
        [level] if *level <= max => Ok(*level),
        [_] => Err(Reject::Range),
        _ => Err(Reject::Length),
    }
}

/// Random static address of the board, derived from the efuse MAC.
///
/// The efuse MAC lists its most significant byte first, while BLE sends the address least
/// significant byte first, so the bytes are reversed. The two top bits of the last byte, which
/// is the most significant byte of the address, are then set. That marks a static random address.
pub fn static_address(mac: [u8; 6]) -> [u8; 6] {
    let mut address = mac;
    address.reverse();
    address[5] |= 0xC0;
    address
}

/// State of the BLE link, shown on the main screen. Each state's discriminant is its code, which
/// fits in an atomic byte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BleStatus {
    Starting = 0,
    Advertising = 1,
    Connected = 2,
    Failed = 3,
}

impl BleStatus {
    /// Code of the state.
    pub fn code(self) -> u8 {
        self as u8
    }

    /// State of a code given by `code`. Any unknown code gives `Failed`.
    pub fn from_code(code: u8) -> BleStatus {
        match code {
            0 => BleStatus::Starting,
            1 => BleStatus::Advertising,
            2 => BleStatus::Connected,
            _ => BleStatus::Failed,
        }
    }

    /// Text of the state on the main screen.
    pub fn text(self) -> &'static str {
        match self {
            BleStatus::Starting => "BLE : démarrage",
            BleStatus::Advertising => "BLE : annonce",
            BleStatus::Connected => "BLE : connecté",
            BleStatus::Failed => "BLE : erreur",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_bounds() {
        assert_eq!(parse_volume(&[0], 4), Ok(0));
        assert_eq!(parse_volume(&[4], 4), Ok(4));
    }

    #[test]
    fn parse_rejects_length() {
        assert_eq!(parse_volume(&[], 4), Err(Reject::Length));
        assert_eq!(parse_volume(&[1, 2], 4), Err(Reject::Length));
    }

    #[test]
    fn parse_rejects_range() {
        assert_eq!(parse_volume(&[5], 4), Err(Reject::Range));
        assert_eq!(parse_volume(&[255], 4), Err(Reject::Range));
    }

    #[test]
    fn address_is_static_random_little_endian() {
        assert_eq!(
            static_address([0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc]),
            [0xbc, 0x9a, 0x78, 0x56, 0x34, 0xd2]
        );
        assert_eq!(
            static_address([0xf4, 0x12, 0x34, 0x56, 0x78, 0x9a]),
            [0x9a, 0x78, 0x56, 0x34, 0x12, 0xf4]
        );
    }

    #[test]
    fn status_round_trip_and_text() {
        for status in [
            BleStatus::Starting,
            BleStatus::Advertising,
            BleStatus::Connected,
            BleStatus::Failed,
        ] {
            assert_eq!(BleStatus::from_code(status.code()), status);
        }
        assert_eq!(BleStatus::from_code(200), BleStatus::Failed);
        assert_eq!(BleStatus::Starting.text(), "BLE : démarrage");
        assert_eq!(BleStatus::Advertising.text(), "BLE : annonce");
        assert_eq!(BleStatus::Connected.text(), "BLE : connecté");
        assert_eq!(BleStatus::Failed.text(), "BLE : erreur");
    }
}
