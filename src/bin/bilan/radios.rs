//! The two radios of the measurement program. The BLE advertises as `bilan`, connectable and with
//! no GATT server. The Wi-Fi is a station that scans once and joins nothing. Neither reads nor
//! writes the flash, and no network name leaves this file.

use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, with_timeout};
use esp_hal::peripherals::{BT, WIFI};
use esp_println::println;
use esp_radio::{
    ble::controller::BleConnector,
    wifi::{ControllerConfig, PowerSaveMode, WifiController, scan::ScanConfig},
};
use trouble_host::prelude::*;

/// Name in the advertising data.
const NAME: &str = "bilan";
/// Interval between two advertisements, as in the firmware.
const ADV_INTERVAL: Duration = Duration::from_millis(200);
/// Longest wait for the advertising to start, and for the scan to end.
const BLE_TIMEOUT: Duration = Duration::from_secs(5);
const SCAN_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether the advertising started: set once by `ble_task`.
static ADVERTISING: Signal<CriticalSectionRawMutex, bool> = Signal::new();

/// What the radios did. The Wi-Fi controller stays here: dropping it would stop the radio.
pub struct Radios {
    pub ble_ok: bool,
    pub wifi_ok: bool,
    pub networks: usize,
    _wifi: Option<WifiController<'static>>,
}

/// Starts the BLE, then the Wi-Fi, as the firmware does, and waits for the advertising and for
/// the scan. A failure is reported in the result and does not stop the other radio.
pub async fn start(spawner: Spawner, bt: BT<'static>, wifi: WIFI<'static>) -> Radios {
    let ble_ok = start_ble(spawner, bt).await;
    let (wifi_ok, networks, controller) = scan_wifi(wifi).await;
    Radios {
        ble_ok,
        wifi_ok,
        networks,
        _wifi: controller,
    }
}

async fn start_ble(spawner: Spawner, bt: BT<'static>) -> bool {
    // Modem sleep, as in the firmware.
    let config = esp_radio::ble::Config::default().with_modem_sleep(true);
    let connector = match BleConnector::new(bt, config) {
        Ok(connector) => connector,
        Err(err) => return fail("ble controller", &err),
    };
    let controller: ExternalController<BleConnector<'static>, 1> =
        ExternalController::new(connector);
    let token = match ble_task(controller) {
        Ok(token) => token,
        Err(err) => return fail("ble task", &err),
    };
    spawner.spawn(token);
    match with_timeout(BLE_TIMEOUT, ADVERTISING.wait()).await {
        Ok(started) => started,
        Err(err) => fail("ble advertising", &err),
    }
}

/// Prints the cause of a radio failure, never a network name, and gives `false`.
fn fail(what: &str, err: &dyn core::fmt::Debug) -> bool {
    println!("BILAN error {what} {err:?}");
    false
}

/// Returns whether the scan worked, the number of networks and the controller to keep alive.
async fn scan_wifi(wifi: WIFI<'static>) -> (bool, usize, Option<WifiController<'static>>) {
    let mut controller = match WifiController::new(wifi, ControllerConfig::default()) {
        Ok(controller) => controller,
        Err(err) => return (fail("wifi controller", &err), 0, None),
    };
    // Minimum power save, as in the firmware. A refusal is printed and leaves the default mode.
    if let Err(err) = controller.set_power_saving(PowerSaveMode::Minimum) {
        fail("wifi power save", &err);
    }
    let scan = with_timeout(SCAN_TIMEOUT, controller.scan_async(&ScanConfig::default())).await;
    match scan {
        Ok(Ok(access_points)) => (true, access_points.len(), Some(controller)),
        Ok(Err(err)) => (fail("wifi scan", &err), 0, Some(controller)),
        Err(err) => (fail("wifi scan", &err), 0, Some(controller)),
    }
}

// The lint counts the future of this task, which holds the host resources and the packet buffers.
// The executor keeps it in the static storage of its task pool, not on a stack.
#[allow(clippy::large_stack_frames)]
#[embassy_executor::task]
async fn ble_task(controller: ExternalController<BleConnector<'static>, 1>) {
    let mut resources: HostResources<DefaultPacketPool, 1, 2> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources).build();
    let mut peripheral = stack.peripheral();
    let mut runner = stack.runner();
    // `run` returns only on an error. Either future ending before the advertising starts is a
    // failure, which `start_ble` reads as `false`.
    if let Either::First(Err(err)) = select(runner.run(), advertise(&mut peripheral)).await {
        println!("BILAN error ble host {err:?}");
    }
    ADVERTISING.signal(false);
}

/// Starts the advertising, reports it, then keeps it running without accepting a connection.
async fn advertise(
    peripheral: &mut Peripheral<
        '_,
        ExternalController<BleConnector<'static>, 1>,
        DefaultPacketPool,
    >,
) {
    let mut data = [0; 31];
    let Ok(len) = AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::CompleteLocalName(NAME.as_bytes()),
        ],
        &mut data[..],
    ) else {
        println!("BILAN error ble advertising data");
        return;
    };
    let params = AdvertisementParameters {
        interval_min: ADV_INTERVAL,
        interval_max: ADV_INTERVAL,
        ..Default::default()
    };
    let advertisement = Advertisement::ConnectableScannableUndirected {
        adv_data: &data[..len],
        scan_data: &[],
    };
    let _advertiser = match peripheral.advertise(&params, advertisement).await {
        Ok(advertiser) => advertiser,
        Err(err) => return println!("BILAN error ble advertise {err:?}"),
    };
    ADVERTISING.signal(true);
    core::future::pending::<()>().await;
}
