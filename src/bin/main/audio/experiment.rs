use super::{
    Async, Blocking, DMA_CHUNK, DMA_START, DmaLoopBuf, DmaRxStreamBuf, I2c, I2sRxDmaTransfer,
    I2sTxDmaTransfer, Instant, MicGain, MicInput, Output, QueuedPlayback, Rx, STALL, STREAM_BYTES,
    Timer, Tx, error, info, rx_failed, rx_faults, tone::PlaybackRequest, tx_failed, with_unmuted,
};
use crate::nlms;
use core::{cell::RefCell, sync::atomic::Ordering};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::Duration;
use esp_hal::dma_rx_stream_buffer;

#[path = "diag.rs"]
mod diag;

pub(super) const CAPTURE_BYTES: usize = nlms::CAPTURE_FRAMES * nlms::FRAME_BYTES;
pub(super) const PROBE_BYTES: usize = nlms::PROBE_FRAMES * nlms::FRAME_BYTES;

pub(super) fn enable_reference(
    bus: &mut I2c<'static, Blocking>,
) -> Result<(), esp_hal::i2c::master::Error> {
    for pair in [
        [0x01, 0x20], // Clear the MIC1/2 (0x0b) and MIC3/4 (0x15) clock-off bits.
        [0x4c, 0x00], // Power the shared MIC3/4 block without enabling the MIC4 PGA.
        [0x45, 0x10 | MicGain::Gain0dB as u8],
    ] {
        bus.write(0x40u8, &pair)?;
    }
    Ok(())
}

// HAL stop() requests a halt but does not wait for the GDMA descriptor engines.
fn dma_idle() -> (bool, bool) {
    let channel = esp_hal::peripherals::DMA::regs().ch(1);
    (
        channel.in_link().read().inlink_park().bit_is_set(),
        channel.out_link().read().outlink_park().bit_is_set(),
    )
}

enum CaptureError {
    // Rejects this take only. The campaign goes on.
    Other(&'static str),
    // Stops the campaign.
    Abort(&'static str),
    Dma(Flags),
}

// Declared inside the nlms-sim extract, which stops at `fn report(`.
const WIDE_BYTES: usize = 64 * 1024;
const STOP_TIMEOUT: &str = "DMA stop timeout";

// DMA flags as the take ended. The HAL clears them when a transfer is prepared.
#[derive(Clone, Copy)]
struct Flags {
    tx_desc: bool,
    tx_done: bool,
    // End of stream, descriptor error and empty ring, in that order.
    rx: [bool; 3],
}

impl Flags {
    const NONE: Flags = Flags {
        tx_desc: false,
        tx_done: false,
        rx: [false; 3],
    };

    fn merge(self, other: Flags) -> Flags {
        Flags {
            tx_desc: self.tx_desc || other.tx_desc,
            tx_done: self.tx_done || other.tx_done,
            rx: [
                self.rx[0] || other.rx[0],
                self.rx[1] || other.rx[1],
                self.rx[2] || other.rx[2],
            ],
        }
    }
}

fn dma_flags(tx_done: bool) -> Flags {
    Flags {
        tx_desc: tx_failed(),
        tx_done,
        rx: rx_faults(),
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    Complete,
    Rejected(&'static str),
    Aborted(&'static str),
}

struct Attempt {
    config: diag::Config,
    trace: diag::Trace,
    outcome: Outcome,
    flags: Flags,
}

impl Attempt {
    fn tally(&self) -> diag::Tally {
        diag::Tally {
            complete: matches!(self.outcome, Outcome::Complete),
            rx_empty: self.flags.rx[2],
            max_poll_us: self.trace.max_poll_us(),
            min_free: self.trace.min_free(),
        }
    }
}

pub(super) async fn run(
    mic: &mut MicInput,
    tx: Tx,
    amp: &mut Output<'static>,
    (request, epoch): QueuedPlayback,
) -> Tx {
    amp.set_low();
    if !request.is_fresh(Instant::now().as_micros()) || with_unmuted(epoch, || ()).is_none() {
        info!("NLMS: skipped expired or muted request");
        return tx;
    }
    // The level of the accepted request holds for every take of the campaign.
    let level = request.level;
    nlms::CAMPAIGN_RUNNING.store(true, Ordering::Relaxed);
    info!(
        "DIAG campaign start: level={level}/4 takes={} wide_ring={WIDE_BYTES}",
        diag::TAKES
    );
    let mut tx = tx;
    let mut summary = diag::Summary::default();
    let mut aborted = None;
    for take in 0..diag::TAKES {
        if take != 0 {
            // The previous take finishes its analysis and logging before the next DMA start.
            Timer::after_millis(300).await;
        }
        let config = diag::Config::of_take(take);
        nlms::DIAG_PROGRESS.store(take as u32 + 1, Ordering::Relaxed);
        let (next, attempt) = take_once(mic, tx, amp, level, epoch, config, take + 1).await;
        tx = next;
        summary.record(config, attempt.tally());
        if let Outcome::Aborted(reason) = attempt.outcome {
            aborted = Some(reason);
            break;
        }
    }
    nlms::CAMPAIGN_RUNNING.store(false, Ordering::Relaxed);
    for config in diag::Config::ALL {
        let row = summary.row(config);
        info!(
            "DIAG summary cfg={} ok={}/{} rx_empty={} other_faults={} max_poll_us={} min_free={}",
            config.name(),
            row.ok,
            diag::ROUNDS,
            row.rx_empty,
            row.other,
            row.max_poll_us,
            diag::Opt(row.min_free),
        );
    }
    match aborted {
        None => {
            nlms::DIAG_PROGRESS.store(nlms::DIAG_DONE, Ordering::Relaxed);
            info!("DIAG campaign done");
        }
        Some(reason) => {
            nlms::DIAG_PROGRESS.store(nlms::DIAG_ABORTED, Ordering::Relaxed);
            info!("DIAG campaign aborted: {reason}");
            if reason == STOP_TIMEOUT {
                info!("DIAG restart the board: the DMA did not stop after the take");
            }
        }
    }
    tx
}

async fn take_once(
    mic: &mut MicInput,
    tx: Tx,
    amp: &mut Output<'static>,
    level: u8,
    epoch: u32,
    config: diag::Config,
    number: usize,
) -> (Tx, Attempt) {
    nlms::SLINT_PAUSED.store(config.pauses_slint(), Ordering::Relaxed);
    let (tx, attempt) = capture_take(mic, tx, amp, level, epoch, config).await;
    // Cleared on every path, once the amplifier is off and the DMA has stopped.
    nlms::SLINT_PAUSED.store(false, Ordering::Relaxed);
    log_take(number, &attempt);
    if matches!(attempt.outcome, Outcome::Complete) && config.analyzed() {
        report(&mic.samples, level);
    }
    (tx, attempt)
}

async fn capture_take(
    mic: &mut MicInput,
    tx: Tx,
    amp: &mut Output<'static>,
    level: u8,
    epoch: u32,
    config: diag::Config,
) -> (Tx, Attempt) {
    let mut trace = diag::Trace::new(if config.wide_ring() {
        WIDE_BYTES
    } else {
        STREAM_BYTES
    });
    if with_unmuted(epoch, || ()).is_none() {
        let attempt = Attempt {
            config,
            trace,
            outcome: Outcome::Aborted("muted"),
            flags: Flags::NONE,
        };
        return (tx, attempt);
    }
    // Each take gets its own deadline, so later takes start as fresh as the first.
    let request = PlaybackRequest::new(level, Instant::now().as_micros());
    let (descriptors, mut pattern) = mic
        .silence
        .take()
        .expect("audio task owns TX buffer")
        .split();
    if config.zero_tx() {
        pattern.fill(0);
    } else {
        for (index, frame) in pattern.chunks_exact_mut(nlms::FRAME_BYTES).enumerate() {
            frame.copy_from_slice(&nlms::probe_frame(index, level));
        }
    }
    let pattern = DmaLoopBuf::new(descriptors, pattern).expect("validated loop buffer size");
    DMA_START.signal(Some(Instant::from_micros(request.deadline_micros())));
    let clocks = match tx.write(pattern) {
        Ok(clocks) => clocks,
        Err((err, tx, pattern)) => {
            DMA_START.signal(None);
            mic.silence = Some(pattern);
            error!("NLMS: TX start failed: {err:?}");
            let attempt = Attempt {
                config,
                trace,
                outcome: Outcome::Aborted("TX start failed"),
                flags: Flags::NONE,
            };
            return (tx, attempt);
        }
    };
    let (rx, narrow) = mic.rx.take().expect("audio task owns RX buffer");
    let (buffer, spare) = if config.wide_ring() {
        (lend_wide(), Some(narrow))
    } else {
        (narrow, None)
    };
    let started = rx.read(buffer);
    DMA_START.signal(None);
    let result = match started {
        Ok(mut input) => {
            let result = match start_amp(&mut input, &clocks, amp, &request, epoch).await {
                Ok(()) => record(&mut input, &clocks, &mut mic.samples, epoch, &mut trace).await,
                Err(reason) => Err(match reason {
                    "muted" | "no RX frame before start deadline" => CaptureError::Abort(reason),
                    _ => CaptureError::Other(reason),
                }),
            };
            amp.set_low();
            let (rx, buffer) = input.stop();
            restore_rx(mic, rx, buffer, spare);
            result
        }
        Err((err, rx, buffer)) => {
            restore_rx(mic, rx, buffer, spare);
            error!("NLMS: RX start failed: {err:?}");
            Err(CaptureError::Abort("RX start failed"))
        }
    };
    let tx_done = clocks.is_done();
    let (tx, pattern) = clocks.stop();
    mic.silence = Some(pattern);
    let result = match result {
        Ok(()) => confirm_stop(epoch).await,
        err => err,
    };
    let (outcome, flags) = match result {
        Ok(()) => (Outcome::Complete, dma_flags(tx_done)),
        Err(CaptureError::Other(reason)) => (Outcome::Rejected(reason), dma_flags(tx_done)),
        Err(CaptureError::Dma(flags)) => (
            Outcome::Rejected("DMA fault"),
            flags.merge(dma_flags(tx_done)),
        ),
        Err(CaptureError::Abort(reason)) => (Outcome::Aborted(reason), dma_flags(tx_done)),
    };
    (
        tx,
        Attempt {
            config,
            trace,
            outcome,
            flags,
        },
    )
}

fn restore_rx(mic: &mut MicInput, rx: Rx, buffer: DmaRxStreamBuf, spare: Option<DmaRxStreamBuf>) {
    match spare {
        Some(narrow) => {
            return_wide(buffer);
            mic.rx = Some((rx, narrow));
        }
        None => mic.rx = Some((rx, buffer)),
    }
}

async fn confirm_stop(epoch: u32) -> Result<(), CaptureError> {
    let deadline = Instant::now() + STALL;
    loop {
        let idle = dma_idle();
        if Instant::now() >= deadline {
            return Err(CaptureError::Abort(STOP_TIMEOUT));
        }
        if idle == (true, true) {
            break;
        }
        Timer::after_millis(2).await;
    }
    if rx_failed() || tx_failed() {
        return Err(CaptureError::Other("DMA fault after stop"));
    }
    with_unmuted(epoch, || ()).ok_or(CaptureError::Abort("muted"))
}

async fn start_amp(
    input: &mut I2sRxDmaTransfer<'static, Async, DmaRxStreamBuf>,
    clocks: &I2sTxDmaTransfer<'static, Async, DmaLoopBuf>,
    amp: &mut Output<'static>,
    request: &PlaybackRequest,
    epoch: u32,
) -> Result<(), &'static str> {
    let deadline = Instant::now() + STALL;
    let mut first = [0; nlms::FRAME_BYTES];
    loop {
        if with_unmuted(epoch, || ()).is_none() {
            return Err("muted");
        }
        if tx_failed() || rx_failed() || clocks.is_done() {
            return Err("DMA fault before first RX frame");
        }
        if !request.is_fresh(Instant::now().as_micros()) || Instant::now() >= deadline {
            return Err("no RX frame before start deadline");
        }
        if input.available_bytes() >= first.len() {
            if input.pop(&mut first) != first.len() {
                return Err("incomplete first RX frame");
            }
            return with_unmuted(epoch, || {
                if !request.allows_amp(Instant::now().as_micros(), true)
                    || tx_failed()
                    || rx_failed()
                    || clocks.is_done()
                {
                    return Err("start rejected");
                }
                amp.set_high();
                Ok(())
            })
            .ok_or("muted")?;
        }
        Timer::after_millis(2).await;
    }
}

async fn record(
    input: &mut I2sRxDmaTransfer<'static, Async, DmaRxStreamBuf>,
    clocks: &I2sTxDmaTransfer<'static, Async, DmaLoopBuf>,
    samples: &mut [u8],
    epoch: u32,
    trace: &mut diag::Trace,
) -> Result<(), CaptureError> {
    let deadline = Instant::now() + Duration::from_millis(640) + STALL;
    let mut progress = Instant::now();
    trace.begin(Instant::now().as_micros());
    let mut count = 0;
    loop {
        if with_unmuted(epoch, || ()).is_none() {
            return Err(CaptureError::Abort("muted"));
        }
        let tx_desc = tx_failed();
        let rx = rx_faults();
        let tx_done = clocks.is_done();
        let now_us = Instant::now().as_micros();
        // Sampled once per pass. The free space before a pop comes from this value.
        let ready = input.available_bytes();
        trace.poll(now_us, ready);
        if tx_desc || rx.contains(&true) || tx_done {
            trace.fault(now_us);
            return Err(CaptureError::Dma(Flags {
                tx_desc,
                tx_done,
                rx,
            }));
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(CaptureError::Other("capture deadline"));
        }
        if count == samples.len() {
            return Ok(());
        }
        let available = ready.min(samples.len() - count);
        let aligned = available - available % nlms::FRAME_BYTES;
        if aligned != 0 {
            if input.pop(&mut samples[count..count + aligned]) != aligned {
                return Err(CaptureError::Other("incomplete RX read"));
            }
            count += aligned;
            // Keep the stall deadline independent of the copy duration.
            progress = now;
            trace.read(Instant::now().as_micros(), ready, aligned);
        } else if now >= progress + STALL {
            return Err(CaptureError::Other("RX stalled"));
        } else {
            Timer::after_millis(2).await;
        }
    }
}

fn log_take(number: usize, attempt: &Attempt) {
    let trace = &attempt.trace;
    let flags = attempt.flags;
    let (result, reason) = match attempt.outcome {
        Outcome::Complete => ("ok", "-"),
        Outcome::Rejected(reason) | Outcome::Aborted(reason) => ("fault", reason),
    };
    info!(
        "DIAG take={number}/{} cfg={} ring={} result={result} tx_desc={} tx_done={} rx_eof={} rx_desc={} rx_empty={} copied={} gap_us={} fault_at_us={} polls={} max_poll_us={}@{} max_read_us={} min_free={} free_at_fault={} reason={reason}",
        diag::TAKES,
        attempt.config.name(),
        trace.ring_bytes(),
        flags.tx_desc,
        flags.tx_done,
        flags.rx[0],
        flags.rx[1],
        flags.rx[2],
        trace.copied(),
        diag::Opt(trace.gap_us()),
        diag::Opt(trace.fault_at_us()),
        trace.polls(),
        trace.max_poll_us(),
        trace.max_poll_at_us(),
        trace.max_read_us(),
        diag::Opt(trace.min_free()),
        diag::Opt(trace.free_at_fault()),
    );
}

fn report(data: &[u8], level: u8) {
    let report = match nlms::analyze(data, level, || Instant::now().as_micros()) {
        Ok(report) => report,
        Err(fault) => {
            error!("NLMS: capture rejected: {fault:?}");
            return;
        }
    };
    info!(
        "NLMS: {} frames at 16000 Hz",
        data.len() / nlms::FRAME_BYTES
    );
    for (index, slot) in report.slots.iter().enumerate() {
        let r = libm::sqrtf(slot.correlation.abs()).copysign(slot.correlation);
        info!(
            "NLMS: slot {} peak={}/32768 clipped={} r(second half)={:.3} lag={} samples (mod 256)",
            index + 1,
            slot.peak,
            slot.clipped,
            r,
            slot.lag,
        );
    }
    log_first_half(&report.first_half);
    if let Some(a) = report.alignment {
        info!(
            "NLMS: digital TX level={level}/4 first half mic={} lag={} offset={} samples (mod 256)",
            ['A', 'B'][a.mic],
            a.lag,
            a.offset()
        );
    }
    let (mics, timing) = match report.result {
        Ok(result) => result,
        Err(fault) => {
            error!("NLMS: digital TX alignment rejected: {fault:?}");
            return;
        }
    };
    for (name, energy) in ['A', 'B'].into_iter().zip(mics) {
        if let Some(energy) = energy {
            let Some(ratio) = energy.attenuation_ratio() else {
                info!(
                    "NLMS: mic {name} attenuation unavailable; raw={} residual={}",
                    energy.raw, energy.residual
                );
                continue;
            };
            let attenuation = 10.0 * libm::log10f(ratio);
            info!(
                "NLMS: mic {name} attenuation={attenuation:.2} dB raw={} residual={}",
                energy.raw, energy.residual
            );
        } else {
            info!("NLMS: mic {name} unusable (silent or clipped)");
        }
    }
    info!(
        "NLMS: paired filters blocks={} mean={} us max={} us >=10000 us={} (includes TX regeneration)",
        timing.blocks,
        timing.total_us / timing.blocks as u64,
        timing.max_us,
        timing.overruns,
    );
}

// Logged even when alignment fails, so a rejected take still shows why.
// Kept after `report`: the nlms-sim extract stops at `fn report(`.
fn log_first_half(checks: &[nlms::MicCheck; 2]) {
    for (name, check) in ['A', 'B'].into_iter().zip(checks) {
        let r = libm::sqrtf(check.correlation.abs()).copysign(check.correlation);
        info!(
            "NLMS: first half mic {name} ac_rms={:.1} r={:.3} lag={} clipped={} status={:?}",
            check.ac_rms, r, check.lag, check.clipped, check.status,
        );
    }
}

// The 64 KiB ring is a static buffer that exists once. Takes run one after another and every
// lend is returned, so the macro runs only on the first C2 take.
static WIDE_RX: Mutex<CriticalSectionRawMutex, RefCell<Option<DmaRxStreamBuf>>> =
    Mutex::new(RefCell::new(None));

fn lend_wide() -> DmaRxStreamBuf {
    WIDE_RX
        .lock(|slot| slot.borrow_mut().take())
        .unwrap_or_else(|| dma_rx_stream_buffer!(WIDE_BYTES, DMA_CHUNK))
}

fn return_wide(buffer: DmaRxStreamBuf) {
    WIDE_RX.lock(|slot| *slot.borrow_mut() = Some(buffer));
}
