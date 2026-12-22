//! Ten-minute coexistence test, run in the main executor (priority 0) next to the network and the
//! BLE tasks. Three branches run together until the test finishes: the samples, the HTTPS requests
//! and the audio cycles. The pure rules (start refusals, counters, verdict) live in `soak_logic`.

use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};

use alloc::string::{String, ToString};
use embassy_executor::Spawner;
use embassy_futures::join::join3;
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::{Instant, Timer};
use esp_alloc::MemoryCapability;
use log::{error, info};

use crate::audio;
use crate::ble;
use crate::ble_logic::BleStatus;
use crate::mic::State;
use crate::net::{self, Status};
use crate::soak_logic::{self, LOG_PERIOD_MS, REQUEST_PERIOD_MS, Refusal, SAMPLE_MS, Soak};
use crate::volume;

/// Step of the waits and of the pauses, so that a finished test stops the branches promptly.
const POLL_MS: u64 = 100;
/// Time allowed for the mic to reach `Waiting` after a press.
const WAITING_BUDGET_MS: u64 = 7_000;
/// Time allowed for the mic to return to `Idle`.
const IDLE_BUDGET_MS: u64 = 20_000;
/// Time the beep is given to play before the cycle counts as done.
const BEEP_HOLD_MS: u64 = 1_000;

/// State of the current test, or of the last finished one until `clear`.
static SOAK: Mutex<CriticalSectionRawMutex, Cell<Option<Soak>>> = Mutex::new(Cell::new(None));
/// Raised by `start` to wake the task.
static START: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Set from `start` until `run` has returned. A branch of the last test can still be waiting for
/// a request or for the mic after the test has finished, so the stored state alone is not enough.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Outcome of a wait for one mic state.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// The mic reached the state.
    Reached,
    /// The budget ran out first.
    Late,
    /// The test finished first.
    Finished,
}

/// Creates the test task in `spawner`, the main executor.
pub fn spawn(spawner: Spawner) {
    match soak_task() {
        Ok(token) => spawner.spawn(token),
        Err(err) => error!("Soak: task allocation failed: {err}"),
    }
}

/// Starts a test when every link is ready. Refuses while a test runs or while a software update
/// holds the network task.
pub fn start() -> Result<(), Refusal> {
    let now = now_ms();
    let running =
        ACTIVE.load(Ordering::Relaxed) || current().is_some_and(|soak| !soak.finished(now));
    soak_logic::check_start(
        cfg!(feature = "nlms"),
        net::read_cell(&net::BUSY) || running,
        net::status() == Status::Ready,
        ble::status() == BleStatus::Connected,
    )?;
    let soak = Soak::new(now, net::link_losses(), audio::incidents());
    SOAK.lock(|cell| cell.set(Some(soak)));
    ACTIVE.store(true, Ordering::Relaxed);
    START.signal(());
    Ok(())
}

/// True from the start of a test until its last take is over and its branches have returned. The
/// temporary volume of the test is set inside this window, so the volume saver and the saves of
/// takes skip it.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Ends the running test now: its end time is frozen at once, and the branches exit at their next
/// check.
pub fn stop() {
    let now = now_ms();
    update(|soak| soak.stop(now));
}

/// The current test, or the last finished one, with the present time in milliseconds.
pub fn snapshot() -> Option<(Soak, u64)> {
    let now = now_ms();
    current().map(|soak| (soak, now))
}

/// Removes the last test when it has finished. A running test stays.
pub fn clear() {
    let now = now_ms();
    SOAK.lock(|cell| {
        if cell.get().is_some_and(|soak| soak.finished(now)) {
            cell.set(None);
        }
    });
}

/// Passes the frame rate to the running test. Nothing happens outside a test.
pub fn observe_fps(fps: f32) {
    update(|soak| soak.observe_fps(fps));
}

#[embassy_executor::task]
async fn soak_task() {
    loop {
        START.wait().await;
        run().await;
    }
}

/// Runs one test from its start to its end, then restores the volume and logs the summary.
async fn run() {
    let original = volume::get();
    // Muting during the test makes it fail, since a replay at volume 0 counts as an incident.
    volume::set(soak_logic::test_volume(original));
    let usage_start = esp_alloc::HEAP.stats().max_usage;
    info!("Soak: started max_usage={usage_start}");
    let (frozen, (), ()) = join3(sample_loop(), network_loop(), audio_loop()).await;
    volume::set(original);
    if let Some(soak) = frozen {
        log_summary(&soak, now_ms(), usage_start);
    }
    ACTIVE.store(false, Ordering::Relaxed);
}

/// Whether the stored test is still running.
fn running() -> bool {
    current().is_some_and(|soak| !soak.finished(now_ms()))
}

/// Samples the heap, the BLE link and the counters until the test finishes, and logs them. Returns
/// the frozen test, which is the summary's source even when `clear` runs before the other branches
/// have returned.
async fn sample_loop() -> Option<Soak> {
    let mut logged_ms = 0;
    while running() {
        sample();
        let now = now_ms();
        let Some(soak) = current() else { break };
        if soak.elapsed_ms(now) >= logged_ms + LOG_PERIOD_MS {
            logged_ms += LOG_PERIOD_MS;
            log_progress(&soak, now);
        }
        Timer::after_millis(SAMPLE_MS).await;
    }
    // A deadline passes without any update, so this branch freezes the end when it notices.
    freeze(now_ms());
    current()
}

/// Takes one sample of each source into the stored test.
fn sample() {
    let heap = internal_free();
    let ble_connected = ble::status() == BleStatus::Connected;
    let wifi_losses = net::link_losses();
    let audio_incidents = audio::incidents();
    update(|soak| {
        soak.observe_heap(heap);
        soak.observe_ble(ble_connected);
        soak.observe_wifi(wifi_losses);
        soak.observe_audio(audio_incidents);
    });
}

/// Free bytes of the first two internal heap regions, in order. A missing region reads `usize::MAX`.
// The lint counts the copy of the heap statistics, about 1 KB, which `stats` returns by value.
#[allow(clippy::large_stack_frames)]
fn internal_free() -> [usize; 2] {
    let mut free = [usize::MAX; 2];
    let internal = esp_alloc::HEAP
        .stats()
        .region_stats
        .into_iter()
        .flatten()
        .filter(|region| region.capabilities.contains(MemoryCapability::Internal));
    for (slot, region) in free.iter_mut().zip(internal) {
        *slot = region.free;
    }
    free
}

/// Sends one HTTPS request every `REQUEST_PERIOD_MS` until the test finishes.
async fn network_loop() {
    while running() {
        let started = now_ms();
        let outcome = net::soak_request().await;
        update(|soak| soak.record_request(outcome));
        let spent = now_ms().saturating_sub(started);
        pause(REQUEST_PERIOD_MS.saturating_sub(spent)).await;
    }
}

/// Runs audio cycles one after another until the test finishes.
async fn audio_loop() {
    while running() {
        audio_cycle().await;
    }
}

/// Presses the button, waits for the recording to reach its limit, releases it and waits for the
/// replay to end, then plays the beep. A missed deadline counts as an audio incident.
async fn audio_cycle() {
    if !audio::press() {
        update(Soak::audio_refused);
        return;
    }
    let waiting = wait_mic(State::Waiting, WAITING_BUDGET_MS, true).await;
    if waiting != Wait::Reached {
        return abort_cycle(waiting).await;
    }
    audio::release();
    let idle = wait_mic(State::Idle, IDLE_BUDGET_MS, true).await;
    if idle != Wait::Reached {
        return abort_cycle(idle).await;
    }
    audio::request(volume::get());
    pause(BEEP_HOLD_MS).await;
    update(Soak::cycle_done);
}

/// Ends a cycle that did not reach its state. A missed deadline counts as an incident, then the
/// mic is cancelled when it still records and the wait for `Idle` is bounded as well.
async fn abort_cycle(wait: Wait) {
    if wait == Wait::Late {
        update(Soak::audio_refused);
    }
    if matches!(audio::mic_state(), Some(State::Recording | State::Waiting)) {
        audio::cancel();
    }
    wait_mic(State::Idle, IDLE_BUDGET_MS, false).await;
}

/// Polls the mic state every `POLL_MS` until it reaches `target`, the budget runs out, or, when
/// `abortable`, the test finishes.
async fn wait_mic(target: State, budget_ms: u64, abortable: bool) -> Wait {
    let deadline = now_ms().saturating_add(budget_ms);
    loop {
        Timer::after_millis(POLL_MS).await;
        if audio::mic_state() == Some(target) {
            return Wait::Reached;
        }
        if now_ms() >= deadline {
            return Wait::Late;
        }
        if abortable && !running() {
            return Wait::Finished;
        }
    }
}

/// Waits `ms` milliseconds, or less when the test finishes first. It always yields once.
async fn pause(ms: u64) {
    let end = now_ms().saturating_add(ms);
    loop {
        Timer::after_millis(POLL_MS).await;
        if !running() || now_ms() >= end {
            return;
        }
    }
}

/// Applies `f` to the stored test while it runs. A finished test stays as it is. When `f` ends
/// the test, its end is frozen at this instant, so the verdict and the duration stop moving.
fn update(f: impl FnOnce(&mut Soak)) {
    let now = now_ms();
    SOAK.lock(|cell| {
        if let Some(mut soak) = cell.get().filter(|soak| !soak.finished(now)) {
            f(&mut soak);
            if soak.finished(now) {
                soak.stop(now);
            }
            cell.set(Some(soak));
        }
    });
}

/// Freezes the end of the stored test at `now` when it has an outcome, such as the deadline.
fn freeze(now: u64) {
    SOAK.lock(|cell| {
        if let Some(mut soak) = cell.get().filter(|soak| soak.finished(now)) {
            soak.stop(now);
            cell.set(Some(soak));
        }
    });
}

/// Copy of the stored test, or `None` when there is none.
fn current() -> Option<Soak> {
    net::read_cell(&SOAK)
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

/// Text of the lowest frame rate, with one decimal, or `-` before the first report.
pub fn fps_text(fps: Option<f32>) -> String {
    match fps {
        Some(fps) => alloc::format!("{fps:.1}"),
        None => "-".to_string(),
    }
}

fn now_ms() -> u64 {
    Instant::now().as_millis()
}

/// Logs one progress line with the counters and the minimums.
fn log_progress(soak: &Soak, now: u64) {
    let c = &soak.counters;
    info!(
        "Soak: t={}s wifi_losses={} https={}/{}/{} ble_drops={} audio={}/{} min_free=[{}, {}] min_fps={}",
        soak.elapsed_ms(now) / 1000,
        c.wifi_losses,
        c.https_ok,
        c.https_failed,
        c.https_skipped,
        c.ble_drops,
        c.audio_cycles,
        c.audio_errors,
        free_text(soak.min_free[0]),
        free_text(soak.min_free[1]),
        fps_text(soak.min_fps),
    );
}

/// Logs the verdict, the totals and the heap usage of the finished test, from its frozen copy.
fn log_summary(soak: &Soak, now: u64, usage_start: usize) {
    let c = &soak.counters;
    info!(
        "Soak: verdict={:?} duration={}s wifi_losses={} https={}/{}/{} ble_drops={} audio={}/{} min_free=[{}, {}] min_fps={} max_usage_start={} max_usage_end={}",
        soak.verdict(now),
        soak.elapsed_ms(now) / 1000,
        c.wifi_losses,
        c.https_ok,
        c.https_failed,
        c.https_skipped,
        c.ble_drops,
        c.audio_cycles,
        c.audio_errors,
        free_text(soak.min_free[0]),
        free_text(soak.min_free[1]),
        fps_text(soak.min_fps),
        usage_start,
        esp_alloc::HEAP.stats().max_usage,
    );
    info!("Soak: heap sampled every 100 ms: shorter peaks may be missed");
}
