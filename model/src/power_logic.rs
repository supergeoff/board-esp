//! Decisions of the battery display and of the automatic sleep: the battery line, what blocks a
//! sleep, and the idle delay.
//!
//! This file uses `core` only, so `cargo test` in `model/` runs its tests on the Mac.

/// Milliseconds without activity after which the board sleeps on battery.
pub const IDLE_MS: u64 = 120_000;

/// What the battery gauge tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Battery {
    /// The last read failed.
    Unknown,
    /// No battery is connected.
    Absent,
    Present {
        percent: u8,
        charging: bool,
    },
}

impl Battery {
    /// The state that the gauge reports: `percent` is `None` when no battery is connected.
    pub fn from_gauge(percent: Option<u8>, charging: bool) -> Self {
        match percent {
            Some(percent) => Self::Present { percent, charging },
            None => Self::Absent,
        }
    }
}

/// Whether the board runs on its battery: one is connected and USB is absent.
pub fn runs_on_battery(battery_present: bool, usb_present: bool) -> bool {
    battery_present && !usb_present
}

/// Longest battery line, in bytes.
const LINE_BYTES: usize = 32;

/// The battery line of the screen, built in a fixed buffer because the module has no allocator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryText {
    bytes: [u8; LINE_BYTES],
    len: usize,
}

impl BatteryText {
    fn from_str(text: &str) -> Self {
        let mut line = Self {
            bytes: [0; LINE_BYTES],
            len: 0,
        };
        line.push_str(text);
        line
    }

    /// Appends `text`. A text that does not fit is left out, so the line holds whole texts.
    fn push_str(&mut self, text: &str) {
        let end = self.len + text.len();
        if end <= LINE_BYTES {
            self.bytes[self.len..end].copy_from_slice(text.as_bytes());
            self.len = end;
        }
    }

    /// Appends `number` in decimal.
    fn push_number(&mut self, mut number: u8) {
        let mut digits = [0u8; 3];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b'0' + number % 10;
            number /= 10;
            if number == 0 {
                break;
            }
        }
        let end = self.len + digits.len() - at;
        if end <= LINE_BYTES {
            self.bytes[self.len..end].copy_from_slice(&digits[at..]);
            self.len = end;
        }
    }

    /// The text of the line. Only whole UTF-8 texts are pushed, so the bytes are UTF-8.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

/// Text of the battery line.
pub fn battery_text(battery: Battery) -> BatteryText {
    match battery {
        Battery::Unknown => BatteryText::from_str("Batterie inconnue"),
        Battery::Absent => BatteryText::from_str("Sans batterie"),
        Battery::Present { percent, charging } => {
            let mut line = BatteryText::from_str("Batterie ");
            line.push_number(percent);
            line.push_str(" %");
            if charging {
                line.push_str(", en charge");
            }
            line
        }
    }
}

/// An activity that keeps the board awake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    Update,
    SelfTest,
    Recording,
    Playback,
    Soak,
    Connecting,
}

impl Blocker {
    /// Text that tells the user why the board does not sleep.
    pub fn text(self) -> &'static str {
        match self {
            Self::Update => "Mise à jour en cours",
            Self::SelfTest => "Autotest en cours",
            Self::Recording => "Enregistrement en cours",
            Self::Playback => "Lecture en cours",
            Self::Soak => "Essai en cours",
            Self::Connecting => "Connexion Wi-Fi en cours",
        }
    }
}

/// Which activities run now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub update: bool,
    pub self_test: bool,
    pub recording: bool,
    pub playback: bool,
    pub soak: bool,
    pub connecting: bool,
}

/// The first running activity, in the order of the fields.
pub fn blocker(activity: Activity) -> Option<Blocker> {
    [
        (activity.update, Blocker::Update),
        (activity.self_test, Blocker::SelfTest),
        (activity.recording, Blocker::Recording),
        (activity.playback, Blocker::Playback),
        (activity.soak, Blocker::Soak),
        (activity.connecting, Blocker::Connecting),
    ]
    .into_iter()
    .find_map(|(running, blocker)| running.then_some(blocker))
}

/// Counts the idle time that leads to an automatic sleep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleTimer {
    since_ms: Option<u64>,
}

impl IdleTimer {
    pub const fn new() -> Self {
        Self { since_ms: None }
    }

    /// Tells whether `IDLE_MS` have passed since the last call where `active` or `blocked` was
    /// true, or where the board was not on battery. The first call starts the delay.
    pub fn step(&mut self, now_ms: u64, active: bool, blocked: bool, on_battery: bool) -> bool {
        let since = match self.since_ms {
            Some(since) if !(active || blocked || !on_battery) => since,
            _ => now_ms,
        };
        self.since_ms = Some(since);
        now_ms.saturating_sub(since) >= IDLE_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_texts() {
        let text = |percent, charging| battery_text(Battery::Present { percent, charging });
        assert_eq!(text(87, false).as_str(), "Batterie 87 %");
        assert_eq!(text(100, true).as_str(), "Batterie 100 %, en charge");
        assert_eq!(text(0, false).as_str(), "Batterie 0 %");
        assert_eq!(battery_text(Battery::Absent).as_str(), "Sans batterie");
    }

    #[test]
    fn gauge_states() {
        assert_eq!(
            Battery::from_gauge(Some(40), true),
            Battery::Present {
                percent: 40,
                charging: true
            }
        );
        assert_eq!(Battery::from_gauge(None, true), Battery::Absent);
    }

    #[test]
    fn battery_power_needs_a_battery_and_no_usb() {
        assert!(runs_on_battery(true, false));
        assert!(!runs_on_battery(true, true));
        assert!(!runs_on_battery(false, false));
        assert!(!runs_on_battery(false, true));
    }

    #[test]
    fn unknown_battery_text() {
        assert_eq!(battery_text(Battery::Unknown).as_str(), "Batterie inconnue");
    }

    #[test]
    fn each_blocker_has_its_text() {
        let texts = [
            (Blocker::Update, "Mise à jour en cours"),
            (Blocker::SelfTest, "Autotest en cours"),
            (Blocker::Recording, "Enregistrement en cours"),
            (Blocker::Playback, "Lecture en cours"),
            (Blocker::Soak, "Essai en cours"),
            (Blocker::Connecting, "Connexion Wi-Fi en cours"),
        ];
        for (blocker, text) in texts {
            assert_eq!(blocker.text(), text);
        }
    }

    #[test]
    fn nothing_blocks_when_idle() {
        assert_eq!(blocker(Activity::default()), None);
    }

    #[test]
    fn first_blocker_wins() {
        let all = Activity {
            update: true,
            self_test: true,
            recording: true,
            playback: true,
            soak: true,
            connecting: true,
        };
        assert_eq!(blocker(all), Some(Blocker::Update));
        let later = Activity {
            playback: true,
            connecting: true,
            ..Activity::default()
        };
        assert_eq!(blocker(later), Some(Blocker::Playback));
    }

    #[test]
    fn sleeps_after_two_minutes() {
        let mut timer = IdleTimer::new();
        assert!(!timer.step(1_000, false, false, true));
        assert!(!timer.step(1_000 + 119_999, false, false, true));
        assert!(timer.step(1_000 + 120_000, false, false, true));
    }

    #[test]
    fn activity_restarts_the_delay() {
        let mut timer = IdleTimer::new();
        assert!(!timer.step(0, false, false, true));
        assert!(!timer.step(100_000, true, false, true));
        assert!(!timer.step(219_999, false, false, true));
        assert!(timer.step(220_000, false, false, true));
    }

    #[test]
    fn end_of_blocker_restarts_the_delay() {
        let mut timer = IdleTimer::new();
        assert!(!timer.step(0, false, false, true));
        assert!(!timer.step(500_000, false, true, true));
        assert!(!timer.step(500_001, false, false, true));
        assert!(!timer.step(619_999, false, false, true));
        assert!(timer.step(620_000, false, false, true));
    }

    #[test]
    fn usb_restarts_the_delay() {
        let mut timer = IdleTimer::new();
        assert!(!timer.step(0, false, false, false));
        assert!(!timer.step(1_000_000, false, false, false));
        // Unplugging after a long idle time does not sleep at once.
        assert!(!timer.step(1_000_001, false, false, true));
        assert!(!timer.step(1_119_999, false, false, true));
        assert!(timer.step(1_120_000, false, false, true));
    }
}
