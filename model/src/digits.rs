//! Digits of the text that the updater reads: decimal fields, versions and hexadecimal digits.
//!
//! This file uses `core` only. It is a module of the `board-model` crate: `release.rs` and
//! `ota_logic.rs` call it, and the firmware's `http.rs` takes it from the crate root. `cargo test`
//! in `model/` runs its tests on the Mac, and the `http.rs` host tests load the file with `#[path]`.

/// Reads a field of decimal digits. An empty field, another byte or an overflow gives `None`.
pub fn number(field: &[u8]) -> Option<u32> {
    if field.is_empty() {
        return None;
    }
    field.iter().try_fold(0u32, |value, &byte| {
        let digit = byte.checked_sub(b'0').filter(|&digit| digit <= 9)?;
        value.checked_mul(10)?.checked_add(u32::from(digit))
    })
}

/// Reads `x.y.z`, three fields of decimal digits that each fit in a `u16`. Any other text, such as
/// a fourth field or a `v` prefix, gives `None`.
pub fn version_triplet(text: &[u8]) -> Option<(u16, u16, u16)> {
    let mut fields = text.split(|&byte| byte == b'.');
    let major = version_field(fields.next()?)?;
    let minor = version_field(fields.next()?)?;
    let patch = version_field(fields.next()?)?;
    if fields.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// One field of a version: decimal digits that fit in a `u16`, without a leading zero before more
/// digits (`0` is valid, `01` and `00` are not).
fn version_field(field: &[u8]) -> Option<u16> {
    if field.len() > 1 && field[0] == b'0' {
        return None;
    }
    u16::try_from(number(field)?).ok()
}

/// Value of a hexadecimal digit, in upper or lower case.
pub fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
