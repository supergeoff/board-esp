#![no_std]
#![no_main]
#![deny(clippy::mem_forget, clippy::large_stack_frames)]

extern crate alloc;

use alloc::{
    boxed::Box,
    format,
    rc::Rc,
    string::{String, ToString},
    vec::Vec,
};
use core::{
    cell::RefCell,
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
use power_logic::{IdleTimer, battery_text};
use qmi8658::{
    DeviceAddress, Qmi8658Async,
    config::{AccelConfig, GyroConfig},
    registers::{AccelOdr, AccelRange, GyroRange, LpfMode, Odr, WHO_AM_I_VALUE},
};
use slint::{
    ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, SharedString, VecModel, Window,
    platform::{
        Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel},
    },
};

use static_cell::{ConstStaticCell, StaticCell};

#[path = "main/audio.rs"]
mod audio;
#[path = "../axp2101.rs"]
mod axp2101;
#[path = "main/ble.rs"]
mod ble;
#[path = "main/ble_logic.rs"]
mod ble_logic;
#[path = "main/board_bus.rs"]
mod board_bus;
#[path = "main/button.rs"]
mod button;
#[path = "main/clock.rs"]
mod clock;
#[path = "main/credentials.rs"]
mod credentials;
#[path = "main/digits.rs"]
mod digits;
#[path = "main/files.rs"]
mod files;
#[path = "main/frame_stats.rs"]
mod frame_stats;
#[path = "main/framebuffer.rs"]
mod framebuffer;
#[path = "main/http.rs"]
mod http;
#[path = "main/https.rs"]
mod https;
#[path = "main/https_time.rs"]
mod https_time;
#[path = "main/mic.rs"]
mod mic;
#[path = "main/net.rs"]
mod net;
#[path = "main/networks.rs"]
mod networks;
#[cfg(feature = "nlms")]
#[path = "main/nlms.rs"]
mod nlms;
#[path = "main/ota.rs"]
mod ota;
#[path = "main/ota_logic.rs"]
mod ota_logic;
#[path = "main/persist.rs"]
mod persist;
#[path = "main/persist_logic.rs"]
mod persist_logic;
#[path = "main/power.rs"]
mod power;
#[path = "main/power_logic.rs"]
mod power_logic;
#[path = "main/release.rs"]
mod release;
#[path = "main/soak.rs"]
mod soak;
#[path = "main/soak_logic.rs"]
mod soak_logic;
#[path = "main/store.rs"]
mod store;
#[path = "main/tilt.rs"]
mod tilt;
#[path = "main/tone.rs"]
mod tone;
#[path = "main/touch.rs"]
mod touch;
#[path = "main/volume.rs"]
mod volume;

// The volume at boot is the one the button path starts from. Both constants stay equal, and a
// change to either one fails the build here.
const _: () = assert!(volume::INITIAL == tone::INITIAL);

use button::{Button, Transition};
use credentials::{Credentials, Entry};
use frame_stats::FrameStats;
use framebuffer::{FRAME_HEIGHT, FRAME_WIDTH, FRAMEBUFFER_PIXELS};
use net::{Command, Failure, Status};
use networks::{Auth, MAX_NETWORKS, Network};
use ota::{BootInfo, UpdateStatus};
use persist::{ReplayNotice, StorageState};
use release::Version;
use soak_logic::{Soak, Verdict};

esp_bootloader_esp_idf::esp_app_desc!();
slint::include_modules!();

type Bus = I2c<'static, esp_hal::Async>;
type Device = I2cDevice<'static, CriticalSectionRawMutex, Bus>;
static I2C_BUS: StaticCell<Mutex<CriticalSectionRawMutex, Bus>> = StaticCell::new();
static IO_STACK: ConstStaticCell<Stack<8192>> = ConstStaticCell::new(Stack::new());
static IO_EXECUTOR: StaticCell<Executor> = StaticCell::new();
const TOUCH_QUEUE_DEPTH: usize = 8;
static TOUCH_EVENTS: Channel<CriticalSectionRawMutex, touch::Event, TOUCH_QUEUE_DEPTH> =
    Channel::new();
static TOUCH_READS: AtomicU32 = AtomicU32::new(0);

struct TiltSample {
    accel_g: [f32; 2],
    bias_g: [f32; 2],
}

static TILT: Signal<CriticalSectionRawMutex, TiltSample> = Signal::new();

#[derive(Clone, Copy, Debug)]
enum Key {
    Boot,
    Pwr,
}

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
            ble::start(spawner, peripherals.BT);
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

fn dispatch_touch(window: &Window, event: touch::Event) -> Result<(), PlatformError> {
    let position = |x, y| LogicalPosition::new(f32::from(x), f32::from(y));
    let button = PointerEventButton::Left;
    let pointer_event = match event {
        touch::Event::Press(x, y) => WindowEvent::PointerPressed {
            position: position(x, y),
            button,
        },
        touch::Event::Move(x, y) => WindowEvent::PointerMoved {
            position: position(x, y),
        },
        touch::Event::Release(x, y) => WindowEvent::PointerReleased {
            position: position(x, y),
            button,
        },
        touch::Event::Cancel => WindowEvent::PointerExited,
    };
    window.dispatch_event_with_result(pointer_event)?;
    if matches!(event, touch::Event::Release(..)) {
        window.dispatch_event_with_result(WindowEvent::PointerExited)?;
    }
    Ok(())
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

/// Handles the queued touch events and tells whether there was one.
fn drain_touch_events(ui: &Phase3) -> bool {
    let mut seen = false;
    for _ in 0..TOUCH_QUEUE_DEPTH {
        let Ok(event) = TOUCH_EVENTS.try_receive() else {
            break;
        };
        seen = true;
        match event {
            touch::Event::Press(x, y) | touch::Event::Move(x, y) => {
                ui.set_touch_x(f32::from(x));
                ui.set_touch_y(f32::from(y));
                ui.set_touch_active(true);
            }
            touch::Event::Release(..) | touch::Event::Cancel => ui.set_touch_active(false),
        }
        if let Err(err) = dispatch_touch(ui.window(), event) {
            error!("Slint: pointer dispatch failed: {err}");
        }
    }
    seen
}

fn drain_imu(ui: &Phase3, position: &mut [f32; 2]) {
    if let Some(sample) = TILT.try_take() {
        *position = tilt::disk_step(*position, sample.accel_g, sample.bias_g);
        ui.set_disk_x(position[0]);
        ui.set_disk_y(position[1]);
    }
}

/// Handles the queued button events and tells whether there was one.
fn drain_button_events(ui: &Phase3) -> bool {
    let mut seen = false;
    for _ in 0..BUTTON_QUEUE_DEPTH {
        let Ok(key) = BUTTON_EVENTS.try_receive() else {
            break;
        };
        seen = true;
        match key {
            Key::Boot => ui.set_boot_count(ui.get_boot_count().saturating_add(1)),
            Key::Pwr => ui.set_pwr_count(ui.get_pwr_count().saturating_add(1)),
        }
        volume::set(tone::adjust(volume::get(), matches!(key, Key::Pwr)));
    }
    seen
}

/// Handles the button and touch events and the volume, and tells whether the user did something.
/// A finger held on the screen counts, even without new events.
#[inline(never)]
fn drain_inputs(ui: &Phase3) -> bool {
    let mut active = drain_button_events(ui);
    apply_volume(ui);
    active |= drain_touch_events(ui);
    active | ui.get_touch_active()
}

/// The idle delay. It lives here and not in `run_slint`, whose stack frame is near its limit.
static IDLE: embassy_sync::blocking_mutex::Mutex<
    CriticalSectionRawMutex,
    core::cell::Cell<IdleTimer>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::Cell::new(IdleTimer::new()));

/// Counts the idle time and asks for a sleep when it ends.
#[inline(never)]
fn auto_sleep(active: bool) {
    let blocked = power::current_blocker().is_some();
    let now_ms = Instant::now().as_millis();
    let expired = IDLE.lock(|cell| {
        let mut idle = cell.get();
        let expired = idle.step(now_ms, active, blocked, power::on_battery());
        cell.set(idle);
        expired
    });
    if expired && !power::requested() {
        // A refusal is silent: the blocker was checked just above.
        let _ = power::request_automatic();
    }
}

/// Writes the battery line when the gauge reading changed.
#[inline(never)]
fn show_battery(ui: &Phase3) {
    if let Some(battery) = power::take_battery_change() {
        ui.set_battery_text(battery_text(battery).as_str().into());
    }
}

/// Applies the last volume change, whether a button or the BLE link made it, to the audio and to
/// the screen.
fn apply_volume(ui: &Phase3) {
    if let Some(level) = volume::take_change() {
        audio::set_volume(level);
        ui.set_volume(i32::from(level));
    }
}

/// Shows the BLE state on the screen when it changes. `shown` holds the code of the state that the
/// screen shows, or `None` before the first one.
fn show_ble_status(ui: &Phase3, shown: &mut Option<u8>) {
    let status = ble::status();
    if *shown != Some(status.code()) {
        ui.set_ble_text(status.text().into());
        *shown = Some(status.code());
    }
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

/// Screens of the Wi-Fi menu, numbered as the `screen` property of `Phase3`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main = 0,
    List = 1,
    Password = 2,
    Update = 3,
    Soak = 4,
}

/// What the status line shows: the Paris time, or a text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Time(u64),
    Text(&'static str),
}

impl Line {
    fn text(self) -> SharedString {
        match self {
            Line::Time(unix) => {
                let hms = clock::paris_hms(unix);
                SharedString::from(core::str::from_utf8(&hms).unwrap_or("--:--:--"))
            }
            Line::Text(text) => SharedString::from(text),
        }
    }
}

const SCANNING: &str = "Recherche…";
const CONNECTING: &str = "Connexion…";
const BUSY_TEXT: &str = "Occupé, réessayer";
const UNSUPPORTED: &str = "Réseau non pris en charge";
const AUTH_REFUSED: &str = "Mot de passe refusé";
const DHCP_FAILED: &str = "Échec de connexion";
const RADIO_FAILED: &str = "Wi-Fi indisponible";
/// Characters of the password shown in the field: the last ones typed. The field is 202 px wide,
/// and the widest printable ASCII glyph (W) is 19.7 px in 20 px Inter: 10 fit, 14 would elide.
const FIELD_CHARS: usize = 10;
/// Wait before the screen trusts a failure it reads without having seen `Connecting`. An attempt
/// that fails at once can end between two frames, so the screen may never read `Connecting`.
const SETTLE: embassy_time::Duration = embassy_time::Duration::from_secs(1);

/// Text of the status line for a radio status. The Paris time replaces the text once it is known.
fn status_line(status: Status, now: Option<u64>) -> Line {
    match status {
        Status::Unconfigured => Line::Text("Wi-Fi non configuré"),
        Status::Connecting => Line::Text("Connexion Wi-Fi"),
        Status::Fetching => Line::Text("Requête HTTPS"),
        Status::Ready | Status::Failed(Failure::Time) => match now {
            Some(unix) => Line::Time(unix),
            None => Line::Text("Heure indisponible"),
        },
        Status::Failed(Failure::Radio) => Line::Text(RADIO_FAILED),
        Status::Failed(Failure::Auth) => Line::Text(AUTH_REFUSED),
        Status::Failed(Failure::Dhcp) => Line::Text(DHCP_FAILED),
    }
}

/// Signal bars of a network, from its RSSI in dBm.
fn signal_bars(rssi: i8) -> i32 {
    if rssi >= -55 {
        4
    } else if rssi >= -67 {
        3
    } else if rssi >= -78 {
        2
    } else {
        1
    }
}

/// SSID as text. Bytes that are not UTF-8 show as the replacement character.
fn ssid_text(network: &Network) -> SharedString {
    SharedString::from(&*String::from_utf8_lossy(network.ssid()))
}

/// A connection requested from the password screen.
#[derive(Clone, Copy)]
struct Attempt {
    started: Instant,
    /// The status `Connecting` has been read at least once, so the statuses after it are its own.
    connecting: bool,
}

/// What the update screen and the banner show. It is read from the update and the boot each frame,
/// and the screen is written only when it changes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct UpdateView {
    status: UpdateStatus,
    boot: BootInfo,
    available: Option<Version>,
    /// The running image waits for its self-test, so « Installer » stays off.
    pending: bool,
}

impl UpdateView {
    fn now() -> UpdateView {
        UpdateView {
            status: ota::status(),
            boot: ota::boot_info(),
            available: net::available(),
            pending: ota::awaiting_verdict(),
        }
    }

    /// Banner of the main screen, under the status line. Empty when no newer release exists.
    fn banner(&self) -> String {
        self.available
            .map(|version| format!("Version {version} disponible"))
            .unwrap_or_default()
    }

    fn version_line(&self) -> String {
        let slot = match self.boot.slot {
            1 => "ota_1",
            _ => "ota_0",
        };
        format!("Version {} ({slot})", self.boot.version)
    }

    /// Stage of the update, without the version that an available release carries.
    fn state(&self) -> ota_logic::UpdateState {
        match self.status {
            UpdateStatus::Idle => ota_logic::UpdateState::Idle,
            UpdateStatus::Checking => ota_logic::UpdateState::Checking,
            UpdateStatus::UpToDate => ota_logic::UpdateState::UpToDate,
            UpdateStatus::Available(_) => ota_logic::UpdateState::Available,
            UpdateStatus::Downloading(percent) => ota_logic::UpdateState::Downloading(percent),
            UpdateStatus::Verifying => ota_logic::UpdateState::Verifying,
            UpdateStatus::Restarting => ota_logic::UpdateState::Restarting,
            UpdateStatus::Failed(failure) => ota_logic::UpdateState::Failed(failure),
            UpdateStatus::Rejected(version) => {
                ota_logic::UpdateState::Rejected((version.major, version.minor, version.patch))
            }
        }
    }

    /// Text of the « Dernière version » line.
    fn latest_line(&self) -> ota_logic::Text {
        let latest = self
            .available
            .map(|version| (version.major, version.minor, version.patch));
        ota_logic::latest_line(latest, self.state())
    }

    /// Progress of the update, or the failure of its last step. The flag tells a failure.
    fn progress_line(&self) -> (ota_logic::Text, bool) {
        ota_logic::progress_line(self.state())
    }

    /// « Installer » is enabled when a newer release exists, no step of the update runs, and the
    /// running image is not waiting for its self-test.
    fn installable(&self) -> bool {
        ota_logic::installable(self.available.is_some(), self.state(), self.pending)
    }
}

/// Wi-Fi menu. The callbacks change this state. `update`, called once per frame, takes the radio
/// results and writes the changes to the Slint properties, so only the loop writes them.
///
/// Credentials typed here stay in `entry` until `net::request` takes a copy. Nothing logs them.
struct WifiScreen {
    screen: Screen,
    /// Networks of the last scan. Only the first `count` entries are valid.
    scanned: [Network; MAX_NETWORKS],
    count: usize,
    scanning: bool,
    /// Network picked for the password screen.
    chosen: Option<Network>,
    entry: Entry,
    shown: bool,
    /// Error of the last action. It replaces the notice while it is set.
    error: &'static str,
    /// Status of the update when its last command was refused. The refusal replaces the progress
    /// line while the update keeps this status.
    refused: Option<UpdateStatus>,
    /// Connection requested from the password screen, until its result is known.
    attempt: Option<Attempt>,
    /// Set by a change of the fields above, so that `update` writes them once.
    dirty: bool,
    line: Option<Line>,
    /// The update view that the screen shows, to write it again only when it changes.
    update_seen: Option<UpdateView>,
    /// Refusal of the last soak start or sleep request, shown on the update screen. Empty after an
    /// accepted one.
    action_notice: &'static str,
}

impl WifiScreen {
    fn new() -> WifiScreen {
        WifiScreen {
            screen: Screen::Main,
            action_notice: "",
            // Placeholder for `take_scan`, which overwrites the first `count` entries.
            scanned: [Network::new(b"-", 0, Auth::Open).expect("a one-byte SSID is valid");
                MAX_NETWORKS],
            count: 0,
            scanning: false,
            chosen: None,
            entry: Entry::new(),
            shown: false,
            error: "",
            refused: None,
            attempt: None,
            dirty: true,
            line: None,
            update_seen: None,
        }
    }

    /// Keys reach the password only while no connection runs.
    fn typing(&self) -> bool {
        self.screen == Screen::Password && self.attempt.is_none()
    }

    /// The status line was tapped.
    fn open_list(&mut self) {
        if self.screen == Screen::Main {
            self.screen = Screen::List;
            self.scan();
        }
    }

    /// The « Actualiser » button.
    fn rescan(&mut self) {
        if self.screen == Screen::List {
            self.scan();
        }
    }

    fn scan(&mut self) {
        self.scanning = net::request(Command::Scan);
        self.error = if self.scanning { "" } else { BUSY_TEXT };
        self.dirty = true;
    }

    /// A tap on a network row. An open network connects at once, a protected one opens the
    /// password screen, and a network the radio cannot join only shows a message.
    fn pick(&mut self, index: usize) {
        if self.screen != Screen::List || index >= self.count {
            return;
        }
        let network = self.scanned[index];
        self.error = "";
        match network.auth {
            Auth::Open => {
                let accepted = Credentials::new(network.ssid(), b"").is_some_and(|credentials| {
                    net::request(Command::Connect(credentials, Auth::Open))
                });
                if accepted {
                    // The status line shows the attempt, and its failure too.
                    self.screen = Screen::Main;
                } else {
                    self.error = BUSY_TEXT;
                }
            }
            Auth::Wpa2 | Auth::Wpa2Wpa3 => {
                self.chosen = Some(network);
                self.entry.clear();
                self.shown = false;
                self.screen = Screen::Password;
            }
            Auth::Wpa3 | Auth::Unsupported => self.error = UNSUPPORTED,
        }
        self.dirty = true;
    }

    /// One character of the on-screen keyboard. Only printable ASCII is kept.
    fn key(&mut self, text: &str) {
        if !self.typing() {
            return;
        }
        let byte = text.chars().next().and_then(|c| u8::try_from(c).ok());
        if let Some(byte) = byte
            && self.entry.push(byte)
        {
            self.error = "";
            self.dirty = true;
        }
    }

    fn erase(&mut self) {
        if self.typing() {
            self.entry.pop();
            self.error = "";
            self.dirty = true;
        }
    }

    fn toggle_shown(&mut self) {
        if self.screen == Screen::Password {
            self.shown = !self.shown;
            self.dirty = true;
        }
    }

    /// « Connecter ». A refused request keeps the screen and the typed text.
    fn connect(&mut self) {
        if !self.typing() || !self.entry.can_connect(true) {
            return;
        }
        let Some(network) = self.chosen else {
            return;
        };
        let Some(credentials) = Credentials::new(network.ssid(), self.entry.as_bytes()) else {
            return;
        };
        if net::request(Command::Connect(credentials, network.auth)) {
            self.attempt = Some(Attempt {
                started: Instant::now(),
                connecting: false,
            });
            self.error = "";
        } else {
            self.error = BUSY_TEXT;
        }
        self.dirty = true;
    }

    /// « Retour » on the list, « Annuler » on the password screen, « Retour » on the update screen.
    /// Nothing on the main screen. « Annuler » works during an attempt too: the attempt is no longer
    /// followed here, and the status line shows its outcome.
    fn cancel(&mut self) {
        match self.screen {
            Screen::List => self.screen = Screen::Main,
            Screen::Password => {
                self.entry.clear();
                self.shown = false;
                self.attempt = None;
                self.screen = Screen::Main;
            }
            Screen::Update => {
                self.screen = Screen::List;
                self.refused = None;
            }
            Screen::Main | Screen::Soak => return,
        }
        self.error = "";
        self.dirty = true;
    }

    /// « Oublier » erases the saved network. The status line then shows « Wi-Fi non configuré ».
    fn forget(&mut self) {
        if self.screen == Screen::List {
            self.error = if net::request(Command::Forget) {
                ""
            } else {
                BUSY_TEXT
            };
            self.dirty = true;
        }
    }

    /// « Mise à jour » on the list: opens the update screen.
    fn open_update(&mut self) {
        if self.screen == Screen::List {
            self.screen = Screen::Update;
            self.error = "";
            self.refused = None;
            self.action_notice = "";
            self.dirty = true;
        }
    }

    /// « Rechercher » and « Installer » on the update screen.
    fn check_update(&mut self) {
        self.update_request(Command::CheckUpdate);
    }

    fn install(&mut self) {
        self.update_request(Command::Install);
    }

    /// Sends an update command. A refusal before the network time is known gives the failure that
    /// the update reports for the same case, and a refusal while the radio is busy gives « Occupé ».
    /// The refusal keeps the status that the update has at that moment, see `write`.
    fn update_request(&mut self, command: Command) {
        if self.screen != Screen::Update {
            return;
        }
        self.error = "";
        self.refused = None;
        if !net::request(command) {
            self.error = if net::status() == Status::Ready {
                BUSY_TEXT
            } else {
                ota_logic::failure_text(ota_logic::UpdateFailure::NotReady)
            };
            self.refused = Some(ota::status());
        }
        self.dirty = true;
    }

    /// « Retour » on the update screen: back to the list.
    fn close_update(&mut self) {
        if self.screen == Screen::Update {
            self.cancel();
        }
    }

    /// « Essai 10 min » on the update screen. A refusal keeps the screen and shows its text, a start
    /// opens the soak screen.
    fn soak_start(&mut self) {
        if self.screen != Screen::Update {
            return;
        }
        match soak::start() {
            Ok(()) => {
                self.action_notice = "";
                self.screen = Screen::Soak;
            }
            Err(refusal) => self.action_notice = refusal.text(),
        }
        self.dirty = true;
    }

    /// Shows `text` in the action notice of the update screen.
    fn show_notice(&mut self, text: &'static str) {
        self.action_notice = text;
        self.dirty = true;
    }

    /// « Veille » on the update screen: asks for a deep sleep.
    fn sleep(&mut self) {
        if self.screen != Screen::Update {
            return;
        }
        self.action_notice = match power::request() {
            Ok(()) => "",
            Err(blocker) => blocker.text(),
        };
        self.dirty = true;
    }

    /// « Arrêter » on the soak screen while the test runs.
    fn soak_stop(&mut self) {
        if self.screen == Screen::Soak {
            soak::stop();
        }
    }

    /// « Fermer » on the soak screen once the test has an outcome: back to the update screen.
    fn soak_close(&mut self) {
        if self.screen == Screen::Soak {
            soak::clear();
            self.screen = Screen::Update;
            self.dirty = true;
        }
    }

    /// Called once per frame: takes the scan result, follows the attempt, then writes the changes.
    fn update(&mut self, ui: &Phase3) {
        if let Some(count) = net::take_scan(&mut self.scanned) {
            self.count = count;
            self.scanning = false;
            self.dirty = true;
            // The list model changes only with a scan result, not with each frame of an update.
            ui.set_networks(self.rows());
        }
        let status = net::status();
        self.settle(status);
        let line = status_line(status, https_time::now_unix());
        if self.line != Some(line) {
            self.line = Some(line);
            ui.set_status_text(line.text());
        }
        let view = UpdateView::now();
        if self.dirty || self.update_seen != Some(view) {
            self.dirty = false;
            self.update_seen = Some(view);
            self.write(ui, view);
        }
    }

    /// Follows the attempt from the password screen. Its result is a status read after `Connecting`:
    /// `Fetching` or `Ready` means the link has an address, and a failure means the attempt failed.
    /// A failure is also taken once `SETTLE` has passed without `Connecting`.
    fn settle(&mut self, status: Status) {
        let Some(attempt) = self.attempt.as_mut() else {
            return;
        };
        if status == Status::Connecting {
            attempt.connecting = true;
        }
        let settled = attempt.connecting || attempt.started.elapsed() >= SETTLE;
        let outcome = match status {
            Status::Fetching | Status::Ready | Status::Failed(Failure::Time)
                if attempt.connecting =>
            {
                Ok(())
            }
            Status::Failed(Failure::Auth) if settled => Err(AUTH_REFUSED),
            Status::Failed(Failure::Dhcp) if settled => Err(DHCP_FAILED),
            Status::Failed(Failure::Radio) if settled => Err(RADIO_FAILED),
            _ => return,
        };
        self.attempt = None;
        self.dirty = true;
        match outcome {
            Ok(()) => {
                // The typed network is saved now, so the screen closes.
                self.entry.clear();
                self.shown = false;
                self.screen = Screen::Main;
                self.error = "";
            }
            Err(text) => self.error = text,
        }
    }

    fn write(&self, ui: &Phase3, view: UpdateView) {
        ui.set_screen(self.screen as i32);
        ui.set_network_name(self.chosen.as_ref().map(ssid_text).unwrap_or_default());
        ui.set_notice_text(self.notice().into());
        ui.set_error_text(self.error.into());
        ui.set_password_text(self.password_text());
        ui.set_password_shown(self.shown);
        ui.set_connect_enabled(self.entry.can_connect(true));
        ui.set_update_banner(view.banner().into());
        ui.set_update_version(view.version_line().into());
        ui.set_update_latest(view.latest_line().as_str().into());
        let (progress, failed): (SharedString, bool) = if self.refusal_shown(view) {
            (self.error.into(), true)
        } else {
            let (line, failed) = view.progress_line();
            (line.as_str().into(), failed)
        };
        ui.set_update_progress(progress);
        ui.set_update_failed(failed);
        let notice = if view.boot.rolled_back {
            "Dernière installation annulée"
        } else {
            ""
        };
        ui.set_update_notice(notice.into());
        ui.set_install_enabled(view.installable() && !soak_running());
        ui.set_action_notice(self.action_notice.into());
    }

    /// True while the refusal of the last update command is the progress text. It holds until the
    /// update leaves the status that it had when the command was refused.
    fn refusal_shown(&self, view: UpdateView) -> bool {
        !self.error.is_empty() && self.refused == Some(view.status)
    }

    fn rows(&self) -> ModelRc<WifiRow> {
        let rows: Vec<WifiRow> = self.scanned[..self.count]
            .iter()
            .map(|network| WifiRow {
                name: ssid_text(network),
                bars: signal_bars(network.rssi),
                locked: network.auth != Auth::Open,
            })
            .collect();
        ModelRc::new(VecModel::from(rows))
    }

    /// Notice under the title: the scan or the connection in progress.
    fn notice(&self) -> &'static str {
        match self.screen {
            Screen::List if self.scanning => SCANNING,
            Screen::Password if self.attempt.is_some() => CONNECTING,
            _ => "",
        }
    }

    /// The last characters typed, as dots unless the password is shown.
    fn password_text(&self) -> SharedString {
        let typed = self.entry.as_bytes();
        let visible = &typed[typed.len().saturating_sub(FIELD_CHARS)..];
        if self.shown {
            SharedString::from(core::str::from_utf8(visible).unwrap_or(""))
        } else {
            SharedString::from("●".repeat(visible.len()).as_str())
        }
    }
}

/// Builds the Wi-Fi menu on its own, so that the value is not a local of the async `run_slint`.
fn new_wifi_screen() -> Rc<RefCell<WifiScreen>> {
    Rc::new(RefCell::new(WifiScreen::new()))
}

/// Connects the callbacks of the Wi-Fi menu. Outside `run_slint`, so that its frame stays small.
fn wire_wifi(ui: &Phase3, wifi: &Rc<RefCell<WifiScreen>>) {
    let state = wifi.clone();
    ui.on_open_wifi(move || state.borrow_mut().open_list());
    let state = wifi.clone();
    ui.on_rescan(move || state.borrow_mut().rescan());
    let state = wifi.clone();
    ui.on_pick(move |index| state.borrow_mut().pick(index as usize));
    let state = wifi.clone();
    ui.on_key(move |text| state.borrow_mut().key(&text));
    let state = wifi.clone();
    ui.on_erase(move || state.borrow_mut().erase());
    let state = wifi.clone();
    ui.on_toggle_shown(move || state.borrow_mut().toggle_shown());
    let state = wifi.clone();
    ui.on_connect(move || state.borrow_mut().connect());
    let state = wifi.clone();
    ui.on_cancel(move || state.borrow_mut().cancel());
    let state = wifi.clone();
    ui.on_forget(move || state.borrow_mut().forget());
    let state = wifi.clone();
    ui.on_open_update(move || state.borrow_mut().open_update());
    let state = wifi.clone();
    ui.on_check_update(move || state.borrow_mut().check_update());
    let state = wifi.clone();
    ui.on_install(move || state.borrow_mut().install());
    let state = wifi.clone();
    ui.on_close_update(move || state.borrow_mut().close_update());
    let state = wifi.clone();
    ui.on_soak_start(move || state.borrow_mut().soak_start());
    let state = wifi.clone();
    ui.on_soak_stop(move || state.borrow_mut().soak_stop());
    let state = wifi.clone();
    ui.on_soak_close(move || state.borrow_mut().soak_close());
    let state = wifi.clone();
    ui.on_sleep(move || state.borrow_mut().sleep());
}

/// Whether a soak test runs now. It holds the install off, since an update cannot run during a test.
fn soak_running() -> bool {
    soak::snapshot().is_some_and(|(soak, now)| soak.verdict(now) == Verdict::Running)
}

/// Title of the soak screen: the time left while the test runs, else its outcome.
fn soak_title(soak: &Soak, now: u64) -> String {
    match soak.verdict(now) {
        Verdict::Running => {
            let seconds = soak.remaining_ms(now) / 1000;
            format!("Essai : {}:{:02}", seconds / 60, seconds % 60)
        }
        Verdict::Passed => "Essai réussi".to_string(),
        Verdict::Failed => "Essai échoué".to_string(),
        Verdict::Interrupted => "Essai interrompu".to_string(),
    }
}

/// The six lines of the soak screen, one per source, joined with newlines.
fn soak_lines(soak: &Soak) -> String {
    let c = &soak.counters;
    let fps = match soak.min_fps {
        Some(fps) => format!("{fps:.1}"),
        None => "—".to_string(),
    };
    [
        format!("Wi-Fi : {} perte", c.wifi_losses),
        format!(
            "HTTPS : {} ok, {} échec, {} sautée",
            c.https_ok, c.https_failed, c.https_skipped
        ),
        format!("BLE : {} déconnexion", c.ble_drops),
        format!(
            "Audio : {} cycles, {} erreur",
            c.audio_cycles, c.audio_errors
        ),
        format!(
            "Mémoire libre min : {} / {} o",
            soak::free_text(soak.min_free[0]),
            soak::free_text(soak.min_free[1])
        ),
        format!("Images/s min : {fps}"),
    ]
    .join("\n")
}

/// What the soak screen last showed. The state and the verdict are compared first, so the texts
/// are formatted only when one of them changes.
#[derive(Clone, Copy, PartialEq)]
struct SoakKey {
    soak: Soak,
    seconds_left: u64,
    verdict: Verdict,
}

/// Last key written to the soak screen. A static rather than a local of `run_slint`, whose future
/// would otherwise cross the `large_stack_frames` limit.
static SOAK_SHOWN: embassy_sync::blocking_mutex::Mutex<
    CriticalSectionRawMutex,
    core::cell::Cell<Option<SoakKey>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::Cell::new(None));

/// Writes the soak screen when the test or the screen changed. Called only on the soak screen.
fn show_soak(ui: &Phase3) {
    let Some((soak, now)) = soak::snapshot() else {
        return;
    };
    let key = SoakKey {
        soak,
        seconds_left: soak.remaining_ms(now) / 1000,
        verdict: soak.verdict(now),
    };
    if SOAK_SHOWN.lock(|shown| shown.get()) == Some(key) {
        return;
    }
    ui.set_soak_title(soak_title(&soak, now).as_str().into());
    ui.set_soak_lines(soak_lines(&soak).as_str().into());
    ui.set_soak_running(key.verdict == Verdict::Running);
    SOAK_SHOWN.lock(|shown| shown.set(Some(key)));
}

/// Last storage state and « Relire » notice written to the screen. The texts are formatted only when
/// one of them changes. Statics rather than locals of `run_slint`, as `SOAK_SHOWN`.
static STORAGE_SHOWN: embassy_sync::blocking_mutex::Mutex<
    CriticalSectionRawMutex,
    core::cell::Cell<Option<StorageState>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::Cell::new(None));
static NOTICE_SHOWN: embassy_sync::blocking_mutex::Mutex<
    CriticalSectionRawMutex,
    core::cell::Cell<ReplayNotice>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::Cell::new(ReplayNotice::None));

/// Text of the storage line of the update screen. It is empty until the storage is checked.
fn storage_text(state: StorageState) -> String {
    match state {
        StorageState::Pending => String::new(),
        StorageState::Unavailable => "Stockage indisponible".to_string(),
        StorageState::Ready {
            used_kib, free_kib, ..
        } => format!("Stockage : {used_kib} Kio occupés, {free_kib} Kio libres"),
    }
}

/// Text of the notice under « Relire ».
fn notice_text(notice: ReplayNotice) -> &'static str {
    match notice {
        ReplayNotice::None => "",
        ReplayNotice::Unreadable => "Enregistrement illisible",
        ReplayNotice::Unavailable => "Stockage indisponible",
    }
}

/// Writes the storage line, and « Relire » with its notice, once per frame. « Relire » is enabled
/// only for a saved clip, with the microphone idle, no soak test running, no replay already
/// requested, and outside the `nlms` build. A notice stays while the microphone is idle, and a take
/// or a replay that starts clears it.
fn show_storage(ui: &Phase3) {
    let state = persist::state();
    if STORAGE_SHOWN.lock(|shown| shown.replace(Some(state))) != Some(state) {
        ui.set_storage_line(storage_text(state).as_str().into());
    }
    let idle = audio::mic_state() == Some(mic::State::Idle);
    let arrived = persist::take_notice();
    let (previous, notice) = NOTICE_SHOWN.lock(|shown| {
        let held = if idle {
            shown.get()
        } else {
            ReplayNotice::None
        };
        let next = if arrived == ReplayNotice::None {
            held
        } else {
            arrived
        };
        (shown.replace(next), next)
    });
    if previous != notice {
        ui.set_replay_notice(notice_text(notice).into());
    }
    let enabled = !cfg!(feature = "nlms")
        && idle
        && !soak::active()
        && !persist::replay_pending()
        && matches!(state, StorageState::Ready { clip: true, .. });
    if ui.get_replay_enabled() != enabled {
        ui.set_replay_enabled(enabled);
    }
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
    ui.set_volume(i32::from(volume::get()));
    ui.set_nlms_mode(cfg!(feature = "nlms"));
    ui.on_play(|level| audio::request(level as u8));
    ui.on_mic_press(audio::press);
    ui.on_mic_end(|released| {
        if released {
            audio::release();
        } else {
            audio::cancel();
        }
    });
    ui.on_replay(|| {
        persist::request_replay();
    });
    let wifi = new_wifi_screen();
    wire_wifi(&ui, &wifi);
    window.set_size(PhysicalSize::new(
        u32::from(FRAME_WIDTH),
        u32::from(FRAME_HEIGHT),
    ));
    ui.show()?;

    let mut disk_position = [0.0; 2];
    let mut stats = FrameStats::default();
    let mut window_start: Option<Instant> = None;
    let mut next_heartbeat = Instant::now();
    let mut ble_shown: Option<u8> = None;
    loop {
        match power::confirm_request() {
            Some(Ok(())) => return Ok(()),
            Some(Err(blocker)) => wifi.borrow_mut().show_notice(blocker.text()),
            None => {}
        }
        slint::platform::update_timers_and_animations();
        let active = drain_inputs(&ui);
        auto_sleep(active);
        show_battery(&ui);
        show_ble_status(&ui, &mut ble_shown);
        wifi.borrow_mut().update(&ui);
        if ui.get_screen() == Screen::Soak as i32 {
            show_soak(&ui);
        }
        let mic_state = audio::mic_status();
        if ui.get_mic_state() != mic_state {
            ui.set_mic_state(mic_state);
        }
        show_storage(&ui);
        drain_imu(&ui, &mut disk_position);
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
