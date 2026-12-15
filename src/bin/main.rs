#![no_std]
#![no_main]
#![deny(clippy::mem_forget, clippy::large_stack_frames)]

extern crate alloc;

use alloc::{boxed::Box, rc::Rc, string::ToString};
use core::time::Duration;

use embassy_embedded_hal::shared_bus::asynch::i2c::I2cDevice;
use embassy_executor::Spawner;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
use embassy_time::{Instant, Timer};
use esp_backtrace as _;
use esp_hal::{
    Blocking,
    clock::CpuClock,
    dma_rx_buffer, dma_tx_buffer,
    gpio::{Level, Output, OutputConfig},
    i2c::master::{Config as I2cConfig, I2c, SoftwareTimeout},
    peripherals::GPIO1,
    psram::{Psram, PsramConfig, PsramMode, SpiRamFreq},
    spi::{
        Mode,
        master::{Config as SpiConfig, Spi, SpiDma},
    },
    time::Rate,
    timer::timg::TimerGroup,
};
use esp_hal_co5300::{Co5300, Config};
use log::{error, info};
use slint::{
    ComponentHandle, PhysicalSize,
    platform::{
        Platform, PlatformError, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel},
    },
};

use static_cell::StaticCell;

#[path = "../axp2101.rs"]
mod axp2101;
#[path = "main/frame_stats.rs"]
mod frame_stats;
#[path = "main/framebuffer.rs"]
mod framebuffer;

use frame_stats::FrameStats;
use framebuffer::{FRAME_HEIGHT, FRAME_WIDTH, FRAMEBUFFER_PIXELS};

esp_bootloader_esp_idf::esp_app_desc!();
slint::include_modules!();

type Bus = I2c<'static, esp_hal::Async>;
type Device = I2cDevice<'static, CriticalSectionRawMutex, Bus>;
static I2C_BUS: StaticCell<Mutex<CriticalSectionRawMutex, Bus>> = StaticCell::new();

struct DisplayPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for DisplayPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    fn duration_since_start(&self) -> Duration {
        Duration::from_micros(Instant::now().as_micros())
    }
}

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    esp_println::logger::init_logger_from_env();
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0);

    let i2c = I2c::new(
        peripherals.I2C1,
        I2cConfig::default()
            .with_frequency(Rate::from_khz(100))
            .with_software_timeout(SoftwareTimeout::Transaction(
                esp_hal::time::Duration::from_millis(5),
            )),
    )
    .map(|i2c| {
        i2c.with_sda(peripherals.GPIO15)
            .with_scl(peripherals.GPIO14)
            .into_async()
    });
    match i2c {
        Ok(i2c) => {
            let bus = I2C_BUS.init(Mutex::new(i2c));
            match poll_axp2101(I2cDevice::new(bus)) {
                Ok(token) => spawner.spawn(token),
                Err(err) => error!("AXP2101: task allocation failed: {err}"),
            }
        }
        Err(err) => error!("AXP2101: I2C configuration failed: {err:?}"),
    }

    info!("Waveshare Rust: starting PSRAM detection");
    // Match the Waveshare LVGL demo's bus settings, but detect capacity at boot.
    let psram = Psram::new(
        peripherals.PSRAM,
        PsramConfig {
            mode: PsramMode::OctalSpi,
            ram_frequency: SpiRamFreq::Freq80m,
            ..Default::default()
        },
    );
    let (pointer, bytes) = psram.raw_parts();
    let start_display = || -> Result<Co5300<'static>, ()> {
        let spi = Spi::new(
            peripherals.SPI2,
            SpiConfig::default()
                .with_frequency(Rate::from_mhz(40))
                .with_mode(Mode::_0),
        )
        .map_err(|err| error!("CO5300: SPI configuration failed: {err:?}"))?
        .with_sck(peripherals.GPIO38)
        .with_cs(peripherals.GPIO12)
        .with_sio0(peripherals.GPIO4)
        .with_sio1(peripherals.GPIO5)
        .with_sio2(peripherals.GPIO6)
        .with_sio3(peripherals.GPIO7)
        .with_dma(peripherals.DMA_CH0);
        init_display(spi, peripherals.GPIO1)
    };
    if let Some(layout) = framebuffer::psram_layout(pointer, bytes) {
        if let Ok(mut display) = start_display() {
            // SAFETY: The live PSRAM mapping is permanent. The checked layout keeps the
            // aligned, exclusively owned heap after the aligned framebuffer, within PSRAM.
            let framebuffer = unsafe {
                esp_alloc::HEAP.add_region(esp_alloc::HeapRegion::new(
                    pointer.add(layout.heap_offset),
                    layout.heap_bytes,
                    esp_alloc::MemoryCapability::External.into(),
                ));
                // Slint 1.19.1 defines Rgb565Pixel as repr(transparent) over u16;
                // zero-initialize all pixels before creating the exclusive slice.
                let pixels = pointer.cast::<Rgb565Pixel>();
                pixels.write_bytes(0, FRAMEBUFFER_PIXELS);
                core::slice::from_raw_parts_mut(pixels, FRAMEBUFFER_PIXELS)
            };
            if let Err(err) = run_slint(&mut display, framebuffer, bytes).await {
                error!("Slint: startup failed: {err}");
            }
        }
    } else {
        error!("CO5300: unusable PSRAM framebuffer and Slint heap ({bytes} bytes)");
    }

    loop {
        info!("Waveshare Rust: PSRAM={bytes} bytes");
        Timer::after_secs(1).await;
    }
}

#[embassy_executor::task]
async fn poll_axp2101(mut i2c: Device) {
    let mut transport = async |addr: u8, write: &[u8], read: &mut [u8]| {
        embedded_hal_async::i2c::I2c::write_read(&mut i2c, addr, write, read).await
    };
    match axp2101::probe(&mut transport).await {
        Ok(id) => info!("AXP2101: addr=0x34 id=0x{id:02X}"),
        Err(err) => {
            error!("AXP2101: probe failed: {err:?}");
            return;
        }
    }
    loop {
        match axp2101::sample(&mut transport).await {
            Ok(sample) => info!("AXP2101: {sample}"),
            Err(err) => error!("AXP2101: sample failed: {err:?}"),
        }
        Timer::after_secs(5).await;
    }
}

fn init_display(
    spi: SpiDma<'static, Blocking>,
    reset: GPIO1<'static>,
) -> Result<Co5300<'static>, ()> {
    const TX_BYTES: usize = 4096;
    let tx0 = dma_tx_buffer!(TX_BYTES).map_err(|err| error!("CO5300: TX0 DMA: {err:?}"))?;
    let tx1 = dma_tx_buffer!(TX_BYTES).map_err(|err| error!("CO5300: TX1 DMA: {err:?}"))?;
    let rx = dma_rx_buffer!(64).map_err(|err| error!("CO5300: RX DMA: {err:?}"))?;
    let reset = Output::new(reset, Level::High, OutputConfig::default());
    let mut display = Co5300::new(spi, [tx0, tx1], rx, reset, Config::default())
        .map_err(|err| error!("CO5300: driver configuration failed: {err:?}"))?;
    display
        .init()
        .map_err(|err| error!("CO5300: panel initialization failed: {err:?}"))?;
    Ok(display)
}

async fn run_slint(
    display: &mut Co5300<'_>,
    framebuffer: &mut [Rgb565Pixel],
    psram_bytes: usize,
) -> Result<(), PlatformError> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(DisplayPlatform(window.clone())))
        .map_err(|err| err.to_string())?;
    let ui = Phase3::new()?;
    window.set_size(PhysicalSize::new(
        u32::from(FRAME_WIDTH),
        u32::from(FRAME_HEIGHT),
    ));
    ui.show()?;

    let mut stats = FrameStats::default();
    let mut window_start: Option<Instant> = None;
    let mut next_heartbeat = Instant::now();
    loop {
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            let render_start = Instant::now();
            renderer.render(framebuffer, usize::from(FRAME_WIDTH));
            let transfer_start = Instant::now();
            let result = display.write_pixels(
                0,
                0,
                FRAME_WIDTH,
                FRAME_HEIGHT,
                framebuffer.iter().map(|pixel| pixel.0),
            );
            if let Err(err) = result {
                error!("CO5300: frame transfer failed: {err:?}");
                return;
            }
            display.wait();
            let completed = Instant::now();
            if let Some(start) = window_start {
                stats.record(
                    (transfer_start - render_start).as_micros(),
                    (completed - transfer_start).as_micros(),
                );
                if let Some(report) = stats.take_if_ready((completed - start).as_micros()) {
                    window_start = Some(completed);
                    let target_status = if report.meets_fps_target() {
                        "met"
                    } else {
                        "not met"
                    };
                    info!(
                        "Slint: {:.2} FPS (20 FPS target: {target_status}), mean render={} us, mean transfer={} us",
                        report.fps, report.mean_render_us, report.mean_transfer_us
                    );
                }
            } else {
                window_start = Some(completed);
                info!("CO5300: first Slint frame sent ({FRAME_WIDTH}x{FRAME_HEIGHT})");
            }
        });
        let now = Instant::now();
        if now >= next_heartbeat {
            info!("Waveshare Rust: PSRAM={psram_bytes} bytes");
            next_heartbeat = now + embassy_time::Duration::from_secs(1);
        }
        Timer::after_ticks(1).await;
    }
}
