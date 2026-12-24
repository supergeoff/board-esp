#![no_std]
#![no_main]
#![deny(clippy::mem_forget, clippy::large_stack_frames)]

extern crate alloc;

use alloc::{boxed::Box, rc::Rc, string::ToString};
use core::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use cst92xx::{CST92xx, Orientation, TouchConfig};

use embassy_embedded_hal::shared_bus::{I2cDeviceError, asynch::i2c::I2cDevice};
use embassy_executor::Spawner;
use embassy_futures::join::join;
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, channel::Channel, mutex::Mutex, signal::Signal,
};
use embassy_time::{Delay, Instant, Ticker, Timer};
use esp_backtrace as _;
use esp_hal::{
    Blocking,
    clock::CpuClock,
    dma_rx_buffer, dma_tx_buffer,
    gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull},
    i2c::master::{Config as I2cConfig, I2c, SoftwareTimeout},
    i2s::master::{I2s, TdmConfig},
    peripherals::{GPIO0, GPIO1, GPIO2, GPIO3, GPIO11, LPWR},
    psram::{Psram, PsramConfig, PsramMode, SpiRamFreq},
    rtc_cntl::Rtc,
    spi::{
        Mode,
        master::{Config as SpiConfig, Spi, SpiDma},
    },
    system::Cpu,
    time::Rate,
    timer::timg::TimerGroup,
};
use esp_hal_co5300::{Co5300, Config};
use esp_rtos::{
    embassy::Executor,
    thread::{Stack, ThreadSpawner},
};
use log::{error, info};
use qmi8658::{
    DeviceAddress, Qmi8658Async,
    config::{AccelConfig, GyroConfig},
    registers::{AccelOdr, AccelRange, GyroRange, LpfMode, Odr, WHO_AM_I_VALUE},
};
use slint::{
    ComponentHandle, PhysicalSize,
    platform::{
        Platform, PlatformError, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel},
    },
};

use static_cell::{ConstStaticCell, StaticCell};

use board_model::{
    app::{App, Inputs, Step},
    ble_logic,
    board::{Key, TiltSample},
    button, clock, credentials, digits, mic, networks, ota_logic, persist_logic, power_logic,
    release, soak_logic, tilt, tone, touch, volume,
};

#[path = "main/audio.rs"]
mod audio;
#[path = "../axp2101.rs"]
mod axp2101;
#[path = "main/ble.rs"]
mod ble;
#[path = "main/board_bus.rs"]
mod board_bus;
#[path = "main/files.rs"]
mod files;
#[path = "main/frame_stats.rs"]
mod frame_stats;
#[path = "main/framebuffer.rs"]
mod framebuffer;
#[path = "main/hardware.rs"]
mod hardware;
#[path = "main/http.rs"]
mod http;
#[path = "main/https.rs"]
mod https;
#[path = "main/https_time.rs"]
mod https_time;
#[path = "main/net.rs"]
mod net;
#[cfg(feature = "nlms")]
#[path = "main/nlms.rs"]
mod nlms;
#[path = "main/ota.rs"]
mod ota;
#[path = "main/persist.rs"]
mod persist;
#[path = "main/power.rs"]
mod power;
#[path = "main/soak.rs"]
mod soak;
#[path = "main/store.rs"]
mod store;

use button::{Button, Transition};
use frame_stats::FrameStats;
use framebuffer::{FRAME_HEIGHT, FRAME_WIDTH, FRAMEBUFFER_PIXELS};
use hardware::Hardware;

esp_bootloader_esp_idf::esp_app_desc!();

type Bus = I2c<'static, esp_hal::Async>;
type Device = I2cDevice<'static, CriticalSectionRawMutex, Bus>;
static I2C_BUS: StaticCell<Mutex<CriticalSectionRawMutex, Bus>> = StaticCell::new();
static IO_STACK: ConstStaticCell<Stack<8192>> = ConstStaticCell::new(Stack::new());
static IO_EXECUTOR: StaticCell<Executor> = StaticCell::new();
const TOUCH_QUEUE_DEPTH: usize = 8;
static TOUCH_EVENTS: Channel<CriticalSectionRawMutex, touch::Event, TOUCH_QUEUE_DEPTH> =
    Channel::new();
static TOUCH_READS: AtomicU32 = AtomicU32::new(0);

static TILT: Signal<CriticalSectionRawMutex, TiltSample> = Signal::new();

const BUTTON_QUEUE_DEPTH: usize = 8;
static BUTTON_EVENTS: Channel<CriticalSectionRawMutex, Key, BUTTON_QUEUE_DEPTH> = Channel::new();

struct DisplayPlatform(Rc<MinimalSoftwareWindow>);

impl Platform for DisplayPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }

    fn duration_since_start(&self) -> Duration {
        Duration::from_micros(Instant::now().as_micros())
    }
}

/// Restarts the board after esp-backtrace has printed a panic, so a broken
/// update reaches the bootloader's rollback instead of hanging.
#[unsafe(no_mangle)]
fn custom_halt() -> ! {
    esp_hal::system::software_reset()
}

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    esp_println::logger::init_logger_from_env();
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    let amp = Output::new(peripherals.GPIO46, Level::Low, OutputConfig::default());
    info!("Waveshare Rust: starting PSRAM detection");
    // Finish cache/PSRAM setup before starting any worker or scheduler interrupts.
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
    });
    let mut i2c = i2c
        .map_err(|err| {
            error!("AXP2101: I2C configuration failed: {err:?}");
            error!("CST92xx: disabled because I2C1 is unavailable");
        })
        .ok();
    let audio = if let Some(bus) = i2c.as_mut() {
        let config = TdmConfig::new_tdm_philips()
            .with_sample_rate(Rate::from_hz(audio::SAMPLE_RATE))
            .with_signal_loopback(true);
        #[cfg(feature = "nlms")]
        let config = config.with_channels(esp_hal::i2s::master::Channels::new(4, 0b1111, None));
        match I2s::new(peripherals.I2S0, peripherals.DMA_CH1, config) {
            Ok(i2s) => {
                let mut i2s = i2s.with_mclk(peripherals.GPIO16);
                i2s.i2s_rx = i2s.i2s_rx.with_din(peripherals.GPIO10);
                i2s.i2s_tx = i2s
                    .i2s_tx
                    .with_bclk(peripherals.GPIO9)
                    .with_ws(peripherals.GPIO45)
                    .with_dout(peripherals.GPIO8);
                audio::init_codec(bus)
                    .await
                    .then(|| (i2s, audio::init_mics(bus), amp))
            }
            Err(err) => {
                error!("Audio: I2S0 configuration failed: {err:?}");
                None
            }
        }
    } else {
        error!("Audio: disabled because I2C1 is unavailable");
        None
    };
    start_io_tasks(
        i2c,
        peripherals.GPIO2,
        peripherals.GPIO11,
        peripherals.GPIO0,
        peripherals.GPIO3,
    );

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
            // The rollback test: this build fails before its self-test, so the bootloader
            // selects the previous image at the next reset. `cfg!` rather than `#[cfg]`, since a
            // cfg-gated panic would make the code after it unreachable in that build.
            if cfg!(feature = "ota-broken") {
                panic!("ota-broken: this build fails before its self-test");
            }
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
            // esp-alloc allocates from the first region with room, in insertion order. The
            // internal regions come after the PSRAM region, so Slint keeps using PSRAM and the
            // internal RAM stays free for the radio.
            esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 64 * 1024);
            esp_alloc::heap_allocator!(size: 36 * 1024);
            info!("Heap: {}", esp_alloc::HEAP.stats());
            if let Some((i2s, mics, amp)) = audio {
                audio::start(spawner, i2s, mics, amp);
            }
            // The RWDT stays disarmed here. `ota::read_boot` arms it only while a self-test waits.
            ota::keep_watchdog(Rtc::new(peripherals.RTC_TIMER).rwdt);
            // BLE comes first: its controller must exist before the Wi-Fi controller, as in the
            // esp-hal coex example. Its tasks run in this executor (priority 0), next to Slint.
            // The esp32sim emulator hangs here, so its build skips it.
            if !cfg!(feature = "sim") {
                ble::start(spawner, peripherals.BT);
            }
            // Network tasks run in this executor (priority 0), next to Slint.
            net::start(spawner, peripherals.WIFI, peripherals.FLASH);
            // Saves a changed volume. It starts once the control task has restored the saved one.
            match persist::volume_task() {
                Ok(token) => spawner.spawn(token),
                Err(err) => error!("Volume: task allocation failed: {err}"),
            }
            // The coexistence soak test runs in this executor too, started from the update screen.
            soak::spawn(spawner);
            match power::report_wake() {
                Ok(token) => spawner.spawn(token),
                Err(err) => error!("Wake: task allocation failed: {err}"),
            }
            // `run_slint` returns `Ok` only for a requested sleep.
            match run_slint(&mut display, framebuffer, bytes).await {
                Ok(()) => go_to_sleep(&mut display, peripherals.LPWR).await,
                Err(err) => error!("Slint: startup failed: {err}"),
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

/// Saves what is pending, switches the panel off and puts it to sleep, then enters the deep sleep.
/// A panel error is logged and does not stop the sequence.
async fn go_to_sleep(display: &mut Co5300<'_>, lpwr: LPWR<'static>) -> ! {
    net::prepare_sleep().await;
    if let Err(err) = display.display_off() {
        error!("CO5300: display off failed: {err:?}");
    }
    if let Err(err) = display.sleep_in() {
        error!("CO5300: sleep in failed: {err:?}");
    }
    power::enter(lpwr).await
}

fn start_io_tasks(
    i2c: Option<I2c<'static, Blocking>>,
    reset: GPIO2<'static>,
    irq: GPIO11<'static>,
    boot: GPIO0<'static>,
    pwr: GPIO3<'static>,
) {
    // Service I2C deadlines and GPIO input during the blocking QSPI transfer.
    // Bind the I2C interrupt on the core where this thread will stay.
    drop(
        ThreadSpawner::from_static(IO_STACK.take())
            .with_pinned_to(Cpu::current())
            .with_priority(1)
            .spawn(move || {
                IO_EXECUTOR.init_with(Executor::new).run(|spawner| {
                    let irq = Input::new(irq, InputConfig::default().with_pull(Pull::Up));
                    let boot = Input::new(boot, InputConfig::default());
                    let pwr = Input::new(pwr, InputConfig::default());
                    power::record_wake(power::pin_that_woke(&irq, &boot, &pwr));
                    if let Some(i2c) = i2c {
                        let bus = I2C_BUS.init(Mutex::new(i2c.into_async()));
                        match power::bus_task(I2cDevice::new(bus), bus) {
                            Ok(token) => spawner.spawn(token),
                            Err(err) => error!("Sleep: task allocation failed: {err}"),
                        }
                        match poll_axp2101(I2cDevice::new(bus)) {
                            Ok(token) => spawner.spawn(token),
                            Err(err) => error!("AXP2101: task allocation failed: {err}"),
                        }
                        match poll_imu(I2cDevice::new(bus)) {
                            Ok(token) => spawner.spawn(token),
                            Err(err) => error!("QMI8658: task allocation failed: {err}"),
                        }
                        let reset = Output::new(reset, Level::High, OutputConfig::default());
                        match read_touch(I2cDevice::new(bus), reset, irq) {
                            Ok(token) => spawner.spawn(token),
                            Err(err) => error!("CST92xx: task allocation failed: {err}"),
                        }
                    }
                    match read_buttons(boot, pwr) {
                        Ok(token) => spawner.spawn(token),
                        Err(err) => error!("Buttons: task allocation failed: {err}"),
                    }
                });
            }),
    );
}

#[embassy_executor::task]
async fn read_buttons(boot: Input<'static>, pwr: Input<'static>) {
    join(watch_button(boot, Key::Boot), watch_button(pwr, Key::Pwr)).await;
}

async fn watch_button(mut pin: Input<'static>, key: Key) {
    let initial_high = pin.is_high();
    info!("Button {key:?}: initial high={initial_high}");
    // BOOT idles high and PWR idles low. A button held at boot starts from its level, so its
    // release is not mistaken for a press.
    let idle_high = match key {
        Key::Boot => true,
        Key::Pwr => false,
    };
    let mut button = Button::starting(idle_high, initial_high);
    loop {
        if button.target_high() {
            pin.wait_for_high().await;
        } else {
            pin.wait_for_low().await;
        }
        Timer::after_millis(20).await;
        let high = pin.is_high();
        if let Some(transition) = button.confirm(high) {
            info!("Button {key:?}: {transition:?}, high={high}");
            if transition == Transition::Press {
                BUTTON_EVENTS.send(key).await;
            }
        }
    }
}

async fn imu_address(device: &mut Device) -> Option<DeviceAddress> {
    // init() resets the device, so check its identity before writing anything.
    for address in [DeviceAddress::Primary, DeviceAddress::Secondary] {
        let mut probe = Qmi8658Async::new_i2c(&mut *device, address, Delay);
        if let Ok(id) = probe.device_id().await
            && id.who_am_i == WHO_AM_I_VALUE
        {
            return Some(address);
        }
    }
    None
}

#[embassy_executor::task]
async fn poll_imu(mut device: Device) {
    Timer::after_millis(15).await;
    let Some(address) = imu_address(&mut device).await else {
        error!("QMI8658: no matching device at 0x6A or 0x6B");
        return;
    };
    // A previous sleep leaves the IMU with its oscillator off, which blocks the soft reset of init.
    power::imu_wake(&mut device, address.as_u8()).await;
    let mut imu = Qmi8658Async::new_i2c(device, address, Delay);
    let config = qmi8658::config::Config::new()
        .with_accel(
            AccelConfig::new(AccelRange::G8, AccelOdr::SixDof(Odr::Hz448))
                .with_lpf(LpfMode::Pct3_63),
        )
        .with_gyro(GyroConfig::new(GyroRange::Dps512, Odr::Hz448));
    if let Err(err) = imu.init(config).await {
        error!("QMI8658: init failed: {err:?}");
        return;
    }
    info!("QMI8658: addr=0x{:02X}, keep board level", address.as_u8());
    Timer::after_millis(160).await;
    let mut calibration = tilt::LevelCalibration::default();
    let mut ticks = Ticker::every(embassy_time::Duration::from_millis(10));
    for _ in 0..200 {
        ticks.next().await;
        if imu
            .data_ready()
            .await
            .is_ok_and(|status| status.accel_ready)
            && let Ok(sample) = imu.read_sample().await
        {
            let [x, y, _] = sample.accel_g;
            calibration.observe([x, y]);
        }
    }
    let Some(bias_g) = calibration.bias_g() else {
        error!("QMI8658: no calibration samples");
        return;
    };
    info!("QMI8658: calibrated, bias_g={bias_g:?}");
    let mut ticks = Ticker::every(embassy_time::Duration::from_millis(33));
    let mut next_log = Instant::now();
    loop {
        ticks.next().await;
        if !imu
            .data_ready()
            .await
            .is_ok_and(|status| status.accel_ready)
        {
            continue;
        }
        if let Ok(sample) = imu.read_sample().await {
            let [x, y, _] = sample.accel_g;
            TILT.signal(TiltSample {
                accel_g: [x, y],
                bias_g,
            });
            if Instant::now() >= next_log {
                info!(
                    "QMI8658: accel_g={:?} gyro_dps={:?}",
                    sample.accel_g, sample.gyro_dps
                );
                next_log = Instant::now() + embassy_time::Duration::from_millis(500);
            }
        }
    }
}

#[embassy_executor::task]
async fn poll_axp2101(mut i2c: Device) {
    let mut transport = async |addr: u8, write: &[u8], read: &mut [u8]| {
        embedded_hal_async::i2c::I2c::write_read(&mut i2c, addr, write, read)
            .await
            .map_err(|err| match err {
                I2cDeviceError::I2c(source) => source,
                I2cDeviceError::Config => unreachable!("I2cDevice does not reconfigure the bus"),
            })
    };
    match axp2101::probe(&mut transport).await {
        Ok(id) => info!("AXP2101: addr=0x34 id=0x{id:02X}"),
        Err(err) => {
            error!("AXP2101: probe failed: {err:?}");
            power::publish(None);
            return;
        }
    }
    loop {
        match axp2101::sample(&mut transport).await {
            Ok(sample) => {
                info!("AXP2101: {sample}");
                power::publish(Some(&sample));
            }
            Err(err) => {
                error!("AXP2101: sample failed: {err:?}");
                power::publish(None);
            }
        }
        Timer::after_secs(5).await;
    }
}

#[embassy_executor::task]
async fn read_touch(device: Device, reset: Output<'static>, mut irq: Input<'static>) {
    let config = TouchConfig {
        orientation: Orientation {
            swap_xy: false,
            mirror_x: true,
            mirror_y: true,
        },
        ..TouchConfig::default().with_target_resolution(FRAME_WIDTH, FRAME_HEIGHT)
    };
    let transport = board_bus::BoardBus(device, async || Timer::after_millis(2).await);
    let mut driver = CST92xx::new(transport, Delay)
        .with_reset(reset)
        .with_config(config);
    if let Err(err) = driver.init().await {
        error!("CST92xx: initialization failed: {err:?}");
        return;
    }
    let chip = driver.chip_info();
    info!("CST92xx: {} {chip:?}", driver.model_name());
    if chip.resolution_x == 0 || chip.resolution_y == 0 {
        error!("CST92xx: invalid panel resolution");
        return;
    }
    ota::TOUCH_READY.store(true, Ordering::Relaxed);

    // Coalesce pending IRQs, not decoded pointer transitions. Keep listening
    // while I2C is busy or the display has not yet drained the event queue.
    let pending = Signal::<CriticalSectionRawMutex, ()>::new();
    if irq.is_low() {
        pending.signal(());
    }
    let watch_irq = async {
        loop {
            irq.wait_for_falling_edge().await;
            pending.signal(());
        }
    };
    let read_reports = async {
        let mut pointer = touch::Pointer::default();
        loop {
            pending.wait().await;
            TOUCH_READS.fetch_add(1, Ordering::Relaxed);
            let event = match driver.touches().await {
                // The Waveshare report used by BoardBus contains only the first contact.
                Ok([first, _]) => pointer.update([first.map(|p| (p.track_id, p.x, p.y)), None]),
                Err(err) => {
                    error!("CST92xx: report read failed: {err:?}");
                    pointer.cancel()
                }
            };
            if let Some(event) = event {
                info!("CST92xx: {event:?}");
                #[cfg(feature = "nlms")]
                nlms::TOUCH_EVENT_LOGS.fetch_add(1, Ordering::Relaxed);
                TOUCH_EVENTS.send(event).await;
            }
            // An IRQ storm must not keep taking the bus or keep Slint from running.
            Timer::after_millis(1).await;
        }
    };
    join(watch_irq, read_reports).await;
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

// C4 of the diagnostic campaign: sends the framebuffer as it is, without rendering it.
#[cfg(feature = "nlms")]
fn resend_frame(display: &mut Co5300<'_>, framebuffer: &[Rgb565Pixel]) {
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
    #[cfg(feature = "nlms")]
    nlms::TRANSFERS.fetch_add(1, Ordering::Relaxed);
}

/// Builds the application on the heap, outside `run_slint`, so that its frame stays small.
#[inline(never)]
fn new_app() -> Result<Box<App<Hardware>>, PlatformError> {
    App::new(Hardware, cfg!(feature = "nlms")).map(Box::new)
}

async fn run_slint(
    display: &mut Co5300<'_>,
    framebuffer: &mut [Rgb565Pixel],
    psram_bytes: usize,
) -> Result<(), PlatformError> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(DisplayPlatform(window.clone())))
        .map_err(|err| err.to_string())?;
    let app = new_app()?;
    let ui = app.ui();
    window.set_size(PhysicalSize::new(
        u32::from(FRAME_WIDTH),
        u32::from(FRAME_HEIGHT),
    ));
    ui.show()?;

    let mut stats = FrameStats::default();
    let mut window_start: Option<Instant> = None;
    let mut next_heartbeat = Instant::now();
    loop {
        let now_ms = Instant::now().as_millis();
        let inputs = Inputs {
            touch: &mut || TOUCH_EVENTS.try_receive().ok(),
            key: &mut || BUTTON_EVENTS.try_receive().ok(),
            tilt: TILT.try_take(),
        };
        if app.step(now_ms, inputs) == Step::Sleep {
            return Ok(());
        }
        #[cfg(feature = "nlms")]
        ui.set_diag_progress(nlms::DIAG_PROGRESS.load(Ordering::Relaxed) as i32);
        #[cfg(feature = "nlms")]
        let mode = nlms::DisplayMode::from_code(nlms::DISPLAY_MODE.load(Ordering::Relaxed));
        #[cfg(feature = "nlms")]
        let draw = mode.renders();
        #[cfg(not(feature = "nlms"))]
        let draw = true;
        if draw {
            window.draw_if_needed(|renderer| {
                let render_start = Instant::now();
                renderer.render(framebuffer, usize::from(FRAME_WIDTH));
                #[cfg(feature = "nlms")]
                nlms::RENDERS.fetch_add(1, Ordering::Relaxed);
                #[cfg(feature = "nlms")]
                if !mode.transfers() {
                    return;
                }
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
                #[cfg(feature = "nlms")]
                nlms::TRANSFERS.fetch_add(1, Ordering::Relaxed);
                let completed = Instant::now();
                if let Some(start) = window_start {
                    stats.record(
                        (transfer_start - render_start).as_micros(),
                        (completed - transfer_start).as_micros(),
                    );
                    if let Some(report) = stats.take_if_ready((completed - start).as_micros()) {
                        window_start = Some(completed);
                        soak::observe_fps(report.fps as f32);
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
                    ota::SCREEN_READY.store(true, Ordering::Relaxed);
                    power::first_frame(completed.as_millis());
                }
            });
        }
        #[cfg(feature = "nlms")]
        if !draw && mode.transfers() {
            // A C4 take sends the last frame again, without rendering it.
            resend_frame(display, framebuffer);
        }
        let now = Instant::now();
        if now >= next_heartbeat {
            let reads = TOUCH_READS.load(Ordering::Relaxed);
            info!("Waveshare Rust: PSRAM={psram_bytes} bytes, CST92xx reads={reads}");
            next_heartbeat = now + embassy_time::Duration::from_secs(1);
        }
        Timer::after_ticks(1).await;
    }
}
