//! Wi-Fi radio: joins the saved network, runs the screen's commands and keeps the clock in sync.
//!
//! The tasks run in the main executor (priority 0), next to Slint. The screen reads `status` and
//! `take_scan` without waiting, and sends `request`. The transitions live in `net_state.rs`.

#[path = "net_state.rs"]
mod state;

use alloc::{boxed::Box, vec::Vec};
use core::{
    cell::Cell,
    convert::Infallible,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

use embassy_executor::Spawner;
use embassy_futures::select::{Either, Either4, select, select4};
use embassy_net::{Config as NetConfig, DhcpConfig, Runner, Stack, StackResources};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::{
    peripherals::{FLASH, WIFI},
    rng::Trng,
};
use esp_radio::wifi::{
    AuthenticationMethod, AuthenticationMethodConfig, Config as RadioConfig, ConnectionError,
    ControllerConfig, DisconnectReason, Interface, Password, PowerSaveMode, Ssid, WifiController,
    scan::{AccessPointInfo, ScanConfig},
    sta::StationConfig,
};
use log::{debug, error, info, warn};
use static_cell::StaticCell;

use state::{Effect, Event, Kind, Phase};
pub use state::{Failure, Status};

use crate::credentials::Credentials;
use crate::https_time;
use crate::networks::{Auth, MAX_NETWORKS, Network, rank};
use crate::ota::{self, SCREEN_READY, TOUCH_READY};
use crate::ota_logic::{self, BootReport, CHECK_RETRY_SECS, VERIFY_SECS};
use crate::persist::{self, Job, StorageState};
use crate::release::{Release, Version};
use crate::soak_logic::Outcome;
use crate::store::Store;
use crate::volume;

/// Longest wait for the association, and for the DHCP address after it.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const DHCP_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait for the whole time request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest wait for a scan or a disconnect. Their completion event can be lost, so each call
/// carries its own limit.
const RADIO_CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Sockets of the network stack: DHCP, DNS and the TCP connection of the time request.
const SOCKETS: usize = 3;

/// Request from the screen. A `Connect` carries the typed credentials, which reach the flash
/// only after the link has an address. `CheckUpdate` and `Install` need the network time.
pub enum Command {
    Scan,
    Connect(Credentials, Auth),
    Forget,
    CheckUpdate,
    Install,
    SoakTime,
}

/// Network work that keeps the board awake: joining a network, or reading or installing an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Join,
    Update,
}

/// Result of the last scan: the networks by signal, and how many are valid.
#[derive(Clone, Copy)]
struct ScanResult {
    networks: [Option<Network>; MAX_NETWORKS],
    count: usize,
}

/// Status line for the screen. It starts as `Connecting`, since the board reads its record and joins.
static STATUS: Mutex<CriticalSectionRawMutex, Cell<Status>> =
    Mutex::new(Cell::new(Status::Connecting));
/// True from the moment a command is accepted until the control task has finished it. The soak
/// test reads it through `read_cell`.
pub(crate) static BUSY: Mutex<CriticalSectionRawMutex, Cell<bool>> = Mutex::new(Cell::new(false));
/// The work of the accepted command, or of the automatic update check. It is set and cleared
/// together with `BUSY`, inside the same lock.
static WORK: Mutex<CriticalSectionRawMutex, Cell<Option<Work>>> = Mutex::new(Cell::new(None));
/// Longest wait for the saves before a sleep.
const SLEEP_SAVE_TIMEOUT: Duration = Duration::from_secs(15);
/// Asks the control task to stop and write the pending saves.
static SLEEP: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Raised by the control task once the saves are written.
static SLEEP_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Set once the control task runs. Before that, `request` refuses every command.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Link losses seen since boot. The coexistence soak test reads it.
static LINK_LOSSES: AtomicU32 = AtomicU32::new(0);
/// Result of the soak time request, signalled by the control task.
static SOAK_TIME: Signal<CriticalSectionRawMutex, bool> = Signal::new();
static COMMANDS: Channel<CriticalSectionRawMutex, Command, 1> = Channel::new();
static SCAN: Mutex<CriticalSectionRawMutex, Cell<Option<ScanResult>>> = Mutex::new(Cell::new(None));
/// Version of the newest release, when it is newer than the running firmware.
static AVAILABLE: Mutex<CriticalSectionRawMutex, Cell<Option<Version>>> =
    Mutex::new(Cell::new(None));
static RESOURCES: StaticCell<StackResources<SOCKETS>> = StaticCell::new();
/// The saved record and the flash map. The control task holds a reference, so that its frame
/// stays small: the record has an inline buffer.
static STORE: StaticCell<Store> = StaticCell::new();

/// Asks the control task to run `command`. Returns `false` and changes nothing when a command is
/// already queued or running, when an attempt is in progress, when the radio is not running, when
/// the network's security mode cannot be joined, or when an update command runs before the network
/// time is known.
pub fn request(command: Command) -> bool {
    if !RUNNING.load(Ordering::Relaxed) || !joinable(&command) {
        return false;
    }
    let work = work_of(&command);
    let accepted = BUSY.lock(|busy| {
        if busy.get() || status() == Status::Connecting || !time_ok_for(&command, status()) {
            return false;
        }
        busy.set(true);
        WORK.lock(|cell| cell.set(work));
        true
    });
    if !accepted {
        return false;
    }
    if COMMANDS.try_send(command).is_ok() {
        return true;
    }
    end_busy();
    false
}

/// The work that a command stands for, if it keeps the board awake.
fn work_of(command: &Command) -> Option<Work> {
    match command {
        // « Oublier » counts as a join: a sleep that dropped it would leave the network saved.
        Command::Connect(..) | Command::Forget => Some(Work::Join),
        Command::CheckUpdate | Command::Install => Some(Work::Update),
        Command::Scan | Command::SoakTime => None,
    }
}

/// Clears `BUSY` and the work with it.
fn end_busy() {
    BUSY.lock(|busy| {
        busy.set(false);
        WORK.lock(|cell| cell.set(None));
    });
}

/// The network work in progress or queued, if any.
pub fn work() -> Option<Work> {
    read_cell(&WORK)
}

/// Asks the control task to write the pending saves, and waits for it, 15 s at most. It returns at
/// once when the control task does not run. The task stops serving after this.
pub async fn prepare_sleep() {
    if !RUNNING.load(Ordering::Relaxed) {
        return;
    }
    SLEEP.signal(());
    if with_timeout(SLEEP_SAVE_TIMEOUT, SLEEP_DONE.wait())
        .await
        .is_err()
    {
        warn!("Sleep: the saves did not finish in 15 s");
    }
}

/// False for a connect request whose security mode cannot be joined. Scans and forgets always pass.
fn joinable(command: &Command) -> bool {
    match command {
        Command::Connect(_, auth) => !matches!(auth, Auth::Wpa3 | Auth::Unsupported),
        Command::Scan
        | Command::Forget
        | Command::CheckUpdate
        | Command::Install
        | Command::SoakTime => true,
    }
}

/// False for an update command while the network time is not known, since the certificate dates
/// depend on it. `Ready` is the status in which the link is up and the time is known.
fn time_ok_for(command: &Command, status: Status) -> bool {
    match command {
        Command::CheckUpdate | Command::Install | Command::SoakTime => status == Status::Ready,
        Command::Scan | Command::Connect(_, _) | Command::Forget => true,
    }
}

/// Copy of the value held by a critical-section cell, read without waiting. The soak test reads its
/// own state through it too.
pub(crate) fn read_cell<T: Copy>(cell: &Mutex<CriticalSectionRawMutex, Cell<T>>) -> T {
    cell.lock(|cell| cell.get())
}

/// Status line for the screen, read without waiting.
pub fn status() -> Status {
    read_cell(&STATUS)
}

/// Version of the newest release, when it is newer than the running firmware. Read without waiting.
pub fn available() -> Option<Version> {
    read_cell(&AVAILABLE)
}

/// Link losses seen since boot. Read without waiting.
pub fn link_losses() -> u32 {
    LINK_LOSSES.load(Ordering::Relaxed)
}

/// Asks for the time request of the soak test. `Skipped` whenever the control task refuses the
/// command: it is busy (an update check, for example), the status is not `Ready`, or the radio is
/// not running. Otherwise waits for the result.
pub async fn soak_request() -> Outcome {
    SOAK_TIME.reset();
    if !request(Command::SoakTime) {
        return Outcome::Skipped;
    }
    if SOAK_TIME.wait().await {
        Outcome::Ok
    } else {
        Outcome::Failed
    }
}

/// Returns the last scan once, with its networks in `out` and their count. `None` when no new scan
/// finished since the last call.
pub fn take_scan(out: &mut [Network; MAX_NETWORKS]) -> Option<usize> {
    let result = SCAN.lock(|cell| cell.replace(None))?;
    for (slot, entry) in out
        .iter_mut()
        .zip(result.networks.iter())
        .take(result.count)
    {
        if let Some(network) = entry {
            *slot = *network;
        }
    }
    Some(result.count)
}

/// Starts the radio and its two tasks in `spawner`, the main executor. A failure is logged and
/// leaves `Failed(Radio)`: the screen, the touch and the audio keep running.
pub fn start(spawner: Spawner, wifi: WIFI<'static>, flash: FLASH<'static>) {
    let Some(store) = Store::new(flash) else {
        return fail_radio();
    };
    let Some(store) = STORE.try_init(store) else {
        error!("Wi-Fi: flash store already taken");
        return fail_radio();
    };
    // The controller starts the radio. The random source is only usable after that.
    let mut controller = match WifiController::new(wifi, ControllerConfig::default()) {
        Ok(controller) => controller,
        Err(err) => {
            error!("Wi-Fi: controller unavailable: {err:?}");
            return fail_radio();
        }
    };
    // Minimum power save, as in the esp-hal coex example, which shares the radio with BLE. A
    // refusal is only logged: the Wi-Fi runs without power save.
    if let Err(err) = controller.set_power_saving(PowerSaveMode::Minimum) {
        warn!("Wi-Fi: power save mode not set: {err:?}");
    }
    let Some(interface) = Interface::try_station() else {
        error!("Wi-Fi: station interface already taken");
        return fail_radio();
    };
    let trng = match Trng::try_new() {
        Ok(trng) => trng,
        Err(err) => {
            error!("Wi-Fi: random source unavailable: {err:?}");
            return fail_radio();
        }
    };
    let Some(resources) = RESOURCES.try_init(StackResources::new()) else {
        error!("Wi-Fi: network resources already taken");
        return fail_radio();
    };
    let seed = (u64::from(trng.random()) << 32) | u64::from(trng.random());
    let (stack, runner) = embassy_net::new(
        interface,
        NetConfig::dhcpv4(DhcpConfig::default()),
        resources,
        seed,
    );
    match network_task(runner) {
        Ok(token) => spawner.spawn(token),
        Err(err) => {
            error!("Wi-Fi: network task allocation failed: {err}");
            return fail_radio();
        }
    }
    match control_task(controller, stack, store, trng) {
        Ok(token) => spawner.spawn(token),
        Err(err) => {
            error!("Wi-Fi: control task allocation failed: {err}");
            fail_radio()
        }
    }
}

fn fail_radio() {
    set_status(Status::Failed(Failure::Radio));
    // No control task runs, so nothing checks the storage: it stays unavailable.
    persist::set_storage(StorageState::Unavailable);
    warn!(
        "Persist: no control task, volume stays at {}, recordings are not saved",
        volume::INITIAL
    );
}

fn set_status(status: Status) {
    STATUS.lock(|cell| cell.set(status));
}

#[embassy_executor::task]
async fn network_task(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

#[embassy_executor::task]
async fn control_task(
    controller: WifiController<'static>,
    stack: Stack<'static>,
    store: &'static mut Store,
    trng: Trng,
) {
    RUNNING.store(true, Ordering::Relaxed);
    let mut control = Control {
        controller,
        stack,
        store,
        trng,
        phase: Phase::Unconfigured,
        link: false,
        deadline: None,
        pending: None,
        saved: None,
        heap_logged: false,
        verify_by: None,
        passed: false,
        check_at: None,
        available: None,
    };
    control.run().await
}

/// What wakes the control task while it waits.
enum Trigger {
    Command(Command),
    LinkLost,
    Timer,
    /// A flash job of the persistence: a volume or a clip to save, or a clip to load.
    Job(Job),
}

/// State of the control task. Only that task touches the radio, the flash and the time.
struct Control {
    controller: WifiController<'static>,
    stack: Stack<'static>,
    store: &'static mut Store,
    trng: Trng,
    phase: Phase,
    /// The radio is associated. Set by `join`, cleared when the link drops.
    link: bool,
    /// When the next timer event is due. Cleared each time the phase changes.
    deadline: Option<Instant>,
    /// Typed credentials: joined first, then written to the flash once the link has an address.
    pending: Option<(Credentials, Auth)>,
    /// The saved record, kept in RAM so that a retry needs no flash read.
    saved: Option<Credentials>,
    heap_logged: bool,
    /// Deadline of the self-test, in the embassy clock that counts from the boot. Set only when the
    /// bootloader left this image waiting for it.
    verify_by: Option<Instant>,
    /// The self-test verdict was `Valid` once; a failed confirmation is retried without judging again.
    passed: bool,
    /// When the next automatic update check may run, in seconds since the boot. `None` means that
    /// none has run yet, `u64::MAX` that one succeeded and is never repeated, and any other value
    /// is the retry instant after a failed check.
    check_at: Option<u64>,
    /// The newest release, when it is newer than the running firmware.
    available: Option<Release>,
}

impl Control {
    async fn run(&mut self) {
        self.saved = self.store.load().await;
        let saved = self.saved.is_some();
        info!(
            "Wi-Fi: saved network {}",
            if saved { "found" } else { "absent" }
        );
        // The self-test deadline of an update is armed first, before any flash work of this boot.
        self.read_boot();
        self.boot_volume().await;
        self.check_storage();
        // The sleep branch is polled first. When it wins, `serve` is dropped with whatever it
        // waits for: a Wi-Fi join, a scan or a request, which have their own timeouts anyway. A
        // flash job that has begun ends first, since `serve` runs during `job_done`.
        let sleep = async {
            SLEEP.wait().await;
            persist::job_done().await;
        };
        let Either::First(()) = select(sleep, self.serve(saved)).await;
        self.flush_jobs().await;
        SLEEP_DONE.signal(());
        core::future::pending::<()>().await;
    }

    /// Boot dispatch, then the loop of commands, link events, timers and flash jobs.
    async fn serve(&mut self, saved: bool) -> Infallible {
        self.dispatch(Event::Boot { saved }).await;
        loop {
            // Before each wait, and so also after the boot dispatch, which reaches `Ready` on its
            // own: waiting first would delay the first update check until the next trigger.
            if self.after_dispatch() {
                self.auto_check().await;
            }
            match self.wait().await {
                Trigger::Command(command) => {
                    self.command(command).await;
                    end_busy();
                }
                Trigger::LinkLost => {
                    LINK_LOSSES.fetch_add(1, Ordering::Relaxed);
                    self.link = false;
                    self.dispatch(Event::Lost).await;
                }
                Trigger::Timer => {
                    if self.timer_due() {
                        self.deadline = None;
                        self.dispatch(Event::Timer).await;
                    }
                }
                Trigger::Job(job) => self.job(job).await,
            }
        }
    }

    /// Reads the volume saved in `nvs` and applies it. A missing or unreadable record keeps the
    /// initial volume, which the persistence then treats as saved.
    async fn boot_volume(&mut self) {
        let stored = self.store.load_volume().await;
        match stored {
            Some(level) => info!("Volume: restored {level} from flash"),
            None => info!("Volume: none saved, starting at {}", volume::INITIAL),
        }
        persist::restore_volume(stored);
    }

    /// Checks the `storage` partition at boot, and publishes its state for the screen.
    fn check_storage(&mut self) {
        // `check_files` disables the storage when it fails, so `publish_storage` reports it.
        let _ = self.store.check_files();
        self.publish_storage();
    }

    /// Publishes the usage of the `storage` partition, and whether a clip is saved. A clip never
    /// counts in the `nlms` build, which has no ordinary capture to replay.
    fn publish_storage(&mut self) {
        let state = match self.store.usage() {
            Some((used_kib, free_kib)) => StorageState::Ready {
                used_kib,
                free_kib,
                clip: cfg!(not(feature = "nlms")) && self.store.clip_present(),
            },
            None => StorageState::Unavailable,
        };
        persist::set_storage(state);
    }

    /// Runs a flash job of the persistence. It leaves `BUSY` and the Wi-Fi state alone: a command
    /// received meanwhile waits for the job to end.
    async fn job(&mut self, job: Job) {
        persist::set_job_running(true);
        self.run_job(job).await;
        persist::set_job_running(false);
    }

    async fn run_job(&mut self, job: Job) {
        match job {
            Job::SaveVolume(level) => {
                if self.store.save_volume(level).await {
                    info!("Volume: saved {level}");
                }
            }
            Job::SaveClip(clip) => {
                // The published state follows the flash, whether or not the save worked.
                if !self.store.save_clip(&clip).await {
                    warn!("Persist: clip not saved");
                }
                self.publish_storage();
            }
            Job::LoadClip => persist::load_finished(self.store.load_clip()),
        }
    }

    /// Reads what the bootloader left at boot. An image that waits for its self-test gets its
    /// deadline here: `VERIFY_SECS` after the boot, since the embassy clock starts at the boot.
    fn read_boot(&mut self) {
        if ota::read_boot(self.store) == BootReport::PendingVerify {
            self.verify_by = Some(Instant::from_secs(VERIFY_SECS));
        }
    }

    /// True when the phase timer has run out.
    fn timer_due(&self) -> bool {
        self.deadline.is_some_and(|at| at <= Instant::now())
    }

    /// Waits for a command, a link drop or the timer, whichever comes first.
    async fn wait(&self) -> Trigger {
        let link = self.link;
        let controller = &self.controller;
        let wake = self.wake_at();
        let lost = async {
            if link {
                let _ = controller.wait_for_disconnect_async().await;
            } else {
                core::future::pending::<()>().await;
            }
        };
        let timer = async {
            match wake {
                Some(at) => Timer::at(at).await,
                None => core::future::pending::<()>().await,
            }
        };
        match select4(COMMANDS.receive(), lost, timer, persist::next_job()).await {
            Either4::First(command) => Trigger::Command(command),
            Either4::Second(()) => Trigger::LinkLost,
            Either4::Third(()) => Trigger::Timer,
            Either4::Fourth(job) => Trigger::Job(job),
        }
    }

    /// When the control task wakes up next without a command: the phase timer, the self-test
    /// deadline, or the retry of a failed update check. The decision is `ota_logic::wake_at`, which
    /// works on microseconds since the boot.
    fn wake_at(&self) -> Option<Instant> {
        // The embassy clock ticks at 1 MHz (esp-rtos sets `tick-hz-1_000_000`), so a second is
        // exactly 1_000_000 microseconds of this clock. `u64::MAX` marks a check that never
        // repeats: it wakes nothing, so it is left out.
        let check_at = self
            .check_at
            .filter(|&secs| secs != u64::MAX)
            .map(|secs| secs.saturating_mul(1_000_000));
        ota_logic::wake_at(
            Instant::now().as_micros(),
            self.deadline.map(|at| at.as_micros()),
            self.verify_by.map(|at| at.as_micros()),
            check_at,
        )
        .map(Instant::from_micros)
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Scan => self.dispatch(Event::Command(Kind::Scan)).await,
            Command::Forget => self.dispatch(Event::Command(Kind::Forget)).await,
            Command::Connect(credentials, auth) => {
                self.pending = Some((credentials, auth));
                self.dispatch(Event::Command(Kind::Connect)).await;
            }
            Command::CheckUpdate => {
                self.check_update().await;
            }
            Command::Install => self.install().await,
            Command::SoakTime => {
                let ok = self.soak_time().await;
                SOAK_TIME.signal(ok);
            }
        }
    }

    /// Runs after the boot dispatch and after each wake-up. While the self-test waits, it applies
    /// the verdict: `Valid` keeps the image, and `Invalid` restarts the board so that the
    /// bootloader selects the previous one. The deadline is cleared only once `Valid` is written,
    /// so a failed write is retried at the next wake-up. `passed` remembers that the verdict was
    /// `Valid`, so that such a retry is written as `Valid` without judging the checks again. Returns
    /// true when an automatic update check is due: the network time is known and `check_at` has
    /// been reached. The caller runs that check, and `auto_check` then sets `check_at`.
    fn after_dispatch(&mut self) -> bool {
        let step = ota_logic::self_test_step(
            self.verify_by.is_some(),
            self.passed,
            SCREEN_READY.load(Ordering::Relaxed),
            TOUCH_READY.load(Ordering::Relaxed),
            self.phase == Phase::Ready,
            Instant::now().as_secs(),
            self.check_at,
        );
        if let Some(valid) = step.confirm {
            let written = ota::confirm(self.store, valid);
            if valid {
                // Remember the verdict, so a retry after a failed write does not judge again.
                self.passed = true;
                if written {
                    self.verify_by = None;
                }
            }
        }
        step.check
    }

    /// The automatic update check of this boot. It holds `BUSY` while it runs, as a command does,
    /// so that a command is refused meanwhile. A success is never repeated during this boot, and a
    /// failure is retried after `CHECK_RETRY_SECS`.
    async fn auto_check(&mut self) {
        // A command accepted meanwhile owns `BUSY` and its work: leave both alone. The loop takes
        // that command next, and `after_dispatch` offers the check again afterwards.
        let started = BUSY.lock(|busy| {
            if busy.get() {
                return false;
            }
            busy.set(true);
            WORK.lock(|cell| cell.set(Some(Work::Update)));
            true
        });
        if !started {
            return;
        }
        let succeeded = self.check_update().await;
        end_busy();
        self.check_at = Some(if succeeded {
            u64::MAX
        } else {
            Instant::now().as_secs().saturating_add(CHECK_RETRY_SECS)
        });
    }

    /// Reads the latest release. A release newer than the running firmware becomes `available`,
    /// unless the bootloader rolled it back (see `UpdateStatus::Rejected`). A failed check keeps the
    /// previous answer, and its failure is shown by the update screen. Returns whether the check succeeded.
    async fn check_update(&mut self) -> bool {
        // The update futures are large. Boxed, they stay out of the frames of the control task.
        let check = Box::pin(ota::check(self.stack, &mut self.trng));
        match check.await {
            Ok(release) => {
                let running = ota::boot_info().version;
                let newer = release.version > running;
                let offered = newer && !ota::is_rejected(release.version);
                self.set_available(offered.then_some(release));
                true
            }
            Err(_) => false,
        }
    }

    /// Runs the saves still queued, and a volume change still inside its delay, so that the reset
    /// of an update does not drop them.
    async fn flush_jobs(&mut self) {
        while let Some(job) = persist::queued_job() {
            self.job(job).await;
        }
        if let Some(level) = persist::flush_volume() {
            self.job(Job::SaveVolume(level)).await;
        }
    }

    /// Installs `available`. `ota::install` returns only when the update stopped, and the update
    /// screen shows why. The Wi-Fi state carries on as before.
    async fn install(&mut self) {
        let Some(release) = self.available else {
            warn!("OTA: no newer release to install");
            return;
        };
        self.flush_jobs().await;
        let install = Box::pin(ota::install(
            self.stack,
            &mut self.trng,
            self.store,
            &release,
        ));
        let _ = install.await;
    }

    fn set_available(&mut self, release: Option<Release>) {
        self.available = release;
        AVAILABLE.lock(|cell| cell.set(release.map(|release| release.version)));
    }

    /// Applies an event, then the effects it produces, until an effect produces no event.
    async fn dispatch(&mut self, event: Event) {
        let mut event = event;
        loop {
            let (phase, effect) = self.phase.next(event);
            self.set_phase(phase);
            let Some(effect) = effect else {
                return;
            };
            match self.run_effect(effect).await {
                Some(next) => event = next,
                None => return,
            }
        }
    }

    fn set_phase(&mut self, phase: Phase) {
        if phase != self.phase {
            self.deadline = None;
        }
        self.phase = phase;
        set_status(phase.status());
        debug!("Wi-Fi: phase {phase:?}");
    }

    /// Runs one effect. Returns the event that its result produces, if any.
    async fn run_effect(&mut self, effect: Effect) -> Option<Event> {
        match effect {
            Effect::Scan => {
                self.scan().await;
                None
            }
            Effect::Connect { screen } => Some(self.connect(screen).await),
            Effect::Save => {
                self.save().await;
                Some(Event::Saved)
            }
            Effect::Erase => {
                if !self.store.forget().await {
                    warn!("Wi-Fi: the saved record stays in flash");
                }
                self.saved = None;
                Some(Event::Erased)
            }
            Effect::Disconnect => {
                self.drop_link().await;
                None
            }
            Effect::FetchTime => Some(self.fetch_time().await),
            Effect::RetryIn(seconds) | Effect::RefreshIn(seconds) => {
                self.deadline = Some(Instant::now() + Duration::from_secs(u64::from(seconds)));
                None
            }
        }
    }

    async fn connect(&mut self, screen: bool) -> Event {
        let event = if screen {
            let Some((credentials, auth)) = self.pending.take() else {
                error!("Wi-Fi: no typed network to join");
                return Event::RadioFailed;
            };
            let event = join(
                &mut self.controller,
                self.stack,
                &mut self.link,
                &credentials,
                auth,
            )
            .await;
            if event == Event::IpUp {
                // Kept until `save` writes it to the flash.
                self.pending = Some((credentials, auth));
            }
            event
        } else {
            let Some(credentials) = self.saved.as_ref() else {
                error!("Wi-Fi: no saved network to join");
                return Event::RadioFailed;
            };
            join(
                &mut self.controller,
                self.stack,
                &mut self.link,
                credentials,
                auth_of_saved(credentials),
            )
            .await
        };
        if event == Event::IpUp && !self.heap_logged {
            self.heap_logged = true;
            info!(
                "Heap after the first connection: {}",
                esp_alloc::HEAP.stats()
            );
        }
        event
    }

    /// Writes the typed credentials, which have just got an address, and keeps them in RAM.
    async fn save(&mut self) {
        let Some((credentials, _)) = self.pending.take() else {
            return;
        };
        if !self.store.save(&credentials).await {
            warn!("Wi-Fi: the network works, but it was not saved in flash");
        }
        self.saved = Some(credentials);
    }

    async fn drop_link(&mut self) {
        if self.link {
            disconnect(&mut self.controller).await;
            self.link = false;
        }
    }

    async fn scan(&mut self) {
        let started = Instant::now();
        let config = ScanConfig::default();
        // A scan that does not return in time ends with no result, as a failed scan does.
        match with_timeout(RADIO_CALL_TIMEOUT, self.controller.scan_async(&config)).await {
            Ok(Ok(access_points)) => {
                info!(
                    "Wi-Fi: scan in {} ms, {} access points",
                    started.elapsed().as_millis(),
                    access_points.len()
                );
                publish_scan(&access_points);
            }
            Ok(Err(err)) => {
                warn!("Wi-Fi: scan failed: {err:?}");
                publish_scan(&[]);
            }
            Err(_) => {
                warn!("Wi-Fi: scan did not finish within 10 s");
                publish_scan(&[]);
            }
        }
    }

    async fn fetch_time(&mut self) -> Event {
        // The DNS query has no timeout of its own, so the whole request has one.
        let request = https_time::fetch_unix(self.stack, &mut self.trng);
        match with_timeout(REQUEST_TIMEOUT, request).await {
            Ok(Ok(unix)) => {
                https_time::set_clock(unix);
                info!("HTTPS: clock set");
                Event::TimeOk
            }
            Ok(Err(err)) => {
                warn!("HTTPS: time request failed: {err:?}");
                Event::TimeFailed
            }
            Err(_) => {
                warn!("HTTPS: no answer within 30 s");
                Event::TimeFailed
            }
        }
    }

    /// Time request of the soak test. It only reports success: the state machine is not involved.
    async fn soak_time(&mut self) -> bool {
        let request = https_time::fetch_unix(self.stack, &mut self.trng);
        match with_timeout(REQUEST_TIMEOUT, request).await {
            Ok(Ok(unix)) => {
                https_time::set_clock(unix);
                info!("Soak: HTTPS: clock set");
                true
            }
            Ok(Err(err)) => {
                warn!("Soak: HTTPS: time request failed: {err:?}");
                false
            }
            Err(_) => {
                warn!("Soak: HTTPS: no answer within 30 s");
                false
            }
        }
    }
}

/// Associates with the network and waits for its address. Returns the event that tells the
/// state machine how it went. The link flag follows the radio.
async fn join(
    controller: &mut WifiController<'static>,
    stack: Stack<'static>,
    link: &mut bool,
    credentials: &Credentials,
    auth: Auth,
) -> Event {
    let Some(station) = station_config(credentials, auth) else {
        warn!("Wi-Fi: the password does not fit {auth:?}");
        return Event::AuthFailed;
    };
    let ssid = core::str::from_utf8(credentials.ssid()).unwrap_or("(SSID not UTF-8)");
    if *link {
        disconnect(controller).await;
        *link = false;
    }
    if let Err(err) = controller.set_config(&RadioConfig::Station(station)) {
        error!("Wi-Fi: configuration refused: {err:?}");
        return Event::RadioFailed;
    }
    info!("Wi-Fi: joining {ssid}");
    let started = Instant::now();
    match with_timeout(CONNECT_TIMEOUT, controller.connect_async()).await {
        Err(_) => {
            warn!("Wi-Fi: no association within 30 s");
            disconnect(controller).await;
            Event::DhcpFailed
        }
        Ok(Err(ConnectionError::Failed(info))) => {
            warn!("Wi-Fi: association failed: {:?}", info.reason);
            failure_event(info.reason)
        }
        Ok(Err(err)) => {
            // `ConnectionError::WifiError`, or a variant added by a later esp-radio.
            error!("Wi-Fi: association error: {err:?}");
            Event::RadioFailed
        }
        Ok(Ok(_)) => {
            *link = true;
            info!("Wi-Fi: associated in {} ms", started.elapsed().as_millis());
            let dhcp = Instant::now();
            match with_timeout(DHCP_TIMEOUT, stack.wait_config_up()).await {
                Ok(()) => {
                    info!("Wi-Fi: DHCP address in {} ms", dhcp.elapsed().as_millis());
                    Event::IpUp
                }
                Err(_) => {
                    warn!("Wi-Fi: no DHCP address within 30 s");
                    disconnect(controller).await;
                    *link = false;
                    Event::DhcpFailed
                }
            }
        }
    }
}

/// Drops the association. A disconnect that does not return within `RADIO_CALL_TIMEOUT` is only
/// logged: the caller treats the link as dropped either way.
async fn disconnect(controller: &mut WifiController<'static>) {
    match with_timeout(RADIO_CALL_TIMEOUT, controller.disconnect_async()).await {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => debug!("Wi-Fi: disconnect: {err:?}"),
        Err(_) => warn!("Wi-Fi: disconnect did not finish within 10 s"),
    }
}

/// Station configuration for a network. Open networks take an empty password, and WPA2 takes
/// 8 to 63 characters. WPA3 has no configuration in esp-radio, so it gives `None`.
fn station_config(credentials: &Credentials, auth: Auth) -> Option<StationConfig> {
    let ssid = Ssid::try_from(credentials.ssid()).ok()?;
    let password = credentials.password();
    let authentication = match auth {
        Auth::Open if password.is_empty() => AuthenticationMethodConfig::Open,
        Auth::Wpa2 | Auth::Wpa2Wpa3 if password.len() >= 8 => {
            AuthenticationMethodConfig::Wpa2Personal(Password::try_from(password).ok()?)
        }
        _ => return None,
    };
    Some(
        StationConfig::default()
            .with_ssid(ssid)
            .with_authentication(authentication),
    )
}

/// A record has no security field: an empty password means an open network, any other means WPA2.
fn auth_of_saved(credentials: &Credentials) -> Auth {
    if credentials.password().is_empty() {
        Auth::Open
    } else {
        Auth::Wpa2
    }
}

/// Wrong-password reasons give `AuthFailed`. Other reasons, such as a missing access point,
/// give `DhcpFailed`, the failure for a link that does not come up.
fn failure_event(reason: DisconnectReason) -> Event {
    match reason {
        DisconnectReason::AuthenticationFailed
        | DisconnectReason::FourWayHandshakeTimeout
        | DisconnectReason::HandshakeTimeout
        | DisconnectReason::MicFailure
        | DisconnectReason::IeIn4wayDiffers
        | DisconnectReason::_802_1xAuthenticationFailed => Event::AuthFailed,
        _ => Event::DhcpFailed,
    }
}

/// Keeps the networks of a scan, ranked and without duplicates, for `take_scan`.
fn publish_scan(access_points: &[AccessPointInfo]) {
    let mut found: Vec<Network> = access_points
        .iter()
        .filter_map(|ap| {
            Network::new(
                ap.ssid.as_bytes(),
                ap.signal_strength,
                auth_of(ap.auth_method),
            )
        })
        .collect();
    let count = rank(&mut found);
    let mut networks = [None; MAX_NETWORKS];
    for (slot, network) in networks.iter_mut().zip(&found[..count]) {
        *slot = Some(*network);
    }
    SCAN.lock(|cell| cell.set(Some(ScanResult { networks, count })));
}

/// Maps the radio's security mode to the modes the screen knows. Modes that esp-radio cannot
/// join, such as WPA3 and the enterprise modes, become `Unsupported`.
fn auth_of(method: Option<AuthenticationMethod>) -> Auth {
    match method {
        Some(AuthenticationMethod::None) => Auth::Open,
        // WPA/WPA2 mixed access points also accept WPA2, so they are joined as WPA2.
        Some(AuthenticationMethod::Wpa2Personal | AuthenticationMethod::WpaWpa2Personal) => {
            Auth::Wpa2
        }
        Some(AuthenticationMethod::Wpa2Wpa3Personal) => Auth::Wpa2Wpa3,
        Some(AuthenticationMethod::Wpa3Personal) => Auth::Wpa3,
        _ => Auth::Unsupported,
    }
}
