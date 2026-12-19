//! Bookkeeping for the RX diagnostic campaign (nlms builds only).
//!
//! This module holds no HAL types, so the host suite can test it.

use core::fmt;

pub const CONFIGS: usize = 5;
pub const TAKES: usize = 20;
pub const ROUNDS: usize = TAKES / CONFIGS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Config {
    C1,
    C2,
    C3,
    C4,
    C5,
}

impl Config {
    pub const ALL: [Config; CONFIGS] = [Config::C1, Config::C2, Config::C3, Config::C4, Config::C5];

    /// Configuration of the zero-based take `take`: C1 to C5, then again.
    pub fn of_take(take: usize) -> Config {
        Self::ALL[take % CONFIGS]
    }

    pub fn index(self) -> usize {
        match self {
            Config::C1 => 0,
            Config::C2 => 1,
            Config::C3 => 2,
            Config::C4 => 3,
            Config::C5 => 4,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Config::C1 => "C1",
            Config::C2 => "C2",
            Config::C3 => "C3",
            Config::C4 => "C4",
            Config::C5 => "C5",
        }
    }

    /// The Slint loop renders the frame into the framebuffer (C1, C2 and C5).
    pub fn renders(self) -> bool {
        matches!(self, Config::C1 | Config::C2 | Config::C5)
    }

    /// The Slint loop sends the framebuffer to the screen over QSPI (C1, C4 and C5).
    pub fn transfers(self) -> bool {
        matches!(self, Config::C1 | Config::C4 | Config::C5)
    }

    /// C5 turns the log off for the take and restores the previous level after it.
    pub fn log_muted(self) -> bool {
        self == Config::C5
    }
}

/// Per-take measurements taken inside the record loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trace {
    ring_bytes: usize,
    start_us: u64,
    last_poll_us: u64,
    last_read_us: u64,
    last_free: Option<usize>,
    polls: u32,
    max_poll_us: u64,
    max_poll_at_us: u64,
    max_read_us: u64,
    min_free: Option<usize>,
    copied: usize,
    fault_at_us: Option<u64>,
    gap_us: Option<u64>,
    free_at_fault: Option<usize>,
}

impl Trace {
    pub const fn new(ring_bytes: usize) -> Self {
        Self {
            ring_bytes,
            start_us: 0,
            last_poll_us: 0,
            last_read_us: 0,
            last_free: None,
            polls: 0,
            max_poll_us: 0,
            max_poll_at_us: 0,
            max_read_us: 0,
            min_free: None,
            copied: 0,
            fault_at_us: None,
            gap_us: None,
            free_at_fault: None,
        }
    }

    /// Starts the capture clock. Intervals and offsets count from `now_us`.
    pub fn begin(&mut self, now_us: u64) {
        *self = Self::new(self.ring_bytes);
        self.start_us = now_us;
        self.last_poll_us = now_us;
        self.last_read_us = now_us;
    }

    /// One pass through the record loop, with `available` bytes in the ring.
    pub fn poll(&mut self, now_us: u64, available: usize) {
        let interval = now_us.saturating_sub(self.last_poll_us);
        if interval > self.max_poll_us {
            self.max_poll_us = interval;
            self.max_poll_at_us = now_us.saturating_sub(self.start_us);
        }
        self.last_poll_us = now_us;
        self.polls = self.polls.saturating_add(1);
        self.last_free = Some(self.free(available));
    }

    /// A successful read of `bytes` at `now_us`. `available` is sampled just before the pop.
    pub fn read(&mut self, now_us: u64, available: usize, bytes: usize) {
        let free = self.free(available);
        let interval = now_us.saturating_sub(self.last_read_us);
        self.max_read_us = self.max_read_us.max(interval);
        self.last_read_us = now_us;
        self.copied = self.copied.saturating_add(bytes);
        self.min_free = Some(self.min_free.map_or(free, |min| min.min(free)));
    }

    /// A DMA fault detected at `now_us`. It keeps the free space of the last poll and the
    /// time since the last successful read.
    pub fn fault(&mut self, now_us: u64) {
        self.fault_at_us = Some(now_us.saturating_sub(self.start_us));
        self.gap_us = Some(now_us.saturating_sub(self.last_read_us));
        self.free_at_fault = self.last_free;
    }

    fn free(&self, available: usize) -> usize {
        self.ring_bytes.saturating_sub(available)
    }

    pub fn ring_bytes(&self) -> usize {
        self.ring_bytes
    }

    pub fn polls(&self) -> u32 {
        self.polls
    }

    pub fn max_poll_us(&self) -> u64 {
        self.max_poll_us
    }

    pub fn max_poll_at_us(&self) -> u64 {
        self.max_poll_at_us
    }

    pub fn max_read_us(&self) -> u64 {
        self.max_read_us
    }

    pub fn min_free(&self) -> Option<usize> {
        self.min_free
    }

    pub fn copied(&self) -> usize {
        self.copied
    }

    pub fn gap_us(&self) -> Option<u64> {
        self.gap_us
    }

    pub fn fault_at_us(&self) -> Option<u64> {
        self.fault_at_us
    }

    pub fn free_at_fault(&self) -> Option<usize> {
        self.free_at_fault
    }
}

/// Counters of the Slint loop and the touch reader, as a snapshot or as the change over one take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub touch: u32,
    pub renders: u32,
    pub transfers: u32,
}

impl Activity {
    /// The change from `start` to `self`. The counters wrap, so the change wraps too.
    pub fn since(self, start: Activity) -> Activity {
        Activity {
            touch: self.touch.wrapping_sub(start.touch),
            renders: self.renders.wrapping_sub(start.renders),
            transfers: self.transfers.wrapping_sub(start.transfers),
        }
    }
}

/// What one take contributes to the campaign summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tally {
    pub complete: bool,
    pub rx_empty: bool,
    pub max_poll_us: u64,
    pub min_free: Option<usize>,
    pub activity: Activity,
}

/// Totals of one configuration over a campaign.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub takes: u32,
    pub ok: u32,
    pub rx_empty: u32,
    pub other: u32,
    pub max_poll_us: u64,
    pub min_free: Option<usize>,
    pub min_touch: Option<u32>,
    pub min_renders: Option<u32>,
    pub min_transfers: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    rows: [Row; CONFIGS],
}

impl Summary {
    pub fn record(&mut self, config: Config, tally: Tally) {
        let row = &mut self.rows[config.index()];
        row.takes += 1;
        if tally.complete {
            row.ok += 1;
        } else if tally.rx_empty {
            row.rx_empty += 1;
        } else {
            row.other += 1;
        }
        row.max_poll_us = row.max_poll_us.max(tally.max_poll_us);
        row.min_free = match (row.min_free, tally.min_free) {
            (Some(known), Some(new)) => Some(known.min(new)),
            (known, new) => known.or(new),
        };
        row.min_touch = Some(least(row.min_touch, tally.activity.touch));
        row.min_renders = Some(least(row.min_renders, tally.activity.renders));
        row.min_transfers = Some(least(row.min_transfers, tally.activity.transfers));
    }

    pub fn row(&self, config: Config) -> Row {
        self.rows[config.index()]
    }
}

/// The smaller of the values seen so far and a new one.
fn least<T: Ord + Copy>(known: Option<T>, new: T) -> T {
    known.map_or(new, |known| known.min(new))
}

/// Prints a value, or `-` when the measurement never happened.
pub struct Opt<T>(pub Option<T>);

impl<T: fmt::Display> fmt::Display for Opt<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(value) => write!(f, "{value}"),
            None => f.write_str("-"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tally(complete: bool, rx_empty: bool, max_poll_us: u64, min_free: Option<usize>) -> Tally {
        Tally {
            complete,
            rx_empty,
            max_poll_us,
            min_free,
            activity: Activity::default(),
        }
    }

    fn tally_with(activity: Activity) -> Tally {
        Tally {
            activity,
            ..tally(true, false, 0, None)
        }
    }

    #[test]
    fn activity_since_is_the_change_of_each_counter() {
        let start = Activity {
            touch: 1,
            renders: 2,
            transfers: 3,
        };
        let end = Activity {
            touch: 4,
            renders: 7,
            transfers: 9,
        };
        assert_eq!(
            end.since(start),
            Activity {
                touch: 3,
                renders: 5,
                transfers: 6,
            }
        );
    }

    #[test]
    fn activity_since_wraps_with_the_counters() {
        let start = Activity {
            touch: u32::MAX - 1,
            renders: 0,
            transfers: u32::MAX,
        };
        let end = Activity {
            touch: 2,
            renders: 5,
            transfers: 1,
        };
        assert_eq!(
            end.since(start),
            Activity {
                touch: 4,
                renders: 5,
                transfers: 2,
            }
        );
    }

    #[test]
    fn summary_keeps_the_least_activity_of_each_configuration() {
        let mut summary = Summary::default();
        summary.record(
            Config::C1,
            tally_with(Activity {
                touch: 3,
                renders: 2,
                transfers: 1,
            }),
        );
        summary.record(
            Config::C1,
            tally_with(Activity {
                touch: 0,
                renders: 5,
                transfers: 4,
            }),
        );
        let row = summary.row(Config::C1);
        assert_eq!(
            (row.min_touch, row.min_renders, row.min_transfers),
            (Some(0), Some(2), Some(1))
        );
        assert_eq!(summary.row(Config::C2).min_touch, None);
    }

    #[test]
    fn summary_reports_zero_activity_as_a_value() {
        // C3 neither renders nor transfers, so its minimums are zero rather than missing.
        let mut summary = Summary::default();
        summary.record(Config::C3, tally_with(Activity::default()));
        assert_eq!(summary.row(Config::C3).min_renders, Some(0));
        assert_eq!(summary.row(Config::C3).min_transfers, Some(0));
    }

    #[test]
    fn plan_repeats_c1_to_c5_four_times() {
        let order: Vec<Config> = (0..TAKES).map(Config::of_take).collect();
        assert_eq!(
            &order[..6],
            &[
                Config::C1,
                Config::C2,
                Config::C3,
                Config::C4,
                Config::C5,
                Config::C1
            ]
        );
        for config in Config::ALL {
            assert_eq!(order.iter().filter(|&&c| c == config).count(), ROUNDS);
        }
        assert_eq!(ROUNDS, 4);
        assert_eq!(order.last(), Some(&Config::C5));
    }

    #[test]
    fn config_names_and_display_switches() {
        let names: Vec<&str> = Config::ALL.iter().map(|c| c.name()).collect();
        assert_eq!(names, ["C1", "C2", "C3", "C4", "C5"]);
        // C1 and C5 render and transfer, C2 only renders, C3 does neither, C4 only transfers.
        assert!(Config::ALL.map(Config::renders) == [true, true, false, false, true]);
        assert!(Config::ALL.map(Config::transfers) == [true, false, false, true, true]);
        assert!(Config::ALL.map(Config::log_muted) == [false, false, false, false, true]);
    }

    #[test]
    fn trace_max_poll_interval_and_offset() {
        let mut trace = Trace::new(16384);
        trace.begin(1000);
        trace.poll(1100, 0);
        trace.poll(1500, 0);
        trace.poll(1600, 0);
        assert_eq!(trace.polls(), 3);
        assert_eq!(trace.max_poll_us(), 400);
        assert_eq!(trace.max_poll_at_us(), 500);
    }

    #[test]
    fn trace_first_poll_counts_from_begin() {
        let mut trace = Trace::new(16384);
        trace.begin(0);
        trace.poll(50, 0);
        assert_eq!(trace.max_poll_us(), 50);
        assert_eq!(trace.max_poll_at_us(), 50);
    }

    #[test]
    fn trace_max_read_interval_includes_first_read() {
        let mut trace = Trace::new(16384);
        trace.begin(0);
        trace.read(300, 0, 1024);
        trace.read(350, 0, 1024);
        assert_eq!(trace.max_read_us(), 300);
        trace.read(900, 0, 1024);
        assert_eq!(trace.max_read_us(), 550);
    }

    #[test]
    fn trace_min_free_only_samples_reads() {
        let mut trace = Trace::new(16384);
        trace.begin(0);
        trace.poll(10, 2000);
        trace.poll(20, 12000);
        assert_eq!(trace.min_free(), None);
        trace.read(30, 12000, 1024);
        assert_eq!(trace.min_free(), Some(4384));
        trace.read(40, 4096, 1024);
        assert_eq!(trace.min_free(), Some(4384));
        trace.read(50, 16000, 1024);
        assert_eq!(trace.min_free(), Some(384));
    }

    #[test]
    fn trace_free_bytes_saturate_when_ring_looks_overfull() {
        let mut trace = Trace::new(16384);
        trace.begin(0);
        trace.read(10, 99_999, 1024);
        assert_eq!(trace.min_free(), Some(0));
    }

    #[test]
    fn trace_fault_keeps_free_space_of_last_poll() {
        let mut trace = Trace::new(16384);
        trace.begin(1000);
        assert_eq!(trace.fault_at_us(), None);
        trace.poll(1100, 1000);
        trace.poll(1200, 15000);
        trace.fault(1250);
        assert_eq!(trace.fault_at_us(), Some(250));
        assert_eq!(trace.free_at_fault(), Some(1384));
    }

    #[test]
    fn trace_fault_before_any_poll_has_no_free_space() {
        let mut trace = Trace::new(16384);
        trace.begin(0);
        trace.fault(5);
        assert_eq!(trace.fault_at_us(), Some(5));
        assert_eq!(trace.free_at_fault(), None);
    }

    #[test]
    fn trace_counts_copied_bytes_and_gap_since_last_read() {
        let mut trace = Trace::new(16384);
        trace.begin(0);
        trace.read(100, 0, 1024);
        trace.read(200, 0, 2048);
        assert_eq!(trace.copied(), 3072);
        assert_eq!(trace.gap_us(), None);
        trace.fault(350);
        assert_eq!(trace.gap_us(), Some(150));
    }

    #[test]
    fn trace_gap_without_read_counts_from_begin() {
        let mut trace = Trace::new(16384);
        trace.begin(1000);
        trace.fault(1400);
        assert_eq!(trace.gap_us(), Some(400));
        assert_eq!(trace.copied(), 0);
    }

    #[test]
    fn summary_partitions_takes_by_outcome() {
        let mut summary = Summary::default();
        summary.record(Config::C1, tally(true, false, 10, Some(8000)));
        summary.record(Config::C1, tally(false, true, 130_000, Some(0)));
        summary.record(Config::C1, tally(false, false, 20, Some(4000)));
        let row = summary.row(Config::C1);
        assert_eq!((row.takes, row.ok, row.rx_empty, row.other), (3, 1, 1, 1));
        assert_eq!(row.max_poll_us, 130_000);
        assert_eq!(row.min_free, Some(0));
    }

    #[test]
    fn summary_keeps_configurations_apart() {
        let mut summary = Summary::default();
        summary.record(Config::C4, tally(false, true, 5, None));
        assert_eq!(summary.row(Config::C4).rx_empty, 1);
        assert_eq!(summary.row(Config::C4).min_free, None);
        assert_eq!(summary.row(Config::C2), Row::default());
    }

    #[test]
    fn opt_prints_value_or_dash() {
        assert_eq!(format!("{}", Opt(Some(4096usize))), "4096");
        assert_eq!(format!("{}", Opt::<u64>(None)), "-");
    }

    #[test]
    fn config_index_numbers_the_summary_rows() {
        assert_eq!(Config::ALL.map(Config::index), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn summary_counts_the_fifth_configuration() {
        let mut summary = Summary::default();
        summary.record(Config::C5, tally(true, false, 12, Some(8000)));
        summary.record(Config::C5, tally(false, true, 40, Some(0)));
        let row = summary.row(Config::C5);
        assert_eq!((row.takes, row.ok, row.rx_empty), (2, 1, 1));
        assert_eq!(summary.row(Config::C4), Row::default());
    }

    #[test]
    fn fresh_trace_starts_from_zero_without_begin() {
        let mut trace = Trace::new(16384);
        assert_eq!(trace.polls(), 0);
        assert_eq!(trace.max_poll_us(), 0);
        assert_eq!(trace.max_poll_at_us(), 0);
        assert_eq!(trace.max_read_us(), 0);
        assert_eq!(trace.copied(), 0);
        assert_eq!(trace.min_free(), None);
        assert_eq!(trace.gap_us(), None);
        assert_eq!(trace.fault_at_us(), None);
        assert_eq!(trace.free_at_fault(), None);
        // Without begin, the clock counts from zero.
        trace.poll(5, 0);
        assert_eq!(trace.max_poll_us(), 5);
        assert_eq!(trace.max_poll_at_us(), 5);
        trace.read(7, 0, 0);
        assert_eq!(trace.max_read_us(), 7);
    }

    #[test]
    fn trace_max_poll_keeps_the_first_of_equal_intervals() {
        let mut trace = Trace::new(16384);
        trace.begin(0);
        trace.poll(100, 0);
        trace.poll(200, 0);
        trace.poll(300, 0);
        assert_eq!(trace.max_poll_us(), 100);
        assert_eq!(trace.max_poll_at_us(), 100);
    }
}
