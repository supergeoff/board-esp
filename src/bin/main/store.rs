//! Wi-Fi credentials kept in the `nvs` data partition, through sequential-storage.

use embassy_embedded_hal::adapter::BlockingAsync;
use esp_bootloader_esp_idf::{
    ota_updater::OtaUpdater,
    partitions::{
        self, AppPartitionSubType, DataPartitionSubType, FlashRegion, FlashStorage,
        PARTITION_TABLE_MAX_LEN, PartitionEntry, PartitionType, read_partition_table,
    },
};
use esp_hal::{
    flash::{Config, Flash},
    peripherals::FLASH,
};
use log::{error, warn};
use sequential_storage::{
    Error as StorageError,
    cache::{Cache, Uncached},
    map::{MapConfig, MapStorage},
};
use static_cell::{ConstStaticCell, StaticCell};

use crate::credentials::{Credentials, RECORD_BYTES};

/// Key of the single record kept in the map.
const KEY: u8 = 1;
/// Data buffer for sequential-storage: one key byte and one record, rounded up to a 4-byte word.
const BUFFER_BYTES: usize = 100;

type Region<'a> = BlockingAsync<FlashRegion<'a, 'static>>;
type Map<'a> = MapStorage<u8, Region<'a>, Cache<Uncached, Uncached, Uncached, u8>>;

static FLASH_DRIVER: StaticCell<FlashStorage<'static>> = StaticCell::new();
static TABLE: ConstStaticCell<[u8; PARTITION_TABLE_MAX_LEN]> =
    ConstStaticCell::new([0; PARTITION_TABLE_MAX_LEN]);

/// Credential record stored in the `nvs` partition.
///
/// The store owns the flash driver and the partition table buffer, so that the OTA updater can
/// be built on them too. It keeps a copy of the `nvs` entry and builds the map on it for each
/// call, which lets the driver be borrowed by the map only while the call runs.
///
/// A missing, truncated or unreadable record reads as "no Wi-Fi configured".
/// Errors are logged by kind only, so neither the SSID nor the password reaches the log.
pub struct Store {
    driver: &'static mut FlashStorage<'static>,
    table: &'static mut [u8; PARTITION_TABLE_MAX_LEN],
    nvs: PartitionEntry,
    buffer: [u8; BUFFER_BYTES],
}

impl Store {
    /// Finds the `nvs` partition and checks that the map opens on it. Returns `None` when the flash
    /// driver, the partition table or the `nvs` partition is unavailable.
    pub fn new(flash: FLASH<'static>) -> Option<Store> {
        let driver = match Flash::new(flash, Config::default()) {
            Ok(driver) => driver,
            Err(err) => {
                error!("Store: flash driver unavailable: {err:?}");
                return None;
            }
        };
        let Some(driver) = FLASH_DRIVER.try_init(driver) else {
            error!("Store: flash driver already taken");
            return None;
        };
        let Some(table) = TABLE.try_take() else {
            error!("Store: partition table buffer already taken");
            return None;
        };
        let nvs = {
            let partitions = match read_partition_table(driver, table) {
                Ok(partitions) => partitions,
                Err(err) => {
                    error!("Store: partition table unreadable: {err:?}");
                    return None;
                }
            };
            match partitions.find_partition(PartitionType::Data(DataPartitionSubType::Nvs)) {
                Ok(Some(entry)) => entry,
                Ok(None) => {
                    error!("Store: nvs partition not found");
                    return None;
                }
                Err(err) => {
                    error!("Store: partition table unreadable: {err:?}");
                    return None;
                }
            }
        };
        let store = Store {
            driver,
            table,
            nvs,
            buffer: [0; BUFFER_BYTES],
        };
        // Opening the map here reports a bad `nvs` layout at boot rather than on the first call.
        if open(store.driver, store.nvs).is_none() {
            return None;
        }
        Some(store)
    }

    /// Returns the stored credentials, or `None` when nothing usable is stored. A partition that
    /// holds another layout is erased, so that a later save can write.
    pub async fn load(&mut self) -> Option<Credentials> {
        let mut map = open(self.driver, self.nvs)?;
        match map.fetch_item(&mut self.buffer, &KEY).await {
            Ok(Some(record)) => {
                let credentials = Credentials::decode(record);
                if credentials.is_none() {
                    warn!("Store: stored Wi-Fi record is unreadable, treated as absent");
                }
                credentials
            }
            Ok(None) => None,
            Err(err) => {
                log_error("load", &err);
                if is_foreign(&err) {
                    reclaim(&mut map).await;
                }
                None
            }
        }
    }

    /// Replaces the stored credentials. Returns `false` when the flash write failed. A partition
    /// that holds another layout is erased first, and the write is tried once more.
    pub async fn save(&mut self, credentials: &Credentials) -> bool {
        let Some(mut map) = open(self.driver, self.nvs) else {
            return false;
        };
        let mut record = [0; RECORD_BYTES];
        let len = credentials.encode(&mut record);
        let item = &&record[..len];
        let result = match map.store_item(&mut self.buffer, &KEY, item).await {
            Err(err) if is_foreign(&err) => {
                log_error("save", &err);
                if !reclaim(&mut map).await {
                    return false;
                }
                map.store_item(&mut self.buffer, &KEY, item).await
            }
            result => result,
        };
        match result {
            Ok(()) => true,
            Err(err) => {
                log_error("save", &err);
                false
            }
        }
    }

    /// Removes the stored credentials. Returns `false` when the flash write failed.
    pub async fn forget(&mut self) -> bool {
        let Some(mut map) = open(self.driver, self.nvs) else {
            return false;
        };
        match map.remove_item(&mut self.buffer, &KEY).await {
            Ok(()) => true,
            Err(err) => {
                log_error("forget", &err);
                false
            }
        }
    }

    /// Hands the flash driver and the partition table buffer to the OTA updater.
    pub fn updater(&mut self) -> Result<OtaUpdater<'_, 'static>, partitions::Error> {
        OtaUpdater::new(self.driver, self.table)
    }

    /// Subtype of the application partition that runs, or `None` when the flash map does not
    /// list the running image.
    pub fn booted_slot(&mut self) -> Result<Option<AppPartitionSubType>, partitions::Error> {
        let table = read_partition_table(self.driver, self.table)?;
        let Some(entry) = table.booted_partition()? else {
            return Ok(None);
        };
        match entry.partition_type() {
            PartitionType::App(subtype) => Ok(Some(subtype)),
            _ => Ok(None),
        }
    }

    /// Reads the first bytes of the application partition `slot`, which need not be the running
    /// one. The OTA updater cannot read a partition by itself, so the store does it.
    pub fn read_app_head(
        &mut self,
        slot: AppPartitionSubType,
        buf: &mut [u8],
    ) -> Result<(), partitions::Error> {
        let table = read_partition_table(self.driver, self.table)?;
        let entry = table
            .find_partition(PartitionType::App(slot))?
            .ok_or(partitions::Error::Invalid)?;
        entry.as_flash_region(self.driver)?.read(0, buf)
    }
}

/// Builds the map on the `nvs` region of the flash. The map borrows the driver, so every call to
/// the store builds its own. Returns `None` when the region or the map layout is rejected.
fn open<'a>(driver: &'a mut FlashStorage<'static>, nvs: PartitionEntry) -> Option<Map<'a>> {
    let region = match nvs.as_flash_region(driver) {
        Ok(region) => region,
        Err(err) => {
            error!("Store: nvs partition unusable: {err:?}");
            return None;
        }
    };
    // The map addresses the region from its own start, so the range is relative to it.
    let size = u32::try_from(region.partition_size()).ok()?;
    let config = match MapConfig::<Region>::try_new(0..size) {
        Ok(config) => config,
        Err(err) => {
            error!("Store: nvs partition layout rejected: {err:?}");
            return None;
        }
    };
    Some(MapStorage::new(
        BlockingAsync::new(region),
        config,
        Cache::new_uncached(),
    ))
}

/// Erases the whole `nvs` partition. Returns `true` when the erase succeeded.
async fn reclaim(map: &mut Map<'_>) -> bool {
    match map.erase_all().await {
        Ok(()) => {
            warn!("Store: nvs partition erased to clear its unreadable layout");
            true
        }
        Err(err) => {
            log_error("erase", &err);
            false
        }
    }
}

/// True for the errors that mean the partition holds a layout this code does not read. Any other
/// error, such as a flash failure, leaves the partition alone so that a good record survives.
fn is_foreign<S>(err: &StorageError<S>) -> bool {
    matches!(
        err,
        StorageError::Corrupted { .. } | StorageError::LogicBug { .. }
    )
}

fn log_error<S>(operation: &str, err: &StorageError<S>) {
    let kind = match err {
        StorageError::Storage { .. } => "flash error",
        StorageError::FullStorage => "storage full",
        StorageError::Corrupted { .. } => "corrupted data",
        StorageError::LogicBug { .. } => "internal error",
        StorageError::BufferTooBig | StorageError::BufferTooSmall(_) => "buffer size",
        StorageError::SerializationError(_) => "serialization error",
        StorageError::ItemTooBig => "item too big",
        _ => "unknown error",
    };
    error!("Store: {operation} failed: {kind}");
}
