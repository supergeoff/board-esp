//! The Wi-Fi menu: the list, the password screen, the update screen and the soak screen.

use alloc::{rc::Rc, vec::Vec};

use slint::{ModelRc, SharedString, VecModel};

use crate::{
    Phase3, WifiRow,
    board::{Board, Command, UpdateStatus},
    credentials::{Credentials, Entry},
    net_state::{Failure, Status},
    networks::{Auth, MAX_NETWORKS, Network},
    ota_logic,
    status_views::{
        AUTH_REFUSED, DHCP_FAILED, Line, RADIO_FAILED, UpdateView, signal_bars, soak_running,
        ssid_text, status_line,
    },
};

/// Screens of the Wi-Fi menu, numbered as the `screen` property of `Phase3`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Main = 0,
    List = 1,
    Password = 2,
    Update = 3,
    Soak = 4,
}

const SCANNING: &str = "Recherche…";
const CONNECTING: &str = "Connexion…";
const BUSY_TEXT: &str = "Occupé, réessayer";
const UNSUPPORTED: &str = "Réseau non pris en charge";
/// Characters of the password shown in the field: the last ones typed. The field is 202 px wide,
/// and the widest printable ASCII glyph (W) is 19.7 px in 20 px Inter: 10 fit, 14 would elide.
const FIELD_CHARS: usize = 10;
/// Wait before the screen trusts a failure it reads without having seen `Connecting`. An attempt
/// that fails at once can end between two frames, so the screen may never read `Connecting`.
const SETTLE_MS: u64 = 1_000;

/// A connection requested from the password screen.
#[derive(Clone, Copy)]
struct Attempt {
    started_ms: u64,
    /// The status `Connecting` has been read at least once, so the statuses after it are its own.
    connecting: bool,
}

/// The result of an attempt for a radio status: `None` while it goes on, `Ok` once the link has an
/// address, `Err` with the text of its failure.
fn attempt_outcome(
    status: Status,
    connecting: bool,
    settled: bool,
) -> Option<Result<(), &'static str>> {
    match status {
        Status::Fetching | Status::Ready | Status::Failed(Failure::Time) if connecting => {
            Some(Ok(()))
        }
        Status::Failed(Failure::Auth) if settled => Some(Err(AUTH_REFUSED)),
        Status::Failed(Failure::Dhcp) if settled => Some(Err(DHCP_FAILED)),
        Status::Failed(Failure::Radio) if settled => Some(Err(RADIO_FAILED)),
        _ => None,
    }
}

/// Wi-Fi menu. The callbacks change this state. `update`, called once per frame, takes the radio
/// results and writes the changes to the Slint properties, so only the loop writes them.
///
/// Credentials typed here stay in `entry` until `Board::request` takes a copy. Nothing logs them.
pub(crate) struct WifiScreen<B: Board> {
    board: Rc<B>,
    /// Time of the current loop turn, set by `App::step` before any callback can run.
    pub(crate) now_ms: u64,
    pub(crate) screen: Screen,
    /// Networks of the last scan. Only the first `count` entries are valid.
    scanned: [Network; MAX_NETWORKS],
    count: usize,
    scanning: bool,
    /// Network picked for the password screen.
    chosen: Option<Network>,
    entry: Entry,
    shown: bool,
    /// Error of the last action. It replaces the notice while it is set.
    error: &'static str,
    /// Status of the update when its last command was refused. The refusal replaces the progress
    /// line while the update keeps this status.
    refused: Option<UpdateStatus>,
    /// Connection requested from the password screen, until its result is known.
    attempt: Option<Attempt>,
    /// Set by a change of the fields above, so that `update` writes them once.
    dirty: bool,
    line: Option<Line>,
    /// The update view that the screen shows, to write it again only when it changes.
    update_seen: Option<UpdateView>,
    /// Refusal of the last soak start or sleep request, shown on the update screen. Empty after an
    /// accepted one.
    action_notice: &'static str,
}

impl<B: Board> WifiScreen<B> {
    // The value is built once at start-up, not in a task frame.
    #[allow(clippy::large_stack_frames)]
    pub(crate) fn new(board: Rc<B>) -> WifiScreen<B> {
        WifiScreen {
            board,
            now_ms: 0,
            screen: Screen::Main,
            action_notice: "",
            // Placeholder for `take_scan`, which overwrites the first `count` entries.
            scanned: [Network::new(b"-", 0, Auth::Open).expect("a one-byte SSID is valid");
                MAX_NETWORKS],
            count: 0,
            scanning: false,
            chosen: None,
            entry: Entry::new(),
            shown: false,
            error: "",
            refused: None,
            attempt: None,
            dirty: true,
            line: None,
            update_seen: None,
        }
    }

    /// Keys reach the password only while no connection runs.
    fn typing(&self) -> bool {
        self.screen == Screen::Password && self.attempt.is_none()
    }

    /// The status line was tapped.
    pub(crate) fn open_list(&mut self) {
        if self.screen == Screen::Main {
            self.screen = Screen::List;
            self.scan();
        }
    }

    /// The « Actualiser » button.
    pub(crate) fn rescan(&mut self) {
        if self.screen == Screen::List {
            self.scan();
        }
    }

    fn scan(&mut self) {
        self.scanning = self.board.request(Command::Scan);
        self.error = if self.scanning { "" } else { BUSY_TEXT };
        self.dirty = true;
    }

    /// A tap on a network row. An open network connects at once, a protected one opens the
    /// password screen, and a network the radio cannot join only shows a message.
    pub(crate) fn pick(&mut self, index: usize) {
        if self.screen != Screen::List || index >= self.count {
            return;
        }
        let network = self.scanned[index];
        self.error = "";
        match network.auth {
            Auth::Open => {
                let accepted = Credentials::new(network.ssid(), b"").is_some_and(|credentials| {
                    self.board
                        .request(Command::Connect(credentials, Auth::Open))
                });
                if accepted {
                    // The status line shows the attempt, and its failure too.
                    self.screen = Screen::Main;
                } else {
                    self.error = BUSY_TEXT;
                }
            }
            Auth::Wpa2 | Auth::Wpa2Wpa3 => {
                self.chosen = Some(network);
                self.entry.clear();
                self.shown = false;
                self.screen = Screen::Password;
            }
            Auth::Wpa3 | Auth::Unsupported => self.error = UNSUPPORTED,
        }
        self.dirty = true;
    }

    /// One character of the on-screen keyboard. Only printable ASCII is kept.
    pub(crate) fn key(&mut self, text: &str) {
        if !self.typing() {
            return;
        }
        let byte = text.chars().next().and_then(|c| u8::try_from(c).ok());
        if let Some(byte) = byte
            && self.entry.push(byte)
        {
            self.error = "";
            self.dirty = true;
        }
    }

    pub(crate) fn erase(&mut self) {
        if self.typing() {
            self.entry.pop();
            self.error = "";
            self.dirty = true;
        }
    }

    pub(crate) fn toggle_shown(&mut self) {
        if self.screen == Screen::Password {
            self.shown = !self.shown;
            self.dirty = true;
        }
    }

    /// « Connecter ». A refused request keeps the screen and the typed text.
    pub(crate) fn connect(&mut self) {
        if !self.typing() || !self.entry.can_connect(true) {
            return;
        }
        let Some(network) = self.chosen else {
            return;
        };
        let Some(credentials) = Credentials::new(network.ssid(), self.entry.as_bytes()) else {
            return;
        };
        if self
            .board
            .request(Command::Connect(credentials, network.auth))
        {
            self.attempt = Some(Attempt {
                started_ms: self.now_ms,
                connecting: false,
            });
            self.error = "";
        } else {
            self.error = BUSY_TEXT;
        }
        self.dirty = true;
    }

    /// « Retour » on the list, « Annuler » on the password screen, « Retour » on the update screen.
    /// Nothing on the main screen. « Annuler » works during an attempt too: the attempt is no longer
    /// followed here, and the status line shows its outcome.
    pub(crate) fn cancel(&mut self) {
        match self.screen {
            Screen::List => self.screen = Screen::Main,
            Screen::Password => {
                self.entry.clear();
                self.shown = false;
                self.attempt = None;
                self.screen = Screen::Main;
            }
            Screen::Update => {
                self.screen = Screen::List;
                self.refused = None;
            }
            Screen::Main | Screen::Soak => return,
        }
        self.error = "";
        self.dirty = true;
    }

    /// « Oublier » erases the saved network. The status line then shows « Wi-Fi non configuré ».
    pub(crate) fn forget(&mut self) {
        if self.screen == Screen::List {
            self.error = if self.board.request(Command::Forget) {
                ""
            } else {
                BUSY_TEXT
            };
            self.dirty = true;
        }
    }

    /// « Mise à jour » on the list: opens the update screen.
    pub(crate) fn open_update(&mut self) {
        if self.screen == Screen::List {
            self.screen = Screen::Update;
            self.error = "";
            self.refused = None;
            self.action_notice = "";
            self.dirty = true;
        }
    }

    /// « Rechercher » and « Installer » on the update screen.
    pub(crate) fn check_update(&mut self) {
        self.update_request(Command::CheckUpdate);
    }

    pub(crate) fn install(&mut self) {
        self.update_request(Command::Install);
    }

    /// Sends an update command. A refusal before the network time is known gives the failure that
    /// the update reports for the same case, and a refusal while the radio is busy gives « Occupé ».
    /// The refusal keeps the status that the update has at that moment, see `write`.
    fn update_request(&mut self, command: Command) {
        if self.screen != Screen::Update {
            return;
        }
        self.error = "";
        self.refused = None;
        if !self.board.request(command) {
            self.error = if self.board.network_status() == Status::Ready {
                BUSY_TEXT
            } else {
                ota_logic::failure_text(ota_logic::UpdateFailure::NotReady)
            };
            self.refused = Some(self.board.update_status());
        }
        self.dirty = true;
    }

    /// « Retour » on the update screen: back to the list.
    pub(crate) fn close_update(&mut self) {
        if self.screen == Screen::Update {
            self.cancel();
        }
    }

    /// « Essai 10 min » on the update screen. A refusal keeps the screen and shows its text, a start
    /// opens the soak screen.
    pub(crate) fn soak_start(&mut self) {
        if self.screen != Screen::Update {
            return;
        }
        match self.board.soak_start() {
            Ok(()) => {
                self.action_notice = "";
                self.screen = Screen::Soak;
            }
            Err(refusal) => self.action_notice = refusal.text(),
        }
        self.dirty = true;
    }

    /// Shows `text` in the action notice of the update screen.
    pub(crate) fn show_notice(&mut self, text: &'static str) {
        self.action_notice = text;
        self.dirty = true;
    }

    /// « Veille » on the update screen: asks for a deep sleep.
    pub(crate) fn sleep(&mut self) {
        if self.screen != Screen::Update {
            return;
        }
        self.action_notice = match self.board.request_sleep(false) {
            Ok(()) => "",
            Err(blocker) => blocker.text(),
        };
        self.dirty = true;
    }

    /// « Arrêter » on the soak screen while the test runs.
    pub(crate) fn soak_stop(&mut self) {
        if self.screen == Screen::Soak {
            self.board.soak_stop();
        }
    }

    /// « Fermer » on the soak screen once the test has an outcome: back to the update screen.
    pub(crate) fn soak_close(&mut self) {
        if self.screen == Screen::Soak {
            self.board.soak_clear();
            self.screen = Screen::Update;
            self.dirty = true;
        }
    }

    /// Called once per frame: takes the scan result, follows the attempt, then writes the changes.
    pub(crate) fn update(&mut self, ui: &Phase3) {
        if let Some(count) = self.board.take_scan(&mut self.scanned) {
            self.count = count;
            self.scanning = false;
            self.dirty = true;
            // The list model changes only with a scan result, not with each frame of an update.
            ui.set_networks(self.rows());
        }
        let status = self.board.network_status();
        self.settle(status);
        let line = status_line(status, self.board.now_unix());
        if self.line != Some(line) {
            self.line = Some(line);
            ui.set_status_text(line.text());
        }
        let view = UpdateView::now(&*self.board);
        if self.dirty || self.update_seen != Some(view) {
            self.dirty = false;
            self.update_seen = Some(view);
            self.write(ui, view);
        }
    }

    /// Follows the attempt from the password screen. Its result is a status read after `Connecting`:
    /// `Fetching` or `Ready` means the link has an address, and a failure means the attempt failed.
    /// A failure is also taken once `SETTLE_MS` has passed without `Connecting`.
    fn settle(&mut self, status: Status) {
        let now_ms = self.now_ms;
        let Some(attempt) = self.attempt.as_mut() else {
            return;
        };
        if status == Status::Connecting {
            attempt.connecting = true;
        }
        let settled = attempt.connecting || now_ms.saturating_sub(attempt.started_ms) >= SETTLE_MS;
        let Some(outcome) = attempt_outcome(status, attempt.connecting, settled) else {
            return;
        };
        self.attempt = None;
        self.dirty = true;
        match outcome {
            Ok(()) => {
                // The typed network is saved now, so the screen closes.
                self.entry.clear();
                self.shown = false;
                self.screen = Screen::Main;
                self.error = "";
            }
            Err(text) => self.error = text,
        }
    }

    fn write(&self, ui: &Phase3, view: UpdateView) {
        ui.set_screen(self.screen as i32);
        ui.set_network_name(self.chosen.as_ref().map(ssid_text).unwrap_or_default());
        ui.set_notice_text(self.notice().into());
        ui.set_error_text(self.error.into());
        ui.set_password_text(self.password_text());
        ui.set_password_shown(self.shown);
        ui.set_connect_enabled(self.entry.can_connect(true));
        self.write_update(ui, view);
    }

    /// The update screen and its banner.
    fn write_update(&self, ui: &Phase3, view: UpdateView) {
        ui.set_update_banner(view.banner().as_str().into());
        ui.set_update_version(view.version_line().as_str().into());
        ui.set_update_latest(view.latest_line().as_str().into());
        let (progress, failed): (SharedString, bool) = if self.refusal_shown(view) {
            (self.error.into(), true)
        } else {
            let (line, failed) = view.progress_line();
            (line.as_str().into(), failed)
        };
        ui.set_update_progress(progress);
        ui.set_update_failed(failed);
        let notice = if view.boot.rolled_back {
            "Dernière installation annulée"
        } else {
            ""
        };
        ui.set_update_notice(notice.into());
        ui.set_install_enabled(view.installable() && !soak_running(&*self.board));
        ui.set_action_notice(self.action_notice.into());
    }

    /// True while the refusal of the last update command is the progress text. It holds until the
    /// update leaves the status that it had when the command was refused.
    fn refusal_shown(&self, view: UpdateView) -> bool {
        !self.error.is_empty() && self.refused == Some(view.status)
    }

    fn rows(&self) -> ModelRc<WifiRow> {
        let rows: Vec<WifiRow> = self.scanned[..self.count]
            .iter()
            .map(|network| WifiRow {
                name: ssid_text(network),
                bars: signal_bars(network.rssi),
                locked: network.auth != Auth::Open,
            })
            .collect();
        ModelRc::new(VecModel::from(rows))
    }

    /// Notice under the title: the scan or the connection in progress.
    fn notice(&self) -> &'static str {
        match self.screen {
            Screen::List if self.scanning => SCANNING,
            Screen::Password if self.attempt.is_some() => CONNECTING,
            _ => "",
        }
    }

    /// The last characters typed, as dots unless the password is shown.
    fn password_text(&self) -> SharedString {
        let typed = self.entry.as_bytes();
        let visible = &typed[typed.len().saturating_sub(FIELD_CHARS)..];
        if self.shown {
            SharedString::from(core::str::from_utf8(visible).unwrap_or(""))
        } else {
            SharedString::from("●".repeat(visible.len()).as_str())
        }
    }
}
