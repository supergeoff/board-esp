//! Version and firmware asset of a GitHub release, read from the JSON that
//! `GET /repos/supergeoff/board-esp/releases/latest` returns.
//!
//! This file uses `core` only, so `rustc --test` runs its tests on the Mac. `ota.rs` uses it.

// The firmware takes the digit readers from the crate root. The host tests compile this file on
// its own, so they load the same file here.
#[cfg(not(test))]
use crate::digits::{hex_digit, number, version_triplet};
#[cfg(test)]
#[path = "digits.rs"]
mod digits;
#[cfg(test)]
use digits::{hex_digit, number, version_triplet};

/// Name of the firmware file in a release.
pub const ASSET: &[u8] = b"board-esp.bin";

/// Deepest nesting of containers that the parser skips inside a member it does not read.
const MAX_DEPTH: u8 = 16;

/// Version of the firmware, read from a tag such as `v0.2.1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl Version {
    /// Accepts `0.2.1` and `v0.2.1`. Each of the three fields must hold decimal digits that fit
    /// in a `u16`. Any suffix, an empty field or a larger number gives `None`.
    pub fn parse(text: &[u8]) -> Option<Version> {
        let text = text.strip_prefix(b"v").unwrap_or(text);
        let (major, minor, patch) = version_triplet(text)?;
        Some(Version {
            major,
            minor,
            patch,
        })
    }
}

/// Reads a version the way `Version::parse` does, but in a `const` context, so that the firmware
/// can read its own version when it is compiled. `digits` cannot run in a `const` item, so this
/// function reads the bytes itself. Both functions must give the same result, and a test checks it.
pub const fn parse_const(text: &str) -> Option<Version> {
    let bytes = text.as_bytes();
    let mut at = if !bytes.is_empty() && bytes[0] == b'v' {
        1
    } else {
        0
    };
    let mut fields = [0u16; 3];
    let mut index = 0;
    while index < fields.len() {
        if index > 0 {
            if at >= bytes.len() || bytes[at] != b'.' {
                return None;
            }
            at += 1;
        }
        let (value, end) = match const_field(bytes, at) {
            Some(field) => field,
            None => return None,
        };
        fields[index] = value;
        at = end;
        index += 1;
    }
    if at != bytes.len() {
        return None;
    }
    Some(Version {
        major: fields[0],
        minor: fields[1],
        patch: fields[2],
    })
}

/// Reads one field of `bytes` from `start`: decimal digits up to the first non-digit byte. Gives the
/// value and the position after the digits. An empty field, a leading zero before more
/// digits, or a value above `u16::MAX`, gives `None`.
const fn const_field(bytes: &[u8], start: usize) -> Option<(u16, usize)> {
    let mut end = start;
    let mut value: u32 = 0;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        value = value * 10 + (bytes[end] - b'0') as u32;
        if value > u16::MAX as u32 {
            return None;
        }
        end += 1;
    }
    let digits = end - start;
    if digits == 0 || (digits > 1 && bytes[start] == b'0') {
        return None;
    }
    Some((value as u16, end))
}

impl core::fmt::Display for Version {
    /// Writes `0.2.1`, without the `v` of the tag.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Version, size and SHA-256 digest of the firmware asset of a release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub size: u32,
    pub digest: [u8; 32],
}

/// Why a release gives no usable firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseError {
    /// The JSON is malformed or truncated.
    Json,
    /// `tag_name` is missing or is not a version.
    NoTag,
    /// No entry of `assets` is named `ASSET`, or its size is missing or is not an integer.
    NoAsset,
    /// The entry has no `sha256:` digest followed by 64 hexadecimal digits.
    NoDigest,
}

/// Reads the version from the top-level `tag_name`, and the size and digest of the `ASSET`
/// entry of the top-level `assets` array. Other fields are skipped, so their text never matches.
pub fn parse_release(json: &[u8]) -> Result<Release, ReleaseError> {
    let (tag, asset) = read_top_level(json)?;
    let version = tag.and_then(Version::parse).ok_or(ReleaseError::NoTag)?;
    let asset = asset.ok_or(ReleaseError::NoAsset)?;
    let size = asset.size.ok_or(ReleaseError::NoAsset)?;
    let digest = parse_digest(asset.digest).ok_or(ReleaseError::NoDigest)?;
    Ok(Release {
        version,
        size,
        digest,
    })
}

/// Reads the whole input as one object. Returns the `tag_name` when it is a string, and the
/// `ASSET` entry of `assets`. The other members are skipped.
fn read_top_level(json: &[u8]) -> Result<(Option<&[u8]>, Option<Asset<'_>>), ReleaseError> {
    let mut cursor = Cursor {
        bytes: json,
        pos: 0,
    };
    let mut tag = None;
    let mut asset = None;
    if cursor.enter(b'{', b'}')? {
        cursor.items(b'}', |cursor| cursor.read_top_member(&mut tag, &mut asset))?;
    }
    cursor.skip_ws();
    if cursor.pos != json.len() {
        return Err(ReleaseError::Json);
    }
    Ok((tag, asset))
}

/// Fields of an entry of `assets` that the release needs.
#[derive(Default)]
struct Asset<'a> {
    name: Option<&'a [u8]>,
    size: Option<u32>,
    digest: Option<&'a [u8]>,
}

/// Reads JSON bytes in order. It checks the structure (strings, colons, commas and brackets)
/// and skips the values it does not need.
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), ReleaseError> {
        self.skip_ws();
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(ReleaseError::Json)
        }
    }

    /// Opens an object or an array. Returns `false` when it is empty, and then consumes its
    /// closing bracket.
    fn enter(&mut self, open: u8, close: u8) -> Result<bool, ReleaseError> {
        self.expect(open)?;
        self.skip_ws();
        if self.peek() == Some(close) {
            self.pos += 1;
            return Ok(false);
        }
        Ok(true)
    }

    /// Ends a member or an element. A comma means that another one follows, and the closing
    /// bracket means that none does.
    fn next_item(&mut self, close: u8) -> Result<bool, ReleaseError> {
        self.skip_ws();
        match self.bump() {
            Some(b',') => Ok(true),
            Some(byte) if byte == close => Ok(false),
            _ => Err(ReleaseError::Json),
        }
    }

    /// Returns the raw bytes between the quotes. Escapes are skipped, not decoded, so callers
    /// compare the raw text.
    fn read_string(&mut self) -> Result<&'a [u8], ReleaseError> {
        self.expect(b'"')?;
        let start = self.pos;
        loop {
            match self.bump() {
                Some(b'"') => return Ok(&self.bytes[start..self.pos - 1]),
                Some(b'\\') => {
                    self.bump().ok_or(ReleaseError::Json)?;
                }
                Some(_) => {}
                None => return Err(ReleaseError::Json),
            }
        }
    }

    /// Returns a run of number characters. The digits are not checked here.
    fn read_number(&mut self) -> Result<&'a [u8], ReleaseError> {
        self.skip_ws();
        let start = self.pos;
        while matches!(
            self.peek(),
            Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
        ) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(ReleaseError::Json);
        }
        Ok(&self.bytes[start..self.pos])
    }

    /// Accepts `true`, `false` and `null`.
    fn read_literal(&mut self) -> Result<(), ReleaseError> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'a'..=b'z')) {
            self.pos += 1;
        }
        match &self.bytes[start..self.pos] {
            b"true" | b"false" | b"null" => Ok(()),
            _ => Err(ReleaseError::Json),
        }
    }

    /// Skips one value of any kind. `depth` counts the containers that enclose it.
    fn skip_value(&mut self, depth: u8) -> Result<(), ReleaseError> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => self.read_string().map(|_| ()),
            Some(b'{') => self.skip_container(b'{', b'}', depth),
            Some(b'[') => self.skip_container(b'[', b']', depth),
            Some(b'-' | b'0'..=b'9') => self.read_number().map(|_| ()),
            Some(b't' | b'f' | b'n') => self.read_literal(),
            _ => Err(ReleaseError::Json),
        }
    }

    fn skip_container(&mut self, open: u8, close: u8, depth: u8) -> Result<(), ReleaseError> {
        if depth >= MAX_DEPTH {
            return Err(ReleaseError::Json);
        }
        if !self.enter(open, close)? {
            return Ok(());
        }
        self.items(close, |cursor| cursor.skip_member(open, depth))
    }

    /// Skips one member of an object, its key and colon included, or one element of an array.
    fn skip_member(&mut self, open: u8, depth: u8) -> Result<(), ReleaseError> {
        if open == b'{' {
            self.read_key()?;
        }
        self.skip_value(depth + 1)
    }

    /// Runs `member` on each member of an object or each element of an array, from the first one
    /// to the closing bracket `close`. The caller opens the container with `enter` first.
    fn items(
        &mut self,
        close: u8,
        mut member: impl FnMut(&mut Self) -> Result<(), ReleaseError>,
    ) -> Result<(), ReleaseError> {
        loop {
            member(self)?;
            if !self.next_item(close)? {
                return Ok(());
            }
        }
    }

    /// Reads a string value, or skips the value and returns `None` when it is not a string.
    fn read_string_or_skip(&mut self) -> Result<Option<&'a [u8]>, ReleaseError> {
        self.skip_ws();
        if self.peek() == Some(b'"') {
            self.read_string().map(Some)
        } else {
            self.skip_value(0).map(|()| None)
        }
    }

    /// Reads an integer that fits in a `u32`. Any other value is skipped and gives `None`.
    fn read_u32_or_skip(&mut self) -> Result<Option<u32>, ReleaseError> {
        self.skip_ws();
        if matches!(self.peek(), Some(b'0'..=b'9')) {
            Ok(number(self.read_number()?))
        } else {
            self.skip_value(0).map(|()| None)
        }
    }

    /// Reads the `assets` array and returns its first entry named `ASSET`. Every entry is read
    /// to the end, so a truncated array is always an error. A value that is not an array is
    /// skipped and gives `None`.
    fn read_assets(&mut self) -> Result<Option<Asset<'a>>, ReleaseError> {
        let mut found = None;
        self.skip_ws();
        if self.peek() != Some(b'[') {
            self.skip_value(0)?;
            return Ok(None);
        }
        if self.enter(b'[', b']')? {
            self.items(b']', |cursor| {
                let entry = cursor.read_asset()?;
                if found.is_none() && entry.name == Some(ASSET) {
                    found = Some(entry);
                }
                Ok(())
            })?;
        }
        Ok(found)
    }

    /// Reads one entry of `assets`. An entry that is not an object has no fields.
    fn read_asset(&mut self) -> Result<Asset<'a>, ReleaseError> {
        let mut asset = Asset::default();
        self.skip_ws();
        if self.peek() != Some(b'{') {
            self.skip_value(0)?;
        } else if self.enter(b'{', b'}')? {
            self.items(b'}', |cursor| cursor.read_asset_member(&mut asset))?;
        }
        Ok(asset)
    }

    /// Reads one member of an entry of `assets`, its key and colon included. The fields that the
    /// release needs are kept, and the other values are skipped.
    fn read_asset_member(&mut self, asset: &mut Asset<'a>) -> Result<(), ReleaseError> {
        let key = self.read_key()?;
        match key {
            b"name" => asset.name = self.read_string_or_skip()?,
            b"size" => asset.size = self.read_u32_or_skip()?,
            b"digest" => asset.digest = self.read_string_or_skip()?,
            _ => self.skip_value(0)?,
        }
        Ok(())
    }

    /// Reads one member of the top-level object, its key and colon included. `tag_name` and
    /// `assets` are kept, and the other values are skipped.
    fn read_top_member(
        &mut self,
        tag: &mut Option<&'a [u8]>,
        asset: &mut Option<Asset<'a>>,
    ) -> Result<(), ReleaseError> {
        let key = self.read_key()?;
        match key {
            b"tag_name" => *tag = self.read_string_or_skip()?,
            b"assets" => *asset = self.read_assets()?,
            _ => self.skip_value(0)?,
        }
        Ok(())
    }

    /// Reads the key of a member and the colon after it.
    fn read_key(&mut self) -> Result<&'a [u8], ReleaseError> {
        let key = self.read_string()?;
        self.expect(b':')?;
        Ok(key)
    }
}

/// Reads `sha256:` followed by 64 hexadecimal digits, in upper or lower case.
fn parse_digest(text: Option<&[u8]>) -> Option<[u8; 32]> {
    let hex = text?.strip_prefix(b"sha256:")?;
    if hex.len() != 64 {
        return None;
    }
    let mut digest = [0u8; 32];
    for (byte, pair) in digest.iter_mut().zip(hex.chunks(2)) {
        *byte = (hex_digit(pair[0])? << 4) | hex_digit(pair[1])?;
    }
    Some(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE: &[u8] = r#"{
  "url": "https://api.github.com/repos/supergeoff/board-esp/releases/12345",
  "tag_name": "v0.2.1",
  "name": "board-esp 0.2.1",
  "draft": false,
  "prerelease": false,
  "body": "Première release OTA.",
  "assets": [
    {
      "url": "https://api.github.com/repos/supergeoff/board-esp/releases/assets/1",
      "name": "board-esp.sha256",
      "size": 98,
      "digest": "sha256:7232627c1343512de6cf217d8657538f1796dba7e0a4f4b149f699f6e6571b47",
      "uploader": { "login": "supergeoff", "type": "User" },
      "browser_download_url": "https://github.com/supergeoff/board-esp/releases/download/v0.2.1/board-esp.sha256"
    },
    {
      "url": "https://api.github.com/repos/supergeoff/board-esp/releases/assets/2",
      "name": "board-esp.bin",
      "size": 1234567,
      "digest": "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
      "uploader": { "login": "supergeoff", "type": "User" },
      "browser_download_url": "https://github.com/supergeoff/board-esp/releases/download/v0.2.1/board-esp.bin"
    }
  ]
}"#.as_bytes();

    const EXPECTED_DIGEST: [u8; 32] = [
        0x9f, 0x86, 0xd0, 0x81, 0x88, 0x4c, 0x7d, 0x65, 0x9a, 0x2f, 0xea, 0xa0, 0xc5, 0x5a, 0xd0,
        0x15, 0xa3, 0xbf, 0x4f, 0x1b, 0x2b, 0x0b, 0x82, 0x2c, 0xd1, 0x5d, 0x6c, 0x15, 0xb0, 0xf0,
        0x0a, 0x08,
    ];

    #[test]
    fn version_parse() {
        assert_eq!(
            Version::parse(b"v0.2.1"),
            Some(Version {
                major: 0,
                minor: 2,
                patch: 1
            })
        );
        assert_eq!(Version::parse(b"0.2.1"), Version::parse(b"v0.2.1"));
        assert!(Version::parse(b"0.10.0").unwrap() > Version::parse(b"0.9.9").unwrap());
        assert_eq!(Version::parse(b"0.2"), None);
        assert_eq!(Version::parse(b"v0.2.1-rc1"), None);
        assert_eq!(Version::parse(b"0..1"), None);
        assert_eq!(Version::parse(b"0.70000.0"), None);
        assert_eq!(
            Version::parse(b"0.65535.0"),
            Some(Version {
                major: 0,
                minor: 65_535,
                patch: 0
            })
        );
    }

    #[test]
    fn release_parses() {
        let release = parse_release(RELEASE).unwrap();
        assert_eq!(
            release.version,
            Version {
                major: 0,
                minor: 2,
                patch: 1
            }
        );
        assert_eq!(release.size, 1_234_567);
        assert_eq!(release.digest, EXPECTED_DIGEST);
    }

    #[test]
    fn body_text_does_not_match() {
        // The body holds a fake version and a fake asset. Only the `assets` array counts.
        let json = br#"{
  "tag_name": "v0.2.1",
  "body": "Ancien format : \"tag_name\":\"v9.9.9\", \"name\":\"board-esp.bin\",\"size\":1",
  "assets": [
    {"name": "board-esp.bin", "size": 1234567, "digest": "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}
  ]
}"#;
        let release = parse_release(json).unwrap();
        assert_eq!(release.version.patch, 1);
        assert_eq!(release.size, 1_234_567);
    }

    #[test]
    fn escaped_strings() {
        // `\\"` ends with an escaped backslash, so the quote after it closes the string.
        let json = br#"{
  "body": "Guillemets \"x\", antislash \\, \u00e9 et fin \\",
  "tag_name": "v0.2.1",
  "assets": [{"name": "board-esp.bin", "size": 7, "digest": "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]
}"#;
        let release = parse_release(json).unwrap();
        assert_eq!(release.size, 7);
        assert_eq!(release.digest, EXPECTED_DIGEST);
    }

    #[test]
    fn digest_accepts_upper_case() {
        let json = br#"{"tag_name":"v0.2.1","assets":[{"name":"board-esp.bin","size":1,"digest":"sha256:9F86D081884C7D659A2FEAA0C55AD015A3BF4F1B2B0B822CD15D6C15B0F00A08"}]}"#;
        assert_eq!(parse_release(json).unwrap().digest, EXPECTED_DIGEST);
    }

    #[test]
    fn nesting_is_bounded() {
        let sixteen = br#"{"tag_name":"v0.2.1","x":[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]],"assets":[{"name":"board-esp.bin","size":1,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]}"#;
        assert!(parse_release(sixteen).is_ok());
        let seventeen = br#"{"tag_name":"v0.2.1","x":[[[[[[[[[[[[[[[[[]]]]]]]]]]]]]]]]],"assets":[{"name":"board-esp.bin","size":1,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]}"#;
        assert_eq!(parse_release(seventeen), Err(ReleaseError::Json));
    }

    /// `{"tag_name":"v0.2.1",<before>"assets":[<first>{"name":"board-esp.bin","size":1,"digest":…}]}`.
    fn with_parts(before: &str, first: &str) -> std::vec::Vec<u8> {
        std::format!(
            r#"{{"tag_name":"v0.2.1",{before}"assets":[{first}{{"name":"board-esp.bin","size":1,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}}]}}"#
        )
        .into_bytes()
    }

    /// An array nested `levels` deep, the deepest a skipped value may be.
    fn arrays(levels: usize) -> std::string::String {
        "[".repeat(levels) + &"]".repeat(levels)
    }

    #[test]
    fn skipped_values_keep_the_whole_depth() {
        let deep = arrays(usize::from(MAX_DEPTH));
        let deeper = arrays(usize::from(MAX_DEPTH) + 1);
        // An asset entry that is not an object, and asset fields of an unexpected type or name, are
        // skipped with the whole depth budget.
        for first in [
            std::format!("{deep},"),
            std::format!(r#"{{"name":{deep}}},"#),
            std::format!(r#"{{"size":{deep}}},"#),
            std::format!(r#"{{"x":{deep}}},"#),
        ] {
            assert!(parse_release(&with_parts("", &first)).is_ok(), "{first}");
        }
        for first in [
            std::format!("{deeper},"),
            std::format!(r#"{{"name":{deeper}}},"#),
            std::format!(r#"{{"size":{deeper}}},"#),
            std::format!(r#"{{"x":{deeper}}},"#),
        ] {
            assert_eq!(
                parse_release(&with_parts("", &first)),
                Err(ReleaseError::Json),
                "{first}"
            );
        }
        // An `assets` member that is not an array is skipped the same way.
        let objects =
            |levels: usize| r#"{"a":"#.repeat(levels - 1) + "{}" + &"}".repeat(levels - 1);
        let not_array = std::format!(
            r#"{{"tag_name":"v0.2.1","assets":{}}}"#,
            objects(usize::from(MAX_DEPTH))
        );
        assert_eq!(
            parse_release(not_array.as_bytes()),
            Err(ReleaseError::NoAsset)
        );
        let too_deep = std::format!(
            r#"{{"tag_name":"v0.2.1","assets":{}}}"#,
            objects(usize::from(MAX_DEPTH) + 1)
        );
        assert_eq!(parse_release(too_deep.as_bytes()), Err(ReleaseError::Json));
    }

    #[test]
    fn release_errors() {
        let no_tag = br#"{"assets":[{"name":"board-esp.bin","size":1,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]}"#;
        assert_eq!(parse_release(no_tag), Err(ReleaseError::NoTag));
        let latest_tag = br#"{"tag_name":"latest","assets":[{"name":"board-esp.bin","size":1,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]}"#;
        assert_eq!(parse_release(latest_tag), Err(ReleaseError::NoTag));
        let no_asset = br#"{"tag_name":"v0.2.1","assets":[{"name":"board-esp.sha256","size":1,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]}"#;
        assert_eq!(parse_release(no_asset), Err(ReleaseError::NoAsset));
        let no_digest = br#"{"tag_name":"v0.2.1","assets":[{"name":"board-esp.bin","size":1}]}"#;
        assert_eq!(parse_release(no_digest), Err(ReleaseError::NoDigest));
        let null_digest =
            br#"{"tag_name":"v0.2.1","assets":[{"name":"board-esp.bin","size":1,"digest":null}]}"#;
        assert_eq!(parse_release(null_digest), Err(ReleaseError::NoDigest));
        let short_digest = br#"{"tag_name":"v0.2.1","assets":[{"name":"board-esp.bin","size":1,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a0"}]}"#;
        assert_eq!(parse_release(short_digest), Err(ReleaseError::NoDigest));
        let truncated = br#"{"tag_name":"v0.2.1","assets":[{"name":"board-esp.bin","size":1"#;
        assert_eq!(parse_release(truncated), Err(ReleaseError::Json));
        let assets_not_array = br#"{"tag_name":"v0.2.1","assets":null}"#;
        assert_eq!(parse_release(assets_not_array), Err(ReleaseError::NoAsset));
        assert_eq!(parse_release(b"[]"), Err(ReleaseError::Json));
    }

    #[test]
    fn entries_without_fields_are_skipped() {
        // A number and an empty object in `assets` have no fields, and the search goes on past them.
        let json = br#"{"tag_name":"v0.2.1","assets":[3,{},{"name":"board-esp.bin","size":7,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]}"#;
        let release = parse_release(json).unwrap();
        assert_eq!(release.size, 7);
        assert_eq!(parse_release(b"{}"), Err(ReleaseError::NoTag));
    }

    #[test]
    fn bytes_after_the_object_are_refused() {
        let json = br#"{"tag_name":"v0.2.1","assets":[{"name":"board-esp.bin","size":1,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]} x"#;
        assert_eq!(parse_release(json), Err(ReleaseError::Json));
    }

    #[test]
    fn version_displays_without_v() {
        assert_eq!(format!("{}", Version::parse(b"v0.2.1").unwrap()), "0.2.1");
    }

    #[test]
    fn version_with_a_fourth_field_is_refused() {
        assert_eq!(Version::parse(b"0.2.1.4"), None);
    }

    #[test]
    fn parse_const_agrees_with_parse() {
        let valid = [
            "0.2.1",
            "v0.2.1",
            "0.0.0",
            "10.20.30",
            "0.65535.0",
            "65535.65535.65535",
        ];
        let invalid = [
            "",
            "v",
            "0.2",
            "0.2.1.4",
            "0..1",
            "0.2.1-rc1",
            "0.70000.0",
            "a.b.c",
            "v0.2.1 ",
            ".2.1",
            "0.2.",
            "vv0.2.1",
            "0.2.1é",
        ];
        for text in valid {
            assert!(parse_const(text).is_some(), "{text}");
        }
        for text in invalid {
            assert!(parse_const(text).is_none(), "{text}");
        }
        for text in valid.iter().chain(invalid.iter()) {
            assert_eq!(parse_const(text), Version::parse(text.as_bytes()), "{text}");
        }
    }

    #[test]
    fn parse_const_runs_at_compile_time() {
        const CURRENT: Option<Version> = parse_const("v0.2.1");
        assert_eq!(CURRENT, Version::parse(b"0.2.1"));
    }

    #[test]
    fn leading_zero_is_refused() {
        // A field with a leading zero and more than one digit is not a version field.
        for text in ["v0.02.1", "v00.2.1", "0.2.01", "00.0.0", "v0.2.001"] {
            assert_eq!(Version::parse(text.as_bytes()), None, "{text}");
            assert_eq!(parse_const(text), None, "{text}");
        }
        // A single zero is a valid field, and so is a field that starts with another digit.
        let zero = Some(Version {
            major: 0,
            minor: 0,
            patch: 0,
        });
        assert_eq!(Version::parse(b"v0.0.0"), zero);
        assert_eq!(parse_const("0.0.0"), zero);
        assert_eq!(parse_const("0.10.0"), Version::parse(b"0.10.0"));
    }
}
