//! Types that the screens and the hardware layers exchange.

use crate::{credentials::Credentials, networks::Auth, ota_logic::UpdateFailure, release::Version};

/// Request from the screen. A `Connect` carries the typed credentials, which reach the flash
/// only after the link has an address. `CheckUpdate` and `Install` need the network time.
pub enum Command {
    Scan,
    Connect(Credentials, Auth),
    Forget,
    CheckUpdate,
    Install,
    SoakTime,
}

/// Network work that keeps the board awake: joining a network, or reading or installing an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Join,
    Update,
}

/// State of the update, as the screen shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    /// Nothing has been asked since the boot.
    Idle,
    /// The latest release is being read.
    Checking,
    /// The running firmware is the latest release, or a newer one.
    UpToDate,
    /// A release newer than the running firmware exists.
    Available(Version),
    /// The firmware is downloading. The value is the share received, in percent.
    Downloading(u8),
    /// The download is complete, and the SHA-256 of the received bytes is compared with the
    /// release digest. The flash is not read back; the bootloader checks the image's own hash.
    Verifying,
    /// The new image is selected, and the device restarts.
    Restarting,
    /// The update stopped. The running firmware and the flash map are unchanged.
    Failed(UpdateFailure),
    /// The release of this version was rolled back, so it is not offered. The bootloader keeps
    /// the rolled-back slot selected in `otadata` until the next update, so this holds at every
    /// boot until a newer release is installed or the board is flashed by cable.
    Rejected(Version),
}

/// What the bootloader started, as `read_boot` found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootInfo {
    /// Version of the running firmware.
    pub version: Version,
    /// Number of the running OTA slot: 0 for `ota_0`, 1 for `ota_1`.
    pub slot: u8,
    /// True when the bootloader rolled back a failed update.
    pub rolled_back: bool,
    /// Version of the release that the bootloader rolled back, when it could be read.
    pub rejected: Option<Version>,
}

/// What the storage looks like to the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageState {
    /// The control task has not checked the storage yet.
    Pending,
    /// The storage is missing, or its filesystem could not be used. It stays so until the next boot.
    Unavailable,
    /// The filesystem is mounted. `used_kib` and `free_kib` describe the partition, and `clip` tells
    /// whether a clip is saved and can be replayed.
    Ready {
        used_kib: u32,
        free_kib: u32,
        clip: bool,
    },
}

/// Why a "Relire" did not play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayNotice {
    None,
    /// The saved clip is missing, or fails a check.
    Unreadable,
    /// The filesystem could not be read.
    Unavailable,
}

/// A button of the board.
#[derive(Clone, Copy, Debug)]
pub enum Key {
    Boot,
    Pwr,
}

/// One reading of the tilt sensor.
pub struct TiltSample {
    pub accel_g: [f32; 2],
    pub bias_g: [f32; 2],
}
