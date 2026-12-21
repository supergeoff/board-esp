//! Shared volume level. The button path and the BLE path both write it, and the Slint loop reads
//! the change mark to update the screen and the audio.
//!
//! This file uses `core` only, so `rustc --test` runs its tests on the Mac.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Highest volume level.
pub const MAX: u8 = 4;

/// Level at boot. It equals `tone::INITIAL`, and a later task checks that at compile time.
pub const INITIAL: u8 = 1;

static LEVEL: AtomicU8 = AtomicU8::new(INITIAL);
static CHANGED: AtomicBool = AtomicBool::new(false);

/// Current volume level.
pub fn get() -> u8 {
    LEVEL.load(Ordering::Relaxed)
}

/// Stores `level` and marks a change, even when the level is the same as before. Gives `false`
/// and changes nothing when `level` is above `MAX`.
pub fn set(level: u8) -> bool {
    if level > MAX {
        return false;
    }
    LEVEL.store(level, Ordering::Relaxed);
    CHANGED.store(true, Ordering::Relaxed);
    true
}

/// Clears the change mark and gives the current level. Gives `None` when no change was marked
/// since the last call.
pub fn take_change() -> Option<u8> {
    if CHANGED.swap(false, Ordering::Relaxed) {
        Some(get())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // One test, because the state is global: the steps below depend on the order in which they run.
    #[test]
    fn shared_volume_sequence() {
        assert_eq!(get(), 1);
        assert_eq!(take_change(), None);
        assert!(set(3));
        assert_eq!(get(), 3);
        assert_eq!(take_change(), Some(3));
        assert_eq!(take_change(), None);

        // A rejected write keeps the level and marks no change.
        assert!(!set(5));
        assert_eq!(get(), 3);
        assert_eq!(take_change(), None);

        // A write of the same value still marks a change.
        assert!(set(0));
        assert_eq!(take_change(), Some(0));
        assert!(set(4));
        assert_eq!(get(), 4);
    }
}
