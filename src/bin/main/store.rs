//! Wi-Fi credentials kept in the `nvs` data partition, through sequential-storage.

use embassy_embedded_hal::adapter::BlockingAsync;
use esp_bootloader_esp_idf::partitions::{
    DataPartitionSubType, FlashRegion, FlashStorage, PARTITION_TABLE_MAX_LEN, PartitionType,
    read_partition_table,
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

type Region = BlockingAsync<FlashRegion<'static, 'static>>;
type Map = MapStorage<u8, Region, Cache<Uncached, Uncached, Uncached, u8>>;

static FLASH_DRIVER: StaticCell<FlashStorage<'static>> = StaticCell::new();
static TABLE: ConstStaticCell<[u8; PARTITION_TABLE_MAX_LEN]> =
    ConstStaticCell::new([0; PARTITION_TABLE_MAX_LEN]);

/// Credential record stored in the `nvs` partition.
///
/// A missing, truncated or unreadable record reads as "no Wi-Fi configured".
/// Errors are logged by kind only, so neither the SSID nor the password reaches the log.
pub struct Store {
    map: Map,
    buffer: [u8; BUFFER_BYTES],
}

impl Store {
    /// Finds the `nvs` partition and opens the map on it. Returns `None` when the flash driver,
    /// the partition table or the `nvs` partition is unavailable.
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
        let Some(table_buffer) = TABLE.try_take() else {
            error!("Store: partition table buffer already taken");
            return None;
        };
        let table = match read_partition_table(driver, table_buffer) {
            Ok(table) => table,
            Err(err) => {
                error!("Store: partition table unreadable: {err:?}");
                return None;
            }
        };
        let entry = match table.find_partition(PartitionType::Data(DataPartitionSubType::Nvs)) {
            Ok(Some(entry)) => entry,
            Ok(None) => {
                error!("Store: nvs partition not found");
                return None;
            }
            Err(err) => {
                error!("Store: partition table unreadable: {err:?}");
                return None;
            }
        };
        let region = match entry.as_flash_region(driver) {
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
        Some(Store {
            map: MapStorage::new(BlockingAsync::new(region), config, Cache::new_uncached()),
            buffer: [0; BUFFER_BYTES],
        })
    }

    /// Returns the stored credentials, or `None` when nothing usable is stored. A partition that
    /// holds another layout is erased, so that a later save can write.
    pub async fn load(&mut self) -> Option<Credentials> {
        match self.map.fetch_item(&mut self.buffer, &KEY).await {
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
                    self.reclaim().await;
                }
                None
            }
        }
    }

    /// Replaces the stored credentials. Returns `false` when the flash write failed. A partition
    /// that holds another layout is erased first, and the write is tried once more.
    pub async fn save(&mut self, credentials: &Credentials) -> bool {
        let mut record = [0; RECORD_BYTES];
        let len = credentials.encode(&mut record);
        let item = &&record[..len];
        let result = match self.map.store_item(&mut self.buffer, &KEY, item).await {
            Err(err) if is_foreign(&err) => {
                log_error("save", &err);
                if !self.reclaim().await {
                    return false;
                }
                self.map.store_item(&mut self.buffer, &KEY, item).await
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
        match self.map.remove_item(&mut self.buffer, &KEY).await {
            Ok(()) => true,
            Err(err) => {
                log_error("forget", &err);
                false
            }
        }
    }

    /// Erases the whole `nvs` partition. Returns `true` when the erase succeeded.
    async fn reclaim(&mut self) -> bool {
        match self.map.erase_all().await {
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
