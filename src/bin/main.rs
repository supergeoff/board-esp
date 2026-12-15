#![no_std]
#![no_main]
#![deny(clippy::mem_forget, clippy::large_stack_frames)]

use embassy_executor::Spawner;
use embassy_time::Timer;
use embedded_graphics::{
    mono_font::{MonoTextStyle, ascii::FONT_10X20},
    pixelcolor::Rgb565,
    prelude::{Dimensions, DrawTarget, Drawable, Point, RgbColor, Size},
    primitives::Rectangle,
    text::{Alignment, Baseline, Text, TextStyleBuilder},
};
use esp_backtrace as _;
use esp_hal::{
    clock::CpuClock,
    dma_rx_buffer, dma_tx_buffer,
    gpio::{Level, Output, OutputConfig},
    psram::{Psram, PsramConfig, PsramMode, SpiRamFreq},
    spi::{
        Mode,
        master::{Config as SpiConfig, Spi},
    },
    time::Rate,
    timer::timg::TimerGroup,
};
use esp_hal_co5300::{BufferedDisplay, Co5300, Config};
use log::{error, info};

#[path = "main/framebuffer.rs"]
mod framebuffer;

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    esp_println::logger::init_logger_from_env();
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0);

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
    let demo = || -> Result<Co5300<'static>, ()> {
        let config = Config::default();
        let count = usize::from(config.width) * usize::from(config.height);
        let required_bytes = count * size_of::<u16>();
        let pixels = pointer.cast::<u16>();
        if !framebuffer::framebuffer_fits(pixels, bytes, required_bytes) {
            error!(
                "CO5300: unusable PSRAM framebuffer ({bytes} bytes, need {required_bytes} aligned bytes)"
            );
            return Err(());
        }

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
        const TX_BYTES: usize = 4096;
        let tx0 = dma_tx_buffer!(TX_BYTES).map_err(|err| error!("CO5300: TX0 DMA: {err:?}"))?;
        let tx1 = dma_tx_buffer!(TX_BYTES).map_err(|err| error!("CO5300: TX1 DMA: {err:?}"))?;
        let rx = dma_rx_buffer!(64).map_err(|err| error!("CO5300: RX DMA: {err:?}"))?;
        let reset = Output::new(peripherals.GPIO1, Level::High, OutputConfig::default());
        let mut display = Co5300::new(spi, [tx0, tx1], rx, reset, config)
            .map_err(|err| error!("CO5300: driver configuration failed: {err:?}"))?;
        display
            .init()
            .map_err(|err| error!("CO5300: panel initialization failed: {err:?}"))?;

        // SAFETY: The live Psram handle supplies this mapped range. Its size and alignment
        // were checked, and no allocator, DMA or other code uses it. Initialize all pixels
        // before creating the exclusive slice, which stays within this one-shot demo.
        let framebuffer = unsafe {
            pixels.write_bytes(0, count);
            core::slice::from_raw_parts_mut(pixels, count)
        };
        draw_demo(&mut display, framebuffer)
            .map_err(|err| error!("CO5300: drawing or flush failed: {err:?}"))?;
        display.wait();
        info!(
            "CO5300: demo frame sent ({}x{})",
            config.width, config.height
        );
        Ok(display)
    };
    // Keep the bus pin routing active while the panel displays the one-shot frame.
    let _display = demo().ok();

    loop {
        info!("Waveshare Rust: PSRAM={bytes} bytes");
        Timer::after_secs(1).await;
    }
}

fn draw_demo(
    display: &mut Co5300<'_>,
    framebuffer: &mut [u16],
) -> Result<(), esp_hal_co5300::Error> {
    let mut graphics = BufferedDisplay::new(display, framebuffer)?;
    graphics.clear(Rgb565::BLUE)?;
    let center = graphics.bounding_box().center();
    // Mark the axes near the rim, where a shifted address window is easy to see.
    for offset in [
        Point::new(0, -208),
        Point::new(0, 208),
        Point::new(-208, 0),
        Point::new(208, 0),
    ] {
        graphics.fill_solid(
            &Rectangle::with_center(center + offset, Size::new(8, 8)),
            Rgb565::WHITE,
        )?;
    }
    Text::with_text_style(
        "CO5300 - Phase 2",
        center,
        MonoTextStyle::new(&FONT_10X20, Rgb565::WHITE),
        TextStyleBuilder::new()
            .alignment(Alignment::Center)
            .baseline(Baseline::Middle)
            .build(),
    )
    .draw(&mut graphics)?;
    graphics.flush()
}
