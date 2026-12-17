use core::sync::atomic::{AtomicBool, Ordering};

use embassy_executor::Spawner;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel};
use embassy_time::{Duration, Timer, with_timeout};
use es8311::{ClockConfig, Es8311, Resolution};
use esp_hal::{
    Async, Blocking, delay::Delay, dma::DmaTxBuf, dma_tx_buffer, gpio::Output, i2c::master::I2c,
    i2s::master::I2sTx,
};
use log::error;

use crate::{axp2101, tone};

pub const SAMPLE_RATE: u32 = 22_050;
const TONE_BYTES: usize = tone::FRAMES * 4;
static PLAY: Channel<CriticalSectionRawMutex, u8, 1> = Channel::new();
static READY: AtomicBool = AtomicBool::new(false);

pub fn request(level: u8) {
    if level != 0 && READY.load(Ordering::Relaxed) && PLAY.try_send(level).is_err() {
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

pub fn start(spawner: Spawner, tx: I2sTx<'static, Async>, amp: Output<'static>) {
    let buffer = match dma_tx_buffer!(TONE_BYTES) {
        Ok(buffer) => buffer,
        Err(err) => {
            error!("Audio: DMA buffer unavailable: {err:?}");
            return;
        }
    };
    match playback(tx, buffer, amp) {
        Ok(task) => {
            spawner.spawn(task);
            READY.store(true, Ordering::Relaxed);
        }
        Err(err) => error!("Audio: task allocation failed: {err}"),
    }
}

#[embassy_executor::task]
async fn playback(mut tx: I2sTx<'static, Async>, mut buffer: DmaTxBuf, mut amp: Output<'static>) {
    loop {
        let level = PLAY.receive().await;
        for (frame, slots) in buffer.as_mut_slice().chunks_exact_mut(4).enumerate() {
            let [low, high] = tone::sample(frame, level).to_le_bytes();
            slots.copy_from_slice(&[low, high, low, high]);
        }
        let transfer = match tx.write(buffer) {
            Ok(transfer) => transfer,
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
