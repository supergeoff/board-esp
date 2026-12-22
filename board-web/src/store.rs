//! What the page keeps in `localStorage`: the board's saved values as text, and the last
//! microphone take as base64. Both functions that read damaged text give defaults instead of
//! failing, so a bad entry never stops the page.

use board_model::{persist_logic, release::Version, tone, volume};

use crate::sim::Saved;

/// Longest network name, in bytes.
const MAX_SSID: usize = 32;

/// One `key=value` line per field. The password is not part of `Saved`.
pub fn encode(saved: &Saved) -> String {
    let mut text = format!("volume={}\n", saved.volume);
    if let Some(name) = &saved.network {
        text.push_str(&format!("network={name}\n"));
    }
    text.push_str(&format!("version={}\n", saved.version));
    text.push_str(&format!("slot={}\n", saved.slot));
    text.push_str(&format!("rolled_back={}\n", u8::from(saved.rolled_back)));
    if let Some(version) = saved.rejected {
        text.push_str(&format!("rejected={version}\n"));
    }
    text
}

/// Reads what `encode` wrote. An unknown key is skipped, and a value that is not valid gives the
/// default of its field.
pub fn decode(text: &str) -> Saved {
    let mut saved = Saved::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "volume" => saved.volume = parse_volume(value).unwrap_or(saved.volume),
            "network" => saved.network = parse_network(value),
            "version" => saved.version = parse_version(value).unwrap_or(saved.version),
            "slot" => saved.slot = parse_slot(value).unwrap_or(saved.slot),
            "rolled_back" => saved.rolled_back = value == "1",
            "rejected" => saved.rejected = parse_version(value),
            _ => {}
        }
    }
    saved
}

fn parse_volume(value: &str) -> Option<u8> {
    value.parse().ok().filter(|level| *level <= volume::MAX)
}

fn parse_slot(value: &str) -> Option<u8> {
    value.parse().ok().filter(|slot| *slot <= 1)
}

fn parse_version(value: &str) -> Option<Version> {
    Version::parse(value.as_bytes())
}

fn parse_network(value: &str) -> Option<String> {
    let valid =
        !value.is_empty() && value.len() <= MAX_SSID && !value.chars().any(char::is_control);
    valid.then(|| value.to_string())
}

/// The file of a take as the board writes it: header, then the 16-bit PCM, two channels.
pub fn clip_file(data: &[u8]) -> Vec<u8> {
    let mut file = persist_logic::encode_header(tone::SAMPLE_RATE, data).to_vec();
    file.extend_from_slice(data);
    file
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_clip(file: &[u8]) -> String {
    let mut text = String::with_capacity(file.len().div_ceil(3) * 4);
    for chunk in file.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (at, byte)| {
            word | u32::from(*byte) << (16 - 8 * at)
        });
        for at in 0..=chunk.len() {
            text.push(char::from(ALPHABET[(word >> (18 - 6 * at) & 63) as usize]));
        }
        text.extend(std::iter::repeat_n('=', 3 - chunk.len()));
    }
    text
}

/// Reads base64 with padding. Gives `None` for an empty text, which is no clip, and for any
/// other text.
pub fn decode_clip(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut file = Vec::with_capacity(bytes.len() / 4 * 3);
    for (at, group) in bytes.chunks(4).enumerate() {
        let last = at == bytes.len() / 4 - 1;
        let pad = group.iter().rev().take_while(|byte| **byte == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut word = 0u32;
        for byte in &group[..4 - pad] {
            let value = ALPHABET.iter().position(|letter| letter == byte)?;
            word = word << 6 | value as u32;
        }
        word <<= 6 * pad as u32;
        file.extend_from_slice(&word.to_be_bytes()[1..4 - pad]);
    }
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(major: u16, minor: u16, patch: u16) -> Version {
        Version {
            major,
            minor,
            patch,
        }
    }

    #[test]
    fn saved_round_trip() {
        let saved = Saved {
            volume: 3,
            network: Some("Voisin".to_string()),
            version: v(0, 7, 0),
            slot: 1,
            rolled_back: true,
            rejected: Some(v(0, 8, 1)),
        };
        assert_eq!(decode(&encode(&saved)), saved);
        assert_eq!(decode(&encode(&Saved::default())), Saved::default());
    }

    #[test]
    fn damaged_storage_gives_defaults() {
        let default = Saved::default();
        for text in [
            "",
            "garbage",
            "unknown=1\n=\n==",
            "volume=9",
            "volume=-1",
            "volume=",
            "version=0.6",
            "version=a.b.c",
            "slot=2",
            "network=",
            "network=a\u{7}b",
            "rejected=x",
            "\u{0}\u{1}\n\n",
        ] {
            assert_eq!(decode(text), default, "{text:?}");
        }
    }

    #[test]
    fn a_valid_line_survives_a_damaged_one() {
        let saved = decode("volume=9\nslot=1\nversion=oops");
        assert_eq!(saved.volume, Saved::default().volume);
        assert_eq!(saved.slot, 1);
    }

    #[test]
    fn the_encoded_text_has_no_password_field() {
        assert!(!encode(&Saved::default()).contains("password"));
    }

    #[test]
    fn base64_round_trip() {
        for len in 1..9 {
            let data: Vec<u8> = (0..len).map(|n| (n * 37 + 11) as u8).collect();
            assert_eq!(decode_clip(&encode_clip(&data)), Some(data));
        }
        assert_eq!(encode_clip(b"Man"), "TWFu");
        assert_eq!(encode_clip(b"Ma"), "TWE=");
        assert_eq!(encode_clip(b"M"), "TQ==");
    }

    #[test]
    fn damaged_base64_is_refused() {
        for text in ["", "abc", "ab=d", "a===", "====", "TWF!", "TQ==TWFu"] {
            assert_eq!(decode_clip(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_clip_file_passes_the_board_check() {
        let data = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let file = clip_file(&data);
        let max = board_model::mic::max_bytes(tone::SAMPLE_RATE);
        assert_eq!(
            persist_logic::check_clip(&file, tone::SAMPLE_RATE, max),
            persist_logic::ClipCheck::Ok
        );
    }
}
