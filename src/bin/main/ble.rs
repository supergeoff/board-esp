//! Bluetooth LE link: the board advertises as `board-esp` while Wi-Fi runs, and exposes the volume
//! in a GATT characteristic that a phone reads and writes.
//!
//! The host and the GATT server run in the main executor (priority 0), next to Slint. This file
//! only writes the shared level in `volume`. The Slint loop applies each change to the screen and
//! to the audio, whichever path made it.

use core::sync::atomic::{AtomicU8, Ordering};

use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_time::{Duration, Timer};
use esp_hal::{efuse, peripherals::BT};
use esp_radio::ble::controller::BleConnector;
use log::{error, info};
use trouble_host::prelude::*;

use crate::ble_logic::{BleStatus, Reject, parse_volume, static_address};
use crate::volume;

/// Name of the board, in the advertising data and in the GAP service.
const NAME: &str = "board-esp";
/// Service UUID `416498b9-beca-4460-999c-59f3051d8d8d`, in the byte order of advertising data.
const SERVICE_UUID: [u8; 16] = [
    0x8d, 0x8d, 0x1d, 0x05, 0xf3, 0x59, 0x9c, 0x99, 0x60, 0x44, 0xca, 0xbe, 0xb9, 0x98, 0x64, 0x41,
];
/// Connections at once: one phone.
const CONNECTIONS_MAX: usize = 1;
/// L2CAP channels at once: the signal channel and ATT.
const L2CAP_CHANNELS_MAX: usize = 2;
/// Interval between two advertisements.
const ADV_INTERVAL: Duration = Duration::from_millis(200);
/// Wait before advertising again after an error.
const RETRY_DELAY: Duration = Duration::from_secs(5);

/// State of the link, as the code of a `BleStatus`. It starts at `Starting`.
static STATUS: AtomicU8 = AtomicU8::new(BleStatus::Starting as u8);

/// GATT server of the board: one service that holds the volume characteristic. The constructor
/// that the macro generates builds the attribute table on the stack, which the lint reports, so
/// the definitions sit in a module that allows it.
#[allow(clippy::large_stack_frames)]
mod gatt {
    use trouble_host::prelude::*;

    use crate::volume;

    #[gatt_server]
    pub struct Server {
        pub board: BoardService,
    }

    /// Board service.
    #[gatt_service(uuid = "416498b9-beca-4460-999c-59f3051d8d8d")]
    pub struct BoardService {
        /// Volume level, from 0 to `volume::MAX`.
        #[descriptor(uuid = descriptors::CHARACTERISTIC_USER_DESCRIPTION, read, value = "Volume (0-4)")]
        #[characteristic(uuid = "c91a3af7-5082-4a7e-a821-7b2603f4ff26", read, write, value = volume::INITIAL)]
        pub volume: u8,
    }
}

use gatt::Server;

/// Current state of the BLE link, for the main screen.
pub fn status() -> BleStatus {
    BleStatus::from_code(STATUS.load(Ordering::Relaxed))
}

fn set_status(status: BleStatus) {
    STATUS.store(status.code(), Ordering::Relaxed);
}

/// Creates the BLE controller and starts the host task in `spawner`, the main executor. The
/// controller is created here, before the Wi-Fi controller, as in the esp-hal coex example. A
/// failure is logged and leaves `Failed` without starting the task: the Wi-Fi, the OTA and the
/// screen keep running.
// `start` runs once at boot, on the stack of `main`. The lint measures the controller values
// it holds, about 2.6 KB, before the task takes them over.
#[allow(clippy::large_stack_frames)]
pub fn start(spawner: Spawner, bt: BT<'static>) {
    info!("Heap before BLE init: {}", esp_alloc::HEAP.stats());
    // Modem sleep, as in the esp-hal coex example: the controller turns the radio off between
    // its events, which lowers the power that the Wi-Fi and the BLE share.
    let config = esp_radio::ble::Config::default().with_modem_sleep(true);
    let connector = match BleConnector::new(bt, config) {
        Ok(connector) => connector,
        Err(err) => {
            error!("BLE: controller unavailable: {err:?}");
            return set_status(BleStatus::Failed);
        }
    };
    info!("Heap after BLE init: {}", esp_alloc::HEAP.stats());
    let controller: ExternalController<BleConnector<'static>, 1> =
        ExternalController::new(connector);
    match ble_task(controller) {
        Ok(token) => spawner.spawn(token),
        Err(err) => {
            error!("BLE: task allocation failed: {err}");
            set_status(BleStatus::Failed);
        }
    }
}

/// Random static address of the board, derived from the Bluetooth efuse MAC.
fn board_address() -> Address {
    let mac = efuse::interface_mac_address(efuse::InterfaceMacAddress::Bluetooth);
    let mut bytes = [0; 6];
    bytes.copy_from_slice(mac.as_bytes());
    Address::random(static_address(bytes))
}

// The lint counts the future of this task, which holds the host resources and the packet buffers.
// The executor keeps the future of a task in the static storage of its task pool, not on a stack.
#[allow(clippy::large_stack_frames)]
#[embassy_executor::task]
async fn ble_task(controller: ExternalController<BleConnector<'static>, 1>) {
    let mut resources: HostResources<DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX> =
        HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(board_address())
        .build();
    let mut peripheral = stack.peripheral();
    let mut runner = stack.runner();
    let server = match Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: NAME,
        appearance: &appearance::UNKNOWN,
    })) {
        Ok(server) => server,
        Err(err) => {
            error!("BLE: GATT server unavailable: {err}");
            return set_status(BleStatus::Failed);
        }
    };
    // `run_host` returns only on an error (trouble 0.8.0). That error also ends the advertising,
    // so the loop starts both again after `RETRY_DELAY`, and the next `run` resets the controller.
    // Known limit: a fault during a connection may leave the single connection slot unusable
    // until the next boot.
    loop {
        select(
            run_host(&mut runner),
            advertise_forever(&mut peripheral, &server),
        )
        .await;
        set_status(BleStatus::Failed);
        Timer::after(RETRY_DELAY).await;
    }
}

/// Runs the host once. An error is logged and returned, and `ble_task` restarts the link.
async fn run_host<C: Controller, P: PacketPool>(
    runner: &mut Runner<'_, C, P>,
) -> Result<(), BleHostError<C::Error>> {
    let result = runner.run().await;
    if let Err(err) = &result {
        error!("BLE: host stopped, restarting: {err:?}");
    }
    result
}

/// Advertises, serves one connection, then advertises again when the phone disconnects. An
/// error leaves `Failed` and waits `RETRY_DELAY` before the next attempt, so this never returns.
async fn advertise_forever<'values, C: Controller>(
    peripheral: &mut Peripheral<'values, C, DefaultPacketPool>,
    server: &Server<'values>,
) {
    let mut first_connection = true;
    loop {
        set_status(BleStatus::Advertising);
        match advertise(peripheral, server).await {
            Ok(connection) => {
                set_status(BleStatus::Connected);
                info!("BLE: connected");
                if first_connection {
                    info!(
                        "Heap after the first BLE connection: {}",
                        esp_alloc::HEAP.stats()
                    );
                    first_connection = false;
                }
                serve_connection(server, &connection).await;
            }
            Err(err) => {
                error!("BLE: advertising failed: {err:?}");
                set_status(BleStatus::Failed);
                Timer::after(RETRY_DELAY).await;
            }
        }
    }
}

/// Advertises until a phone connects, and gives the connection to the GATT server.
async fn advertise<'values, 'server, C: Controller>(
    peripheral: &mut Peripheral<'values, C, DefaultPacketPool>,
    server: &'server Server<'values>,
) -> Result<GattConnection<'values, 'server, DefaultPacketPool>, BleHostError<C::Error>> {
    // The name does not fit in the advertising data with the flags and the UUID, so it goes in
    // the scan response.
    let mut adv_data = [0; 31];
    let adv_len = AdStructure::encode_slice(
        &[
            AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
            AdStructure::CompleteServiceUuids128(&[SERVICE_UUID]),
        ],
        &mut adv_data[..],
    )?;
    let mut scan_data = [0; 31];
    let scan_len = AdStructure::encode_slice(
        &[AdStructure::CompleteLocalName(NAME.as_bytes())],
        &mut scan_data[..],
    )?;
    let params = AdvertisementParameters {
        interval_min: ADV_INTERVAL,
        interval_max: ADV_INTERVAL,
        ..Default::default()
    };
    let advertiser = peripheral
        .advertise(
            &params,
            Advertisement::ConnectableScannableUndirected {
                adv_data: &adv_data[..adv_len],
                scan_data: &scan_data[..scan_len],
            },
        )
        .await?;
    let connection = advertiser.accept().await?.with_attribute_server(server)?;
    Ok(connection)
}

/// Answers the GATT requests of one connection, until the phone disconnects.
async fn serve_connection(
    server: &Server<'_>,
    connection: &GattConnection<'_, '_, DefaultPacketPool>,
) {
    loop {
        match connection.next().await {
            GattConnectionEvent::Disconnected { reason } => {
                info!("BLE: disconnected: {:?}", reason);
                return;
            }
            GattConnectionEvent::Gatt { event } => answer(server, event).await,
            _ => {}
        }
    }
}

/// Accepts or rejects one GATT request, then sends the reply.
async fn answer(server: &Server<'_>, event: GattEvent<'_, '_, DefaultPacketPool>) {
    let reply = match event {
        GattEvent::Read(event) => accept_read(server, event),
        GattEvent::Write(event) => accept_write(server, event),
        other => other.accept(),
    };
    match reply {
        Ok(reply) => reply.send().await,
        Err(err) => error!("BLE: GATT reply failed: {err:?}"),
    }
}

/// Accepts a read. A read of the volume first copies the shared level into the attribute table,
/// so that a press on a button between two reads shows up in the next read.
fn accept_read<'stack, 'server>(
    server: &Server<'_>,
    event: ReadEvent<'stack, 'server, DefaultPacketPool>,
) -> Result<Reply<'stack, DefaultPacketPool>, Error> {
    if event.handle() == server.board.volume.handle {
        refresh_volume(server);
    }
    event.accept()
}

fn refresh_volume(server: &Server<'_>) {
    if let Err(err) = server.set(&server.board.volume, &volume::get()) {
        error!("BLE: volume refresh failed: {err:?}");
    }
}

/// Accepts a write of the volume when it holds one byte no greater than `volume::MAX`, and
/// rejects it with the ATT error that matches the fault. Other writes are accepted.
fn accept_write<'stack, 'server>(
    server: &Server<'_>,
    event: WriteEvent<'stack, 'server, DefaultPacketPool>,
) -> Result<Reply<'stack, DefaultPacketPool>, Error> {
    if event.handle() != server.board.volume.handle {
        return event.accept();
    }
    match event.with_data(|_, data| parse_volume(data, volume::MAX)) {
        // `parse_volume` gives no level above `MAX`, so `set` always stores it.
        Ok(level) => {
            volume::set(level);
            event.accept()
        }
        Err(Reject::Length) => event.reject(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH),
        Err(Reject::Range) => event.reject(AttErrorCode::VALUE_NOT_ALLOWED),
    }
}
