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
    peripherals::{GPIO, GPIO0, GPIO3, GPIO11, LPWR},
    rtc_cntl::sleep::{LowPower, RtcSleepConfig},
    system::software_reset,
};
use log::{error, info};

use crate::{
    BUTTON_EVENTS, Device, TOUCH_EVENTS, audio, axp2101,
    mic::State,
    net::{self, Work},
    ota::{self, UpdateStatus},
    persist,
    power_logic::{Activity, Battery, Blocker, blocker, runs_on_battery},
    soak,
};

/// The shared I2C bus.
type BusMutex = embassy_sync::mutex::Mutex<CriticalSectionRawMutex, crate::Bus>;
type I2cError = esp_hal::i2c::master::Error;

/// Longest wait for `bus_task` to finish.
const BUS_WAIT: Duration = Duration::from_secs(1);
/// Longest wait for the bus freeze.
const FREEZE_WAIT: Duration = Duration::from_millis(100);
/// Longest wait for the wake pins to rest.
const REST_LIMIT_MS: u64 = 5_000;
/// Step of the wait for the wake pins.
const REST_STEP_MS: u64 = 10;
/// Number of steps in a row for which the pins must rest.
const REST_STEPS: u32 = 6;
/// Delay after which the wake line is logged again, from the start of the program.
const REPORT_AFTER_MS: u64 = 10_000;

/// Set by the screen, read by the Slint loop.
static REQUESTED: AtomicBool = AtomicBool::new(false);
/// Whether the pending request comes from the idle delay and not from the user.
static AUTOMATIC: AtomicBool = AtomicBool::new(false);
/// Asks `bus_task` to power the peripherals down.
static STOP_BUS: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Raised by `bus_task` once the peripherals are down.
static BUS_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Asks `bus_task` to take the bus for good.
static FREEZE_BUS: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Raised by `bus_task` once it holds the bus.
static BUS_FROZEN: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Name of the pin that ended the last sleep.
static WAKE_PIN: Mutex<CriticalSectionRawMutex, Cell<Option<&'static str>>> =
    Mutex::new(Cell::new(None));
/// Time of the first frame, in milliseconds since the start.
static FIRST_FRAME_MS: Mutex<CriticalSectionRawMutex, Cell<Option<u64>>> =
    Mutex::new(Cell::new(None));

/// Last gauge reading.
static BATTERY: Mutex<CriticalSectionRawMutex, Cell<Battery>> =
    Mutex::new(Cell::new(Battery::Unknown));
/// Whether the reading changed since `take_battery_change` looked. True at the start, so that the
/// first frame shows the line.
static BATTERY_CHANGED: AtomicBool = AtomicBool::new(true);
/// Whether a battery is connected and USB is absent. False until the first good reading.
static ON_BATTERY: AtomicBool = AtomicBool::new(false);

/// Records the result of a gauge read. `None` (a failed read) shows an unknown battery and keeps
/// the last `on_battery`, so that a bus error neither starts nor prevents a sleep.
pub fn publish(sample: Option<&axp2101::Telemetry>) {
    let Some(sample) = sample else {
        set_battery(Battery::Unknown);
        return;
    };
    let charging = sample.flow == axp2101::Flow::Charging;
    set_battery(Battery::from_gauge(sample.battery_percent, charging));
    ON_BATTERY.store(
        runs_on_battery(sample.battery_percent.is_some(), sample.usb_present),
        Ordering::Relaxed,
    );
}

fn set_battery(battery: Battery) {
    if BATTERY.lock(|cell| cell.replace(battery)) != battery {
        BATTERY_CHANGED.store(true, Ordering::Relaxed);
    }
}

/// The last gauge reading, once after each change.
pub fn take_battery_change() -> Option<Battery> {
    BATTERY_CHANGED
        .swap(false, Ordering::Relaxed)
        .then(|| BATTERY.lock(Cell::get))
}

/// Whether the board runs on its battery.
pub fn on_battery() -> bool {
    ON_BATTERY.load(Ordering::Relaxed)
}

/// The activity that forbids a sleep now, if any.
pub fn current_blocker() -> Option<Blocker> {
    let update_status = ota::status();
    let mic = audio::mic_state();
    blocker(Activity {
        update: net::work() == Some(Work::Update)
            || matches!(
                update_status,
                UpdateStatus::Checking
                    | UpdateStatus::Downloading(_)
                    | UpdateStatus::Verifying
                    | UpdateStatus::Restarting
            ),
        self_test: ota::awaiting_verdict(),
        recording: matches!(mic, Some(State::Recording | State::Waiting)),
        playback: matches!(mic, Some(State::PlayingA | State::PlayingB))
            || persist::replay_pending()
            || audio::tone_active()
            || nlms_campaign_running(),
        soak: soak::active(),
        connecting: net::work() == Some(Work::Join),
    })
}

#[cfg(feature = "nlms")]
fn nlms_campaign_running() -> bool {
    crate::nlms::CAMPAIGN_RUNNING.load(Ordering::Relaxed)
}

#[cfg(not(feature = "nlms"))]
fn nlms_campaign_running() -> bool {
    false
}

/// Asks for a deep sleep. Refused with the blocker when an activity runs.
pub fn request() -> Result<(), Blocker> {
    match current_blocker() {
        Some(blocker) => Err(blocker),
        None => {
            AUTOMATIC.store(false, Ordering::Relaxed);
            REQUESTED.store(true, Ordering::Relaxed);
            Ok(())
        }
    }
}

/// Asks for a deep sleep after an idle delay. Like `request`, but a late refusal by
/// `confirm_request` stays silent, since the user asked for nothing.
pub fn request_automatic() -> Result<(), Blocker> {
    request()?;
    AUTOMATIC.store(true, Ordering::Relaxed);
    Ok(())
}

/// Called by the Slint loop when it sees a request: an activity may have started since it was
/// accepted. `None` when nothing is requested or when an automatic request was cancelled, `Ok` to
/// go to sleep, `Err` with the blocker after cancelling a request of the user.
pub fn confirm_request() -> Option<Result<(), Blocker>> {
    if !requested() {
        return None;
    }
    let blocker = current_blocker();
    if blocker.is_some() {
        REQUESTED.store(false, Ordering::Relaxed);
        if AUTOMATIC.swap(false, Ordering::Relaxed) {
            return None;
        }
    }
    Some(blocker.map_or(Ok(()), Err))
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

/// QMI8658 identity register.
const IMU_WHO_AM_I: u8 = 0x00;
/// QMI8658 CTRL1 register. Bit 0 switches the internal oscillator off.
const IMU_CTRL1: u8 = 0x02;
/// QMI8658 CTRL7 register (sensor enables).
const IMU_CTRL7: u8 = 0x08;

/// Clears the oscillator-off bit that `imu_stop` left in CTRL1. The IMU stays powered through the
/// reset and refuses the driver's soft reset while the bit is set. A normal boot finds the bit
/// clear and writes nothing. A failure is logged: the caller still tries the init.
pub async fn imu_wake(device: &mut Device, address: u8) {
    let mut ctrl1 = [0];
    match transact(device, address, &[IMU_CTRL1], &mut ctrl1).await {
        Ok(()) if ctrl1[0] & 1 == 0 => {}
        Ok(()) => {
            if let Err(err) = transact(device, address, &[IMU_CTRL1, ctrl1[0] & !1], &mut []).await
            {
                error!("QMI8658: clearing the power-down bit failed: {err:?}");
            }
            Timer::after_millis(5).await;
        }
        Err(err) => error!("QMI8658: reading CTRL1 failed: {err:?}"),
    }
}

/// Puts the IMU in power-down. It looks for the chip at 0x6B, then at 0x6A, and tells whether it
/// found one.
async fn imu_stop(device: &mut Device) -> Result<bool, I2cError> {
    for address in [0x6b, 0x6a] {
        let mut id = [0];
        if transact(device, address, &[IMU_WHO_AM_I], &mut id)
            .await
            .is_ok()
            && id[0] == 0x05
        {
            transact(device, address, &[IMU_CTRL7, 0x00], &mut []).await?;
            let mut ctrl1 = [0];
            transact(device, address, &[IMU_CTRL1], &mut ctrl1).await?;
            transact(device, address, &[IMU_CTRL1, ctrl1[0] | 1], &mut []).await?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Powers the IMU and ALDO1 down when `enter` asks, then tells that it is done. It runs in the
/// input thread, where the I2C bus tasks live.
#[embassy_executor::task]
pub async fn bus_task(mut device: Device, bus: &'static BusMutex) {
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
    FREEZE_BUS.wait().await;
    // The guard is never released: no other task touches the bus until the chip sleeps.
    let _frozen = bus.lock().await;
    BUS_FROZEN.signal(());
    core::future::pending::<()>().await;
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

/// Drives GPIO 46 (amplifier enable) low, then holds GPIO 1 and GPIO 2 (reset lines, high). The
/// registers are written directly, as `set_pad_hold` does, because the `Output`s of these pins
/// belong to other tasks and creating them again would release the reset lines for a moment.
///
/// GPIO 1 and 2 are RTC pads, so their hold lasts through deep sleep. GPIO 46 is not held: the
/// external pull-down R31 keeps the amplifier off once the pin is no longer driven. The
/// `Output::new` calls of the next boot release the holds.
fn hold_outputs() {
    // GPIO 46 is bit 14 of the high bank (GPIO 32 and up).
    GPIO::regs()
        .out1_w1tc()
        // SAFETY: the write-one-to-clear field takes any mask, and only the bit of GPIO 46 is set.
        .write(|w| unsafe { w.out1_w1tc().bits(1 << (46 - 32)) });
    LPWR::regs()
        .pad_hold()
        .modify(|_, w| w.touch_pad1().set_bit().touch_pad2().set_bit());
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
        hold_outputs();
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
    // Clear answers left by an earlier attempt, so that none is taken for this one.
    BUS_DONE.reset();
    BUS_FROZEN.reset();
    FREEZE_BUS.reset();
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
    // The freeze comes after the rest wait: until then `read_touch` must keep reading the touch
    // chip, or its interrupt line stays low. A touch in the next milliseconds makes the hardware
    // refuse the sleep, and the restart below handles it.
    FREEZE_BUS.signal(());
    if with_timeout(FREEZE_WAIT, BUS_FROZEN.wait()).await.is_err() {
        error!("Sleep: the I2C bus was not frozen in 100 ms");
    }
    arm_and_sleep(&mut touch, &mut boot, &mut pwr, lpwr);
    error!("Sleep: refused, restarting");
    software_reset()
}
