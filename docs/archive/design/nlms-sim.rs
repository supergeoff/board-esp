use embassy_futures::block_on;
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
    time::Duration,
};
use tone::PlaybackRequest;
use diag::Config;
type DmaRxStreamBuf = ();
// Stand-in for esp_hal::i2s::master::Error, the error of a refused TX or RX start.
#[derive(Debug, Clone, Copy, PartialEq)]
enum I2sError { Overflow }
const STREAM_BYTES: usize = 16384;
thread_local! { static REPORTS: Cell<u32> = Cell::new(0); static TAKE_NO: Cell<u32> = Cell::new(0); static CONFIRMING: Cell<bool> = Cell::new(false); static PATTERN: RefCell<Vec<u8>> = RefCell::new(Vec::new()); }
// The log crate is not linked here. The level is a variable, and `info!` records a line only
// while it is on, as the real logger does.
mod log {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LevelFilter { Off, Info }
    thread_local! { static LEVEL: std::cell::Cell<LevelFilter> = std::cell::Cell::new(LevelFilter::Info); }
    pub fn max_level() -> LevelFilter { LEVEL.get() }
    pub fn set_max_level(level: LevelFilter) { LEVEL.set(level) }
}
fn campaign() -> bool { CASE.get().starts_with("campaign") }
// 0 = C1 to 4 = C5 for the take numbered from 1 by TAKE_NO.
fn config_index() -> usize { (TAKE_NO.get() as usize - 1) % 5 }
thread_local! {static TIME: Cell<u64>=Cell::new(0); static CASE:Cell<&'static str>=Cell::new(""); static FAULT:Cell<bool>=Cell::new(false);static HIGH:Cell<bool>=Cell::new(false);static EVER:Cell<bool>=Cell::new(false);static REPORTED:Cell<bool>=Cell::new(false);static READ:Cell<bool>=Cell::new(false);}
thread_local! { static INJECT: Cell<(u8,u64)> = Cell::new((0,u64::MAX)); static DMA: Cell<u8> = Cell::new(0); static RX_STOPPED: Cell<bool> = Cell::new(false); static TX_STOPPED: Cell<bool> = Cell::new(false); static LOG: RefCell<Vec<String>> = RefCell::new(Vec::new()); }
// Set when Tx::write starts the clocks of the current take, and holds the last park poll.
thread_local! { static CLOCKS_STARTED: Cell<bool> = Cell::new(false); static IDLE_SEEN: Cell<Option<(bool, bool)>> = Cell::new(None); }
// A take that started its clocks is logged only after both links parked. A DMA stop timeout is
// the one exception, since the links never parked.
fn check_parked_before_log(text: &str) {
    if text.starts_with("DIAG take=") && CLOCKS_STARTED.get() && !text.contains("DMA stop timeout") {
        assert_eq!(IDLE_SEEN.get(), Some((true, true)), "take logged before both links parked: {text}");
    }
}
macro_rules! info { ($($t:tt)*)=>{{assert!(!HIGH.get()); let text = format!($($t)*); if text.contains("capture discarded: DMA fault") { assert!(RX_STOPPED.get() && TX_STOPPED.get()); } check_parked_before_log(&text); if log::max_level() == log::LevelFilter::Info { LOG.with_borrow_mut(|logs| logs.push(text)); }}} }
macro_rules! error { ($($t:tt)*)=>{info!($($t)*)} }
const STALL: Duration = Duration::from_millis(150);
fn tx_failed() -> bool {
    DMA.get() & 1 != 0
}
fn rx_faults() -> [bool; 3] {
    [DMA.get() & 4 != 0, DMA.get() & 8 != 0, DMA.get() & 16 != 0]
}
fn rx_failed() -> bool {
    FAULT.get() || rx_faults().contains(&true)
}
struct Lock;
static MIC_STATE: Lock = Lock;
impl Lock {
    fn lock<R>(&self, f: impl FnOnce(()) -> R) -> R {
        f(())
    }
}
struct Instant;
impl Instant {
    fn now() -> Duration {
        Duration::from_millis(TIME.get())
    }
    fn from_micros(n: u64) -> Duration {
        Duration::from_micros(n)
    }
}
struct Monitor;
static DMA_START: Monitor = Monitor;
impl Monitor {
    fn signal(&self, _: Option<Duration>) {}
}
struct Timer;
impl Timer {
    async fn after_millis(n: u64) {
        TIME.set(TIME.get() + n);
        if CASE.get() == "campaign_activity" && n == 300 {
            // Slint and touch activity between two takes belongs to no take.
            nlms::TOUCH_EVENT_LOGS.fetch_add(7, Ordering::Relaxed);
            nlms::RENDERS.fetch_add(3, Ordering::Relaxed);
            nlms::TRANSFERS.fetch_add(5, Ordering::Relaxed);
        }
        if TX_STOPPED.get() && CONFIRMING.get() {
            assert!(!HIGH.get() && RX_STOPPED.get());
            assert!(TIME.get() - STOP_AT.get() <= 150, "unbounded stop");
            if CASE.get() == "stop_mute" {
                set_volume(0);
                set_volume(2);
            }
        }
        let (bits, at) = INJECT.get();
        if TIME.get() >= at {
            DMA.set(bits);
        }
        if CASE.get() == "during" && TIME.get() >= 16 {
            set_volume(0);
            set_volume(2);
        }
    }
}
struct Output;
impl Output {
    fn set_high(&mut self) {
        EVER.set(true);
        HIGH.set(true);
        assert!(READ.get(), "no aligned RX progress");
    }
    fn set_low(&mut self) {
        HIGH.set(false)
    }
}
struct DmaLoopBuf;
impl DmaLoopBuf {
    fn split(self) -> ((), Vec<u8>) {
        ((), vec![0; 2048])
    }
    fn new(_: (), pattern: Vec<u8>) -> Result<Self, ()> {
        PATTERN.with_borrow_mut(|kept| *kept = pattern);
        Ok(Self)
    }
}
struct Tx;
struct Clocks;
impl Tx {
    fn write(self, b: DmaLoopBuf) -> Result<Clocks, (I2sError, Tx, DmaLoopBuf)> {
        TX_STOPPED.set(false);
        TAKE_NO.set(TAKE_NO.get() + 1);
        IDLE_SEEN.set(None);
        CLOCKS_STARTED.set(false);
        if CASE.get() == "campaign_activity" {
            // Activity during take k: k touch logs, one render and two transfers.
            nlms::TOUCH_EVENT_LOGS.fetch_add(TAKE_NO.get(), Ordering::Relaxed);
            nlms::RENDERS.fetch_add(1, Ordering::Relaxed);
            nlms::TRANSFERS.fetch_add(2, Ordering::Relaxed);
        }
        if CASE.get() == "tx"
            || (CASE.get() == "campaign_tx" && TAKE_NO.get() == 2)
            || (CASE.get() == "campaign_tx_c5" && TAKE_NO.get() == 5)
        {
            Err((I2sError::Overflow, self, b))
        } else {
            CLOCKS_STARTED.set(true);
            Ok(Clocks)
        }
    }
}
impl Clocks {
    fn is_done(&self) -> bool {
        DMA.get() & 2 != 0
    }
    fn stop(self) -> (Tx, DmaLoopBuf) {
        TX_STOPPED.set(true);
        DMA.set(0);
        if CASE.get() == "late" {
            FAULT.set(true)
        }
        STOP_AT.set(TIME.get());
        match CASE.get() {
            "stop_rx_fault" => INJECT.set((4, TIME.get() + 1)),
            "stop_tx_fault" => INJECT.set((1, TIME.get() + 1)),
            _ => {}
        }
        (Tx, DmaLoopBuf)
    }
}
struct Rx;
struct Input(u64);
impl Rx {
    fn read(self, _: ()) -> Result<Input, (I2sError, Rx, ())> {
        READ.set(false);
        if CASE.get() == "rx" {
            // The link never started, so it is parked.
            RX_STOPPED.set(true);
            return Err((I2sError::Overflow, self, ()));
        }
        RX_STOPPED.set(false);
        if campaign() {
            let zero = PATTERN.with_borrow(|p| p.iter().all(|&b| b == 0));
            assert!(!zero, "every configuration transmits the probe pattern");
            let expected = [
                nlms::DisplayMode::Normal,
                nlms::DisplayMode::RenderOnly,
                nlms::DisplayMode::Frozen,
                nlms::DisplayMode::TransferOnly,
                nlms::DisplayMode::Normal,
            ][config_index()];
            assert_eq!(
                nlms::DisplayMode::from_code(nlms::DISPLAY_MODE.load(Ordering::Relaxed)),
                expected,
                "display mode of take {}",
                TAKE_NO.get()
            );
            assert_eq!(
                log::max_level() == log::LevelFilter::Off,
                config_index() == 4,
                "only C5 mutes the log during its take"
            );
            assert!(nlms::CAMPAIGN_RUNNING.load(Ordering::Relaxed));
            if (CASE.get() == "campaign_mute" && TAKE_NO.get() == 3)
                || (CASE.get() == "campaign_mute_c5" && TAKE_NO.get() == 5)
            {
                set_volume(0);
            }
            if CASE.get() == "campaign_level" && TAKE_NO.get() == 2 {
                set_volume(1);
            }
        }
        Ok(Input(0))
    }
}
impl Input {
    fn available_bytes(&mut self) -> usize {
        if matches!(CASE.get(), "campaign_fault" | "campaign_park") && TAKE_NO.get() == 2 && READ.get() {
            DMA.set(16);
        }
        if CASE.get() == "campaign_start" && TAKE_NO.get() == 2 {
            // No frame arrives in take 2, so its start deadline rejects the take.
            return 0;
        }
        if TIME.get() < self.0 + 8 {
            return 0;
        }
        match CASE.get() {
            "stalled" => 0,
            "stall_in_record" if READ.get() => 0,
            "partial" if READ.get() => 1031,
            "last_block" if READ.get() => 1200,
            "exact_first" if !READ.get() => 8,
            _ => 1024,
        }
    }
    fn pop(&mut self, b: &mut [u8]) -> usize {
        if !READ.get() && CASE.get() == "first_done" {
            DMA.set(2);
        }
        if !READ.get() && CASE.get() == "first_tx" {
            DMA.set(1);
        }
        if !READ.get() && CASE.get() == "first_rx" {
            DMA.set(8);
        }
        if READ.get() {
            assert_eq!(b.len() % 8, 0);
        }
        if CASE.get() == "short" {
            return 0;
        }
        if CASE.get() == "first" && !READ.get() {
            set_volume(0);
            set_volume(2);
        }
        if READ.get() && INJECT.get() == (8, 21) {
            TIME.set(TIME.get() + 3);
        }
        if CASE.get() == "deadline" && TIME.get() == 648 {
            TIME.set(798);
        }
        READ.set(true);
        self.0 = TIME.get();
        b.len()
    }
    fn stop(self) -> (Rx, ()) {
        RX_STOPPED.set(true);
        DMA.set(0);
        (Rx, ())
    }
}
struct MicInput {
    silence: Option<DmaLoopBuf>,
    rx: Option<(Rx, ())>,
    samples: Vec<u8>,
}
fn report(b: &[u8], level: u8) {
    assert_eq!(level, 2, "keep the queued level even after a volume change");
    assert_eq!(b.len(), 81920);
    assert!(!HIGH.get());
    REPORTED.set(true);
    REPORTS.set(REPORTS.get() + 1);
}
fn simulate(case: &'static str) {
    CASE.set(case);
    MUTED.store(false, Ordering::Relaxed);
    set_volume(2);
    let mut mic = MicInput {
        silence: Some(DmaLoopBuf),
        rx: Some((Rx, ())),
        samples: vec![0; 81920],
    };
    if case == "fresh" {
        set_volume(0);
        set_volume(2);
    }
    if case == "zero" {
        set_volume(0);
        assert!(measurement_request(PlaybackRequest::new(2, 0)).is_none());
        return;
    }
    let (request, epoch) = measurement_request(PlaybackRequest::new(2, 0)).unwrap();
    if case == "queued" {
        set_volume(0);
        set_volume(2);
    }
    if case == "nonzero_change" {
        set_volume(1);
    }
    if case == "expired" {
        TIME.set(250);
    }
    if case == "expired" {
        block_on(run(&mut mic, Tx, &mut Output, (request, epoch)));
    } else {
        block_on(take_once(&mut mic, Tx, &mut Output, 2, epoch, Config::C1, 1));
    }
    assert!(!HIGH.get());
    assert_eq!(log::max_level(), log::LevelFilter::Info, "{case}: log level left off");
    if case.starts_with("stop_") {
        assert!(EVER.get() && RX_STOPPED.get() && TX_STOPPED.get());
        assert!(mic.rx.is_some() && mic.silence.is_some());
        if case == "stop_clean" {
            assert!(REPORTED.get());
            assert_eq!(TIME.get() - STOP_AT.get(), 4);
        } else {
            assert!(!REPORTED.get(), "reported {case}");
            let reason = match case {
                "stop_rx_fault" | "stop_tx_fault" => "DMA fault after stop",
                "stop_mute" => "muted",
                _ => {
                    assert_eq!(TIME.get() - STOP_AT.get(), 150);
                    "DMA stop timeout"
                }
            };
            LOG.with_borrow(|log| assert!(log.last().unwrap().contains(reason), "{log:?}"));
        }
        return;
    }
    assert!(mic.rx.is_some() && mic.silence.is_some());
    assert_eq!(
        REPORTED.get(),
        matches!(
            case,
            "normal" | "fresh" | "nonzero_change" | "last_block" | "exact_first" | "partial"
        )
    );
    assert_eq!(
        EVER.get(),
        matches!(
            case,
            "late"
                | "normal"
                | "during"
                | "fresh"
                | "dma"
                | "nonzero_change"
                | "last_block"
                | "exact_first"
                | "partial"
                | "stall_in_record"
                | "deadline"
        )
    );
}
#[test]
fn sim_no_rx() {
    simulate("stalled")
}
#[test]
fn sim_tx_error() {
    simulate("tx")
}
#[test]
fn sim_rx_error() {
    simulate("rx")
}
#[test]
fn sim_mute_in_queue() {
    simulate("queued")
}
#[test]
fn sim_mute_during() {
    simulate("during")
}
#[test]
fn sim_expired() {
    simulate("expired")
}
#[test]
fn sim_late_fault() {
    simulate("late")
}
#[test]
fn sim_normal() {
    simulate("normal")
}
#[test]
fn sim_mute_on_first_frame() {
    simulate("first")
}
#[test]
fn sim_pop_did_not_read() {
    simulate("short")
}
#[test]
fn sim_fresh_after_mute() {
    simulate("fresh")
}
#[test]
fn sim_zero() {
    simulate("zero")
}

fn check_dma(bits: u8, at: u64, flags: &str, progress: &str) {
    INJECT.set((bits, at));
    simulate("dma");
    LOG.with_borrow(|logs| {
        let log = logs.join("\n");
        assert!(
            log.contains(flags) && log.contains(progress),
            "trace lacks DMA context: {log}"
        );
    });
}
#[test]
fn sim_dma_tx_descriptor() {
    check_dma(
        1,
        18,
        "tx_desc=true tx_done=false rx_eof=false rx_desc=false rx_empty=false",
        "copied=1024 gap_us=2000",
    );
}
#[test]
fn sim_dma_tx_done() {
    check_dma(
        2,
        18,
        "tx_desc=false tx_done=true rx_eof=false rx_desc=false rx_empty=false",
        "copied=1024 gap_us=2000",
    );
}
#[test]
fn sim_dma_rx_eof() {
    check_dma(
        4,
        18,
        "tx_desc=false tx_done=false rx_eof=true rx_desc=false rx_empty=false",
        "copied=1024 gap_us=2000",
    );
}
#[test]
fn sim_dma_rx_descriptor() {
    check_dma(
        8,
        18,
        "tx_desc=false tx_done=false rx_eof=false rx_desc=true rx_empty=false",
        "copied=1024 gap_us=2000",
    );
}
#[test]
fn sim_dma_rx_empty() {
    check_dma(
        16,
        18,
        "tx_desc=false tx_done=false rx_eof=false rx_desc=false rx_empty=true",
        "copied=1024 gap_us=2000",
    );
}
#[test]
fn sim_dma_multiple() {
    check_dma(
        31,
        18,
        "tx_desc=true tx_done=true rx_eof=true rx_desc=true rx_empty=true",
        "copied=1024 gap_us=2000",
    );
}
#[test]
fn sim_dma_before_first_block() {
    check_dma(16, 10, "rx_empty=true", "copied=0 gap_us=2000");
}
#[test]
fn sim_dma_excludes_copy_duration() {
    check_dma(8, 21, "rx_desc=true", "copied=1024 gap_us=2000");
}
#[test]
fn sim_dma_no_frame_yet() {
    INJECT.set((1, 2));
    simulate("starting");
    assert_eq!(TIME.get(), 2);
}
#[test]
fn sim_dma_first_done() {
    simulate("first_done");
}
#[test]
fn sim_dma_first_tx() {
    simulate("first_tx");
}
#[test]
fn sim_dma_first_rx() {
    simulate("first_rx");
}
#[test]
fn sim_dma_first_exact() {
    simulate("exact_first");
    assert_eq!(TIME.get(), 648);
}
#[test]
fn sim_dma_unaligned_available() {
    simulate("partial");
}
#[test]
fn sim_dma_partial_last() {
    simulate("last_block");
}
#[test]
fn sim_dma_stall_no_trace() {
    simulate("stall_in_record");
    assert_eq!(TIME.get(), 158);
    LOG.with_borrow(|l| assert!(l.last().unwrap().contains("RX stalled")));
}
#[test]
fn sim_dma_nonzero_change() {
    simulate("nonzero_change");
}
#[test]
fn sim_dma_rx_before_frame() {
    INJECT.set((8, 2));
    simulate("starting");
    assert_eq!(TIME.get(), 2);
    assert!(!READ.get());
}
#[test]
fn sim_dma_done_before_frame() {
    INJECT.set((2, 2));
    simulate("starting");
    assert_eq!(TIME.get(), 2);
    assert!(!READ.get());
}
#[test]
fn sim_exact_capture_deadline() {
    simulate("deadline");
    assert_eq!(TIME.get(), 798);
    LOG.with_borrow(|l| assert!(l.last().unwrap().contains("capture deadline")));
}

thread_local! { static STOP_AT: Cell<u64> = Cell::new(0); }
fn dma_idle() -> (bool, bool) {
    let state = dma_idle_state();
    CONFIRMING.set(state != (true, true));
    IDLE_SEEN.set(Some(state));
    state
}
fn dma_idle_state() -> (bool, bool) {
    assert!(RX_STOPPED.get() && TX_STOPPED.get() && !HIGH.get());
    let t = TIME.get() - STOP_AT.get();
    match CASE.get() {
        "campaign_stop" if TAKE_NO.get() == 3 => (false, false),
        // Take 2 is rejected, and its links park only 10 ms after the stop.
        "campaign_park" if TAKE_NO.get() == 2 => (t >= 10, t >= 10),
        "stop_rx_busy" => (false, true),
        "stop_tx_busy" => (true, false),
        "stop_exact" => (t >= 150, true),
        "stop_clean" => (t >= 2, t >= 4),
        "stop_rx_fault" | "stop_mute" => (t >= 2, true),
        "stop_tx_fault" => (true, t >= 2),
        _ => (true, true),
    }
}

#[test]
fn sim_stop_rx_fault() {
    simulate("stop_rx_fault");
}

#[test]
fn sim_stop_tx_fault() {
    simulate("stop_tx_fault");
}

#[test]
fn sim_stop_rx_busy() {
    simulate("stop_rx_busy");
}

#[test]
fn sim_stop_tx_busy() {
    simulate("stop_tx_busy");
}

#[test]
fn sim_stop_clean() {
    simulate("stop_clean");
}

#[test]
fn sim_stop_exact() {
    simulate("stop_exact");
}

#[test]
fn sim_stop_mute() {
    simulate("stop_mute");
}

fn reset() {
    LOG.with_borrow_mut(|log| log.clear());
    TAKE_NO.set(0);
    REPORTS.set(0);
    REPORTED.set(false);
    CONFIRMING.set(false);
    CLOCKS_STARTED.set(false);
    IDLE_SEEN.set(None);
    DMA.set(0);
    FAULT.set(false);
    HIGH.set(false);
    READ.set(false);
    EVER.set(false);
    RX_STOPPED.set(false);
    TX_STOPPED.set(false);
    INJECT.set((0, u64::MAX));
    TIME.set(0);
    STOP_AT.set(0);
    MUTED.store(false, Ordering::Relaxed);
    nlms::DISPLAY_MODE.store(nlms::DisplayMode::Normal as u8, Ordering::Relaxed);
    nlms::CAMPAIGN_RUNNING.store(false, Ordering::Relaxed);
    log::set_max_level(log::LevelFilter::Info);
    set_volume(2);
}

fn fresh_mic() -> MicInput {
    MicInput {
        silence: Some(DmaLoopBuf),
        rx: Some((Rx, ())),
        samples: vec![0; 81920],
    }
}

// Runs one campaign and checks what must hold after every exit path.
fn simulate_campaign(case: &'static str) -> (Vec<String>, u32) {
    reset();
    CASE.set(case);
    let mut mic = fresh_mic();
    let (request, epoch) = measurement_request(PlaybackRequest::new(2, 0)).unwrap();
    block_on(run(&mut mic, Tx, &mut Output, (request, epoch)));
    assert!(!HIGH.get(), "{case}: amplifier left on");
    assert_eq!(
        nlms::DisplayMode::from_code(nlms::DISPLAY_MODE.load(Ordering::Relaxed)),
        nlms::DisplayMode::Normal,
        "{case}: display mode left set"
    );
    assert_eq!(log::max_level(), log::LevelFilter::Info, "{case}: log level left off");
    assert!(!nlms::CAMPAIGN_RUNNING.load(Ordering::Relaxed), "{case}: campaign flag left set");
    // A transfer that failed to start was never running, so it has no stop to check.
    if !case.starts_with("campaign_tx") {
        assert!(RX_STOPPED.get() && TX_STOPPED.get(), "{case}: DMA left running");
    }
    assert!(mic.rx.is_some() && mic.silence.is_some(), "{case}: buffers not restored");
    (LOG.with_borrow(|log| log.clone()), REPORTS.get())
}

fn take_lines(log: &[String]) -> Vec<&String> {
    log.iter().filter(|line| line.starts_with("DIAG take=")).collect()
}

#[test]
fn sim_campaign_runs_twenty_takes_and_analyzes_every_complete_take() {
    let (log, reports) = simulate_campaign("campaign");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 20);
    for (k, line) in takes.iter().enumerate() {
        let cfg = ["C1", "C2", "C3", "C4", "C5"][k % 5];
        assert!(line.contains(&format!("take={}/20 cfg={cfg} ring=16384 result=ok", k + 1)), "{line}");
    }
    assert_eq!(reports, 20, "every complete take is analyzed, C2 to C4 included");
    assert!(log.iter().any(|l| l.starts_with("DIAG campaign start: level=2/4 takes=20")));
    assert!(log.iter().any(|l| l.contains("DIAG summary cfg=C5 ok=4/4 rx_empty=0 other_faults=0")));
    assert!(log.iter().all(|l| !l.contains("wide_ring")));
    assert_eq!(log.last().unwrap(), "DIAG campaign done");
}

#[test]
fn sim_campaign_rejected_take_does_not_stop_the_campaign() {
    let (log, reports) = simulate_campaign("campaign_fault");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 20);
    assert!(takes[1].contains("cfg=C2 ring=16384 result=fault"), "{}", takes[1]);
    assert!(takes[1].contains("rx_empty=true") && takes[1].contains("reason=DMA fault"), "{}", takes[1]);
    assert!(log.iter().any(|l| l.contains("DIAG summary cfg=C2 ok=3/4 rx_empty=1 other_faults=0")));
    assert_eq!(reports, 19);
    assert_eq!(log.last().unwrap(), "DIAG campaign done");
}

#[test]
fn sim_campaign_rejected_take_waits_for_both_links_before_its_log_line() {
    // The check on every "DIAG take=" line inside `info!` fails if the line comes first.
    let (log, reports) = simulate_campaign("campaign_park");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 20);
    assert!(takes[1].contains("cfg=C2 ring=16384 result=fault") && takes[1].contains("reason=DMA fault"), "{}", takes[1]);
    assert_eq!(reports, 19);
    assert_eq!(log.last().unwrap(), "DIAG campaign done");
}

#[test]
fn sim_campaign_start_deadline_rejects_one_take_and_goes_on() {
    let (log, reports) = simulate_campaign("campaign_start");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 20, "the start deadline must not abort the campaign");
    assert!(
        takes[1].contains("cfg=C2 ring=16384 result=fault")
            && takes[1].contains("reason=no RX frame before start deadline"),
        "{}",
        takes[1]
    );
    assert_eq!(reports, 19);
    assert_eq!(log.last().unwrap(), "DIAG campaign done");
}

#[test]
fn sim_campaign_mute_aborts_in_c3_and_clears_the_display_mode() {
    let (log, reports) = simulate_campaign("campaign_mute");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 3);
    assert!(takes[2].contains("cfg=C3") && takes[2].contains("reason=muted"), "{}", takes[2]);
    assert_eq!(log.last().unwrap(), "DIAG campaign aborted: muted");
    assert_eq!(reports, 2);
}

#[test]
fn sim_campaign_mute_in_c5_aborts_and_restores_the_log_level() {
    let (log, reports) = simulate_campaign("campaign_mute_c5");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 5);
    assert!(takes[4].contains("cfg=C5") && takes[4].contains("reason=muted"), "{}", takes[4]);
    assert_eq!(log.last().unwrap(), "DIAG campaign aborted: muted");
    assert_eq!(reports, 4);
}

#[test]
fn sim_campaign_stop_timeout_aborts_in_c3_and_asks_for_a_restart() {
    let (log, reports) = simulate_campaign("campaign_stop");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 3);
    assert!(takes[2].contains("cfg=C3") && takes[2].contains("reason=DMA stop timeout"), "{}", takes[2]);
    assert_eq!(log[log.len() - 2], "DIAG campaign aborted: DMA stop timeout");
    assert_eq!(log.last().unwrap(), "DIAG restart the board: the DMA did not stop after the take");
    assert_eq!(reports, 2);
}

#[test]
fn sim_campaign_tx_start_failure_aborts() {
    let (log, reports) = simulate_campaign("campaign_tx");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 2);
    assert!(takes[1].contains("start_error=Overflow reason=TX start failed"), "{}", takes[1]);
    assert_eq!(log.last().unwrap(), "DIAG campaign aborted: TX start failed");
    assert_eq!(reports, 1);
}

#[test]
fn sim_campaign_logs_the_activity_of_each_take() {
    let (log, _) = simulate_campaign("campaign_activity");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 20);
    for (k, line) in takes.iter().enumerate() {
        // Take k+1 sees k+1 touch logs, one render and two transfers, and nothing from the pauses.
        assert!(line.contains(&format!(" touch={} renders=1 transfers=2 start_error=- reason=-", k + 1)), "{line}");
    }
    assert!(log.iter().any(|l| l.starts_with("DIAG summary cfg=C1 ok=4/4 ") && l.ends_with("min_touch=1 min_renders=1 min_transfers=2")), "{log:?}");
    assert!(log.iter().any(|l| l.starts_with("DIAG summary cfg=C5 ") && l.ends_with("min_touch=5 min_renders=1 min_transfers=2")), "{log:?}");
}

#[test]
fn sim_campaign_tx_start_failure_in_c5_keeps_its_cause_in_the_take_line() {
    // C5 mutes the log during its take. The take line is logged after the level is restored.
    let (log, reports) = simulate_campaign("campaign_tx_c5");
    let takes = take_lines(&log);
    assert_eq!(takes.len(), 5);
    assert!(takes[4].contains("cfg=C5"), "{}", takes[4]);
    assert!(takes[4].contains("start_error=Overflow reason=TX start failed"), "{}", takes[4]);
    assert_eq!(log.last().unwrap(), "DIAG campaign aborted: TX start failed");
    assert_eq!(reports, 4);
}

#[test]
fn sim_campaign_rx_start_failure_aborts_on_the_first_take() {
    let (log, reports) = simulate_campaign("rx");
    assert_eq!(take_lines(&log).len(), 1);
    assert!(log.iter().any(|l| l.contains("start_error=Overflow reason=RX start failed")));
    assert_eq!(log.last().unwrap(), "DIAG campaign aborted: RX start failed");
    assert_eq!(reports, 0);
}

#[test]
fn sim_campaign_keeps_the_pressed_level_after_a_volume_change() {
    let (log, reports) = simulate_campaign("campaign_level");
    assert_eq!(take_lines(&log).len(), 20);
    assert_eq!(reports, 20);
    assert_eq!(log.last().unwrap(), "DIAG campaign done");
}

#[test]
fn sim_c4_transmits_the_probe_pattern_and_runs_the_analysis() {
    reset();
    CASE.set("normal");
    let mut mic = fresh_mic();
    let (_, epoch) = measurement_request(PlaybackRequest::new(2, 0)).unwrap();
    let _ = block_on(take_once(&mut mic, Tx, &mut Output, 2, epoch, Config::C4, 1));
    assert!(PATTERN.with_borrow(|p| p.iter().any(|&b| b != 0)));
    assert_eq!(REPORTS.get(), 1);
    LOG.with_borrow(|log| assert!(log.last().unwrap().starts_with("DIAG take=1/20 cfg=C4 ring=16384 result=ok")));
}

#[test]
fn sim_c1_transmits_the_probe_pattern() {
    reset();
    CASE.set("normal");
    let mut mic = fresh_mic();
    let (_, epoch) = measurement_request(PlaybackRequest::new(2, 0)).unwrap();
    let _ = block_on(take_once(&mut mic, Tx, &mut Output, 2, epoch, Config::C1, 1));
    assert!(PATTERN.with_borrow(|p| p.iter().any(|&b| b != 0)));
    assert_eq!(REPORTS.get(), 1);
}

#[test]
fn sim_c3_stall_during_capture_resets_the_display_mode() {
    reset();
    CASE.set("stall_in_record");
    let mut mic = fresh_mic();
    let (_, epoch) = measurement_request(PlaybackRequest::new(2, 0)).unwrap();
    let _ = block_on(take_once(&mut mic, Tx, &mut Output, 2, epoch, Config::C3, 3));
    assert_eq!(
        nlms::DisplayMode::from_code(nlms::DISPLAY_MODE.load(Ordering::Relaxed)),
        nlms::DisplayMode::Normal
    );
    assert!(!HIGH.get());
    LOG.with_borrow(|log| assert!(log.last().unwrap().contains("result=fault") && log.last().unwrap().contains("reason=RX stalled")));
}
