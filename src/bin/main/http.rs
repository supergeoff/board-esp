//! HTTP/1.1 response heads and chunked bodies, as the updater reads them from the socket.
//!
//! This file uses `core` only, so `rustc --test` runs its tests on the Mac. `ota.rs` uses it.

// The firmware takes the digit readers from the crate root. The host tests compile this file on
// its own, so they load the same file here.
#[cfg(not(test))]
use crate::digits::{hex_digit, number};
#[cfg(test)]
#[path = "../../../model/src/digits.rs"]
mod digits;
#[cfg(test)]
use digits::{hex_digit, number};

/// Suffix of the host names that serve release assets. `asset_location` accepts only these hosts.
const GITHUB_SUFFIX: &[u8] = b".githubusercontent.com";

/// Scheme that `asset_location` requires.
const HTTPS: &[u8] = b"https://";

/// Position just after the `\r\n\r\n` that ends a response head, or `None` while the head is
/// incomplete.
pub fn head_end(buf: &[u8]) -> Option<usize> {
    let blank = buf.windows(4).position(|window| window == b"\r\n\r\n")?;
    Some(blank + 4)
}

/// Code of the status line, such as `302` for `HTTP/1.1 302 Found`.
pub fn status(head: &[u8]) -> Option<u16> {
    let line = lines(head).next()?;
    let mut fields = line.split(|&byte| byte == b' ');
    if !fields.next()?.starts_with(b"HTTP/") {
        return None;
    }
    let code = fields.next()?;
    if code.len() != 3 {
        return None;
    }
    u16::try_from(number(code)?).ok()
}

/// Value of the first header named `name`, with the name compared without case. The value has
/// no spaces or tabs around it. Only the lines between the status line and the blank line are
/// searched.
pub fn header<'a>(head: &'a [u8], name: &str) -> Option<&'a [u8]> {
    lines(head)
        .skip(1)
        .take_while(|line| !line.is_empty())
        .find_map(|line| {
            let colon = line.iter().position(|&byte| byte == b':')?;
            let key = line.get(..colon)?;
            let value = line.get(colon + 1..)?;
            key.eq_ignore_ascii_case(name.as_bytes())
                .then(|| value.trim_ascii())
        })
}

/// Value of `Content-Length`, when it is a decimal number that fits in a `u32`.
pub fn content_length(head: &[u8]) -> Option<u32> {
    number(header(head, "Content-Length")?)
}

/// True when the last coding of `Transfer-Encoding` is `chunked`.
pub fn is_chunked(head: &[u8]) -> bool {
    header(head, "Transfer-Encoding")
        .and_then(|value| value.rsplit(|&byte| byte == b',').next())
        .is_some_and(|coding| coding.trim_ascii().eq_ignore_ascii_case(b"chunked"))
}

/// Decodes in place a chunked body, which `buf` holds in full, and returns the length of the
/// decoded data, which then sits at the start of `buf`. Chunk extensions and trailers are skipped.
/// Returns `None` when a chunk size is not hexadecimal, when a chunk is cut short, or when the
/// body lacks its last chunk and the blank line after it.
pub fn dechunk(buf: &mut [u8]) -> Option<usize> {
    let mut read = 0usize;
    let mut written = 0usize;
    loop {
        let (size, data) = chunk_head(buf, read)?;
        if size == 0 {
            skip_trailers(buf, data)?;
            return Some(written);
        }
        read = move_chunk(buf, data, size, written)?;
        written = written.checked_add(size)?;
    }
}

/// Reads the size line of the chunk that starts at `at`. Returns the size, and the offset of the
/// chunk data, which follows the line.
fn chunk_head(buf: &[u8], at: usize) -> Option<(usize, usize)> {
    let line_end = at.checked_add(find_crlf(buf.get(at..)?)?)?;
    let size = chunk_size(buf.get(at..line_end)?)?;
    Some((size, line_end.checked_add(2)?))
}

/// Moves the `size` bytes of data that start at `data` to `written`, once the CRLF after them is
/// checked. Returns the offset just after that CRLF, where the next chunk starts.
fn move_chunk(buf: &mut [u8], data: usize, size: usize, written: usize) -> Option<usize> {
    let data_end = data.checked_add(size)?;
    let chunk_end = data_end.checked_add(2)?;
    if buf.get(data_end..chunk_end)? != b"\r\n" {
        return None;
    }
    // `written` never passes `data`, so this copy moves data toward the start of `buf`.
    buf.copy_within(data..data_end, written);
    Some(chunk_end)
}

/// Reads the size of a chunk in hexadecimal. The chunk extensions after a `;` are ignored.
fn chunk_size(line: &[u8]) -> Option<usize> {
    let digits = match line.iter().position(|&byte| byte == b';') {
        Some(at) => line.get(..at)?,
        None => line,
    };
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0usize, |size, &byte| {
        let digit = hex_digit(byte)?;
        size.checked_mul(16)?.checked_add(usize::from(digit))
    })
}

/// Skips the trailer lines after the last chunk, up to the blank line that ends the body.
fn skip_trailers(buf: &[u8], mut at: usize) -> Option<()> {
    loop {
        let line_len = find_crlf(buf.get(at..)?)?;
        if line_len == 0 {
            return Some(());
        }
        at = at.checked_add(line_len)?.checked_add(2)?;
    }
}

/// Splits `text` at each `\r\n`. The last line has no `\r\n` after it.
fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = Some(text);
    core::iter::from_fn(move || {
        let text = rest?;
        match find_crlf(text) {
            Some(at) => {
                rest = Some(&text[at + 2..]);
                Some(&text[..at])
            }
            None => {
                rest = None;
                Some(text)
            }
        }
    })
}

/// Index of the first `\r\n` in `text`.
fn find_crlf(text: &[u8]) -> Option<usize> {
    text.windows(2).position(|pair| pair == b"\r\n")
}

/// Host and path of an `https://` address whose host ends with `.githubusercontent.com`. The
/// path starts with `/` and keeps its query string. A host with a port, a userinfo or any other
/// byte outside letters, digits, `-` and `.` gives `None`, and so does a path with a control
/// byte or a space.
pub fn asset_location(value: &[u8]) -> Option<(&[u8], &[u8])> {
    let scheme = value.get(..HTTPS.len())?;
    if !scheme.eq_ignore_ascii_case(HTTPS) {
        return None;
    }
    let rest = value.get(HTTPS.len()..)?;
    let slash = rest.iter().position(|&byte| byte == b'/')?;
    let host = rest.get(..slash)?;
    let path = rest.get(slash..)?;
    if !is_github_host(host) || !path.iter().all(|byte| byte.is_ascii_graphic()) {
        return None;
    }
    Some((host, path))
}

/// True for a host under `.githubusercontent.com` whose labels are all non-empty and whose bytes
/// are letters, digits, `-` or `.`. A bare `githubusercontent.com` is not under the suffix.
fn is_github_host(host: &[u8]) -> bool {
    let Some(start) = host.len().checked_sub(GITHUB_SUFFIX.len()) else {
        return false;
    };
    host.get(start..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case(GITHUB_SUFFIX))
        && host
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
        && host
            .split(|&byte| byte == b'.')
            .all(|label| !label.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Copies `input` into a buffer, decodes the copy with `dechunk` and returns the buffer with
    /// the decoded length. A malformed body gives `None`.
    fn decode(input: &[u8]) -> Option<([u8; 64], usize)> {
        let mut buf = [0u8; 64];
        buf[..input.len()].copy_from_slice(input);
        let len = dechunk(&mut buf[..input.len()])?;
        Some((buf, len))
    }

    #[test]
    fn head_end_finds_the_blank_line() {
        let head = b"HTTP/1.1 200 OK\r\nA: b\r\n\r\n";
        let message = b"HTTP/1.1 200 OK\r\nA: b\r\n\r\nbody";
        assert_eq!(head_end(message), Some(head.len()));
        assert_eq!(head_end(b"HTTP/1.1 200 OK\r\nA: b\r\n"), None);
        assert_eq!(head_end(b"HTTP/1.1 200 OK\r\nA: b\r\n\r"), None);
    }

    #[test]
    fn status_line_is_not_a_header() {
        // A status line shaped like a header is never read as one.
        let head = b"location: https://x/\r\nServer: y\r\n\r\n";
        assert_eq!(header(head, "Location"), None);
        assert_eq!(header(head, "Server"), Some(&b"y"[..]));
    }

    #[test]
    fn status_and_headers() {
        let head = b"HTTP/1.1 302 Found\r\ncontent-length: 42\r\nLocation:  https://x/ \r\n\r\n";
        assert_eq!(status(head), Some(302));
        assert_eq!(header(head, "Content-Length"), Some(&b"42"[..]));
        assert_eq!(header(head, "location"), Some(&b"https://x/"[..]));
        assert_eq!(header(head, "absent"), None);
    }

    #[test]
    fn status_needs_a_three_digit_code() {
        assert_eq!(status(b"HTTP/1.0 200 OK\r\n\r\n"), Some(200));
        assert_eq!(status(b"HTTP/1.1 2000 X\r\n\r\n"), None);
        assert_eq!(status(b"HTTP/1.1 1x0 X\r\n\r\n"), None);
        assert_eq!(status(b"302 Found\r\n\r\n"), None);
        assert_eq!(status(b""), None);
    }

    #[test]
    fn header_matches_whole_names_at_line_start() {
        // The text `content-length: 9` sits inside another header's value, so it is not a header.
        let head =
            b"HTTP/1.1 302 Found\r\nX-Note: content-length: 9\r\ncontent-length-x: 3\r\n\r\n";
        assert_eq!(header(head, "content-length"), None);
        assert_eq!(header(head, "content-length-x"), Some(&b"3"[..]));
        // The status line is not a header.
        assert_eq!(header(b"HTTP/1.1 302 Found\r\n\r\n", "HTTP/1.1"), None);
        // Bytes after the blank line belong to the body, not to the head.
        let body = b"HTTP/1.1 200 OK\r\n\r\nLocation: https://x/";
        assert_eq!(header(body, "location"), None);
    }

    #[test]
    fn content_length_and_chunked() {
        let sized = b"HTTP/1.1 200 OK\r\nContent-Length: 1234567\r\n\r\n";
        assert_eq!(content_length(sized), Some(1_234_567));
        assert!(!is_chunked(sized));
        assert_eq!(content_length(b"HTTP/1.1 200 OK\r\n\r\n"), None);
        let huge = b"HTTP/1.1 200 OK\r\nContent-Length: 4294967296\r\n\r\n";
        assert_eq!(content_length(huge), None);
        let signed = b"HTTP/1.1 200 OK\r\nContent-Length: +5\r\n\r\n";
        assert_eq!(content_length(signed), None);
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, Chunked\r\n\r\n";
        assert!(is_chunked(chunked));
        assert!(!is_chunked(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n"
        ));
    }

    #[test]
    fn chunked_body() {
        let (buf, len) = decode(b"3\r\nabc\r\n0A\r\n0123456789\r\n0\r\n\r\n").unwrap();
        assert_eq!(&buf[..len], b"abc0123456789");
        let (buf, len) = decode(b"a\r\n0123456789\r\n0\r\n\r\n").unwrap();
        assert_eq!(&buf[..len], b"0123456789");
        let (buf, len) = decode(b"3;x=1\r\nabc\r\n0\r\n\r\n").unwrap();
        assert_eq!(&buf[..len], b"abc");
        assert_eq!(decode(b"0\r\n\r\n").map(|(_, len)| len), Some(0));
        // Trailers after the last chunk are skipped.
        let (buf, len) = decode(b"1\r\na\r\n0\r\nX-Sum: 1\r\n\r\n").unwrap();
        assert_eq!(&buf[..len], b"a");
        // A size that is not hexadecimal, or a body cut short, gives `None`.
        assert!(decode(b"Z\r\nabc\r\n0\r\n\r\n").is_none());
        assert!(decode(b" 3\r\nabc\r\n0\r\n\r\n").is_none());
        assert!(decode(b"\r\nabc\r\n0\r\n\r\n").is_none());
        assert!(decode(b"3\r\nab").is_none());
        assert!(decode(b"3\r\nabc\r\n").is_none());
        assert!(decode(b"3\r\nabc\r\n0\r\n").is_none());
        assert!(decode(b"3\r\nabcd\r\n0\r\n\r\n").is_none());
        assert!(decode(b"FFFFFFFFFFFFFFFFFFFF\r\nabc\r\n0\r\n\r\n").is_none());
    }

    #[test]
    fn location_host_checked() {
        let (host, path) =
            asset_location(b"https://release-assets.githubusercontent.com/a/b?c=d").unwrap();
        assert_eq!(host, b"release-assets.githubusercontent.com");
        assert_eq!(path, b"/a/b?c=d");
        assert!(asset_location(b"https://Release-Assets.GitHubUserContent.com/x").is_some());
        let refused: [&[u8]; 8] = [
            b"http://release-assets.githubusercontent.com/",
            b"https://githubusercontent.com.evil.io/",
            b"https://evil.io/x.githubusercontent.com",
            b"https://githubusercontent.com/a",
            b"https://.githubusercontent.com/a",
            b"https://release-assets.githubusercontent.com",
            b"https://release-assets.githubusercontent.com:443/a",
            b"https://user@release-assets.githubusercontent.com/a",
        ];
        for value in refused {
            assert_eq!(asset_location(value), None, "{:?}", value);
        }
    }

    #[test]
    fn location_path_is_plain() {
        assert_eq!(asset_location(b"https://a.githubusercontent.com/x y"), None);
        assert_eq!(
            asset_location(b"https://a.githubusercontent.com/x\ny"),
            None
        );
        assert_eq!(
            asset_location(b"https://a.githubusercontent.com/\xc3\xa9"),
            None
        );
        assert!(asset_location(b"https://a.githubusercontent.com/x?y=1&z=%20").is_some());
    }
}
