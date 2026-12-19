const VERSION: u8 = 1;
const MAX_SSID: usize = 32;
const MIN_PASSWORD: usize = 8;
const MAX_PASSWORD: usize = 63;

/// Size of an encoded record: version, SSID length, SSID, password length, password.
pub const RECORD_BYTES: usize = 1 + 1 + MAX_SSID + 1 + MAX_PASSWORD;

/// Wi-Fi network name and password, checked against the limits when they are built.
///
/// No `Debug` or `Display` on this type or `Entry`, so formatting cannot print the password.
pub struct Credentials {
    ssid: [u8; MAX_SSID],
    ssid_len: usize,
    password: [u8; MAX_PASSWORD],
    password_len: usize,
}

impl Credentials {
    /// Accepts an SSID of 1 to 32 bytes and a password that is empty (open network)
    /// or 8 to 63 printable ASCII bytes.
    pub fn new(ssid: &[u8], password: &[u8]) -> Option<Credentials> {
        if ssid.is_empty() || ssid.len() > MAX_SSID {
            return None;
        }
        if !password_len_ok(password.len()) || !password.iter().all(|&byte| is_printable(byte)) {
            return None;
        }
        let mut credentials = Credentials {
            ssid: [0; MAX_SSID],
            ssid_len: ssid.len(),
            password: [0; MAX_PASSWORD],
            password_len: password.len(),
        };
        credentials.ssid[..ssid.len()].copy_from_slice(ssid);
        credentials.password[..password.len()].copy_from_slice(password);
        Some(credentials)
    }

    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..self.ssid_len]
    }

    pub fn password(&self) -> &[u8] {
        &self.password[..self.password_len]
    }

    /// Writes `[1, ssid_len, ssid..., pw_len, pw...]` and returns the number of bytes used.
    /// The rest of `out` is zeroed, so a flash record never keeps stale bytes.
    pub fn encode(&self, out: &mut [u8; RECORD_BYTES]) -> usize {
        out.fill(0);
        let ssid_end = 2 + self.ssid_len;
        let end = ssid_end + 1 + self.password_len;
        out[0] = VERSION;
        out[1] = self.ssid_len as u8;
        out[2..ssid_end].copy_from_slice(self.ssid());
        out[ssid_end] = self.password_len as u8;
        out[ssid_end + 1..end].copy_from_slice(self.password());
        end
    }

    /// Reads a record written by `encode`. Bytes after the record are ignored.
    /// A truncated record, another version or a value outside the limits gives `None`.
    pub fn decode(bytes: &[u8]) -> Option<Credentials> {
        let (&version, rest) = bytes.split_first()?;
        if version != VERSION {
            return None;
        }
        let (&ssid_len, rest) = rest.split_first()?;
        let ssid_len = usize::from(ssid_len);
        let ssid = rest.get(..ssid_len)?;
        let (&password_len, rest) = rest.get(ssid_len..)?.split_first()?;
        let password = rest.get(..usize::from(password_len))?;
        Credentials::new(ssid, password)
    }
}

/// Password being typed on the board. It holds at most 63 printable ASCII bytes.
pub struct Entry {
    bytes: [u8; MAX_PASSWORD],
    len: usize,
}

impl Entry {
    pub const fn new() -> Entry {
        Entry {
            bytes: [0; MAX_PASSWORD],
            len: 0,
        }
    }

    /// Appends a character. Returns `false` and changes nothing when the character is not
    /// printable ASCII or when the entry already holds 63 bytes.
    pub fn push(&mut self, c: u8) -> bool {
        if !is_printable(c) || self.len == MAX_PASSWORD {
            return false;
        }
        self.bytes[self.len] = c;
        self.len += 1;
        true
    }

    /// Removes the last character. The removed byte is zeroed.
    pub fn pop(&mut self) {
        if self.len > 0 {
            self.len -= 1;
            self.bytes[self.len] = 0;
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// A protected network needs at least 8 characters. An open network needs either
    /// no password or one of 8 to 63 characters, as `Credentials::new` accepts.
    pub fn can_connect(&self, protected: bool) -> bool {
        if protected {
            self.len >= MIN_PASSWORD
        } else {
            password_len_ok(self.len)
        }
    }

    /// Empties the entry and zeroes its bytes.
    pub fn clear(&mut self) {
        self.bytes = [0; MAX_PASSWORD];
        self.len = 0;
    }
}

impl Default for Entry {
    fn default() -> Entry {
        Entry::new()
    }
}

fn is_printable(byte: u8) -> bool {
    (0x20..=0x7E).contains(&byte)
}

fn password_len_ok(len: usize) -> bool {
    len == 0 || (MIN_PASSWORD..=MAX_PASSWORD).contains(&len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_roundtrip() {
        let ssid_32 = [b's'; 32];
        let password_63 = [b'p'; 63];
        let cases: [(&[u8], &[u8]); 4] = [
            (b"m", b""),
            (&ssid_32, b"motdepas"),
            (b"maison", b"motdepasse"),
            (b"maison", &password_63),
        ];
        for (ssid, password) in cases {
            let credentials = Credentials::new(ssid, password).unwrap();
            let mut record = [0; RECORD_BYTES];
            let used = credentials.encode(&mut record);
            assert_eq!(used, 2 + ssid.len() + 1 + password.len());
            // The full buffer decodes too: the padding after the record is ignored.
            let decoded = Credentials::decode(&record).unwrap();
            assert_eq!(decoded.ssid(), ssid);
            assert_eq!(decoded.password(), password);
            let trimmed = Credentials::decode(&record[..used]).unwrap();
            assert_eq!(trimmed.ssid(), ssid);
            assert_eq!(trimmed.password(), password);
        }
    }

    #[test]
    fn new_rejects_limits() {
        assert!(Credentials::new(b"", b"motdepas").is_none());
        assert!(Credentials::new(&[b's'; 33], b"motdepas").is_none());
        let password = [b'p'; 64];
        for len in 1..=7 {
            assert!(Credentials::new(b"maison", &password[..len]).is_none());
        }
        assert!(Credentials::new(b"maison", &password[..64]).is_none());
        assert!(Credentials::new(b"maison", b"motde\npasse").is_none());
    }

    #[test]
    fn decode_rejects_corrupt() {
        assert!(Credentials::decode(&[]).is_none());
        // Control case: this record is valid, so the rejections below come from the corruption.
        assert!(Credentials::decode(&[1, 1, b'a', 0]).is_some());
        assert!(Credentials::decode(&[2, 1, b'a', 0]).is_none());
        assert!(Credentials::decode(&[1, 0, 0]).is_none());
        let mut ssid_too_long = [b's'; 36];
        ssid_too_long[0] = 1;
        ssid_too_long[1] = 33;
        ssid_too_long[35] = 0;
        assert!(Credentials::decode(&ssid_too_long).is_none());
        assert!(Credentials::decode(&[1, 1, b'a', 8, b'x']).is_none());

        let mut record = [0; RECORD_BYTES];
        let used = Credentials::new(b"maison", b"motdepasse")
            .unwrap()
            .encode(&mut record);
        assert!(Credentials::decode(&record[..used - 1]).is_none());
    }

    #[test]
    fn entry_limits() {
        let mut entry = Entry::new();
        entry.pop();
        assert!(entry.as_bytes().is_empty());
        assert!(entry.push(0x20));
        assert!(entry.push(0x7E));
        assert!(!entry.push(0x1F));
        assert!(!entry.push(0x7F));
        assert!(!entry.push(b'\n'));
        entry.clear();
        for _ in 0..63 {
            assert!(entry.push(b'a'));
        }
        assert!(!entry.push(b'a'));
        assert_eq!(entry.as_bytes().len(), 63);
        entry.pop();
        assert_eq!(entry.as_bytes().len(), 62);
        entry.clear();
        assert!(entry.as_bytes().is_empty());
    }

    #[test]
    fn entry_connect() {
        let mut entry = Entry::new();
        assert!(entry.can_connect(false));
        assert!(!entry.can_connect(true));
        for _ in 0..7 {
            assert!(entry.push(b'a'));
        }
        assert!(!entry.can_connect(true));
        assert!(entry.push(b'a'));
        assert!(entry.can_connect(true));
        // An open network accepts an empty password or one of 8 to 63 characters, as `new` does.
        entry.clear();
        for _ in 0..3 {
            assert!(entry.push(b'a'));
        }
        assert!(!entry.can_connect(false));
    }
}
