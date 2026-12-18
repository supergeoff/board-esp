use core::sync::atomic::{AtomicBool, Ordering};

use embassy_executor::Spawner;
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, signal::Signal,
};
use embassy_time::{Duration, Instant, Timer, with_deadline, with_timeout};
use es8311::{ClockConfig, Es8311, Resolution};
use esp_hal::{
    Blocking, delay::Delay, dma::DmaTxBuf, dma_tx_buffer, gpio::Output, i2c::master::I2c,
    i2s::master::I2sTx, system::Cpu,
};
use esp_rtos::{
    embassy::Executor,
    thread::{Stack, ThreadSpawner},
};
use log::error;
use static_cell::{ConstStaticCell, StaticCell};

use crate::{axp2101, tone};

pub const SAMPLE_RATE: u32 = 22_050;
const TONE_BYTES: usize = tone::FRAMES * 4;
static AUDIO_STACK: ConstStaticCell<Stack<4096>> = ConstStaticCell::new(Stack::new());
static AUDIO_EXECUTOR: StaticCell<Executor> = StaticCell::new();
static PLAY: Channel<CriticalSectionRawMutex, tone::PlaybackRequest, 1> = Channel::new();
static DMA_START: Signal<CriticalSectionRawMutex, Option<Instant>> = Signal::new();
static READY: AtomicBool = AtomicBool::new(false);

pub fn request(level: u8) {
    if level == 0 || !READY.load(Ordering::Relaxed) {
        return;
    }
    let request = tone::PlaybackRequest::new(level, Instant::now().as_micros());
    if PLAY.try_send(request).is_err() {
        error!("Audio: playback queue full");
    }
}

pub async fn init_codec(i2c: &mut I2c<'static, Blocking>) -> bool {
    let mut read = async |addr, write: &[u8], data: &mut [u8]| i2c.write_read(addr, write, data);
    let power = async {
        axp2101::probe(&mut read).await?;
        axp2101::sample(&mut read).await
    }
    .await;
    match power {
        Ok(sample) if tone::powered(sample.aldo1_enabled, sample.aldo1_setpoint_mv) => {}
        Ok(sample) => {
            error!("Audio: unexpected ALDO1 configuration: {sample}");
            return false;
        }
        Err(err) => {
            error!("Audio: could not read ALDO1 configuration: {err:?}");
            return false;
        }
    }

    let codec = Es8311::new(0x18);
    let clocks = ClockConfig {
        mclk_inverted: false,
        sclk_inverted: false,
        mclk_from_mclk_pin: true,
        mclk_frequency: SAMPLE_RATE * 256,
        sample_frequency: SAMPLE_RATE,
    };
    let result = codec
        .init(
            i2c,
            &clocks,
            Resolution::Bits16,
            Resolution::Bits16,
            &mut Delay::new(),
        )
        // The driver's 75% maps to DAC register 0xBF (0 dB).
        .and_then(|()| codec.volume_set(i2c, 75, None));
    if let Err(err) = &result {
        error!("ES8311: initialization failed: {err:?}");
    }
    result.is_ok()
}

pub fn start(spawner: Spawner, tx: I2sTx<'static, Blocking>, amp: Output<'static>) {
    let buffer = match dma_tx_buffer!(TONE_BYTES) {
        Ok(buffer) => buffer,
        Err(err) => {
            error!("Audio: DMA buffer unavailable: {err:?}");
            return;
        }
    };
    match watch_dma_start() {
        Ok(task) => spawner.spawn(task),
        Err(err) => {
            error!("Audio: DMA start monitor allocation failed: {err}");
            return;
        }
    }
    // Match Slint's RTOS priority so the scheduler can preempt a stalled HAL FIFO poll.
    drop(
        ThreadSpawner::from_static(AUDIO_STACK.take())
            .with_pinned_to(Cpu::current())
            .with_priority(0)
            .spawn(move || {
                AUDIO_EXECUTOR.init_with(Executor::new).run(|spawner| {
                    match playback(tx, buffer, amp) {
                        Ok(task) => {
                            spawner.spawn(task);
                            READY.store(true, Ordering::Relaxed);
                        }
                        Err(err) => error!("Audio: task allocation failed: {err}"),
                    }
                });
            }),
    );
}

#[embassy_executor::task]
async fn watch_dma_start() {
    let mut deadline = None;
    loop {
        deadline = match deadline {
            Some(until) => match with_deadline(until, DMA_START.wait()).await {
                Ok(next) => next,
                Err(_) => {
                    error!("Audio: DMA start timed out; amplifier remains off");
                    None
                }
            },
            None => DMA_START.wait().await,
        };
    }
}

#[embassy_executor::task]
async fn playback(
    mut tx: I2sTx<'static, Blocking>,
    mut buffer: DmaTxBuf,
    mut amp: Output<'static>,
) {
    loop {
        let request = PLAY.receive().await;
        if !request.is_fresh(Instant::now().as_micros()) {
            continue;
        }
        for (frame, slots) in buffer.as_mut_slice().chunks_exact_mut(4).enumerate() {
            let [low, high] = tone::sample(frame, request.level).to_le_bytes();
            slots.copy_from_slice(&[low, high, low, high]);
        }
        if !request.is_fresh(Instant::now().as_micros()) {
            continue;
        }
        DMA_START.signal(Some(Instant::from_micros(request.deadline_micros())));
        let started = tx.write(buffer);
        DMA_START.signal(None);
        let enable_amp = request.allows_amp(Instant::now().as_micros(), started.is_ok());
        let transfer = match started {
            Ok(transfer) if enable_amp => transfer,
            Ok(transfer) => {
                error!("Audio: DMA started after the deadline; discarding playback");
                (tx, buffer) = transfer.stop();
                continue;
            }
            Err((err, output, data)) => {
                amp.set_low();
                error!("Audio: DMA start failed: {err:?}");
                (tx, buffer) = (output, data);
                continue;
            }
        };
        amp.set_high();
        // HAL wait_async spins for I2S idle after DMA EOF, so poll idle with a timer instead.
        let drained = with_timeout(Duration::from_millis(250), async {
            loop {
                Timer::after_millis(1).await;
                if transfer.is_done() {
                    break;
                }
            }
        })
        .await;
        amp.set_low();
        if drained.is_err() {
            error!("Audio: I2S transfer timed out");
            (tx, buffer) = transfer.stop();
        } else {
            // is_done guarantees that wait does not block; it still reports descriptor errors.
            let (result, output, data) = transfer.wait();
            (tx, buffer) = (output, data);
            if let Err(err) = result {
                error!("Audio: DMA transfer failed: {err:?}");
            }
        }
    }
}
