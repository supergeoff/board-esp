//! The simulated board: the network, the update, the battery, the sleep and the ten-minute test
//! run on timelines driven by `advance`. It needs no browser, so the tests below run on the Mac.
//!
//! The state machines move only through `advance(now_ms, unix)`. Each step of a chain is dated
//! from the end of the previous one, so one late call finishes everything that came due.

use std::{cell::RefCell, rc::Rc};

use board_model::{
    ble_logic::BleStatus,
    board::{Board, BootInfo, Command, ReplayNotice, StorageState, UpdateStatus, Work},
    mic,
    net_state::{Effect, Event, Kind, Phase, Status},
    networks::{Auth, MAX_NETWORKS, Network},
    ota_logic::UpdateFailure,
    power_logic::{self, Battery, Blocker},
    release::Version,
    rules::{self, SleepInputs},
    soak_logic::{self, Outcome, Refusal, Soak, Verdict},
};

use crate::recorder::{Recorder, Sound};

/// Password that the simulated protected networks accept.
pub const PASSWORD: &str = "demo1234";

const SCAN_MS: u64 = 500;
const CONNECT_MS: u64 = 1_000;
const TIME_MS: u64 = 700;
const CHECK_MS: u64 = 1_000;
const DOWNLOAD_MS: u64 = 10_000;
const VERIFY_MS: u64 = 500;
const RESTART_MS: u64 = 1_000;
/// One audio cycle of the ten-minute test: 5 s of recording, 5 s for each channel, then the beep
/// and its pause (see `src/bin/main/soak.rs`).
const AUDIO_CYCLE_MS: u64 = 16_000;
/// A failing download stops half way.
const FAIL_AT_MS: u64 = DOWNLOAD_MS / 2;

const START: Version = Version {
    major: 0,
    minor: 6,
    patch: 1,
};
const NEXT: Version = Version {
    major: 0,
    minor: 7,
    patch: 0,
};

/// The fictitious networks: name, signal in dBm, security, channel. The channel only serves the
/// comparison with the emulator, which takes it on its command line.
const NETWORKS: [(&str, i8, Auth, u8); 3] = [
    ("demo", -50, Auth::Open, 6),
    ("Voisin", -70, Auth::Wpa2, 1),
    ("Bureau", -75, Auth::Wpa3, 11),
];

/// What the board keeps across a restart. The page keeps it across a reload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub volume: u8,
    /// The name of the joined network. The password is never kept.
    pub network: Option<String>,
    pub version: Version,
    pub slot: u8,
    pub rolled_back: bool,
    pub rejected: Option<Version>,
}

impl Default for Saved {
    fn default() -> Saved {
        Saved {
            volume: board_model::volume::INITIAL,
            network: None,
            version: START,
            slot: 0,
            rolled_back: false,
            rejected: None,
        }
    }
}

/// How the simulated update behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    UpToDate,
    NewVersion,
    DownloadFails,
    RolledBack,
}

/// A network step that takes time.
enum Job {
    Scan,
    /// `password` is `None` for the saved network, which was accepted once.
    Connect {
        ssid: Vec<u8>,
        password: Option<Vec<u8>>,
    },
    Time,
    Check,
}

struct Install {
    start_ms: u64,
    fails: bool,
    rolls_back: bool,
    applied: bool,
}

struct Gauge {
    present: bool,
    percent: u8,
    usb: bool,
}

struct Sim {
    saved: Saved,
    booted: BootInfo,
    now_ms: u64,
    unix: u64,
    phase: Phase,
    job: Option<(u64, Job)>,
    joining: Option<String>,
    /// The typed network and password of a join in progress, dropped as it starts.
    typed: Option<(Vec<u8>, Vec<u8>)>,
    /// When the failed join of a saved network is tried again.
    retry: Option<u64>,
    /// The automatic update check ran once in this boot.
    auto_checked: bool,
    scanned: Option<Vec<Network>>,
    scenario: Scenario,
    status: UpdateStatus,
    available: Option<Version>,
    install: Option<Install>,
    battery: Gauge,
    reported: Option<Battery>,
    ble: bool,
    sleep: Option<bool>,
    soak: Option<Soak>,
    soak_requests: u64,
    soak_cycles: u64,
    recorder: Recorder,
}

impl Sim {
    fn new(saved: Saved, clip: Option<Vec<u8>>, now_ms: u64) -> Sim {
        let booted = BootInfo {
            version: saved.version,
            slot: saved.slot,
            rolled_back: saved.rolled_back,
            rejected: saved.rejected,
        };
        let mut sim = Sim {
            booted,
            now_ms,
            unix: 0,
            phase: Phase::Unconfigured,
            job: None,
            joining: None,
            typed: None,
            retry: None,
            auto_checked: false,
            scanned: None,
            scenario: Scenario::UpToDate,
            status: UpdateStatus::Idle,
            available: None,
            install: None,
            battery: Gauge {
                present: true,
                percent: 80,
                usb: true,
            },
            reported: None,
            ble: false,
            sleep: None,
            soak: None,
            soak_requests: 0,
            soak_cycles: 0,
            recorder: Recorder::new(clip),
            saved,
        };
        let saved = sim.saved.network.is_some();
        sim.fire(Event::Boot { saved }, now_ms);
        sim
    }

    /// Moves the network state machine and runs the effect it asks for.
    fn fire(&mut self, event: Event, at: u64) {
        let (phase, effect) = self.phase.next(event);
        // As in the firmware, only a change of phase drops the pending retry.
        if phase != self.phase {
            self.retry = None;
        }
        self.phase = phase;
        if let Some(effect) = effect {
            self.run_effect(effect, at);
        }
    }

    fn run_effect(&mut self, effect: Effect, at: u64) {
        match effect {
            Effect::Scan => self.job = Some((at + SCAN_MS, Job::Scan)),
            Effect::FetchTime => self.job = Some((at + TIME_MS, Job::Time)),
            Effect::Save => {
                self.saved.network = self.joining.take();
                self.fire(Event::Saved, at);
            }
            Effect::Erase => {
                self.saved.network = None;
                self.fire(Event::Erased, at);
            }
            Effect::Connect { screen } => self.start_attempt(screen, at),
            Effect::RetryIn(seconds) => self.retry = Some(at + u64::from(seconds) * 1_000),
            // The hourly refresh never comes within a session of the page.
            Effect::Disconnect | Effect::RefreshIn(_) => {}
        }
    }

    /// Schedules an attempt: the typed network with its password, or the saved one without.
    fn start_attempt(&mut self, screen: bool, at: u64) {
        let (ssid, password) = match self.typed.take() {
            Some((ssid, password)) if screen => (ssid, Some(password)),
            _ => match self.saved.network.clone() {
                Some(name) => (name.into_bytes(), None),
                None => return,
            },
        };
        self.job = Some((at + CONNECT_MS, Job::Connect { ssid, password }));
    }

    fn busy(&self) -> bool {
        self.job.is_some() || self.install.is_some()
    }

    fn work(&self) -> Option<Work> {
        match (&self.job, &self.install) {
            (_, Some(_)) | (Some((_, Job::Check)), _) => Some(Work::Update),
            (Some((_, Job::Connect { .. } | Job::Time)), _) => Some(Work::Join),
            _ => None,
        }
    }

    fn request(&mut self, command: Command) -> bool {
        let status = self.phase.status();
        if !rules::command_accepted(true, self.busy(), status, &command) {
            return false;
        }
        match command {
            Command::Scan => self.fire(Event::Command(Kind::Scan), self.now_ms),
            Command::Connect(credentials, _) => self.start_join(&credentials),
            Command::Forget => {
                self.fire(Event::Command(Kind::Forget), self.now_ms);
            }
            Command::CheckUpdate => {
                self.status = UpdateStatus::Checking;
                self.job = Some((self.now_ms + CHECK_MS, Job::Check));
            }
            Command::Install => return self.start_install(),
            Command::SoakTime => {}
        }
        true
    }

    fn start_join(&mut self, credentials: &board_model::credentials::Credentials) {
        let ssid = credentials.ssid().to_vec();
        self.joining = Some(String::from_utf8_lossy(&ssid).into_owned());
        self.typed = Some((ssid, credentials.password().to_vec()));
        self.fire(Event::Command(Kind::Connect), self.now_ms);
    }

    fn start_install(&mut self) -> bool {
        if self.available.is_none() {
            return false;
        }
        self.install = Some(Install {
            start_ms: self.now_ms,
            fails: self.scenario == Scenario::DownloadFails,
            rolls_back: self.scenario == Scenario::RolledBack,
            applied: false,
        });
        self.status = UpdateStatus::Downloading(0);
        true
    }

    fn advance(&mut self, now_ms: u64, unix: u64) {
        self.now_ms = self.now_ms.max(now_ms);
        self.unix = unix;
        while let Some((at, is_retry)) = self.next_due() {
            if is_retry {
                self.retry = None;
                self.fire(Event::Timer, at);
            } else if let Some((_, job)) = self.job.take() {
                self.finish(job, at);
            }
        }
        self.run_install();
        self.run_soak();
        self.recorder.advance(self.now_ms, self.saved.volume);
    }

    /// The earliest step that is due now, and whether it is the retry. The retry waits for a
    /// running job, so that it never overwrites it.
    fn next_due(&self) -> Option<(u64, bool)> {
        let job = self.job.as_ref().map(|(at, _)| (*at, false));
        let retry = self
            .retry
            .filter(|_| self.job.is_none())
            .map(|at| (at, true));
        [job, retry]
            .into_iter()
            .flatten()
            .filter(|(at, _)| *at <= self.now_ms)
            .min_by_key(|(at, _)| *at)
    }

    fn finish(&mut self, job: Job, at: u64) {
        match job {
            Job::Scan => self.scanned = Some(listed_networks()),
            Job::Connect { ssid, password } => {
                let event = join_outcome(&ssid, password.as_deref());
                self.fire(event, at);
            }
            Job::Time => {
                self.fire(Event::TimeOk, at);
                self.start_auto_check(at);
            }
            Job::Check => self.finish_check(),
        }
    }

    /// Once the time is known, the board looks for an update by itself, once per boot.
    fn start_auto_check(&mut self, at: u64) {
        if self.phase == Phase::Ready && !self.auto_checked {
            self.auto_checked = true;
            self.status = UpdateStatus::Checking;
            self.job = Some((at + CHECK_MS, Job::Check));
        }
    }

    fn finish_check(&mut self) {
        let latest = match self.scenario {
            Scenario::UpToDate => self.booted.version,
            _ => NEXT,
        };
        let offered = rules::update_offered(latest, self.booted.version, self.booted.rejected);
        self.available = offered.then_some(latest);
        self.status = if self.booted.rejected == Some(latest) {
            UpdateStatus::Rejected(latest)
        } else if offered {
            UpdateStatus::Available(latest)
        } else {
            UpdateStatus::UpToDate
        };
    }

    /// The install is a function of the time since its start, so a long gap lands in the right stage.
    fn run_install(&mut self) {
        let Some(install) = self.install.as_mut() else {
            return;
        };
        let elapsed = self.now_ms.saturating_sub(install.start_ms);
        if install.fails && elapsed >= FAIL_AT_MS {
            self.status = UpdateStatus::Failed(UpdateFailure::Network);
            self.install = None;
            return;
        }
        self.status = install_status(elapsed);
        if elapsed >= DOWNLOAD_MS + VERIFY_MS && !install.applied {
            install.applied = true;
            let rolls_back = install.rolls_back;
            self.apply_install(rolls_back);
        }
    }

    fn apply_install(&mut self, rolls_back: bool) {
        if rolls_back {
            self.saved.rolled_back = true;
            self.saved.rejected = Some(NEXT);
        } else {
            self.saved.version = NEXT;
            self.saved.slot = 1 - self.saved.slot;
            self.saved.rolled_back = false;
            self.saved.rejected = None;
        }
    }

    fn restart_due(&self) -> bool {
        self.install.as_ref().is_some_and(|install| {
            self.now_ms.saturating_sub(install.start_ms) >= DOWNLOAD_MS + VERIFY_MS + RESTART_MS
        })
    }

    /// A tone is played when the rules of the audio path allow it.
    fn play(&mut self, level: u8) {
        if rules::check_tone(level, true, self.recorder.state()).is_ok() {
            // A full queue refuses the tone, which then leaves no trace.
            let _ = self.recorder.tone(level, self.now_ms);
        }
    }

    /// "Relire" starts under the rules of the board. The clip is read at once, since the
    /// simulation has no flash to wait for.
    fn request_replay(&mut self) {
        let accepted = rules::replay_accepted(
            self.recorder.storage(),
            self.soak_active(),
            false,
            self.recorder.state(),
        );
        if accepted {
            self.recorder.replay(self.now_ms, self.saved.volume);
        }
    }

    fn blocker(&self) -> Option<Blocker> {
        power_logic::blocker(rules::activity(SleepInputs {
            update: self.status,
            work: self.work(),
            self_test: false,
            mic: self.recorder.state(),
            replay_pending: false,
            tone: self.recorder.tone_active(self.now_ms),
            campaign: false,
            soak: self.soak_active(),
        }))
    }

    fn soak_active(&self) -> bool {
        self.soak.is_some_and(|soak| !soak.finished(self.now_ms))
    }

    fn soak_start(&mut self) -> Result<(), Refusal> {
        let wifi_ready = self.phase.status() == Status::Ready;
        soak_logic::check_start(
            false,
            self.busy() || self.soak_active(),
            wifi_ready,
            self.ble,
        )?;
        self.soak = Some(Soak::new(self.now_ms, 0, 0));
        self.soak_requests = 0;
        self.soak_cycles = 0;
        Ok(())
    }

    /// Counts what a running test would: a request every 15 s, and the state of the phone.
    fn run_soak(&mut self) {
        let (now, ble) = (self.now_ms, self.ble);
        let Some(soak) = self.soak.as_mut() else {
            return;
        };
        if !soak.finished(now) {
            soak.observe_ble(ble);
        }
        if soak.verdict(now) == Verdict::Failed {
            return;
        }
        // The elapsed time stops at the deadline and at a stop, so a late call catches up to there.
        let due = soak.elapsed_ms(now) / soak_logic::REQUEST_PERIOD_MS;
        for _ in self.soak_requests..due {
            soak.record_request(Outcome::Ok);
        }
        self.soak_requests = due;
        // The cycles use the microphone and the speaker, which the test does not drive here: they
        // are counted at the period of the board.
        let cycles = soak.elapsed_ms(now) / AUDIO_CYCLE_MS;
        for _ in self.soak_cycles..cycles {
            soak.cycle_done();
        }
        self.soak_cycles = cycles;
    }

    fn battery_now(&self) -> Battery {
        if self.battery.present {
            Battery::Present {
                percent: self.battery.percent,
                charging: self.battery.usb,
            }
        } else {
            Battery::Absent
        }
    }

    fn take_battery_change(&mut self) -> Option<Battery> {
        let now = self.battery_now();
        (self.reported.replace(now) != Some(now)).then_some(now)
    }

    fn confirm_sleep(&mut self) -> Option<Result<(), Blocker>> {
        self.sleep?;
        let blocker = self.blocker();
        let mut automatic = false;
        if blocker.is_some() {
            automatic = self.sleep.take() == Some(true);
        }
        rules::confirm_sleep(blocker, automatic)
    }
}

fn listed_networks() -> Vec<Network> {
    NETWORKS
        .iter()
        .filter_map(|(name, rssi, auth, _)| Network::new(name.as_bytes(), *rssi, *auth))
        .collect()
}

/// What the access point answers to an attempt. The saved network, which has no password at
/// hand, was accepted once and is accepted again.
fn join_outcome(ssid: &[u8], password: Option<&[u8]>) -> Event {
    let Some((_, _, auth, _)) = NETWORKS.iter().find(|(name, ..)| name.as_bytes() == ssid) else {
        return Event::DhcpFailed;
    };
    match (auth, password) {
        (Auth::Open, _) | (_, None) => Event::IpUp,
        (_, Some(typed)) if typed == PASSWORD.as_bytes() => Event::IpUp,
        _ => Event::AuthFailed,
    }
}

fn install_status(elapsed: u64) -> UpdateStatus {
    if elapsed >= DOWNLOAD_MS + VERIFY_MS {
        UpdateStatus::Restarting
    } else if elapsed >= DOWNLOAD_MS {
        UpdateStatus::Verifying
    } else {
        // Reaches 100 a little before the end of the download.
        UpdateStatus::Downloading((elapsed * 100 / (DOWNLOAD_MS - 100)).min(100) as u8)
    }
}

/// The simulated board. A clone shares the state, so the screens and the page see the same board.
#[derive(Clone)]
pub struct SimBoard(Rc<RefCell<Sim>>);

impl SimBoard {
    /// A board that just started from `saved`. A saved network is joined again.
    pub fn new(saved: Saved, now_ms: u64) -> SimBoard {
        SimBoard::with_clip(saved, None, now_ms)
    }

    /// As `new`, with the clip that the board kept: the file as it was written.
    pub fn with_clip(saved: Saved, clip: Option<Vec<u8>>, now_ms: u64) -> SimBoard {
        SimBoard(Rc::new(RefCell::new(Sim::new(saved, clip, now_ms))))
    }

    /// Moves every timeline to `now_ms`. `unix` is the computer clock, in seconds.
    pub fn advance(&self, now_ms: u64, unix: u64) {
        self.0.borrow_mut().advance(now_ms, unix);
    }

    pub fn saved(&self) -> Saved {
        self.0.borrow().saved.clone()
    }

    pub fn set_battery(&self, present: bool, percent: u8, usb: bool) {
        self.0.borrow_mut().battery = Gauge {
            present,
            percent: percent.min(100),
            usb,
        };
    }

    pub fn set_ble(&self, connected: bool) {
        self.0.borrow_mut().ble = connected;
    }

    pub fn set_scenario(&self, scenario: Scenario) {
        self.0.borrow_mut().scenario = scenario;
    }

    /// The page has a microphone, or lost it. Losing it cancels a take in progress.
    pub fn set_mic(&self, available: bool) {
        let mut sim = self.0.borrow_mut();
        if available {
            sim.recorder.enable();
        } else {
            sim.recorder.disable();
        }
    }

    /// A block of the browser's capture, mono, at `rate` Hz.
    pub fn push_capture(&self, block: &[f32], rate: u32) {
        self.0.borrow_mut().recorder.push(block, rate);
    }

    /// A take is recording: the page captures only then.
    pub fn capturing(&self) -> bool {
        self.mic_state() == Some(mic::State::Recording)
    }

    /// The next thing to do with the speaker.
    pub fn take_sound(&self) -> Option<Sound> {
        self.0.borrow_mut().recorder.take_sound()
    }

    /// The clip that the last finished take made, once.
    pub fn take_clip_change(&self) -> Option<Vec<u8>> {
        self.0.borrow_mut().recorder.take_clip_change()
    }

    /// The clip that the board keeps.
    pub fn clip(&self) -> Option<Vec<u8>> {
        self.0.borrow().recorder.clip()
    }

    /// The install ended in a restart, which the page performs by building a new board.
    pub fn restart_due(&self) -> bool {
        self.0.borrow().restart_due()
    }
}

impl Board for SimBoard {
    fn request(&self, command: Command) -> bool {
        self.0.borrow_mut().request(command)
    }

    fn network_status(&self) -> Status {
        self.0.borrow().phase.status()
    }

    fn take_scan(&self, out: &mut [Network; MAX_NETWORKS]) -> Option<usize> {
        let found = self.0.borrow_mut().scanned.take()?;
        out[..found.len()].copy_from_slice(&found);
        Some(found.len())
    }

    fn available(&self) -> Option<Version> {
        self.0.borrow().available
    }

    fn now_unix(&self) -> Option<u64> {
        let sim = self.0.borrow();
        (sim.phase.status() == Status::Ready).then_some(sim.unix)
    }

    fn update_status(&self) -> UpdateStatus {
        self.0.borrow().status
    }

    fn boot_info(&self) -> BootInfo {
        self.0.borrow().booted
    }

    fn awaiting_verdict(&self) -> bool {
        false
    }

    fn play(&self, level: u8) {
        self.0.borrow_mut().play(level);
    }

    fn set_volume(&self, level: u8) {
        let mut sim = self.0.borrow_mut();
        sim.saved.volume = level;
        if level == 0 {
            let now = sim.now_ms;
            sim.recorder.mute(now);
        }
    }

    fn mic_press(&self) -> bool {
        let mut sim = self.0.borrow_mut();
        let (now, from_test) = (sim.now_ms, sim.soak_active());
        sim.recorder.press(now, from_test)
    }

    fn mic_end(&self, released: bool) {
        let mut sim = self.0.borrow_mut();
        let (now, level) = (sim.now_ms, sim.saved.volume);
        sim.recorder.end(released, now, level);
    }

    fn mic_state(&self) -> Option<mic::State> {
        self.0.borrow().recorder.state()
    }

    fn storage(&self) -> StorageState {
        self.0.borrow().recorder.storage()
    }

    fn take_replay_notice(&self) -> ReplayNotice {
        self.0.borrow_mut().recorder.take_notice()
    }

    fn replay_pending(&self) -> bool {
        false
    }

    fn request_replay(&self) {
        self.0.borrow_mut().request_replay();
    }

    fn take_battery_change(&self) -> Option<Battery> {
        self.0.borrow_mut().take_battery_change()
    }

    fn on_battery(&self) -> bool {
        let sim = self.0.borrow();
        power_logic::runs_on_battery(sim.battery.present, sim.battery.usb)
    }

    fn sleep_blocker(&self) -> Option<Blocker> {
        self.0.borrow().blocker()
    }

    fn request_sleep(&self, automatic: bool) -> Result<(), Blocker> {
        let mut sim = self.0.borrow_mut();
        match sim.blocker() {
            Some(blocker) => Err(blocker),
            None => {
                sim.sleep = Some(automatic);
                Ok(())
            }
        }
    }

    fn sleep_requested(&self) -> bool {
        self.0.borrow().sleep.is_some()
    }

    fn confirm_sleep(&self) -> Option<Result<(), Blocker>> {
        self.0.borrow_mut().confirm_sleep()
    }

    fn soak_start(&self) -> Result<(), Refusal> {
        self.0.borrow_mut().soak_start()
    }

    fn soak_stop(&self) {
        let mut sim = self.0.borrow_mut();
        let now = sim.now_ms;
        if let Some(soak) = sim.soak.as_mut() {
            soak.stop(now);
        }
    }

    fn soak_clear(&self) {
        let mut sim = self.0.borrow_mut();
        if !sim.soak_active() {
            sim.soak = None;
        }
    }

    fn soak_active(&self) -> bool {
        self.0.borrow().soak_active()
    }

    fn soak(&self) -> Option<(Soak, u64)> {
        let sim = self.0.borrow();
        sim.soak.map(|soak| (soak, sim.now_ms))
    }

    fn ble_status(&self) -> BleStatus {
        if self.0.borrow().ble {
            BleStatus::Connected
        } else {
            BleStatus::Advertising
        }
    }
}

#[cfg(test)]
mod tests {
    use board_model::{
        board::{Board, Command, UpdateStatus},
        credentials::Credentials,
        net_state::{Failure, Status},
        networks::{Auth, MAX_NETWORKS, Network},
        soak_logic::{Refusal, Verdict},
    };

    use super::*;

    fn board() -> SimBoard {
        SimBoard::new(Saved::default(), 0)
    }

    fn connect(board: &SimBoard, ssid: &[u8], password: &[u8], auth: Auth) -> bool {
        board.request(Command::Connect(
            Credentials::new(ssid, password).unwrap(),
            auth,
        ))
    }

    fn ready_on_demo(board: &SimBoard, at: u64) {
        assert!(connect(board, b"demo", b"", Auth::Open));
        // Joined, timed, and the automatic update check over.
        board.advance(at + 2_700, 1_000);
        assert_eq!(board.network_status(), Status::Ready);
    }

    fn check_update(board: &SimBoard, scenario: Scenario, at: u64) {
        board.set_scenario(scenario);
        assert!(board.request(Command::CheckUpdate));
        board.advance(at + 1_000, 1_000);
    }

    #[test]
    fn the_installed_version_is_the_version_of_the_firmware() {
        let manifest = include_str!("../../Cargo.toml");
        let text = manifest
            .lines()
            .find_map(|line| line.strip_prefix("version"))
            .and_then(|rest| rest.split('"').nth(1))
            .expect("the package version");
        assert_eq!(Version::parse(text.as_bytes()), Some(START));
    }

    #[test]
    fn scan_lists_three_networks() {
        let board = board();
        assert!(board.request(Command::Scan));
        board.advance(499, 1_000);
        let mut out = [Network::new(b"x", 0, Auth::Open).unwrap(); MAX_NETWORKS];
        assert_eq!(board.take_scan(&mut out), None);
        board.advance(500, 1_000);
        assert_eq!(board.take_scan(&mut out), Some(3));
        let names: Vec<&[u8]> = out[..3].iter().map(Network::ssid).collect();
        assert_eq!(names, [&b"demo"[..], b"Voisin", b"Bureau"]);
        assert_eq!(out[1].auth, Auth::Wpa2);
        assert_eq!(board.take_scan(&mut out), None);
    }

    #[test]
    fn open_network_gives_the_time() {
        let board = board();
        assert!(connect(&board, b"demo", b"", Auth::Open));
        assert_eq!(board.network_status(), Status::Connecting);
        board.advance(1_000, 1_234);
        assert_eq!(board.network_status(), Status::Fetching);
        assert_eq!(board.now_unix(), None);
        board.advance(1_699, 1_234);
        assert_eq!(board.now_unix(), None);
        board.advance(1_700, 1_234);
        assert_eq!(board.network_status(), Status::Ready);
        assert_eq!(board.now_unix(), Some(1_234));
    }

    #[test]
    fn wrong_password_is_refused() {
        let board = board();
        assert!(connect(&board, b"Voisin", b"wrongpass1", Auth::Wpa2));
        board.advance(1_000, 1_000);
        assert_eq!(board.network_status(), Status::Failed(Failure::Auth));
        assert_eq!(board.saved().network, None);
    }

    #[test]
    fn right_password_saves_only_the_name() {
        let board = board();
        assert!(connect(&board, b"Voisin", b"demo1234", Auth::Wpa2));
        board.advance(1_700, 1_000);
        assert_eq!(board.network_status(), Status::Ready);
        let saved = board.saved();
        assert_eq!(saved.network.as_deref(), Some("Voisin"));
        assert!(!format!("{saved:?}").contains("demo1234"));
    }

    #[test]
    fn forget_clears_the_network() {
        let board = board();
        ready_on_demo(&board, 0);
        assert!(board.request(Command::Forget));
        assert_eq!(board.network_status(), Status::Unconfigured);
        assert_eq!(board.saved().network, None);
        assert_eq!(board.now_unix(), None);
    }

    #[test]
    fn restart_keeps_network_and_version() {
        let board = board();
        ready_on_demo(&board, 0);
        let saved = board.saved();
        let again = SimBoard::new(saved.clone(), 0);
        assert_eq!(again.network_status(), Status::Connecting);
        again.advance(1_700, 2_000);
        assert_eq!(again.network_status(), Status::Ready);
        assert_eq!(again.saved(), saved);
        assert_eq!(again.boot_info().version, START);
    }

    #[test]
    fn download_progresses_to_a_restart() {
        let board = board();
        ready_on_demo(&board, 0);
        check_update(&board, Scenario::NewVersion, 2_700);
        assert_eq!(board.update_status(), UpdateStatus::Available(NEXT));
        assert_eq!(board.available(), Some(NEXT));
        assert!(board.request(Command::Install));
        let start = 3_700;
        let mut last = 0;
        let mut seen_full = false;
        for at in (start..start + 11_500).step_by(100) {
            board.advance(at, 1_000);
            if let UpdateStatus::Downloading(percent) = board.update_status() {
                assert!(percent >= last, "progress went back");
                last = percent;
                seen_full |= percent == 100;
            }
        }
        assert!(seen_full);
        assert!(!board.restart_due());
        board.advance(start + 11_500, 1_000);
        assert_eq!(board.update_status(), UpdateStatus::Restarting);
        assert!(board.restart_due());
        let saved = board.saved();
        assert_eq!((saved.version, saved.slot), (NEXT, 1));
        assert!(!saved.rolled_back);
    }

    #[test]
    fn failed_download_keeps_the_version() {
        let board = board();
        ready_on_demo(&board, 0);
        check_update(&board, Scenario::DownloadFails, 2_700);
        assert!(board.request(Command::Install));
        board.advance(30_000, 1_000);
        assert!(matches!(board.update_status(), UpdateStatus::Failed(_)));
        assert!(!board.restart_due());
        assert_eq!(board.saved().version, START);
        assert_eq!(board.saved().slot, 0);
    }

    #[test]
    fn rolled_back_install_is_rejected_next_time() {
        let board = board();
        ready_on_demo(&board, 0);
        check_update(&board, Scenario::RolledBack, 2_700);
        assert!(board.request(Command::Install));
        board.advance(3_700 + 11_500, 1_000);
        assert!(board.restart_due());
        let saved = board.saved();
        assert!(saved.rolled_back);
        assert_eq!(saved.rejected, Some(NEXT));
        assert_eq!((saved.version, saved.slot), (START, 0));

        let again = SimBoard::new(saved, 0);
        again.advance(2_700, 2_000);
        assert_eq!(again.network_status(), Status::Ready);
        check_update(&again, Scenario::RolledBack, 2_700);
        assert_eq!(again.update_status(), UpdateStatus::Rejected(NEXT));
    }

    #[test]
    fn long_gap_finishes_the_download() {
        let board = board();
        ready_on_demo(&board, 0);
        check_update(&board, Scenario::NewVersion, 2_700);
        assert!(board.request(Command::Install));
        board.advance(3_700 + 60_000, 1_000);
        assert_eq!(board.update_status(), UpdateStatus::Restarting);
        assert!(board.restart_due());
    }

    #[test]
    fn soak_counts_a_passed_test() {
        let board = board();
        ready_on_demo(&board, 0);
        assert_eq!(board.soak_start(), Err(Refusal::PhoneNotConnected));
        board.set_ble(true);
        assert!(board.soak_start().is_ok());
        assert!(board.soak_active());
        board.advance(2_700 + 600_000, 1_000);
        let (soak, now) = board.soak().unwrap();
        assert_eq!(soak.verdict(now), Verdict::Passed);
        assert_eq!(soak.min_free, [usize::MAX; 2]);
        assert_eq!(soak.counters.audio_cycles, 37);
        assert!(!board.soak_active());
    }

    #[test]
    fn soak_catches_up_after_a_long_gap() {
        let board = board();
        ready_on_demo(&board, 0);
        board.set_ble(true);
        board.soak_start().unwrap();
        board.advance(2_700 + 60_000, 1_000);
        assert_eq!(board.soak().unwrap().0.counters.https_ok, 4);
        assert_eq!(board.soak().unwrap().0.counters.audio_cycles, 3);
        board.advance(2_700 + 700_000, 1_000);
        assert_eq!(board.soak().unwrap().0.counters.https_ok, 40);
        assert_eq!(board.soak().unwrap().0.counters.audio_cycles, 37);
    }

    #[test]
    fn soak_counts_nothing_after_a_stop() {
        let board = board();
        ready_on_demo(&board, 0);
        board.set_ble(true);
        board.soak_start().unwrap();
        board.advance(2_700 + 31_000, 1_000);
        board.soak_stop();
        board.advance(2_700 + 300_000, 1_000);
        assert_eq!(board.soak().unwrap().0.counters.https_ok, 2);
        assert_eq!(board.soak().unwrap().0.counters.audio_cycles, 1);
    }

    #[test]
    fn a_check_that_offers_nothing_clears_available() {
        let board = board();
        ready_on_demo(&board, 0);
        check_update(&board, Scenario::NewVersion, 2_700);
        assert_eq!(board.available(), Some(NEXT));
        check_update(&board, Scenario::UpToDate, 3_700);
        assert_eq!(board.update_status(), UpdateStatus::UpToDate);
        assert_eq!(board.available(), None);
    }

    #[test]
    fn the_time_starts_an_automatic_check() {
        let board = board();
        board.set_scenario(Scenario::NewVersion);
        assert!(connect(&board, b"demo", b"", Auth::Open));
        board.advance(1_700, 1_000);
        assert_eq!(board.update_status(), UpdateStatus::Checking);
        assert!(!board.request(Command::CheckUpdate));
        board.advance(2_699, 1_000);
        assert_eq!(board.available(), None);
        board.advance(2_700, 1_000);
        assert_eq!(board.update_status(), UpdateStatus::Available(NEXT));
        assert_eq!(board.available(), Some(NEXT));
    }

    #[test]
    fn a_failed_join_retries_the_saved_network() {
        let board = board();
        ready_on_demo(&board, 0);
        assert!(connect(&board, b"Voisin", b"wrongpass1", Auth::Wpa2));
        board.advance(3_700, 1_000);
        assert_eq!(board.network_status(), Status::Failed(Failure::Auth));
        assert!(board.sleep_blocker().is_none());
        board.advance(3_700 + 29_999, 1_000);
        assert_eq!(board.network_status(), Status::Failed(Failure::Auth));
        board.advance(3_700 + 30_000, 1_000);
        assert_eq!(board.network_status(), Status::Connecting);
        board.advance(3_700 + 31_700, 1_000);
        assert_eq!(board.network_status(), Status::Ready);
    }

    #[test]
    fn a_scan_keeps_the_retry() {
        let board = board();
        ready_on_demo(&board, 0);
        assert!(connect(&board, b"Voisin", b"wrongpass1", Auth::Wpa2));
        board.advance(3_700, 1_000);
        assert!(board.request(Command::Scan));
        board.advance(3_700 + 60_000, 1_000);
        assert_eq!(board.network_status(), Status::Ready);
    }

    #[test]
    fn a_scan_running_when_the_retry_is_due_is_not_overwritten() {
        let board = board();
        ready_on_demo(&board, 0);
        assert!(connect(&board, b"Voisin", b"wrongpass1", Auth::Wpa2));
        board.advance(3_700, 1_000);
        board.advance(3_700 + 29_800, 1_000);
        assert!(board.request(Command::Scan));
        board.advance(3_700 + 30_000, 1_000);
        let mut out = [Network::new(b"x", 0, Auth::Open).unwrap(); MAX_NETWORKS];
        assert_eq!(board.take_scan(&mut out), None);
        board.advance(3_700 + 60_000, 1_000);
        assert_eq!(board.take_scan(&mut out), Some(3));
        assert_eq!(board.network_status(), Status::Ready);
    }

    #[test]
    fn connect_or_forget_cancels_the_retry() {
        for forget in [false, true] {
            let board = board();
            ready_on_demo(&board, 0);
            assert!(connect(&board, b"Voisin", b"wrongpass1", Auth::Wpa2));
            board.advance(3_700, 1_000);
            if forget {
                assert!(board.request(Command::Forget));
            } else {
                assert!(connect(&board, b"Voisin", b"wrongpass2", Auth::Wpa2));
            }
            // The old retry was due at 33 700 ms, and a new attempt only fails at 4 700 ms.
            board.advance(34_000, 1_000);
            let expected = if forget {
                Status::Unconfigured
            } else {
                Status::Failed(Failure::Auth)
            };
            assert_eq!(board.network_status(), expected);
        }
    }

    use board_model::{
        board::{ReplayNotice, StorageState},
        mic::State,
        persist_logic,
        power_logic::Blocker,
    };

    use crate::{recorder::Sound, store};

    fn listening() -> SimBoard {
        let board = board();
        board.set_mic(true);
        board
    }

    /// A take of `seconds` of a steady sound, started and fed at 16 kHz. The resampler keeps the
    /// last sample of a block until the next one comes, hence the one more.
    fn record(board: &SimBoard, seconds: usize) {
        assert!(board.mic_press());
        board.push_capture(&vec![0.5; 16_000 * seconds + 1], 16_000);
    }

    fn sounds(board: &SimBoard) -> Vec<Sound> {
        std::iter::from_fn(|| board.take_sound()).collect()
    }

    fn lengths(sounds: &[Sound]) -> Vec<Option<usize>> {
        sounds
            .iter()
            .map(|sound| match sound {
                Sound::Play(samples) => Some(samples.len()),
                Sound::Stop => None,
            })
            .collect()
    }

    #[test]
    fn mic_is_unavailable_until_enabled() {
        let board = board();
        assert_eq!(board.mic_state(), None);
        assert!(!board.mic_press());
        board.set_mic(true);
        assert_eq!(board.mic_state(), Some(State::Idle));
        board.set_mic(false);
        assert_eq!(board.mic_state(), None);
    }

    #[test]
    fn a_take_plays_a_then_b_and_is_kept() {
        let board = listening();
        record(&board, 1);
        assert_eq!(board.mic_state(), Some(State::Recording));
        board.mic_end(true);
        assert_eq!(board.mic_state(), Some(State::PlayingA));
        assert_eq!(lengths(&sounds(&board)), [Some(16_000)]);
        board.advance(999, 0);
        assert_eq!(board.mic_state(), Some(State::PlayingA));
        board.advance(1_000, 0);
        assert_eq!(board.mic_state(), Some(State::PlayingB));
        assert_eq!(lengths(&sounds(&board)), [Some(16_000)]);
        assert_eq!(board.take_clip_change(), None);
        board.advance(2_000, 0);
        assert_eq!(board.mic_state(), Some(State::Idle));
        let file = board.take_clip_change().expect("the take is kept");
        assert_eq!(file.len(), persist_logic::HEADER_BYTES + 16_000 * 4);
        assert_eq!(board.take_clip_change(), None);
        // 16 KiB, plus 64 020 bytes rounded up to 4 KiB.
        assert_eq!(
            board.storage(),
            StorageState::Ready {
                used_kib: 16 + 64,
                free_kib: 4_096 - 80,
                clip: true
            }
        );
    }

    #[test]
    fn a_long_gap_finishes_the_whole_take() {
        let board = listening();
        record(&board, 2);
        board.mic_end(true);
        // Channel A was queued at the release. Both stages are over at 60 s: nothing of B is
        // queued, so nothing can outlive the state.
        board.advance(60_000, 0);
        assert_eq!(board.mic_state(), Some(State::Idle));
        assert!(board.take_clip_change().is_some());
        assert_eq!(lengths(&sounds(&board)), [Some(32_000)]);
    }

    #[test]
    fn returning_in_the_middle_of_b_queues_the_rest_of_b() {
        let board = listening();
        record(&board, 1);
        board.mic_end(true);
        sounds(&board);
        board.advance(1_500, 0);
        assert_eq!(board.mic_state(), Some(State::PlayingB));
        assert_eq!(lengths(&sounds(&board)), [Some(8_000)]);
        board.set_volume(0);
        assert_eq!(board.mic_state(), Some(State::Idle));
        assert_eq!(lengths(&sounds(&board)), [None]);
    }

    #[test]
    fn muting_drops_the_sound_that_was_not_taken_yet() {
        let board = listening();
        record(&board, 1);
        board.mic_end(true);
        board.set_volume(0);
        assert_eq!(lengths(&sounds(&board)), [None]);
    }

    #[test]
    fn a_press_is_refused_while_a_tone_plays() {
        let board = listening();
        board.play(2);
        assert!(!board.mic_press());
        board.advance(204, 0);
        assert!(board.mic_press());
    }

    #[test]
    fn at_most_one_tone_waits_behind_the_one_that_plays() {
        let board = board();
        board.play(1);
        board.play(1);
        board.play(1);
        assert_eq!(sounds(&board).len(), 2);
        board.advance(204, 0);
        board.play(1);
        assert_eq!(sounds(&board).len(), 1);
    }

    #[test]
    fn a_replay_after_a_tone_starts_with_its_sound() {
        let data = vec![0x40; 16_000 * 4];
        let board = SimBoard::with_clip(Saved::default(), Some(store::clip_file(&data)), 0);
        board.set_mic(true);
        board.play(1);
        board.request_replay();
        assert_eq!(board.mic_state(), Some(State::PlayingA));
        board.advance(204 + 999, 0);
        assert_eq!(board.mic_state(), Some(State::PlayingA));
        board.advance(204 + 1_000, 0);
        assert_eq!(board.mic_state(), Some(State::PlayingB));
    }

    #[test]
    fn the_worklet_is_told_to_capture_only_during_a_take() {
        let board = listening();
        assert!(!board.capturing());
        assert!(board.mic_press());
        assert!(board.capturing());
        board.mic_end(false);
        assert!(!board.capturing());
    }

    #[test]
    fn empty_storage_shows_16_kib() {
        assert_eq!(
            board().storage(),
            StorageState::Ready {
                used_kib: 16,
                free_kib: 4_080,
                clip: false
            }
        );
    }

    #[test]
    fn take_stops_after_five_seconds() {
        let board = listening();
        record(&board, 1);
        board.advance(4_999, 0);
        assert_eq!(board.mic_state(), Some(State::Recording));
        board.advance(5_000, 0);
        assert_eq!(board.mic_state(), Some(State::Waiting));
        // Later blocks are dropped, and the release still plays what was captured.
        board.push_capture(&vec![0.5; 16_000], 16_000);
        board.mic_end(true);
        assert_eq!(lengths(&sounds(&board)), [Some(16_000)]);
    }

    #[test]
    fn a_take_stops_at_five_seconds_of_samples() {
        let board = listening();
        record(&board, 7);
        assert_eq!(board.mic_state(), Some(State::Waiting));
        board.mic_end(true);
        assert_eq!(lengths(&sounds(&board)), [Some(80_000)]);
    }

    #[test]
    fn samples_outside_a_take_are_dropped() {
        let board = listening();
        board.push_capture(&vec![0.5; 16_000], 16_000);
        assert!(board.mic_press());
        board.mic_end(true);
        assert_eq!(board.mic_state(), Some(State::Idle));
        assert!(sounds(&board).is_empty());
    }

    #[test]
    fn a_48_khz_take_lasts_as_long() {
        let board = listening();
        assert!(board.mic_press());
        for _ in 0..10 {
            board.push_capture(&vec![0.5; 4_800], 48_000);
        }
        board.mic_end(true);
        let played = lengths(&sounds(&board))[0].unwrap();
        assert!((15_990..=16_000).contains(&played), "{played}");
    }

    #[test]
    fn cancelled_take_keeps_the_previous_clip() {
        let previous = store::clip_file(&[9; 400]);
        let board = SimBoard::with_clip(Saved::default(), Some(previous.clone()), 0);
        board.set_mic(true);
        record(&board, 1);
        board.mic_end(false);
        assert_eq!(board.mic_state(), Some(State::Idle));
        board.advance(10_000, 0);
        assert_eq!(board.take_clip_change(), None);
        assert!(sounds(&board).is_empty());
        assert_eq!(board.clip(), Some(previous));
    }

    #[test]
    fn a_second_take_replaces_the_clip() {
        let board = SimBoard::with_clip(Saved::default(), Some(store::clip_file(&[9; 400])), 0);
        board.set_mic(true);
        record(&board, 1);
        board.mic_end(true);
        board.advance(2_000, 0);
        let file = board.take_clip_change().unwrap();
        assert_eq!(board.clip(), Some(file));
    }

    #[test]
    fn damaged_clip_is_unreadable() {
        for clip in [vec![1, 2, 3], store::clip_file(&[1; 8])[..24].to_vec()] {
            let board = SimBoard::with_clip(Saved::default(), Some(clip), 0);
            board.set_mic(true);
            assert!(matches!(
                board.storage(),
                StorageState::Ready { clip: true, .. }
            ));
            board.request_replay();
            assert_eq!(board.take_replay_notice(), ReplayNotice::Unreadable);
            assert_eq!(board.take_replay_notice(), ReplayNotice::None);
            assert_eq!(board.mic_state(), Some(State::Idle));
            assert!(sounds(&board).is_empty());
        }
    }

    #[test]
    fn replay_plays_both_channels_without_keeping_the_clip() {
        let data = vec![0x40; 16_000 * 4];
        let board = SimBoard::with_clip(Saved::default(), Some(store::clip_file(&data)), 0);
        board.set_mic(true);
        board.request_replay();
        assert_eq!(board.mic_state(), Some(State::PlayingA));
        assert_eq!(board.sleep_blocker(), Some(Blocker::Playback));
        board.advance(1_000, 0);
        assert_eq!(board.mic_state(), Some(State::PlayingB));
        board.advance(2_000, 0);
        assert_eq!(board.mic_state(), Some(State::Idle));
        assert_eq!(lengths(&sounds(&board)), [Some(16_000), Some(16_000)]);
        assert_eq!(board.take_clip_change(), None);
    }

    #[test]
    fn replay_needs_a_clip_and_an_idle_microphone() {
        let board = listening();
        board.request_replay();
        assert_eq!(board.mic_state(), Some(State::Idle));
        let kept = SimBoard::with_clip(Saved::default(), Some(store::clip_file(&[1; 8])), 0);
        kept.request_replay();
        assert_eq!(kept.mic_state(), None, "the microphone is not enabled");
        assert!(sounds(&kept).is_empty());
    }

    #[test]
    fn volume_zero_stops_the_playback() {
        let board = listening();
        record(&board, 1);
        board.mic_end(true);
        sounds(&board);
        board.set_volume(0);
        assert_eq!(board.mic_state(), Some(State::Idle));
        assert_eq!(lengths(&sounds(&board)), [None]);
        board.advance(5_000, 0);
        assert_eq!(board.take_clip_change(), None);
        assert!(sounds(&board).is_empty());
    }

    #[test]
    fn a_take_released_at_volume_zero_plays_nothing() {
        let board = listening();
        board.set_volume(0);
        record(&board, 1);
        board.mic_end(true);
        assert_eq!(board.mic_state(), Some(State::Idle));
        assert!(sounds(&board).is_empty());
    }

    #[test]
    fn turning_the_microphone_off_cancels_the_take() {
        let board = listening();
        record(&board, 1);
        board.set_mic(false);
        assert_eq!(board.mic_state(), None);
        board.advance(10_000, 0);
        assert_eq!(board.take_clip_change(), None);
        board.set_mic(true);
        assert_eq!(board.mic_state(), Some(State::Idle));
        assert!(board.mic_press());
    }

    #[test]
    fn turning_the_microphone_off_stops_a_playback() {
        let board = listening();
        record(&board, 1);
        board.mic_end(true);
        sounds(&board);
        board.set_mic(false);
        assert_eq!(lengths(&sounds(&board)), [None]);
        board.advance(5_000, 0);
        assert_eq!(board.take_clip_change(), None);
    }

    #[test]
    fn tone_follows_the_board_rules() {
        let board = board();
        board.play(0);
        assert!(sounds(&board).is_empty(), "muted");
        // The microphone is not enabled, which counts as idle: the tone plays.
        board.play(4);
        assert_eq!(lengths(&sounds(&board)), [Some(board_model::tone::FRAMES)]);
        assert_eq!(board.sleep_blocker(), Some(Blocker::Playback));
        board.advance(203, 0);
        assert_eq!(board.sleep_blocker(), Some(Blocker::Playback));
        board.advance(204, 0);
        assert_eq!(board.sleep_blocker(), None);
    }

    #[test]
    fn tone_is_refused_during_a_take() {
        let board = listening();
        record(&board, 1);
        board.play(2);
        assert!(sounds(&board).is_empty());
        board.mic_end(true);
        sounds(&board);
        board.play(2);
        assert!(sounds(&board).is_empty());
    }

    #[test]
    fn muting_cuts_a_tone() {
        let board = board();
        board.play(3);
        sounds(&board);
        board.set_volume(0);
        assert_eq!(lengths(&sounds(&board)), [None]);
        assert_eq!(board.sleep_blocker(), None);
    }

    #[test]
    fn the_microphone_blocks_the_sleep() {
        let board = listening();
        assert_eq!(board.sleep_blocker(), None);
        record(&board, 1);
        assert_eq!(board.sleep_blocker(), Some(Blocker::Recording));
        board.advance(5_000, 0);
        assert_eq!(board.mic_state(), Some(State::Waiting));
        assert_eq!(board.sleep_blocker(), Some(Blocker::Recording));
        board.mic_end(true);
        assert_eq!(board.sleep_blocker(), Some(Blocker::Playback));
    }

    #[test]
    fn a_pressed_microphone_refuses_a_second_press() {
        let board = listening();
        assert!(board.mic_press());
        assert!(!board.mic_press());
    }
}
