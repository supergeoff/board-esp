//! Pure logic of the ten-minute coexistence test: it starts only when every link is ready, counts
//! the incidents as deltas from the start, keeps the minimums, and gives the verdict.
//!
//! This file uses `core` only, so `cargo test` in `model/` runs its tests on the Mac.

/// Length of the test, in milliseconds.
pub const DURATION_MS: u64 = 600_000;
/// Period of the HTTPS request, in milliseconds.
pub const REQUEST_PERIOD_MS: u64 = 15_000;
/// Period of the heap and BLE sample, in milliseconds.
pub const SAMPLE_MS: u64 = 100;
/// Period of the log line, in milliseconds.
pub const LOG_PERIOD_MS: u64 = 60_000;

/// Reason why the test cannot start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The NLMS build does not carry the test.
    Nlms,
    /// A software update is running.
    UpdateBusy,
    /// The Wi-Fi link is not connected.
    WifiNotReady,
    /// The BLE phone is not connected.
    PhoneNotConnected,
}

impl Refusal {
    /// Text shown on the screen for this refusal.
    pub fn text(self) -> &'static str {
        match self {
            Refusal::Nlms => "Essai indisponible (nlms)",
            Refusal::UpdateBusy => "Mise à jour en cours",
            Refusal::WifiNotReady => "Wi-Fi non connecté",
            Refusal::PhoneNotConnected => "Téléphone BLE non connecté",
        }
    }
}

/// Gives the first reason that refuses the start, in the order of `Refusal`, or `Ok` when every
/// link is ready.
pub fn check_start(
    nlms: bool,
    update_busy: bool,
    wifi_ready: bool,
    ble_connected: bool,
) -> Result<(), Refusal> {
    if nlms {
        Err(Refusal::Nlms)
    } else if update_busy {
        Err(Refusal::UpdateBusy)
    } else if !wifi_ready {
        Err(Refusal::WifiNotReady)
    } else if !ble_connected {
        Err(Refusal::PhoneNotConnected)
    } else {
        Ok(())
    }
}

/// Volume the test runs at: a level of 0 is lifted to 1, any other level stays.
pub fn test_volume(current: u8) -> u8 {
    if current == 0 { 1 } else { current }
}

/// Result of one HTTPS request of the test.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// The request completed.
    Ok,
    /// The request failed.
    Failed,
    /// The network task was busy, so the request was not sent.
    Skipped,
}

/// Verdict of the test.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// The test is still running and no incident is counted.
    Running,
    /// The full duration passed without an incident.
    Passed,
    /// An incident is counted.
    Failed,
    /// The test was stopped before its end, without an incident.
    Interrupted,
}

/// Incident counters of the test. Each counter starts at zero when the test starts.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Counters {
    /// Wi-Fi losses since the start.
    pub wifi_losses: u32,
    /// HTTPS requests that completed.
    pub https_ok: u32,
    /// HTTPS requests that failed.
    pub https_failed: u32,
    /// HTTPS requests that were not sent.
    pub https_skipped: u32,
    /// BLE disconnections since the start.
    pub ble_drops: u32,
    /// Audio cycles that completed.
    pub audio_cycles: u32,
    /// Audio incidents since the start, including the cycles the test could not run.
    pub audio_errors: u32,
}

/// State of one run of the test.
// The derived `Debug` and `PartialEq` copy every field in one frame. `PartialEq` runs each turn of
// the soak screen, but the frame only lives for the comparison and is not part of a task's future.
#[allow(clippy::large_stack_frames)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Soak {
    /// Counters of the run.
    pub counters: Counters,
    /// Lowest free internal heap seen, for each of the two heap regions.
    pub min_free: [usize; 2],
    /// Lowest frame rate seen, or `None` before the first sample.
    pub min_fps: Option<f32>,
    /// Time of the start, in milliseconds.
    start_ms: u64,
    /// Wi-Fi loss total at the start.
    wifi_base: u32,
    /// Audio incident total at the start.
    audio_base: u32,
    /// Audio incidents seen since the start, from the firmware.
    audio_incidents: u32,
    /// Audio cycles the test could not run or that did not finish in time.
    audio_refusals: u32,
    /// Last BLE state seen.
    ble_connected: bool,
    /// Time the run ended, in milliseconds, frozen at the first stop, failure or deadline. `None`
    /// while the run goes on.
    ended_ms: Option<u64>,
    /// Whether the next frame rate report is still to be skipped. The first report after the
    /// start can cover seconds of the static update screen.
    fps_skip_pending: bool,
}

impl Soak {
    /// Starts a run at `now_ms`, with the totals read at that moment as the base. The phone is
    /// assumed connected until a sample says otherwise.
    pub fn new(now_ms: u64, wifi_losses: u32, audio_incidents: u32) -> Soak {
        Soak {
            counters: Counters::default(),
            min_free: [usize::MAX; 2],
            min_fps: None,
            start_ms: now_ms,
            wifi_base: wifi_losses,
            audio_base: audio_incidents,
            audio_incidents: 0,
            audio_refusals: 0,
            ble_connected: true,
            ended_ms: None,
            fps_skip_pending: true,
        }
    }

    /// Takes the Wi-Fi loss total and counts the losses since the start.
    pub fn observe_wifi(&mut self, total_losses: u32) {
        let delta = total_losses.saturating_sub(self.wifi_base);
        self.counters.wifi_losses = self.counters.wifi_losses.max(delta);
    }

    /// Takes the audio incident total and counts the incidents since the start.
    pub fn observe_audio(&mut self, total_incidents: u32) {
        let delta = total_incidents.saturating_sub(self.audio_base);
        self.audio_incidents = self.audio_incidents.max(delta);
        self.sync_audio_errors();
    }

    /// Counts one audio cycle that the test could not run or that did not finish in time.
    pub fn audio_refused(&mut self) {
        self.audio_refusals = self.audio_refusals.saturating_add(1);
        self.sync_audio_errors();
    }

    /// Keeps `audio_errors` equal to the firmware incidents plus the refused cycles.
    fn sync_audio_errors(&mut self) {
        self.counters.audio_errors = self.audio_incidents.saturating_add(self.audio_refusals);
    }

    /// Counts a fall from connected to not connected. A repeated state counts nothing.
    pub fn observe_ble(&mut self, connected: bool) {
        if self.ble_connected && !connected {
            self.counters.ble_drops = self.counters.ble_drops.saturating_add(1);
        }
        self.ble_connected = connected;
    }

    /// Keeps the lowest free heap of each region.
    pub fn observe_heap(&mut self, free: [usize; 2]) {
        self.min_free[0] = self.min_free[0].min(free[0]);
        self.min_free[1] = self.min_free[1].min(free[1]);
    }

    /// Keeps the lowest frame rate. The first report after the start is skipped.
    pub fn observe_fps(&mut self, fps: f32) {
        if self.fps_skip_pending {
            self.fps_skip_pending = false;
            return;
        }
        self.min_fps = Some(match self.min_fps {
            Some(lowest) => lowest.min(fps),
            None => fps,
        });
    }

    /// Counts one HTTPS request by its outcome.
    pub fn record_request(&mut self, outcome: Outcome) {
        let counter = match outcome {
            Outcome::Ok => &mut self.counters.https_ok,
            Outcome::Failed => &mut self.counters.https_failed,
            Outcome::Skipped => &mut self.counters.https_skipped,
        };
        *counter = counter.saturating_add(1);
    }

    /// Counts one audio cycle that completed.
    pub fn cycle_done(&mut self) {
        self.counters.audio_cycles = self.counters.audio_cycles.saturating_add(1);
    }

    /// Ends the run at `now_ms`, or at the deadline when `now_ms` is later. The first end is kept:
    /// a later call changes nothing.
    pub fn stop(&mut self, now_ms: u64) {
        if self.ended_ms.is_none() {
            self.ended_ms = Some(now_ms.min(self.deadline_ms()));
        }
    }

    /// Time of the deadline, in milliseconds.
    fn deadline_ms(&self) -> u64 {
        self.start_ms + DURATION_MS
    }

    /// Time the run counts up to at `now_ms`: the frozen end once there is one, else `now_ms`.
    fn effective_ms(&self, now_ms: u64) -> u64 {
        self.ended_ms.unwrap_or(now_ms)
    }

    /// Time run so far, in milliseconds, stopped at the frozen end or at the deadline.
    pub fn elapsed_ms(&self, now_ms: u64) -> u64 {
        self.effective_ms(now_ms)
            .min(self.deadline_ms())
            .saturating_sub(self.start_ms)
    }

    /// Time left before the end, in milliseconds.
    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.deadline_ms().saturating_sub(self.effective_ms(now_ms))
    }

    /// Verdict at `now_ms`. An incident fails the test at once, even before the end, and wins over
    /// a stop. Without an incident, reaching the deadline passes the test, and an end before the
    /// deadline interrupts it.
    pub fn verdict(&self, now_ms: u64) -> Verdict {
        let c = &self.counters;
        if c.wifi_losses > 0 || c.ble_drops > 0 || c.audio_errors > 0 {
            Verdict::Failed
        } else if self.remaining_ms(now_ms) == 0 {
            Verdict::Passed
        } else if self.ended_ms.is_some() {
            Verdict::Interrupted
        } else {
            Verdict::Running
        }
    }

    /// Whether the test has an outcome at `now_ms`.
    pub fn finished(&self, now_ms: u64) -> bool {
        self.verdict(now_ms) != Verdict::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_refusals_in_order() {
        assert_eq!(check_start(true, true, false, false), Err(Refusal::Nlms));
        assert_eq!(
            check_start(false, true, false, false),
            Err(Refusal::UpdateBusy)
        );
        assert_eq!(
            check_start(false, false, false, true),
            Err(Refusal::WifiNotReady)
        );
        assert_eq!(
            check_start(false, false, true, false),
            Err(Refusal::PhoneNotConnected)
        );
        assert_eq!(check_start(false, false, true, true), Ok(()));

        assert_eq!(Refusal::Nlms.text(), "Essai indisponible (nlms)");
        assert_eq!(Refusal::UpdateBusy.text(), "Mise à jour en cours");
        assert_eq!(Refusal::WifiNotReady.text(), "Wi-Fi non connecté");
        assert_eq!(
            Refusal::PhoneNotConnected.text(),
            "Téléphone BLE non connecté"
        );
    }

    #[test]
    fn test_volume_lifts_zero() {
        assert_eq!(test_volume(0), 1);
        assert_eq!(test_volume(1), 1);
        assert_eq!(test_volume(4), 4);
    }

    #[test]
    fn counters_are_deltas_from_start() {
        let mut soak = Soak::new(0, 3, 7);
        soak.observe_wifi(3);
        soak.observe_audio(7);
        assert_eq!(soak.counters.wifi_losses, 0);
        assert_eq!(soak.counters.audio_errors, 0);

        soak.observe_wifi(4);
        assert_eq!(soak.counters.wifi_losses, 1);

        // A total below the base saturates to zero instead of wrapping.
        soak.observe_audio(6);
        assert_eq!(soak.counters.audio_errors, 0);
    }

    #[test]
    fn ble_counts_falling_edges_only() {
        let mut soak = Soak::new(0, 0, 0);
        soak.observe_ble(true);
        soak.observe_ble(true);
        soak.observe_ble(false);
        soak.observe_ble(false);
        soak.observe_ble(true);
        soak.observe_ble(false);
        assert_eq!(soak.counters.ble_drops, 2);
    }

    #[test]
    fn heap_and_fps_keep_minimum() {
        let mut soak = Soak::new(0, 0, 0);
        assert_eq!(soak.min_fps, None);
        soak.observe_heap([500, 20_000]);
        soak.observe_heap([700, 18_000]);
        assert_eq!(soak.min_free, [500, 18_000]);

        // The first report after the start is skipped, see `first_fps_after_start_is_ignored`.
        soak.observe_fps(3.0);
        soak.observe_fps(21.0);
        soak.observe_fps(19.5);
        assert_eq!(soak.min_fps, Some(19.5));
    }

    #[test]
    fn first_fps_after_start_is_ignored() {
        let mut soak = Soak::new(0, 0, 0);
        // A report can cover seconds of the static update screen, so it must not count.
        soak.observe_fps(5.0);
        assert_eq!(soak.min_fps, None);

        soak.observe_fps(21.0);
        assert_eq!(soak.min_fps, Some(21.0));
    }

    #[test]
    fn fps_skip_applies_to_each_start() {
        let mut soak = Soak::new(0, 0, 0);
        soak.observe_fps(20.0);
        soak.observe_fps(20.0);
        assert_eq!(soak.min_fps, Some(20.0));

        let mut next = Soak::new(700_000, 0, 0);
        next.observe_fps(2.0);
        assert_eq!(next.min_fps, None);
    }

    #[test]
    fn passes_after_duration() {
        let soak = Soak::new(0, 0, 0);
        assert_eq!(soak.verdict(599_999), Verdict::Running);
        assert_eq!(soak.verdict(600_000), Verdict::Passed);
        assert_eq!(soak.remaining_ms(590_000), 10_000);
        assert_eq!(soak.remaining_ms(700_000), 0);
    }

    #[test]
    fn skipped_request_keeps_pass() {
        let mut soak = Soak::new(0, 0, 0);
        soak.record_request(Outcome::Skipped);
        soak.record_request(Outcome::Failed);
        assert_eq!(soak.counters.https_skipped, 1);
        assert_eq!(soak.counters.https_failed, 1);
        assert_eq!(soak.verdict(600_000), Verdict::Passed);
    }

    #[test]
    fn stop_interrupts() {
        let mut soak = Soak::new(0, 0, 0);
        soak.stop(60_000);
        assert_eq!(soak.verdict(60_000), Verdict::Interrupted);
        assert!(soak.finished(60_000));
    }

    #[test]
    fn stop_then_deadline_stays_interrupted() {
        let mut soak = Soak::new(0, 0, 0);
        soak.stop(60_000);
        assert_eq!(soak.verdict(700_000), Verdict::Interrupted);
        assert_eq!(soak.elapsed_ms(700_000), 60_000);
        assert_eq!(soak.remaining_ms(700_000), 540_000);
    }

    #[test]
    fn stop_keeps_first_end() {
        let mut soak = Soak::new(0, 0, 0);
        soak.stop(60_000);
        soak.stop(90_000);
        assert_eq!(soak.elapsed_ms(700_000), 60_000);
    }

    #[test]
    fn failure_end_is_frozen() {
        let mut soak = Soak::new(0, 0, 0);
        soak.observe_ble(false);
        soak.stop(90_000);
        assert_eq!(soak.elapsed_ms(500_000), 90_000);
        assert_eq!(soak.verdict(500_000), Verdict::Failed);
    }

    #[test]
    fn audio_errors_sum_incidents_and_refusals() {
        let mut soak = Soak::new(0, 0, 0);
        soak.observe_audio(1);
        soak.audio_refused();
        assert_eq!(soak.counters.audio_errors, 2);
    }

    #[test]
    fn heap_min_starts_at_max() {
        let mut soak = Soak::new(0, 0, 0);
        assert_eq!(soak.min_free, [usize::MAX; 2]);
        soak.observe_heap([10, 20]);
        assert_eq!(soak.min_free, [10, 20]);
    }

    #[test]
    fn deltas_never_decrease() {
        let mut soak = Soak::new(0, 0, 0);
        soak.observe_wifi(5);
        soak.observe_wifi(3);
        assert_eq!(soak.counters.wifi_losses, 5);
        soak.observe_audio(4);
        soak.observe_audio(2);
        assert_eq!(soak.counters.audio_errors, 4);
    }

    #[test]
    fn each_wifi_loss_fails_the_test() {
        let mut soak = Soak::new(0, 0, 0);
        soak.observe_wifi(1);
        assert_eq!(soak.counters.wifi_losses, 1);
        assert_eq!(soak.verdict(1_000), Verdict::Failed);
    }

    #[test]
    fn cycle_done_counts_one_cycle() {
        let mut soak = Soak::new(0, 0, 0);
        soak.cycle_done();
        soak.cycle_done();
        assert_eq!(soak.counters.audio_cycles, 2);
        assert_eq!(soak.verdict(1_000), Verdict::Running);
    }

    #[test]
    fn failure_wins_over_interruption() {
        let mut soak = Soak::new(0, 0, 0);
        soak.audio_refused();
        soak.stop(60_000);
        assert_eq!(soak.verdict(60_000), Verdict::Failed);

        let mut soak = Soak::new(0, 0, 0);
        soak.observe_ble(false);
        assert_eq!(soak.verdict(1_000), Verdict::Failed);
        assert!(soak.finished(1_000));
    }
}
