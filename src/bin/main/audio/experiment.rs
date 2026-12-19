use super::{
    Async, Blocking, DMA_START, DmaLoopBuf, DmaRxStreamBuf, I2c, I2sRxDmaTransfer,
    I2sTxDmaTransfer, Instant, MicGain, MicInput, Output, QueuedPlayback, STALL, Timer, Tx, error,
    info, rx_failed, rx_faults, tone::PlaybackRequest, tx_failed, with_unmuted,
};
use crate::nlms;
use embassy_time::Duration;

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
    Other(&'static str),
    Dma {
        tx_desc: bool,
        tx_done: bool,
        rx: [bool; 3],
        copied: usize,
        gap_us: u64,
    },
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
    let (descriptors, mut pattern) = mic
        .silence
        .take()
        .expect("audio task owns TX buffer")
        .split();
    for (index, frame) in pattern.chunks_exact_mut(nlms::FRAME_BYTES).enumerate() {
        frame.copy_from_slice(&nlms::probe_frame(index, request.level));
    }
    let pattern = DmaLoopBuf::new(descriptors, pattern).expect("validated loop buffer size");
    DMA_START.signal(Some(Instant::from_micros(request.deadline_micros())));
    let clocks = match tx.write(pattern) {
        Ok(clocks) => clocks,
        Err((err, tx, pattern)) => {
            DMA_START.signal(None);
            mic.silence = Some(pattern);
            error!("NLMS: TX start failed: {err:?}");
            return tx;
        }
    };
    let (rx, buffer) = mic.rx.take().expect("audio task owns RX buffer");
    let started = rx.read(buffer);
    DMA_START.signal(None);
    let result = match started {
        Ok(mut input) => {
            let result = match start_amp(&mut input, &clocks, amp, &request, epoch).await {
                Ok(()) => record(&mut input, &clocks, &mut mic.samples, epoch).await,
                Err(reason) => Err(CaptureError::Other(reason)),
            };
            amp.set_low();
            mic.rx = Some(input.stop());
            result
        }
        Err((err, rx, buffer)) => {
            mic.rx = Some((rx, buffer));
            error!("NLMS: RX start failed: {err:?}");
            Err(CaptureError::Other("RX start failed"))
        }
    };
    let (tx, pattern) = clocks.stop();
    mic.silence = Some(pattern);
    let result = match result {
        Ok(()) => confirm_stop(epoch).await,
        err => err,
    };
    match result {
        Ok(()) => report(&mic.samples, request.level),
        Err(CaptureError::Other(reason)) => error!("NLMS: capture discarded: {reason}"),
        Err(CaptureError::Dma {
            tx_desc,
            tx_done,
            rx: [rx_eof, rx_desc, rx_empty],
            copied,
            gap_us,
        }) => error!(
            "NLMS: capture discarded: DMA fault; tx_desc={tx_desc} tx_done={tx_done} \
             rx_eof={rx_eof} rx_desc={rx_desc} rx_empty={rx_empty} copied={copied} gap_us={gap_us}"
        ),
    }
    tx
}

async fn confirm_stop(epoch: u32) -> Result<(), CaptureError> {
    let deadline = Instant::now() + STALL;
    loop {
        let idle = dma_idle();
        if Instant::now() >= deadline {
            return Err(CaptureError::Other("DMA stop timeout"));
        }
        if idle == (true, true) {
            break;
        }
        Timer::after_millis(2).await;
    }
    if rx_failed() || tx_failed() {
        return Err(CaptureError::Other("DMA fault after stop"));
    }
    with_unmuted(epoch, || ()).ok_or(CaptureError::Other("muted"))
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
) -> Result<(), CaptureError> {
    let deadline = Instant::now() + Duration::from_millis(640) + STALL;
    let mut progress = Instant::now();
    let mut last_read = progress;
    let mut count = 0;
    loop {
        if with_unmuted(epoch, || ()).is_none() {
            return Err(CaptureError::Other("muted"));
        }
        let tx_desc = tx_failed();
        let rx = rx_faults();
        let tx_done = clocks.is_done();
        if tx_desc || rx.contains(&true) || tx_done {
            return Err(CaptureError::Dma {
                tx_desc,
                tx_done,
                rx,
                copied: count,
                gap_us: (Instant::now() - last_read).as_micros(),
            });
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(CaptureError::Other("capture deadline"));
        }
        if count == samples.len() {
            return Ok(());
        }
        let available = input.available_bytes().min(samples.len() - count);
        let aligned = available - available % nlms::FRAME_BYTES;
        if aligned != 0 {
            if input.pop(&mut samples[count..count + aligned]) != aligned {
                return Err(CaptureError::Other("incomplete RX read"));
            }
            count += aligned;
            // Keep the stall deadline independent of the copy duration.
            progress = now;
            last_read = Instant::now();
        } else if now >= progress + STALL {
            return Err(CaptureError::Other("RX stalled"));
        } else {
            Timer::after_millis(2).await;
        }
    }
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
