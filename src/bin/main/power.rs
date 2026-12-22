//! Deep sleep: the request from the screen, the shutdown of the I2C peripherals, the wait for the
//! wake pins to rest, and the sleep itself. The pure decisions live in `power_logic`.

use core::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
};

use embassy_embedded_hal::shared_bus::I2cDeviceError;
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::{
    gpio::{Event, Input, InputConfig, Pull, WakeupConfig},
    peripherals::{GPIO0, GPIO3, GPIO11, LPWR},
    rtc_cntl::sleep::{LowPower, RtcSleepConfig},
    system::software_reset,
};
use log::{error, info};

use crate::{BUTTON_EVENTS, Device, TOUCH_EVENTS, axp2101};

type I2cError = esp_hal::i2c::master::Error;

/// Longest wait for `bus_task` to finish.
const BUS_WAIT: Duration = Duration::from_secs(1);
/// Longest wait for the wake pins to rest.
const REST_LIMIT_MS: u64 = 5_000;
/// Step of the wait for the wake pins.
const REST_STEP_MS: u64 = 10;
/// Number of steps in a row for which the pins must rest.
const REST_STEPS: u32 = 5;
/// Delay after which the wake line is logged again, from the start of the program.
const REPORT_AFTER_MS: u64 = 10_000;

/// Bit of GPIO 46 in the hold register of the digital pads (the register starts at GPIO 21).
const GPIO46_HOLD_BIT: u32 = 1 << (46 - 21);

/// Set by the screen, read by the Slint loop.
static REQUESTED: AtomicBool = AtomicBool::new(false);
/// Asks `bus_task` to power the peripherals down.
static STOP_BUS: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Raised by `bus_task` once the peripherals are down.
static BUS_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Name of the pin that ended the last sleep.
static WAKE_PIN: Mutex<CriticalSectionRawMutex, Cell<Option<&'static str>>> =
    Mutex::new(Cell::new(None));
/// Time of the first frame, in milliseconds since the start.
static FIRST_FRAME_MS: Mutex<CriticalSectionRawMutex, Cell<Option<u64>>> =
    Mutex::new(Cell::new(None));

/// Asks for a deep sleep.
pub fn request() {
    REQUESTED.store(true, Ordering::Relaxed);
}

/// Whether a deep sleep is requested.
pub fn requested() -> bool {
    REQUESTED.load(Ordering::Relaxed)
}

/// Keeps the name of the pin that woke the board, or `None` after a power-on or a reset.
pub fn record_wake(pin: Option<&'static str>) {
    WAKE_PIN.lock(|cell| cell.set(pin));
}

/// The pin that ended the last sleep, if any.
pub fn pin_that_woke(touch: &Input<'_>, boot: &Input<'_>, pwr: &Input<'_>) -> Option<&'static str> {
    [(touch, "touch"), (boot, "BOOT"), (pwr, "PWR")]
        .into_iter()
        .find_map(|(pin, name)| pin.caused_wakeup().then_some(name))
}

fn log_wake() {
    let pin = WAKE_PIN.lock(|cell| cell.get()).unwrap_or("none");
    match FIRST_FRAME_MS.lock(|cell| cell.get()) {
        Some(ms) => info!("Wake: pin={pin}, first frame at {ms} ms"),
        None => info!("Wake: pin={pin}, first frame not yet drawn"),
    }
}

/// Called once the first frame is on the screen. Only the first call counts, and it writes the
/// wake line.
pub fn first_frame(now_ms: u64) {
    if FIRST_FRAME_MS.lock(|cell| cell.replace(Some(now_ms)).is_none()) {
        log_wake();
    }
}

/// Writes the wake line again 10 s after the start, when the serial monitor is surely attached.
#[embassy_executor::task]
pub async fn report_wake() {
    Timer::at(Instant::from_millis(REPORT_AFTER_MS)).await;
    log_wake();
}

/// One I2C transaction on the shared bus. An empty `read` is a plain write.
async fn transact(
    device: &mut Device,
    addr: u8,
    write: &[u8],
    read: &mut [u8],
) -> Result<(), I2cError> {
    let result = if read.is_empty() {
        embedded_hal_async::i2c::I2c::write(device, addr, write).await
    } else {
        embedded_hal_async::i2c::I2c::write_read(device, addr, write, read).await
    };
    result.map_err(|err| match err {
        I2cDeviceError::I2c(source) => source,
        I2cDeviceError::Config => unreachable!("I2cDevice does not reconfigure the bus"),
    })
}

/// Puts the IMU in power-down. It looks for the chip at 0x6B, then at 0x6A, and tells whether it
/// found one.
async fn imu_stop(device: &mut Device) -> Result<bool, I2cError> {
    const WHO_AM_I: u8 = 0x00;
    const CTRL1: u8 = 0x02;
    const CTRL7: u8 = 0x08;
    for address in [0x6b, 0x6a] {
        let mut id = [0];
        if transact(device, address, &[WHO_AM_I], &mut id)
            .await
            .is_ok()
            && id[0] == 0x05
        {
            transact(device, address, &[CTRL7, 0x00], &mut []).await?;
            let mut ctrl1 = [0];
            transact(device, address, &[CTRL1], &mut ctrl1).await?;
            transact(device, address, &[CTRL1, ctrl1[0] | 1], &mut []).await?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Powers the IMU and ALDO1 down when `enter` asks, then tells that it is done. It runs in the
/// input thread, where the I2C bus tasks live.
#[embassy_executor::task]
pub async fn bus_task(mut device: Device) {
    STOP_BUS.wait().await;
    match imu_stop(&mut device).await {
        Ok(true) => info!("Sleep: IMU in power-down"),
        Ok(false) => error!("Sleep: no IMU found at 0x6B or 0x6A"),
        Err(err) => error!("Sleep: IMU power-down failed: {err:?}"),
    }
    let mut transport = async |addr: u8, write: &[u8], read: &mut [u8]| {
        transact(&mut device, addr, write, read).await
    };
    match axp2101::set_aldo1(&mut transport, false).await {
        Ok(_) => info!("Sleep: ALDO1 off"),
        Err(err) => error!("Sleep: ALDO1 off failed: {err:?}"),
    }
    BUS_DONE.signal(());
}

/// Empties the touch and button queues, so that a full queue never blocks the tasks that feed them.
fn drain_queues() {
    while TOUCH_EVENTS.try_receive().is_ok() {}
    while BUTTON_EVENTS.try_receive().is_ok() {}
}

/// Names the pins that are not at rest: the touch signal rests high, BOOT high and PWR low.
fn pins_not_at_rest(
    touch: &Input<'_>,
    boot: &Input<'_>,
    pwr: &Input<'_>,
) -> [Option<&'static str>; 3] {
    [
        touch.is_low().then_some("touch"),
        boot.is_low().then_some("BOOT"),
        pwr.is_high().then_some("PWR"),
    ]
}

/// Waits until the three wake pins rest for 50 ms in a row. Gives up after 5 s and reboots, since a
/// pin that is already at its wake level would end the sleep at once.
async fn wait_for_rest(touch: &Input<'_>, boot: &Input<'_>, pwr: &Input<'_>) {
    let mut rested = 0;
    let mut waited = 0;
    while rested < REST_STEPS {
        if waited >= REST_LIMIT_MS {
            let faulty = pins_not_at_rest(touch, boot, pwr);
            error!("Sleep: pins not at rest after 5 s: {faulty:?}, restarting");
            software_reset();
        }
        Timer::after_millis(REST_STEP_MS).await;
        waited += REST_STEP_MS;
        drain_queues();
        if pins_not_at_rest(touch, boot, pwr)
            .iter()
            .all(Option::is_none)
        {
            rested += 1;
        } else {
            rested = 0;
        }
    }
}

/// Holds GPIO 2, GPIO 1 and GPIO 46 at their level through the sleep. The registers are written
/// directly, as `set_pad_hold` does, because the `Output`s of these pins belong to other tasks and
/// creating them again would release the reset lines for a moment. The `Output::new` calls of the
/// next boot release the holds.
fn hold_outputs() {
    LPWR::regs()
        .pad_hold()
        .modify(|_, w| w.touch_pad1().set_bit().touch_pad2().set_bit());
    LPWR::regs().dig_pad_hold().modify(|read, write| {
        // SAFETY: the field is the raw hold mask of the digital pads, and the write only adds the
        // bit of GPIO 46 to the bits that were read.
        unsafe {
            write
                .dig_pad_hold()
                .bits(read.dig_pad_hold().bits() | GPIO46_HOLD_BIT)
        }
    });
}

/// Arms the wake pins and sleeps. It comes back only when the sleep was refused.
fn arm_and_sleep<'a>(
    touch: &mut Input<'a>,
    boot: &mut Input<'a>,
    pwr: &mut Input<'a>,
    lpwr: LPWR<'static>,
) {
    // One critical section for the arming and the sleep: without it, the interrupt handler of the
    // asynchronous pin tasks would remove the listening before the chip sleeps.
    critical_section::with(|_| {
        let config = WakeupConfig::default().with_low_power_path(true);
        for (pin, event) in [
            (&mut *touch, Event::LowLevel),
            (&mut *boot, Event::LowLevel),
            (&mut *pwr, Event::HighLevel),
        ] {
            if let Err(err) = pin.apply_wakeup_config(&config) {
                error!("Sleep: wake pin configuration failed: {err}");
            }
            pin.listen(event);
        }
        LowPower::new(lpwr).sleep_deep_with_rejection(RtcSleepConfig::deep());
    });
}

/// Enters deep sleep. The radio needs no step of its own: the sleep entry of esp-hal powers it
/// down, and a refused sleep ends in a restart anyway.
pub async fn enter(lpwr: LPWR<'static>) -> ! {
    STOP_BUS.signal(());
    if with_timeout(BUS_WAIT, BUS_DONE.wait()).await.is_err() {
        error!("Sleep: the I2C shutdown did not finish in 1 s");
    }
    // SAFETY: the tasks that own these pins only read them and write nothing to their registers,
    // and the program stops here, so nothing else uses them from now on.
    let (mut touch, mut boot, mut pwr) = unsafe {
        (
            Input::new(GPIO11::steal(), InputConfig::default().with_pull(Pull::Up)),
            Input::new(GPIO0::steal(), InputConfig::default()),
            Input::new(GPIO3::steal(), InputConfig::default()),
        )
    };
    wait_for_rest(&touch, &boot, &pwr).await;
    hold_outputs();
    arm_and_sleep(&mut touch, &mut boot, &mut pwr, lpwr);
    error!("Sleep: refused, restarting");
    software_reset()
}
