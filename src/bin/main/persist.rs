//! Hand-off of the persistence between the tasks. The volume task decides when a changed volume is
//! saved. The control task of the network owns `Store`, so it runs every flash job: a volume to
//! save, a clip to save, and a clip to load for "Relire". The audio task keeps its own microphone
//! buffer, so it hands a copy of a fresh take over here, and receives a loaded clip back.
//!
//! The audio task runs on its own executor, so every static uses `CriticalSectionRawMutex`. A lock
//! holds only a swap of an `Option<Vec<u8>>` or a copy of a small value, never a copy of a clip.

use alloc::vec::Vec;
use core::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicBool, Ordering},
};

use embassy_futures::select::{Either3, select3};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    signal::Signal,
};
use embassy_time::{Instant, Timer};

use crate::{audio, files::LoadError, mic::State, persist_logic::VolumeSaver, soak, volume};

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

/// Flash work of the control task.
pub enum Job {
    /// Saves the volume level.
    SaveVolume(u8),
    /// Saves a clip. The control task drops it once it is written.
    SaveClip(Vec<u8>),
    /// Loads the saved clip, for a replay.
    LoadClip,
}

static STORAGE: Mutex<CriticalSectionRawMutex, Cell<StorageState>> =
    Mutex::new(Cell::new(StorageState::Pending));
static NOTICE: Mutex<CriticalSectionRawMutex, Cell<ReplayNotice>> =
    Mutex::new(Cell::new(ReplayNotice::None));
/// Decides which volume levels are saved. It starts once the boot restore has run, so a level that
/// is not restored yet is never saved.
static SAVER: Mutex<CriticalSectionRawMutex, RefCell<VolumeSaver>> =
    Mutex::new(RefCell::new(VolumeSaver::new()));
static RESTORED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// True while the control task runs a flash job.
static JOB_RUNNING: AtomicBool = AtomicBool::new(false);
static JOB_ENDED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static VOLUME_JOB: Signal<CriticalSectionRawMutex, u8> = Signal::new();
/// Copy of a fresh take, waiting for the control task. A newer take replaces it.
static CLIP_SLOT: Mutex<CriticalSectionRawMutex, Cell<Option<Vec<u8>>>> =
    Mutex::new(Cell::new(None));
static CLIP_JOB: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static LOAD_JOB: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// True from a "Relire" request until its load has finished.
static REPLAY_WANTED: AtomicBool = AtomicBool::new(false);
/// Clip loaded for a replay, waiting for the audio task.
static REPLAY_SLOT: Mutex<CriticalSectionRawMutex, Cell<Option<Vec<u8>>>> =
    Mutex::new(Cell::new(None));
static REPLAY_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Marks the start or the end of a flash job. The control task calls it around every job.
pub fn set_job_running(running: bool) {
    JOB_RUNNING.store(running, Ordering::Relaxed);
    if !running {
        JOB_ENDED.signal(());
    }
}

/// Waits until the flash job in progress has ended, and returns at once when none runs.
pub async fn job_done() {
    while JOB_RUNNING.load(Ordering::Relaxed) {
        JOB_ENDED.reset();
        if JOB_RUNNING.load(Ordering::Relaxed) {
            JOB_ENDED.wait().await;
        }
    }
}

/// Records the storage state that the screen reads.
pub fn set_storage(state: StorageState) {
    STORAGE.lock(|cell| cell.set(state));
}

/// Storage state for the screen, read without waiting.
pub fn state() -> StorageState {
    STORAGE.lock(|cell| cell.get())
}

/// Returns the reason of the last "Relire" that did not play, and clears it.
pub fn take_notice() -> ReplayNotice {
    NOTICE.lock(|cell| cell.replace(ReplayNotice::None))
}

fn set_notice(notice: ReplayNotice) {
    NOTICE.lock(|cell| cell.set(notice));
}

/// Applies the volume read at boot, or keeps the initial one when nothing is saved, and starts the
/// volume saver. The stored level counts as saved, so restoring it writes nothing.
pub fn restore_volume(stored: Option<u8>) {
    let level = match stored {
        Some(level) => {
            volume::set(level);
            level
        }
        None => volume::INITIAL,
    };
    SAVER.lock(|saver| saver.borrow_mut().restored(level));
    RESTORED.signal(());
}

/// Saves a changed volume once it has stayed unchanged for a while. It waits for the restore first.
#[embassy_executor::task]
pub async fn volume_task() {
    RESTORED.wait().await;
    loop {
        Timer::after_millis(250).await;
        // The temporary volume of a soak test is not the user's, so the saver waits for the test.
        if soak::active() {
            continue;
        }
        let now_ms = Instant::now().as_millis();
        let due = SAVER.lock(|saver| saver.borrow_mut().step(volume::get(), now_ms));
        if let Some(level) = due {
            VOLUME_JOB.signal(level);
        }
    }
}

/// Takes a save that is queued, a volume or a clip, without waiting. The control task runs it
/// before a reset.
pub fn queued_job() -> Option<Job> {
    if let Some(level) = VOLUME_JOB.try_take() {
        return Some(Job::SaveVolume(level));
    }
    if CLIP_JOB.try_take().is_some() {
        return CLIP_SLOT.lock(|slot| slot.take()).map(Job::SaveClip);
    }
    None
}

/// Gives the volume level to save now, when it differs from the saved one, even inside its delay.
/// Nothing is given during a soak test, whose temporary volume is not the user's.
pub fn flush_volume() -> Option<u8> {
    if soak::active() {
        return None;
    }
    SAVER.lock(|saver| saver.borrow_mut().flush(volume::get()))
}

/// Waits for the next flash job of the control task.
pub async fn next_job() -> Job {
    loop {
        match select3(VOLUME_JOB.wait(), CLIP_JOB.wait(), LOAD_JOB.wait()).await {
            Either3::First(level) => return Job::SaveVolume(level),
            Either3::Second(()) => {
                if let Some(clip) = CLIP_SLOT.lock(|slot| slot.take()) {
                    return Job::SaveClip(clip);
                }
            }
            Either3::Third(()) => return Job::LoadClip,
        }
    }
}

/// Hands a copy of a fresh take to the control task, which saves it. A take that is still waiting
/// is replaced, so only the last take is saved.
#[cfg(not(feature = "nlms"))]
pub fn offer_clip(clip: Vec<u8>) {
    let replaced = CLIP_SLOT.lock(|slot| slot.replace(Some(clip)));
    drop(replaced);
    CLIP_JOB.signal(());
}

/// Gives the clip that the control task loaded for a replay, once.
#[cfg(not(feature = "nlms"))]
pub fn take_replay_clip() -> Option<Vec<u8>> {
    REPLAY_SLOT.lock(|slot| slot.take())
}

/// Waits until a clip is loaded for a replay. The `nlms` build loads no clip, so this never
/// completes there.
pub async fn replay_ready() {
    if cfg!(feature = "nlms") {
        core::future::pending::<()>().await;
    } else {
        REPLAY_READY.wait().await;
    }
}

/// True from an accepted "Relire" until its clip is loaded, or cancelled by a take. The screen
/// disables the button meanwhile, and read without waiting.
pub fn replay_pending() -> bool {
    REPLAY_WANTED.load(Ordering::Relaxed)
}

/// Drops a pending "Relire" and the clip loaded for it, since a take has started. A load still
/// running sees the request gone and drops its clip too.
pub fn cancel_replay() {
    REPLAY_WANTED.store(false, Ordering::Relaxed);
    let dropped = REPLAY_SLOT.lock(|slot| slot.take());
    drop(dropped);
    REPLAY_READY.reset();
}

/// Asks for the saved clip to be loaded for a replay. Gives `false` and changes nothing when no clip
/// is saved, when the storage is unavailable, when a replay is already requested, when the
/// microphone is not idle, or while a soak test runs.
pub fn request_replay() -> bool {
    let has_clip = matches!(state(), StorageState::Ready { clip: true, .. });
    if !has_clip || soak::active() || audio::mic_state() != Some(State::Idle) {
        return false;
    }
    if REPLAY_WANTED.swap(true, Ordering::Relaxed) {
        return false;
    }
    LOAD_JOB.signal(());
    true
}

/// Stores the outcome of a load for a replay: the clip for the audio task, or the notice for the
/// screen. A request that a take cancelled meanwhile gives nothing, and its clip is dropped.
pub fn load_finished(loaded: Result<Vec<u8>, LoadError>) {
    if !REPLAY_WANTED.swap(false, Ordering::Relaxed) {
        return;
    }
    match loaded {
        Ok(clip) => {
            let replaced = REPLAY_SLOT.lock(|slot| slot.replace(Some(clip)));
            drop(replaced);
            REPLAY_READY.signal(());
        }
        Err(LoadError::Missing | LoadError::Unreadable) => set_notice(ReplayNotice::Unreadable),
        Err(LoadError::Flash) => set_notice(ReplayNotice::Unavailable),
    }
}
