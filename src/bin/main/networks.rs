const MAX_SSID: usize = 32;

/// Most networks the board lists after a scan.
pub const MAX_NETWORKS: usize = 8;

/// Security mode of a scanned network, as the radio reports it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Auth {
    Open,
    Wpa2,
    Wpa2Wpa3,
    Wpa3,
    Unsupported,
}

/// A network seen by a scan. The SSID is stored inline, so no allocation is needed.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Network {
    ssid: [u8; MAX_SSID],
    len: u8,
    pub rssi: i8,
    pub auth: Auth,
}

impl Network {
    /// Accepts an SSID of 1 to 32 bytes. An empty or longer SSID gives `None`.
    pub fn new(ssid: &[u8], rssi: i8, auth: Auth) -> Option<Network> {
        if ssid.is_empty() || ssid.len() > MAX_SSID {
            return None;
        }
        let mut bytes = [0; MAX_SSID];
        bytes[..ssid.len()].copy_from_slice(ssid);
        Some(Network {
            ssid: bytes,
            len: ssid.len() as u8,
            rssi,
            auth,
        })
    }

    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.len)]
    }
}

/// Sorts the scanned networks by signal, strongest first, keeps one entry per SSID and drops
/// the entries without an SSID. It returns how many entries are valid, at most `MAX_NETWORKS`,
/// and they sit at the front of `found`. The rest of the slice is left in no particular order.
/// Networks with the same signal keep the order they had in `found`.
pub fn rank(found: &mut [Network]) -> usize {
    // Move the entries that have an SSID to the front, keeping their relative order.
    let mut valid = 0;
    for i in 0..found.len() {
        if found[i].len > 0 {
            found.swap(valid, i);
            valid += 1;
        }
    }
    // Insertion sort by signal, strongest first. An entry only moves past a weaker one,
    // so networks with the same signal keep their order.
    for i in 1..valid {
        let mut j = i;
        while j > 0 && found[j - 1].rssi < found[j].rssi {
            found.swap(j - 1, j);
            j -= 1;
        }
    }
    // After sorting, the first entry of each SSID is its strongest one. Slots from `kept` on
    // no longer hold a kept entry, so writing over them is safe.
    let mut kept = 0;
    for i in 0..valid {
        if kept == MAX_NETWORKS {
            break;
        }
        let duplicate = found[..kept]
            .iter()
            .any(|entry| entry.ssid() == found[i].ssid());
        if !duplicate {
            found[kept] = found[i];
            kept += 1;
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(ssid: &[u8], rssi: i8) -> Network {
        Network::new(ssid, rssi, Auth::Wpa2).unwrap()
    }

    #[test]
    fn rank_orders_and_dedups() {
        let mut found = [
            network(b"b", -70),
            network(b"a", -50),
            network(b"b", -40),
            network(b"c", -90),
        ];
        let n = rank(&mut found);
        assert_eq!(n, 3);
        assert_eq!(found[0].ssid(), b"b");
        assert_eq!(found[0].rssi, -40);
        assert_eq!(found[1].ssid(), b"a");
        assert_eq!(found[1].rssi, -50);
        assert_eq!(found[2].ssid(), b"c");
        assert_eq!(found[2].rssi, -90);
    }

    #[test]
    fn rank_caps() {
        let letters = b"abcdefghijkl";
        let rssi: [i8; 12] = [-80, -70, -60, -50, -40, -30, -20, -10, -5, -15, -25, -35];
        let mut found = [network(b"a", 0); 12];
        for (entry, (&letter, strength)) in found.iter_mut().zip(letters.iter().zip(rssi)) {
            *entry = network(&[letter], strength);
        }
        let n = rank(&mut found);
        assert_eq!(n, MAX_NETWORKS);
        // Strongest first: i (-5), h (-10), j (-15), g (-20), k (-25), f (-30), l (-35), e (-40).
        let expected: [(&[u8], i8); MAX_NETWORKS] = [
            (b"i", -5),
            (b"h", -10),
            (b"j", -15),
            (b"g", -20),
            (b"k", -25),
            (b"f", -30),
            (b"l", -35),
            (b"e", -40),
        ];
        for (entry, (ssid, strength)) in found[..n].iter().zip(expected) {
            assert_eq!(entry.ssid(), ssid);
            assert_eq!(entry.rssi, strength);
        }
    }

    #[test]
    fn rank_empty() {
        let mut found: [Network; 0] = [];
        assert_eq!(rank(&mut found), 0);
    }

    #[test]
    fn rank_keeps_first_on_tie() {
        // Equal signal: the earlier entry wins, and the other networks keep their order.
        let mut found = [
            Network::new(b"a", -50, Auth::Open).unwrap(),
            Network::new(b"c", -50, Auth::Wpa3).unwrap(),
            Network::new(b"a", -50, Auth::Wpa2).unwrap(),
            Network::new(b"b", -50, Auth::Wpa2).unwrap(),
        ];
        let n = rank(&mut found);
        assert_eq!(n, 3);
        assert_eq!(found[0].ssid(), b"a");
        assert_eq!(found[0].auth, Auth::Open);
        assert_eq!(found[1].ssid(), b"c");
        assert_eq!(found[2].ssid(), b"b");
    }

    #[test]
    fn rank_drops_empty() {
        // A zeroed entry has no SSID, so it is never reported, even with the strongest signal.
        let empty = Network {
            ssid: [0; MAX_SSID],
            len: 0,
            rssi: 0,
            auth: Auth::Open,
        };
        let mut found = [empty, network(b"b", -60), empty];
        let n = rank(&mut found);
        assert_eq!(n, 1);
        assert_eq!(found[0].ssid(), b"b");
    }

    #[test]
    fn new_rejects() {
        assert!(Network::new(b"", -50, Auth::Open).is_none());
        assert!(Network::new(&[b'a'; 33], -50, Auth::Open).is_none());
        assert!(Network::new(&[b'a'; 32], -50, Auth::Open).is_some());
        assert!(Network::new(b"a", -50, Auth::Open).is_some());
    }
}
