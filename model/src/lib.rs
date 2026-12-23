//! Logic of the board that needs no hardware. The firmware and the web simulator share it.

#![no_std]
#![deny(clippy::mem_forget, clippy::large_stack_frames)]

extern crate alloc;

#[cfg(any(test, feature = "std"))]
#[macro_use]
extern crate std;

pub mod app;
#[cfg(feature = "badge")]
pub mod badge;
pub mod ble_logic;
pub mod board;
pub mod button;
pub mod clock;
pub mod credentials;
pub mod digits;
pub mod mic;
pub mod net_state;
pub mod networks;
pub mod ota_logic;
pub mod persist_logic;
pub mod power_logic;
pub mod release;
pub mod rules;
pub mod soak_logic;
pub mod status_views;
pub mod tilt;
pub mod tone;
pub mod touch;
pub mod volume;
mod wifi_screen;

mod ui {
    slint::include_modules!();
}
pub use ui::{Phase3, WifiRow};

// The volume at boot is the one the button path starts from. Both constants stay equal, and a
// change to either one fails the build here.
const _: () = assert!(volume::INITIAL == tone::INITIAL);
