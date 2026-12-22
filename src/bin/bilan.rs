//! Measurement program for the C/Rust comparison of phase 18. It draws two scenes, `disk` and
//! `grid`, with the display alone and then, with the `bilan-radios` feature, with the BLE and the
//! Wi-Fi started, and prints `BILAN` lines on the serial port. The same scenes and lines exist in
//! `reference-c/bilan`. It never touches the flash, so it keeps the saved network.

#![no_std]
#![no_main]
#![deny(clippy::mem_forget)]

extern crate alloc;

use alloc::{boxed::Box, rc::Rc};
use core::time::Duration;

use embassy_executor::Spawner;
use embassy_time::{Instant, Timer};
use esp_backtrace as _;
use esp_hal::{
    Blocking,
    clock::CpuClock,
    dma_rx_buffer, dma_tx_buffer,
    gpio::{Level, Output, OutputConfig},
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
use esp_println::println;
use slint::{
    PhysicalSize,
    platform::{
        Platform, PlatformError, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel},
    },
};

#[path = "bilan/area.rs"]
mod area;
// The firmware also reads `meets_fps_target`.
#[allow(dead_code)]
#[path = "main/frame_stats.rs"]
mod frame_stats;
#[path = "main/framebuffer.rs"]
mod framebuffer;
#[cfg(feature = "bilan-radios")]
#[path = "bilan/radios.rs"]
mod radios;

use frame_stats::FrameStats;
use framebuffer::{FRAME_HEIGHT, FRAME_WIDTH, FRAMEBUFFER_PIXELS};

esp_bootloader_esp_idf::esp_app_desc!();

/// A panic stops here, with its message on the serial port, so that no later measurement hides it.
#[unsafe(no_mangle)]
fn custom_halt() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

slint::slint! {
    #[edition = "1.19"]
    export component Scene inherits Window {
        // 0 is the disk, 1 is the grid.
        in property <int> scene;
        // Milliseconds modulo 2000.
        in property <int> ms;
        property <angle> a: 360deg * ms / 2000;
        background: #102038;

        if root.scene == 0: Rectangle {
            width: 64px;
            height: 64px;
            border-radius: 32px;
            background: #ffe04b;
            x: 233px + 120px * Math.cos(a) - 32px;
            y: 233px + 120px * Math.sin(a) - 32px;
        }

        if root.scene == 1: Rectangle {
            width: 466px;
            height: 466px;
            x: 40px * Math.cos(a);
            y: 40px * Math.sin(a);
            for i in 16: Rectangle {
                width: 100px;
                height: 100px;
                border-radius: 16px;
                background: #274563;
                x: 9px + Math.mod(i, 4) * 116px;
                y: 9px + Math.floor(i / 4) * 116px;
            }
        }
    }
}

/// Length of a window, in frames not counted, after a scene or a configuration change.
const SETTLE: embassy_time::Duration = embassy_time::Duration::from_secs(1);
/// Windows of five seconds per case.
const WINDOWS: usize = 3;
const SIDE: u16 = FRAME_WIDTH;

struct DisplayPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for DisplayPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    fn duration_since_start(&self) -> Duration {
        Duration::from_micros(Instant::now().as_micros())
    }
}

#[derive(Clone, Copy)]
enum Sending {
    /// The whole screen goes out at each frame, as in the firmware.
    Full,
    /// Only the rectangles that the renderer changed go out.
    Partial,
}

impl Sending {
    fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Disk,
    Grid,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::Grid => "grid",
        }
    }
}

struct Bench<'a> {
    display: Co5300<'static>,
    framebuffer: &'a mut [Rgb565Pixel],
    window: Rc<MinimalSoftwareWindow>,
    ui: Scene,
    /// Lowest free internal heap seen after a frame, since the last `mem` line.
    int_min_free: usize,
}

fn internal_free() -> usize {
    esp_alloc::HEAP.free_caps(esp_alloc::MemoryCapability::Internal.into())
}

impl Bench<'_> {
    /// Renders and sends one frame. Gives the render time and the transfer time in microseconds,
    /// `None` when nothing was drawn or sent, or `Err` after printing the first transfer error.
    fn frame(&mut self, sending: Sending) -> Result<Option<(u64, u64)>, ()> {
        let phase = Instant::now().as_millis() % 2000;
        self.ui.set_ms(phase as i32);
        let mut rendered = None;
        let framebuffer = &mut *self.framebuffer;
        self.window.draw_if_needed(|renderer| {
            let start = Instant::now();
            let region = renderer.render(framebuffer, usize::from(FRAME_WIDTH));
            rendered = Some((region, start.elapsed().as_micros()));
        });
        let Some((region, render_us)) = rendered else {
            return Ok(None);
        };
        let start = Instant::now();
        let sent = match sending {
            Sending::Full => self.send_full()?,
            Sending::Partial => {
                let mut sent = false;
                for (origin, size) in region.iter() {
                    let area = area::even_area(origin.x, origin.y, size.width, size.height, SIDE);
                    if let Some((x, y, width, height)) = area {
                        self.send(x, y, width, height)?;
                        sent = true;
                    }
                }
                sent
            }
        };
        // The elapsed time is taken before the heap sampling, which is not part of the transfer.
        let transfer_us = start.elapsed().as_micros();
        self.int_min_free = self.int_min_free.min(internal_free());
        Ok(sent.then_some((render_us, transfer_us)))
    }

    /// Sends the whole framebuffer and waits for the end of the transfer, as the firmware does.
    fn send_full(&mut self) -> Result<bool, ()> {
        let pixels = self.framebuffer.iter().map(|pixel| pixel.0);
        let result = self.display.write_pixels(0, 0, SIDE, SIDE, pixels);
        self.display.wait();
        result
            .map(|()| true)
            .map_err(|err| println!("BILAN error transfer {err:?}"))
    }

    /// Sends a rectangle of the framebuffer and waits for the end of the transfer.
    fn send(&mut self, x: u16, y: u16, width: u16, height: u16) -> Result<(), ()> {
        let stride = usize::from(FRAME_WIDTH);
        let rows = &*self.framebuffer;
        let pixels = (usize::from(y)..usize::from(y + height)).flat_map(|row| {
            let first = row * stride + usize::from(x);
            rows[first..first + usize::from(width)]
                .iter()
                .map(|pixel| pixel.0)
        });
        let result = self.display.write_pixels(x, y, width, height, pixels);
        self.display.wait();
        result.map_err(|err| println!("BILAN error transfer {err:?}"))
    }

    /// Measures one scene: a second that is not counted, then three windows of five seconds. The
    /// task yields once per frame, as the firmware does, so that the radio tasks run.
    async fn measure(&mut self, sending: Sending, kind: Kind, radios: bool) -> Result<(), ()> {
        self.ui.set_scene(kind as i32);
        let settled = Instant::now() + SETTLE;
        while Instant::now() < settled {
            self.frame(sending)?;
            Timer::after_ticks(1).await;
        }
        let mut stats = FrameStats::default();
        let mut start = Instant::now();
        let mut windows = 0;
        while windows < WINDOWS {
            if let Some((render_us, transfer_us)) = self.frame(sending)? {
                let done = Instant::now();
                stats.record(render_us, transfer_us);
                if let Some(report) = stats.take_if_ready((done - start).as_micros()) {
                    start = done;
                    windows += 1;
                    println!(
                        "BILAN fps lang=rust config={} scene={} radios={} fps={:.2} render_us={} transfer_us={}",
                        sending.name(),
                        kind.name(),
                        u8::from(radios),
                        report.fps,
                        report.mean_render_us,
                        report.mean_transfer_us
                    );
                }
            }
            Timer::after_ticks(1).await;
        }
        Ok(())
    }

    /// Measures both scenes with one sending mode, then prints the memory line.
    async fn run_config(&mut self, sending: Sending, radios: bool) -> Result<(), ()> {
        self.int_min_free = internal_free();
        self.measure(sending, Kind::Disk, radios).await?;
        self.measure(sending, Kind::Grid, radios).await?;
        let (int_used, psram_used) = heap_used();
        println!(
            "BILAN mem lang=rust config={} radios={} int_used={} int_free={} int_min_free={} psram_used={}",
            sending.name(),
            u8::from(radios),
            int_used,
            internal_free(),
            self.int_min_free,
            psram_used
        );
        Ok(())
    }

    async fn run_all(&mut self, radios: bool) -> Result<(), ()> {
        self.run_config(Sending::Full, radios).await?;
        self.run_config(Sending::Partial, radios).await
    }
}

/// Used bytes of the internal regions, and of the external regions plus the framebuffer.
fn heap_used() -> (usize, usize) {
    let stats = esp_alloc::HEAP.stats();
    let (mut internal, mut external) = (0, FRAMEBUFFER_PIXELS * size_of::<u16>());
    for region in stats.region_stats.iter().flatten() {
        if region
            .capabilities
            .contains(esp_alloc::MemoryCapability::Internal)
        {
            internal += region.used;
        } else {
            external += region.used;
        }
    }
    (internal, external)
}

fn init_display(
    spi: SpiDma<'static, Blocking>,
    reset: GPIO1<'static>,
) -> Result<Co5300<'static>, ()> {
    const TX_BYTES: usize = 4096;
    let tx0 = dma_tx_buffer!(TX_BYTES).map_err(|_| ())?;
    let tx1 = dma_tx_buffer!(TX_BYTES).map_err(|_| ())?;
    let rx = dma_rx_buffer!(64).map_err(|_| ())?;
    let reset = Output::new(reset, Level::High, OutputConfig::default());
    let mut display = Co5300::new(spi, [tx0, tx1], rx, reset, Config::default()).map_err(|_| ())?;
    display.init().map_err(|_| ())?;
    Ok(display)
}

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    // The amplifier stays off.
    let _amp = Output::new(peripherals.GPIO46, Level::Low, OutputConfig::default());
    let psram = Psram::new(
        peripherals.PSRAM,
        PsramConfig {
            mode: PsramMode::OctalSpi,
            ram_frequency: SpiRamFreq::Freq80m,
            ..Default::default()
        },
    );
    let (pointer, bytes) = psram.raw_parts();
    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0);

    let display = Spi::new(
        peripherals.SPI2,
        SpiConfig::default()
            .with_frequency(Rate::from_mhz(40))
            .with_mode(Mode::_0),
    )
    .ok()
    .map(|spi| {
        spi.with_sck(peripherals.GPIO38)
            .with_cs(peripherals.GPIO12)
            .with_sio0(peripherals.GPIO4)
            .with_sio1(peripherals.GPIO5)
            .with_sio2(peripherals.GPIO6)
            .with_sio3(peripherals.GPIO7)
            .with_dma(peripherals.DMA_CH0)
    })
    .and_then(|spi| init_display(spi, peripherals.GPIO1).ok());
    let layout = framebuffer::psram_layout(pointer, bytes);
    let (Some(display), Some(layout)) = (display, layout) else {
        loop {
            println!("BILAN error display or PSRAM unusable");
            Timer::after_secs(1).await;
        }
    };
    // SAFETY: The live PSRAM mapping is permanent. The checked layout keeps the aligned,
    // exclusively owned heap after the aligned framebuffer, within PSRAM.
    let framebuffer = unsafe {
        esp_alloc::HEAP.add_region(esp_alloc::HeapRegion::new(
            pointer.add(layout.heap_offset),
            layout.heap_bytes,
            esp_alloc::MemoryCapability::External.into(),
        ));
        // Slint 1.19.1 defines Rgb565Pixel as repr(transparent) over u16.
        let pixels = pointer.cast::<Rgb565Pixel>();
        pixels.write_bytes(0, FRAMEBUFFER_PIXELS);
        core::slice::from_raw_parts_mut(pixels, FRAMEBUFFER_PIXELS)
    };
    // The internal regions come after the PSRAM one, so Slint uses PSRAM and the internal RAM
    // stays free for the radios, as in the firmware.
    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 64 * 1024);
    esp_alloc::heap_allocator!(size: 36 * 1024);

    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    if slint::platform::set_platform(Box::new(DisplayPlatform(window.clone()))).is_err() {
        println!("BILAN error platform");
        loop {
            Timer::after_secs(1).await;
        }
    }
    window.set_size(PhysicalSize::new(
        u32::from(FRAME_WIDTH),
        u32::from(FRAME_HEIGHT),
    ));
    let Ok(ui) = Scene::new() else {
        println!("BILAN error scene");
        loop {
            Timer::after_secs(1).await;
        }
    };
    let _ = ui.show();
    let mut bench = Bench {
        display,
        framebuffer,
        window,
        ui,
        int_min_free: usize::MAX,
    };
    let finished: Result<(), ()> = async {
        bench.run_all(false).await?;
        #[cfg(feature = "bilan-radios")]
        {
            let radios = radios::start(spawner, peripherals.BT, peripherals.WIFI).await;
            println!(
                "BILAN radio ble={} wifi={} networks={}",
                if radios.ble_ok { "ok" } else { "error" },
                if radios.wifi_ok { "ok" } else { "error" },
                radios.networks
            );
            bench.run_all(true).await?;
            // The Wi-Fi controller lives until here: dropping it would stop the radio.
            let _radios = radios;
        }
        #[cfg(not(feature = "bilan-radios"))]
        let _ = spawner;
        Ok(())
    }
    .await;
    if finished.is_ok() {
        println!("BILAN done");
    }
    loop {
        Timer::after_secs(1).await;
    }
}
