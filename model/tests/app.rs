//! Tests of `App` over a fake board. This file is its own test process: the Slint platform is
//! installed once, and the volume is a global that every test resets first.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::{Mutex, MutexGuard},
};

use board_model::{
    app::{App, Inputs, Step},
    ble_logic::BleStatus,
    board::{Board, BootInfo, Command, Key, ReplayNotice, StorageState, TiltSample, UpdateStatus},
    mic,
    net_state::{Failure, Status},
    networks::{Auth, MAX_NETWORKS, Network},
    power_logic::{Battery, Blocker},
    release::Version,
    soak_logic::{Refusal, Soak},
    touch, volume,
};
use slint::{
    ComponentHandle, PhysicalSize, PlatformError,
    platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};

struct TestPlatform;

impl Platform for TestPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        window.set_size(PhysicalSize::new(466, 466));
        Ok(window)
    }
}

/// The volume is a global of the crate, so the tests run one at a time.
static LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}

fn install_platform() {
    INSTALLED.with(|done| {
        if !done.replace(true) {
            slint::platform::set_platform(Box::new(TestPlatform)).expect("platform");
        }
    });
}

const V0_6_0: Version = Version {
    major: 0,
    minor: 6,
    patch: 0,
};

struct State {
    commands: RefCell<Vec<String>>,
    accept: Cell<bool>,
    status: Cell<Status>,
    scan: RefCell<Option<Vec<Network>>>,
    available: Cell<Option<Version>>,
    update: Cell<UpdateStatus>,
    on_battery: Cell<bool>,
    blocker: Cell<Option<Blocker>>,
    sleep_requested: Cell<bool>,
    volumes: RefCell<Vec<u8>>,
    storage: Cell<StorageState>,
    mic: Cell<Option<mic::State>>,
    notice: Cell<ReplayNotice>,
    soak: Cell<Option<(Soak, u64)>>,
    soak_ok: Cell<bool>,
    /// What the screens asked of the board, in order.
    calls: RefCell<Vec<String>>,
    /// The refusal that `confirm_sleep` gives once.
    late_refusal: Cell<Option<Blocker>>,
}

#[derive(Clone)]
struct Fake(Rc<State>);

impl Fake {
    fn new() -> Fake {
        Fake(Rc::new(State {
            commands: RefCell::new(Vec::new()),
            accept: Cell::new(true),
            status: Cell::new(Status::Ready),
            scan: RefCell::new(None),
            available: Cell::new(None),
            update: Cell::new(UpdateStatus::Idle),
            on_battery: Cell::new(false),
            blocker: Cell::new(None),
            sleep_requested: Cell::new(false),
            volumes: RefCell::new(Vec::new()),
            storage: Cell::new(StorageState::Pending),
            mic: Cell::new(Some(mic::State::Idle)),
            notice: Cell::new(ReplayNotice::None),
            soak: Cell::new(None),
            soak_ok: Cell::new(false),
            calls: RefCell::new(Vec::new()),
            late_refusal: Cell::new(None),
        }))
    }

    fn commands(&self) -> Vec<String> {
        self.0.commands.borrow().clone()
    }

    fn calls(&self) -> Vec<String> {
        self.0.calls.borrow().clone()
    }

    fn call(&self, text: String) {
        self.0.calls.borrow_mut().push(text);
    }
}

fn tag(command: &Command) -> String {
    match command {
        Command::Scan => "Scan".into(),
        Command::Connect(credentials, _) => {
            format!("Connect {}", String::from_utf8_lossy(credentials.ssid()))
        }
        Command::Forget => "Forget".into(),
        Command::CheckUpdate => "CheckUpdate".into(),
        Command::Install => "Install".into(),
        Command::SoakTime => "SoakTime".into(),
    }
}

impl Board for Fake {
    fn request(&self, command: Command) -> bool {
        self.0.commands.borrow_mut().push(tag(&command));
        self.0.accept.get()
    }
    fn network_status(&self) -> Status {
        self.0.status.get()
    }
    fn take_scan(&self, out: &mut [Network; MAX_NETWORKS]) -> Option<usize> {
        let found = self.0.scan.borrow_mut().take()?;
        out[..found.len()].copy_from_slice(&found);
        Some(found.len())
    }
    fn available(&self) -> Option<Version> {
        self.0.available.get()
    }
    fn now_unix(&self) -> Option<u64> {
        None
    }
    fn update_status(&self) -> UpdateStatus {
        self.0.update.get()
    }
    fn boot_info(&self) -> BootInfo {
        BootInfo {
            version: V0_6_0,
            slot: 0,
            rolled_back: false,
            rejected: None,
        }
    }
    fn awaiting_verdict(&self) -> bool {
        false
    }
    fn play(&self, level: u8) {
        self.call(format!("play {level}"));
    }
    fn set_volume(&self, level: u8) {
        self.0.volumes.borrow_mut().push(level);
    }
    fn mic_press(&self) -> bool {
        self.call("mic_press".into());
        true
    }
    fn mic_end(&self, released: bool) {
        self.call(format!("mic_end {released}"));
    }
    fn mic_state(&self) -> Option<mic::State> {
        self.0.mic.get()
    }
    fn storage(&self) -> StorageState {
        self.0.storage.get()
    }
    fn take_replay_notice(&self) -> ReplayNotice {
        self.0.notice.replace(ReplayNotice::None)
    }
    fn replay_pending(&self) -> bool {
        false
    }
    fn request_replay(&self) {
        self.call("request_replay".into());
    }
    fn take_battery_change(&self) -> Option<Battery> {
        None
    }
    fn on_battery(&self) -> bool {
        self.0.on_battery.get()
    }
    fn sleep_blocker(&self) -> Option<Blocker> {
        self.0.blocker.get()
    }
    fn request_sleep(&self, automatic: bool) -> Result<(), Blocker> {
        self.call(format!("request_sleep {automatic}"));
        match self.0.blocker.get() {
            Some(blocker) => Err(blocker),
            None => {
                self.0.sleep_requested.set(true);
                Ok(())
            }
        }
    }
    fn sleep_requested(&self) -> bool {
        self.0.sleep_requested.get()
    }
    fn confirm_sleep(&self) -> Option<Result<(), Blocker>> {
        if let Some(blocker) = self.0.late_refusal.take() {
            return Some(Err(blocker));
        }
        self.0.sleep_requested.get().then_some(Ok(()))
    }
    fn soak_start(&self) -> Result<(), Refusal> {
        if self.0.soak_ok.get() {
            Ok(())
        } else {
            Err(Refusal::Nlms)
        }
    }
    fn soak_stop(&self) {
        self.call("soak_stop".into());
    }
    fn soak_clear(&self) {
        self.call("soak_clear".into());
    }
    fn soak_active(&self) -> bool {
        false
    }
    fn soak(&self) -> Option<(Soak, u64)> {
        self.0.soak.get()
    }
    fn ble_status(&self) -> BleStatus {
        BleStatus::Advertising
    }
}

fn app() -> (App<Fake>, Fake, MutexGuard<'static, ()>) {
    let guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    install_platform();
    // The volume is global: every test starts from the level of the boot.
    volume::set(volume::INITIAL);
    volume::take_change();
    let fake = Fake::new();
    let app = App::new(fake.clone(), false).expect("scene");
    app.ui().window().set_size(PhysicalSize::new(466, 466));
    app.ui().show().expect("show");
    (app, fake, guard)
}

fn step_with(
    app: &App<Fake>,
    now_ms: u64,
    touches: Vec<touch::Event>,
    keys: &[Key],
    tilt: Option<TiltSample>,
) -> Step {
    let mut touches: VecDeque<_> = touches.into_iter().collect();
    let mut keys: VecDeque<_> = keys.iter().copied().collect();
    app.step(
        now_ms,
        Inputs {
            touch: &mut || touches.pop_front(),
            key: &mut || keys.pop_front(),
            tilt,
        },
    )
}

fn step(app: &App<Fake>, now_ms: u64) -> Step {
    step_with(app, now_ms, Vec::new(), &[], None)
}

fn wpa2(ssid: &str) -> Network {
    Network::new(ssid.as_bytes(), -50, Auth::Wpa2).expect("ssid")
}

/// Opens the list, takes a scan of one WPA2 network and picks it, which opens the password screen.
fn open_password_screen(app: &App<Fake>, fake: &Fake) {
    app.ui().invoke_open_wifi();
    *fake.0.scan.borrow_mut() = Some(vec![wpa2("maison")]);
    step(app, 0);
    app.ui().invoke_pick(0);
    step(app, 0);
    assert_eq!(app.ui().get_screen(), 2);
}

fn type_and_connect(app: &App<Fake>, now_ms: u64) {
    for key in "abcdefgh".chars() {
        app.ui().invoke_key(key.to_string().into());
    }
    app.ui().invoke_connect();
    step(app, now_ms);
}

#[test]
fn status_line_opens_the_list() {
    let (app, fake, _guard) = app();
    step(&app, 0);
    let events = vec![touch::Event::Press(233, 60), touch::Event::Release(233, 60)];
    step_with(&app, 10, events, &[], None);
    assert_eq!(app.ui().get_screen(), 1);
    assert_eq!(fake.commands(), ["Scan"]);
}

#[test]
fn accepted_password_returns_to_main() {
    let (app, fake, _guard) = app();
    open_password_screen(&app, &fake);
    fake.0.status.set(Status::Connecting);
    type_and_connect(&app, 100);
    assert_eq!(app.ui().get_notice_text(), "Connexion…");
    fake.0.status.set(Status::Ready);
    step(&app, 200);
    assert_eq!(app.ui().get_screen(), 0);
    assert_eq!(app.ui().get_password_text(), "");
    assert_eq!(fake.commands(), ["Scan", "Connect maison"]);
}

#[test]
fn refused_password_keeps_the_screen() {
    let (app, fake, _guard) = app();
    open_password_screen(&app, &fake);
    fake.0.status.set(Status::Connecting);
    type_and_connect(&app, 100);
    fake.0.status.set(Status::Failed(Failure::Auth));
    step(&app, 200);
    assert_eq!(app.ui().get_screen(), 2);
    assert_eq!(app.ui().get_error_text(), "Mot de passe refusé");
}

#[test]
fn busy_network_shows_its_text() {
    let (app, fake, _guard) = app();
    open_password_screen(&app, &fake);
    fake.0.accept.set(false);
    type_and_connect(&app, 100);
    assert_eq!(app.ui().get_error_text(), "Occupé, réessayer");
    assert_eq!(app.ui().get_screen(), 2);
}

#[test]
fn failure_without_connecting_waits_one_second() {
    let (app, fake, _guard) = app();
    open_password_screen(&app, &fake);
    type_and_connect(&app, 0);
    fake.0.status.set(Status::Failed(Failure::Dhcp));
    step(&app, 999);
    assert_eq!(app.ui().get_error_text(), "");
    step(&app, 1_000);
    assert_eq!(app.ui().get_error_text(), "Échec de connexion");
    assert_eq!(app.ui().get_screen(), 2);
}

#[test]
fn available_update_enables_install() {
    let (app, fake, _guard) = app();
    app.ui().invoke_open_wifi();
    app.ui().invoke_open_update();
    let newer = Version {
        major: 0,
        minor: 7,
        patch: 0,
    };
    fake.0.available.set(Some(newer));
    fake.0.update.set(UpdateStatus::Available(newer));
    step(&app, 0);
    assert_eq!(app.ui().get_update_banner(), "Version 0.7.0 disponible");
    assert!(app.ui().get_install_enabled());
}

#[test]
fn refused_sleep_shows_its_reason() {
    let (app, fake, _guard) = app();
    app.ui().invoke_open_wifi();
    app.ui().invoke_open_update();
    fake.0.blocker.set(Some(Blocker::Recording));
    app.ui().invoke_sleep();
    step(&app, 0);
    assert_eq!(app.ui().get_action_notice(), "Enregistrement en cours");
}

#[test]
fn idle_on_battery_asks_for_sleep() {
    let (app, fake, _guard) = app();
    fake.0.on_battery.set(true);
    assert_eq!(step(&app, 0), Step::Continue);
    assert_eq!(step(&app, 119_999), Step::Continue);
    assert!(!fake.0.sleep_requested.get());
    step(&app, 120_000);
    assert!(fake.0.sleep_requested.get());
    assert_eq!(step(&app, 120_001), Step::Sleep);
}

#[test]
fn idle_on_usb_never_asks_for_sleep() {
    let (app, fake, _guard) = app();
    step(&app, 0);
    step(&app, 500_000);
    assert!(!fake.0.sleep_requested.get());
}

#[test]
fn buttons_change_the_volume() {
    let (app, fake, _guard) = app();
    step_with(&app, 0, Vec::new(), &[Key::Pwr], None);
    assert_eq!(app.ui().get_volume(), 2);
    step_with(&app, 10, Vec::new(), &[Key::Boot], None);
    assert_eq!(app.ui().get_volume(), 1);
    assert_eq!(*fake.0.volumes.borrow(), [2, 1]);
    assert_eq!(app.ui().get_pwr_count(), 1);
    assert_eq!(app.ui().get_boot_count(), 1);
}

#[test]
fn tilt_moves_the_disk() {
    let (app, _fake, _guard) = app();
    let before = app.ui().get_disk_y();
    let sample = TiltSample {
        accel_g: [0.3, 0.0],
        bias_g: [0.0, 0.0],
    };
    step_with(&app, 0, Vec::new(), &[], Some(sample));
    assert!(app.ui().get_disk_y() > before);
}

#[test]
fn soak_screen_shows_its_text() {
    let (app, fake, _guard) = app();
    fake.0.soak_ok.set(true);
    app.ui().invoke_open_wifi();
    app.ui().invoke_open_update();
    app.ui().invoke_soak_start();
    fake.0.soak.set(Some((Soak::new(0, 0, 0), 1_000)));
    step(&app, 1_000);
    assert_eq!(app.ui().get_screen(), 4);
    assert_eq!(app.ui().get_soak_title(), "Essai : 9:59");
    assert!(app.ui().get_soak_running());
    let lines = app.ui().get_soak_lines().to_string();
    assert!(lines.starts_with("Wi-Fi : 0 perte\nHTTPS : 0 ok, 0 échec, 0 sautée\n"));
    assert!(lines.ends_with("Images/s min : —"));
    fake.0.soak.set(Some((Soak::new(0, 0, 0), 600_000)));
    step(&app, 600_000);
    assert_eq!(app.ui().get_soak_title(), "Essai réussi");
    assert!(!app.ui().get_soak_running());
}

#[test]
fn storage_enables_replay_and_shows_notices() {
    let (app, fake, _guard) = app();
    step(&app, 0);
    assert!(!app.ui().get_replay_enabled());
    fake.0.storage.set(StorageState::Ready {
        used_kib: 4,
        free_kib: 100,
        clip: true,
    });
    step(&app, 10);
    assert!(app.ui().get_replay_enabled());
    assert_eq!(
        app.ui().get_storage_line(),
        "Stockage : 4 Kio occupés, 100 Kio libres"
    );
    fake.0.notice.set(ReplayNotice::Unreadable);
    step(&app, 20);
    assert_eq!(app.ui().get_replay_notice(), "Enregistrement illisible");
    step(&app, 30);
    assert_eq!(app.ui().get_replay_notice(), "Enregistrement illisible");
    fake.0.mic.set(Some(mic::State::Recording));
    step(&app, 40);
    assert_eq!(app.ui().get_replay_notice(), "");
    assert!(!app.ui().get_replay_enabled());
}

#[test]
fn the_idle_delay_asks_for_an_automatic_sleep() {
    let (app, fake, _guard) = app();
    fake.0.on_battery.set(true);
    step(&app, 0);
    step(&app, 120_000);
    assert_eq!(fake.calls(), ["request_sleep true"]);
}

#[test]
fn the_sleep_button_asks_for_a_manual_sleep() {
    let (app, fake, _guard) = app();
    app.ui().invoke_open_wifi();
    app.ui().invoke_open_update();
    app.ui().invoke_sleep();
    assert_eq!(fake.calls(), ["request_sleep false"]);
}

#[test]
fn a_late_refusal_is_shown_as_a_notice() {
    let (app, fake, _guard) = app();
    app.ui().invoke_open_wifi();
    app.ui().invoke_open_update();
    fake.0.late_refusal.set(Some(Blocker::Playback));
    assert_eq!(step(&app, 0), Step::Continue);
    assert_eq!(app.ui().get_action_notice(), Blocker::Playback.text());
}

#[test]
fn a_finger_held_on_the_screen_blocks_the_automatic_sleep() {
    let (app, fake, _guard) = app();
    fake.0.on_battery.set(true);
    step_with(&app, 0, vec![touch::Event::Press(233, 233)], &[], None);
    step(&app, 120_000);
    step(&app, 240_000);
    assert!(!fake.0.sleep_requested.get());
    step_with(
        &app,
        240_010,
        vec![touch::Event::Release(233, 233)],
        &[],
        None,
    );
    step(&app, 240_011);
    assert!(!fake.0.sleep_requested.get());
    step(&app, 360_020);
    assert!(fake.0.sleep_requested.get());
}

#[test]
fn the_audio_callbacks_reach_the_board() {
    let (app, fake, _guard) = app();
    app.ui().invoke_play(3);
    assert!(app.ui().invoke_mic_press());
    app.ui().invoke_mic_end(true);
    app.ui().invoke_mic_end(false);
    app.ui().invoke_replay();
    assert_eq!(
        fake.calls(),
        [
            "play 3",
            "mic_press",
            "mic_end true",
            "mic_end false",
            "request_replay"
        ]
    );
}

#[test]
fn a_refused_update_command_says_why() {
    let (app, fake, _guard) = app();
    app.ui().invoke_open_wifi();
    app.ui().invoke_open_update();
    fake.0.accept.set(false);
    app.ui().invoke_check_update();
    step(&app, 0);
    assert_eq!(app.ui().get_update_progress(), "Occupé, réessayer");
    assert!(app.ui().get_update_failed());
    fake.0.status.set(Status::Connecting);
    fake.0.update.set(UpdateStatus::Checking);
    app.ui().invoke_install();
    step(&app, 10);
    assert_eq!(fake.commands(), ["Scan", "CheckUpdate", "Install"]);
    assert!(app.ui().get_update_failed());
    assert_ne!(app.ui().get_update_progress(), "Occupé, réessayer");
}

#[test]
fn an_update_command_is_ignored_off_the_update_screen() {
    let (app, fake, _guard) = app();
    app.ui().invoke_check_update();
    assert!(fake.commands().is_empty());
}

#[test]
fn back_from_the_update_screen_returns_to_the_list() {
    let (app, _fake, _guard) = app();
    app.ui().invoke_open_wifi();
    app.ui().invoke_open_update();
    step(&app, 0);
    assert_eq!(app.ui().get_screen(), 3);
    app.ui().invoke_close_update();
    step(&app, 10);
    assert_eq!(app.ui().get_screen(), 1);
    app.ui().invoke_close_update();
    step(&app, 20);
    assert_eq!(app.ui().get_screen(), 1);
}

#[test]
fn the_soak_buttons_stop_and_close_the_test() {
    let (app, fake, _guard) = app();
    fake.0.soak_ok.set(true);
    app.ui().invoke_soak_stop();
    app.ui().invoke_soak_close();
    assert!(
        fake.calls().is_empty(),
        "nothing happens off the soak screen"
    );
    app.ui().invoke_open_wifi();
    app.ui().invoke_open_update();
    app.ui().invoke_soak_start();
    step(&app, 0);
    assert_eq!(app.ui().get_screen(), 4);
    app.ui().invoke_soak_stop();
    assert_eq!(fake.calls(), ["soak_stop"]);
    app.ui().invoke_soak_close();
    step(&app, 10);
    assert_eq!(fake.calls(), ["soak_stop", "soak_clear"]);
    assert_eq!(app.ui().get_screen(), 3);
}
