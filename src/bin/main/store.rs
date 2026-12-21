//! Data kept in flash. The Wi-Fi credentials and the volume level live in the `nvs` data partition,
//! through sequential-storage. The saved microphone clip lives in the `storage` partition, through
//! littlefs (see `files.rs`).

use alloc::vec::Vec;

use embassy_embedded_hal::adapter::BlockingAsync;
use embassy_futures::yield_now;
use embassy_time::Instant;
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
use littlefs_rust::{Error as FsError, Filesystem, Storage};
use log::{error, info, warn};
use sequential_storage::{
    Error as StorageError,
    cache::{Cache, Uncached},
    map::{MapConfig, MapStorage},
};
use static_cell::{ConstStaticCell, StaticCell};

use crate::{
    audio::SAMPLE_RATE,
    credentials::{Credentials, RECORD_BYTES},
    files::{self, BLOCK_BYTES, ClipWriter, LoadError, Mounted},
    mic,
    persist_logic::{VOLUME_BYTES, decode_volume, encode_volume},
    volume,
};

/// Key of the single Wi-Fi record kept in the map.
const KEY: u8 = 1;
/// Key of the volume record kept in the map.
const KEY_VOLUME: u8 = 2;
/// Data buffer for sequential-storage: one key byte and one record, rounded up to a 4-byte word.
const BUFFER_BYTES: usize = 100;
/// Most bytes of clip data, which is `mic::max_bytes(SAMPLE_RATE)`. That function exists only
/// without `nlms`, so the same bound is computed here from its inputs.
const CLIP_MAX_BYTES: usize = SAMPLE_RATE as usize * mic::MAX_SECONDS as usize * mic::FRAME_BYTES;

// The volume record must fit in the data buffer.
const _: () = assert!(VOLUME_BYTES <= BUFFER_BYTES);

type Region<'a> = BlockingAsync<FlashRegion<'a, 'static>>;
type Map<'a> = MapStorage<u8, Region<'a>, Cache<Uncached, Uncached, Uncached, u8>>;

static FLASH_DRIVER: StaticCell<FlashStorage<'static>> = StaticCell::new();
static TABLE: ConstStaticCell<[u8; PARTITION_TABLE_MAX_LEN]> =
    ConstStaticCell::new([0; PARTITION_TABLE_MAX_LEN]);

/// Credential record and volume level stored in the `nvs` partition, and the saved clip stored in
/// the `storage` partition.
///
/// The store owns the flash driver and the partition table buffer, so that the OTA updater can
/// be built on them too. It keeps a copy of the `nvs` entry and builds the map on it for each
/// call, which lets the driver be borrowed by the map only while the call runs. The filesystem of
/// `storage` works the same way: it is mounted for each call and unmounted at its end.
///
/// A missing, truncated or unreadable record reads as "no Wi-Fi configured", and an unreadable
/// volume record reads as absent. Errors are logged by kind only, so neither the SSID nor the
/// password reaches the log.
pub struct Store {
    driver: &'static mut FlashStorage<'static>,
    table: &'static mut [u8; PARTITION_TABLE_MAX_LEN],
    nvs: PartitionEntry,
    /// The `storage` partition, or `None` when the partition table does not list it.
    #[allow(dead_code, reason = "task 4 of phase 15 calls the storage methods")]
    storage: Option<PartitionEntry>,
    buffer: [u8; BUFFER_BYTES],
}

impl Store {
    /// Finds the `nvs` partition and checks that the map opens on it. Returns `None` when the flash
    /// driver, the partition table or the `nvs` partition is unavailable. A missing `storage`
    /// partition does not fail: the store keeps the Wi-Fi record and the volume without files.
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
        let (nvs, storage) = find_partitions(driver, table)?;
        let store = Store {
            driver,
            table,
            nvs,
            storage,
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
        self.fetch("load", KEY, decode_credentials).await
    }

    /// Replaces the stored credentials. Returns `false` when the flash write failed. A partition
    /// that holds another layout is erased first, and the write is tried once more.
    pub async fn save(&mut self, credentials: &Credentials) -> bool {
        let mut record = [0; RECORD_BYTES];
        let len = credentials.encode(&mut record);
        self.put("save", KEY, &record[..len]).await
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

    /// Returns the stored volume level, or `None` when none is stored or the record is not a level
    /// up to `volume::MAX`. A foreign `nvs` layout is erased, which also clears the saved Wi-Fi
    /// network (existing `nvs` policy).
    #[allow(dead_code, reason = "task 4 of phase 15 calls this method")]
    pub async fn load_volume(&mut self) -> Option<u8> {
        self.fetch("load volume", KEY_VOLUME, |record| {
            decode_volume(record, volume::MAX)
        })
        .await
    }

    /// Replaces the stored volume level. Returns `false` when the flash write failed. A foreign
    /// `nvs` layout is erased, which also clears the saved Wi-Fi network (existing `nvs` policy).
    #[allow(dead_code, reason = "task 4 of phase 15 calls this method")]
    pub async fn save_volume(&mut self, level: u8) -> bool {
        self.put("save volume", KEY_VOLUME, &encode_volume(level))
            .await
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

    /// Reads the record under `key` and gives what `decode` makes of it. A partition that holds
    /// another layout is erased, as `load` always did.
    async fn fetch<T>(
        &mut self,
        operation: &str,
        key: u8,
        decode: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Option<T> {
        let mut map = open(self.driver, self.nvs)?;
        match map.fetch_item(&mut self.buffer, &key).await {
            Ok(Some(record)) => decode(record),
            Ok(None) => None,
            Err(err) => {
                log_error(operation, &err);
                if is_foreign(&err) {
                    reclaim(&mut map).await;
                }
                None
            }
        }
    }

    /// Stores `item` under `key`. A partition that holds another layout is erased first, and the
    /// write is tried once more. Returns `false` when the write failed.
    async fn put(&mut self, operation: &str, key: u8, item: &[u8]) -> bool {
        let Some(mut map) = open(self.driver, self.nvs) else {
            return false;
        };
        let item = &item;
        let result = match map.store_item(&mut self.buffer, &key, item).await {
            Err(err) if is_foreign(&err) => {
                log_error(operation, &err);
                if !reclaim(&mut map).await {
                    return false;
                }
                map.store_item(&mut self.buffer, &key, item).await
            }
            result => result,
        };
        match result {
            Ok(()) => true,
            Err(err) => {
                log_error(operation, &err);
                false
            }
        }
    }
}

/// Saved clip and its checks, on the `storage` partition. Each method mounts the filesystem, does
/// its work and unmounts it. The methods wait for task 4 of phase 15, which calls them.
#[allow(dead_code, reason = "task 4 of phase 15 calls these methods")]
impl Store {
    /// Mounts the filesystem of the `storage` partition, formatting it when it holds none, and logs
    /// the mount time, the format and the free space. Gives `false` when the partition is missing,
    /// or when the filesystem cannot be mounted, formatted or unmounted. The storage then stays
    /// unavailable until the next boot.
    pub fn check_files(&mut self) -> bool {
        let Some(entry) = self.storage else {
            return false;
        };
        let start = Instant::now();
        let Some(fs) = mount_logged(self.driver, entry, "mount", true) else {
            self.disable_files();
            return false;
        };
        info!(
            "Store: storage mounted in {} ms",
            start.elapsed().as_millis()
        );
        match files::usage(&fs, block_count(entry)) {
            Ok((used, free)) => info!("Store: storage holds {used} KiB, {free} KiB free"),
            Err(err) => log_fs_error("usage", &err),
        }
        if unmount(fs, "unmount") {
            true
        } else {
            self.disable_files();
            false
        }
    }

    /// Marks the storage unavailable until the next boot, and logs it once.
    fn disable_files(&mut self) {
        self.storage = None;
        warn!("Store: files unavailable until reboot");
    }

    /// Saves `data` as the clip at the sample rate of the microphones. The clip is written under a
    /// temporary name, one chunk at a time, and renamed once complete, so an interrupted save keeps
    /// the previous clip. Gives `false` when the storage is unavailable or the save failed.
    pub async fn save_clip(&mut self, data: &[u8]) -> bool {
        let Some(entry) = self.storage else {
            return false;
        };
        let start = Instant::now();
        let Some(fs) = mount_logged(self.driver, entry, "clip save", false) else {
            return false;
        };
        let written = write_clip(&fs, data)
            .await
            .inspect_err(|err| log_fs_error("clip save", err))
            .is_ok();
        let unmounted = unmount(fs, "clip save");
        if written && unmounted {
            info!(
                "Store: clip of {} bytes saved in {} ms",
                data.len(),
                start.elapsed().as_millis()
            );
            true
        } else {
            false
        }
    }

    /// Reads the saved clip and checks it, as `files::load_clip` does. Gives `LoadError::Flash`
    /// when the storage is unavailable.
    pub fn load_clip(&mut self) -> Result<Vec<u8>, LoadError> {
        let start = Instant::now();
        let loaded = self.with_fs("clip read", |fs| {
            files::load_clip(fs, SAMPLE_RATE, CLIP_MAX_BYTES)
        });
        match loaded {
            Some(Ok(bytes)) => {
                info!(
                    "Store: clip of {} bytes read in {} ms",
                    bytes.len(),
                    start.elapsed().as_millis()
                );
                Ok(bytes)
            }
            Some(Err(err)) => {
                if err != LoadError::Missing {
                    error!("Store: clip unreadable: {err:?}");
                }
                Err(err)
            }
            None => Err(LoadError::Flash),
        }
    }

    /// Tells whether a saved clip exists. It does not check the clip. Gives `false` when the
    /// storage is unavailable.
    pub fn clip_present(&mut self) -> bool {
        self.with_fs("clip check", |fs| files::clip_present(fs))
            .unwrap_or(false)
    }

    /// Kibibytes in use and kibibytes free in the `storage` partition. Gives `None` when the
    /// storage is unavailable.
    pub fn usage(&mut self) -> Option<(u32, u32)> {
        let blocks = block_count(self.storage?);
        self.with_fs("usage", |fs| files::usage(fs, blocks).ok())
            .flatten()
    }

    /// Mounts the storage, runs `f` on the filesystem and unmounts it. Gives `None` when the
    /// storage is unavailable, or when the mount or the unmount fails.
    fn with_fs<T>(
        &mut self,
        operation: &str,
        f: impl FnOnce(&Filesystem<Blocks<'_>>) -> T,
    ) -> Option<T> {
        let entry = self.storage?;
        let fs = mount_logged(self.driver, entry, operation, false)?;
        let value = f(&fs);
        unmount(fs, operation).then_some(value)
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

/// Finds the `nvs` partition and, when the table lists it, the `storage` partition. A missing
/// `storage` is logged here, once, and gives `None`. Gives `None` when the table is unreadable or
/// has no `nvs` partition.
fn find_partitions(
    driver: &mut FlashStorage<'static>,
    table: &mut [u8; PARTITION_TABLE_MAX_LEN],
) -> Option<(PartitionEntry, Option<PartitionEntry>)> {
    let partitions = match read_partition_table(driver, table) {
        Ok(partitions) => partitions,
        Err(err) => {
            error!("Store: partition table unreadable: {err:?}");
            return None;
        }
    };
    let nvs = match partitions.find_partition(PartitionType::Data(DataPartitionSubType::Nvs)) {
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
    let storage =
        match partitions.find_partition(PartitionType::Data(DataPartitionSubType::LittleFs)) {
            Ok(Some(entry)) => Some(entry),
            Ok(None) => {
                warn!("Store: storage partition not found, files unavailable");
                None
            }
            Err(err) => {
                warn!("Store: storage partition unreadable: {err:?}");
                None
            }
        };
    Some((nvs, storage))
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

/// Decodes the stored Wi-Fi record. A record that does not decode is logged, and reads as absent.
fn decode_credentials(record: &[u8]) -> Option<Credentials> {
    let credentials = Credentials::decode(record);
    if credentials.is_none() {
        warn!("Store: stored Wi-Fi record is unreadable, treated as absent");
    }
    credentials
}

/// The `storage` partition as littlefs sees it: block `n` is the `BLOCK_BYTES` bytes that start at
/// `n * BLOCK_BYTES` in the partition, and the offsets of littlefs are relative to the block.
#[allow(dead_code, reason = "task 4 of phase 15 calls the storage methods")]
struct Blocks<'a> {
    region: FlashRegion<'a, 'static>,
}

impl Storage for Blocks<'_> {
    fn read(&mut self, block: u32, offset: u32, buf: &mut [u8]) -> Result<(), FsError> {
        let address = address(block, offset)?;
        self.region.read(address, buf).map_err(|_| FsError::Io)
    }

    fn write(&mut self, block: u32, offset: u32, data: &[u8]) -> Result<(), FsError> {
        let address = address(block, offset)?;
        self.region.write(address, data).map_err(|_| FsError::Io)
    }

    fn erase(&mut self, block: u32) -> Result<(), FsError> {
        let from = address(block, 0)?;
        let to = address(block, BLOCK_BYTES)?;
        self.region.erase(from, to).map_err(|_| FsError::Io)
    }
}

/// Address in the partition of `offset` bytes into `block`.
#[allow(dead_code, reason = "task 4 of phase 15 calls the storage methods")]
fn address(block: u32, offset: u32) -> Result<u32, FsError> {
    block
        .checked_mul(BLOCK_BYTES)
        .and_then(|start| start.checked_add(offset))
        .ok_or(FsError::Io)
}

/// Number of littlefs blocks in the partition `entry`.
#[allow(dead_code, reason = "task 4 of phase 15 calls the storage methods")]
fn block_count(entry: PartitionEntry) -> u32 {
    entry.len() / BLOCK_BYTES
}

/// Mounts the filesystem of the `storage` partition `entry`. With `format`, a storage that holds no
/// filesystem is formatted first; this is for the boot check only. Without it, nothing is written,
/// and a storage without a filesystem fails to mount. Errors are logged under `operation`. Gives
/// `None` when the partition cannot be used or the filesystem cannot be mounted.
#[allow(dead_code, reason = "task 4 of phase 15 calls the storage methods")]
fn mount_logged<'a>(
    driver: &'a mut FlashStorage<'static>,
    entry: PartitionEntry,
    operation: &str,
    format: bool,
) -> Option<Filesystem<Blocks<'a>>> {
    let region = match entry.as_flash_region(driver) {
        Ok(region) => region,
        Err(err) => {
            error!("Store: storage partition unusable: {err:?}");
            return None;
        }
    };
    let config = files::config(block_count(entry));
    if !format {
        return match Filesystem::mount(Blocks { region }, config) {
            Ok(fs) => Some(fs),
            Err((err, _)) => {
                log_fs_error(operation, &err);
                None
            }
        };
    }
    match files::mount_or_format(Blocks { region }, config) {
        Ok((fs, mounted)) => {
            if mounted == Mounted::Formatted {
                warn!("Store: storage held no filesystem, formatted it");
            }
            Some(fs)
        }
        Err(err) => {
            log_fs_error(operation, &err);
            None
        }
    }
}

/// Unmounts `fs`, and logs a failure under `operation`. Gives `false` when the unmount failed, so
/// that a write is not taken as stored.
#[allow(dead_code, reason = "task 4 of phase 15 calls the storage methods")]
fn unmount<S: Storage>(fs: Filesystem<S>, operation: &str) -> bool {
    match fs.unmount() {
        Ok(_) => true,
        Err(err) => {
            log_fs_error(operation, &err);
            false
        }
    }
}

/// Writes `data` as the clip. The chunks are written in turn, and the executor gets a turn between
/// two chunks, so that the other tasks keep running during a long clip.
#[allow(dead_code, reason = "task 4 of phase 15 calls the storage methods")]
async fn write_clip<S: Storage>(fs: &Filesystem<S>, data: &[u8]) -> Result<(), FsError> {
    let mut writer = ClipWriter::begin(fs, SAMPLE_RATE, data)?;
    while !writer.step(fs, data)? {
        yield_now().await;
    }
    writer.finish(fs)
}

/// Logs a littlefs error by its kind. The message names no file and holds no content.
#[allow(dead_code, reason = "task 4 of phase 15 calls the storage methods")]
fn log_fs_error(operation: &str, err: &FsError) {
    error!("Store: {operation} failed: {err}");
}
