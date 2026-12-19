use super::{
    Async, Blocking, DMA_START, DmaLoopBuf, DmaRxStreamBuf, I2c, I2sRxDmaTransfer,
    I2sTxDmaTransfer, Instant, MicGain, MicInput, Ordering, Output, STALL, Timer, Tx, VOLUME,
    error, info, rx_failed, tone::PlaybackRequest, tx_failed, volume,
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

pub(super) async fn run(
    mic: &mut MicInput,
    tx: Tx,
    amp: &mut Output<'static>,
    request: PlaybackRequest,
) -> Tx {
    amp.set_low();
    if !request.is_fresh(Instant::now().as_micros()) || VOLUME.load(Ordering::Relaxed) == 0 {
        info!("NLMS: skipped expired or muted request");
        return tx;
    }
    // VOLUME is authoritative for rearming; a mute during capture stays latched.
    super::MUTED.store(false, Ordering::Relaxed);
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
            let result = if request.allows_amp(Instant::now().as_micros(), true)
                && volume() != 0
                && !tx_failed()
                && !rx_failed()
            {
                amp.set_high();
                record(&mut input, &clocks, &mut mic.samples).await
            } else {
                Err("start rejected")
            };
            amp.set_low();
            mic.rx = Some(input.stop());
            result
        }
        Err((err, rx, buffer)) => {
            mic.rx = Some((rx, buffer));
            error!("NLMS: RX start failed: {err:?}");
            Err("RX start failed")
        }
    };
    let (tx, pattern) = clocks.stop();
    mic.silence = Some(pattern);
    match result {
        Ok(()) => report(&mic.samples),
        Err(reason) => error!("NLMS: capture discarded: {reason}"),
    }
    tx
}

async fn record(
    input: &mut I2sRxDmaTransfer<'static, Async, DmaRxStreamBuf>,
    clocks: &I2sTxDmaTransfer<'static, Async, DmaLoopBuf>,
    samples: &mut [u8],
) -> Result<(), &'static str> {
    let deadline = Instant::now() + Duration::from_millis(640) + STALL;
    let mut progress = Instant::now();
    let mut count = 0;
    loop {
        if volume() == 0 {
            return Err("muted");
        }
        if tx_failed() || rx_failed() || clocks.is_done() {
            return Err("DMA fault");
        }
        let now = Instant::now();
        if now >= deadline {
            return Err("capture deadline");
        }
        if count == samples.len() {
            return Ok(());
        }
        let available = input.available_bytes().min(samples.len() - count);
        let aligned = available - available % nlms::FRAME_BYTES;
        if aligned != 0 {
            count += input.pop(&mut samples[count..count + aligned]);
            progress = now;
        } else if now >= progress + STALL {
            return Err("RX stalled");
        } else {
            Timer::after_millis(2).await;
        }
    }
}

fn report(data: &[u8]) {
    let report = match nlms::analyze(data, || Instant::now().as_micros()) {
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
            "NLMS: slot {} peak={}/32768 clipped={} r={:.3} lag={} samples (mod 256)",
            index + 1,
            slot.peak,
            slot.clipped,
            r,
            slot.lag,
        );
    }
    let (mics, timing) = match report.result {
        Ok(result) => result,
        Err(fault) => {
            error!("NLMS: reference rejected: {fault:?}");
            return;
        }
    };
    for (name, energy) in ['A', 'B'].into_iter().zip(mics) {
        if let Some(energy) = energy {
            let attenuation = 10.0 * libm::log10f(energy.raw / energy.residual);
            info!(
                "NLMS: mic {name} attenuation={attenuation:.2} dB raw={} residual={}",
                energy.raw, energy.residual
            );
        } else {
            info!("NLMS: mic {name} unusable (silent or clipped)");
        }
    }
    info!(
        "NLMS: paired filters blocks={} mean={} us max={} us >=10000 us={}",
        timing.blocks,
        timing.total_us / timing.blocks as u64,
        timing.max_us,
        timing.overruns,
    );
}
