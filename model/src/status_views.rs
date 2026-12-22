//! Texts and writes of the read-only parts of the screens: the status line, the update view, the
//! soak test, the storage, the battery and the BLE state.

use alloc::{
    format,
    string::{String, ToString},
};

use core::fmt::Write;

use slint::SharedString;

use crate::{
    Phase3,
    board::{Board, BootInfo, ReplayNotice, StorageState, UpdateStatus},
    clock, mic,
    net_state::{Failure, Status},
    networks::Network,
    ota_logic,
    power_logic::battery_text,
    release::Version,
    rules,
    soak_logic::{Soak, Verdict},
};

pub const RADIO_FAILED: &str = "Wi-Fi indisponible";
pub const AUTH_REFUSED: &str = "Mot de passe refusé";
pub const DHCP_FAILED: &str = "Échec de connexion";

/// What the status line shows: the Paris time, or a text.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Time(u64),
    Text(&'static str),
}

impl Line {
    pub fn text(self) -> SharedString {
        match self {
            Line::Time(unix) => {
                let hms = clock::paris_hms(unix);
                SharedString::from(core::str::from_utf8(&hms).unwrap_or("--:--:--"))
            }
            Line::Text(text) => SharedString::from(text),
        }
    }
}

/// Text of the status line for a radio status. The Paris time replaces the text once it is known.
pub fn status_line(status: Status, now: Option<u64>) -> Line {
    match status {
        Status::Unconfigured => Line::Text("Wi-Fi non configuré"),
        Status::Connecting => Line::Text("Connexion Wi-Fi"),
        Status::Fetching => Line::Text("Requête HTTPS"),
        Status::Ready | Status::Failed(Failure::Time) => match now {
            Some(unix) => Line::Time(unix),
            None => Line::Text("Heure indisponible"),
        },
        Status::Failed(Failure::Radio) => Line::Text(RADIO_FAILED),
        Status::Failed(Failure::Auth) => Line::Text(AUTH_REFUSED),
        Status::Failed(Failure::Dhcp) => Line::Text(DHCP_FAILED),
    }
}

/// Signal bars of a network, from its RSSI in dBm.
pub fn signal_bars(rssi: i8) -> i32 {
    if rssi >= -55 {
        4
    } else if rssi >= -67 {
        3
    } else if rssi >= -78 {
        2
    } else {
        1
    }
}

/// SSID as text. Bytes that are not UTF-8 show as the replacement character.
pub fn ssid_text(network: &Network) -> SharedString {
    SharedString::from(&*String::from_utf8_lossy(network.ssid()))
}

/// What the update screen and the banner show. It is read from the update and the boot each frame,
/// and the screen is written only when it changes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct UpdateView {
    pub status: UpdateStatus,
    pub boot: BootInfo,
    pub available: Option<Version>,
    /// The running image waits for its self-test, so « Installer » stays off.
    pub pending: bool,
}

impl UpdateView {
    pub fn now(board: &impl Board) -> UpdateView {
        UpdateView {
            status: board.update_status(),
            boot: board.boot_info(),
            available: board.available(),
            pending: board.awaiting_verdict(),
        }
    }

    /// Banner of the main screen, under the status line. Empty when no newer release exists.
    pub fn banner(&self) -> String {
        self.available
            .map(|version| format!("Version {version} disponible"))
            .unwrap_or_default()
    }

    pub fn version_line(&self) -> String {
        let slot = match self.boot.slot {
            1 => "ota_1",
            _ => "ota_0",
        };
        format!("Version {} ({slot})", self.boot.version)
    }

    /// Stage of the update, without the version that an available release carries.
    fn state(&self) -> ota_logic::UpdateState {
        match self.status {
            UpdateStatus::Idle => ota_logic::UpdateState::Idle,
            UpdateStatus::Checking => ota_logic::UpdateState::Checking,
            UpdateStatus::UpToDate => ota_logic::UpdateState::UpToDate,
            UpdateStatus::Available(_) => ota_logic::UpdateState::Available,
            UpdateStatus::Downloading(percent) => ota_logic::UpdateState::Downloading(percent),
            UpdateStatus::Verifying => ota_logic::UpdateState::Verifying,
            UpdateStatus::Restarting => ota_logic::UpdateState::Restarting,
            UpdateStatus::Failed(failure) => ota_logic::UpdateState::Failed(failure),
            UpdateStatus::Rejected(version) => {
                ota_logic::UpdateState::Rejected((version.major, version.minor, version.patch))
            }
        }
    }

    /// Text of the « Dernière version » line.
    pub fn latest_line(&self) -> ota_logic::Text {
        let latest = self
            .available
            .map(|version| (version.major, version.minor, version.patch));
        ota_logic::latest_line(latest, self.state())
    }

    /// Progress of the update, or the failure of its last step. The flag tells a failure.
    pub fn progress_line(&self) -> (ota_logic::Text, bool) {
        ota_logic::progress_line(self.state())
    }

    /// « Installer » is enabled when a newer release exists, no step of the update runs, and the
    /// running image is not waiting for its self-test.
    pub fn installable(&self) -> bool {
        ota_logic::installable(self.available.is_some(), self.state(), self.pending)
    }
}

/// A minimum of free heap, shown as `-` while no region was sampled.
struct Slot(usize);

impl core::fmt::Display for Slot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.0 == usize::MAX {
            f.write_str("-")
        } else {
            write!(f, "{}", self.0)
        }
    }
}

/// Text of one minimum of free heap: the byte count, or `-` while no region was sampled.
pub fn free_text(free: usize) -> String {
    Slot(free).to_string()
}

/// Title of the soak screen: the time left while the test runs, else its outcome.
fn soak_title(soak: &Soak, now: u64) -> String {
    match soak.verdict(now) {
        Verdict::Running => {
            let seconds = soak.remaining_ms(now) / 1000;
            format!("Essai : {}:{:02}", seconds / 60, seconds % 60)
        }
        Verdict::Passed => "Essai réussi".to_string(),
        Verdict::Failed => "Essai échoué".to_string(),
        Verdict::Interrupted => "Essai interrompu".to_string(),
    }
}

/// The six lines of the soak screen, one per source, joined with newlines.
fn soak_lines(soak: &Soak) -> String {
    let c = &soak.counters;
    let mut text = String::new();
    // Writing to a `String` cannot fail.
    let _ = write!(
        text,
        "Wi-Fi : {} perte\nHTTPS : {} ok, {} échec, {} sautée\nBLE : {} déconnexion\n",
        c.wifi_losses, c.https_ok, c.https_failed, c.https_skipped, c.ble_drops
    );
    let _ = write!(
        text,
        "Audio : {} cycles, {} erreur\nMémoire libre min : {} / {} o\nImages/s min : ",
        c.audio_cycles,
        c.audio_errors,
        free_text(soak.min_free[0]),
        free_text(soak.min_free[1])
    );
    match soak.min_fps {
        Some(fps) => {
            let _ = write!(text, "{fps:.1}");
        }
        None => text.push('—'),
    }
    text
}

/// What the soak screen last showed. The state and the verdict are compared first, so the texts
/// are formatted only when one of them changes.
#[derive(Clone, Copy, PartialEq)]
struct SoakKey {
    soak: Soak,
    seconds_left: u64,
    verdict: Verdict,
}

fn soak_key(soak: Soak, now: u64) -> SoakKey {
    SoakKey {
        soak,
        seconds_left: soak.remaining_ms(now) / 1000,
        verdict: soak.verdict(now),
    }
}

fn write_soak(ui: &Phase3, key: &SoakKey, now: u64) {
    ui.set_soak_title(soak_title(&key.soak, now).as_str().into());
    ui.set_soak_lines(soak_lines(&key.soak).as_str().into());
    ui.set_soak_running(key.verdict == Verdict::Running);
}

/// Text of the storage line of the update screen. It is empty until the storage is checked.
fn storage_text(state: StorageState) -> String {
    match state {
        StorageState::Pending => String::new(),
        StorageState::Unavailable => "Stockage indisponible".to_string(),
        StorageState::Ready {
            used_kib, free_kib, ..
        } => format!("Stockage : {used_kib} Kio occupés, {free_kib} Kio libres"),
    }
}

/// Text of the notice under « Relire ».
fn notice_text(notice: ReplayNotice) -> &'static str {
    match notice {
        ReplayNotice::None => "",
        ReplayNotice::Unreadable => "Enregistrement illisible",
        ReplayNotice::Unavailable => "Stockage indisponible",
    }
}

/// The notice under « Relire »: a new one replaces the shown one, which stays only while the
/// microphone is idle.
fn next_notice(shown: ReplayNotice, idle: bool, arrived: ReplayNotice) -> ReplayNotice {
    if arrived != ReplayNotice::None {
        arrived
    } else if idle {
        shown
    } else {
        ReplayNotice::None
    }
}

/// The values that the screen shows now, so that a text is formatted and written only when its
/// source changes. They live on the heap with the rest of the application state.
pub struct Shown {
    soak: Option<SoakKey>,
    storage: Option<StorageState>,
    notice: ReplayNotice,
    ble: Option<u8>,
}

impl Default for Shown {
    fn default() -> Self {
        Self::new()
    }
}

impl Shown {
    pub fn new() -> Shown {
        Shown {
            soak: None,
            storage: None,
            notice: ReplayNotice::None,
            ble: None,
        }
    }

    /// Writes the soak screen when the test or the screen changed. Called only on the soak screen.
    pub fn show_soak(&mut self, ui: &Phase3, board: &impl Board) {
        let Some((soak, now)) = board.soak() else {
            return;
        };
        let key = soak_key(soak, now);
        if self.soak == Some(key) {
            return;
        }
        write_soak(ui, &key, now);
        self.soak = Some(key);
    }

    /// Writes the storage line, and « Relire » with its notice, once per frame. « Relire » is
    /// enabled only for a saved clip, with the microphone idle, no soak test running, no replay
    /// already requested, and outside the `nlms` build. A notice stays while the microphone is
    /// idle, and a take or a replay that starts clears it.
    pub fn show_storage(&mut self, ui: &Phase3, board: &impl Board, nlms: bool) {
        let state = board.storage();
        if self.storage.replace(state) != Some(state) {
            ui.set_storage_line(storage_text(state).as_str().into());
        }
        let mic = board.mic_state();
        let idle = mic == Some(mic::State::Idle);
        let arrived = board.take_replay_notice();
        let notice = next_notice(self.notice, idle, arrived);
        if core::mem::replace(&mut self.notice, notice) != notice {
            ui.set_replay_notice(notice_text(notice).into());
        }
        let enabled = !nlms
            && rules::replay_accepted(state, board.soak_active(), board.replay_pending(), mic);
        if ui.get_replay_enabled() != enabled {
            ui.set_replay_enabled(enabled);
        }
    }

    /// Shows the BLE state on the screen when it changes.
    pub fn show_ble(&mut self, ui: &Phase3, board: &impl Board) {
        let status = board.ble_status();
        if self.ble != Some(status.code()) {
            ui.set_ble_text(status.text().into());
            self.ble = Some(status.code());
        }
    }
}

/// Writes the battery line when the gauge reading changed.
pub fn show_battery(ui: &Phase3, board: &impl Board) {
    if let Some(battery) = board.take_battery_change() {
        ui.set_battery_text(battery_text(battery).as_str().into());
    }
}

/// Whether a soak test runs now. It holds the install off, since an update cannot run during a test.
pub fn soak_running(board: &impl Board) -> bool {
    board
        .soak()
        .is_some_and(|(soak, now)| soak.verdict(now) == Verdict::Running)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ota_logic::{UpdateFailure, UpdateState};

    fn view(status: UpdateStatus) -> UpdateView {
        UpdateView {
            status,
            boot: BootInfo {
                version: Version {
                    major: 0,
                    minor: 6,
                    patch: 1,
                },
                slot: 0,
                rolled_back: false,
                rejected: None,
            },
            available: None,
            pending: false,
        }
    }

    const NEXT: Version = Version {
        major: 0,
        minor: 7,
        patch: 2,
    };

    #[test]
    fn update_state_follows_the_status() {
        let table = [
            (UpdateStatus::Idle, UpdateState::Idle),
            (UpdateStatus::Checking, UpdateState::Checking),
            (UpdateStatus::UpToDate, UpdateState::UpToDate),
            (UpdateStatus::Available(NEXT), UpdateState::Available),
            (UpdateStatus::Downloading(42), UpdateState::Downloading(42)),
            (UpdateStatus::Verifying, UpdateState::Verifying),
            (UpdateStatus::Restarting, UpdateState::Restarting),
            (
                UpdateStatus::Failed(UpdateFailure::Network),
                UpdateState::Failed(UpdateFailure::Network),
            ),
            (
                UpdateStatus::Rejected(NEXT),
                UpdateState::Rejected((0, 7, 2)),
            ),
        ];
        for (status, expected) in table {
            assert_eq!(view(status).state(), expected, "{expected:?}");
        }
    }

    #[test]
    fn status_line_texts() {
        let table = [
            (
                Status::Unconfigured,
                None,
                Line::Text("Wi-Fi non configuré"),
            ),
            (Status::Connecting, None, Line::Text("Connexion Wi-Fi")),
            (Status::Fetching, Some(5), Line::Text("Requête HTTPS")),
            (Status::Ready, Some(5), Line::Time(5)),
            (Status::Ready, None, Line::Text("Heure indisponible")),
            (Status::Failed(Failure::Time), Some(7), Line::Time(7)),
            (
                Status::Failed(Failure::Time),
                None,
                Line::Text("Heure indisponible"),
            ),
            (
                Status::Failed(Failure::Radio),
                Some(5),
                Line::Text(RADIO_FAILED),
            ),
            (
                Status::Failed(Failure::Auth),
                None,
                Line::Text(AUTH_REFUSED),
            ),
            (Status::Failed(Failure::Dhcp), None, Line::Text(DHCP_FAILED)),
        ];
        for (status, now, expected) in table {
            assert!(status_line(status, now) == expected, "{status:?} {now:?}");
        }
    }

    #[test]
    fn a_line_shows_text_or_the_paris_time() {
        assert_eq!(Line::Text("abc").text(), "abc");
        let text = Line::Time(1_700_000_000).text().to_string();
        assert_eq!(text.len(), 8);
        assert_eq!(text.matches(':').count(), 2);
    }
}
