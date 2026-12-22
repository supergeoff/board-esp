//! The firmware side of `Board`: each method calls the module that owns the state.

use board_model::{
    ble_logic::BleStatus,
    board::{Board, BootInfo, Command, ReplayNotice, StorageState, UpdateStatus},
    mic,
    net_state::Status,
    networks::{MAX_NETWORKS, Network},
    power_logic::{Battery, Blocker},
    release::Version,
    soak_logic::{Refusal, Soak},
};

use crate::{audio, ble, https_time, net, ota, persist, power, soak};

pub struct Hardware;

impl Board for Hardware {
    fn request(&self, command: Command) -> bool {
        net::request(command)
    }

    fn network_status(&self) -> Status {
        net::status()
    }

    fn take_scan(&self, out: &mut [Network; MAX_NETWORKS]) -> Option<usize> {
        net::take_scan(out)
    }

    fn available(&self) -> Option<Version> {
        net::available()
    }

    fn now_unix(&self) -> Option<u64> {
        https_time::now_unix()
    }

    fn update_status(&self) -> UpdateStatus {
        ota::status()
    }

    fn boot_info(&self) -> BootInfo {
        ota::boot_info()
    }

    fn awaiting_verdict(&self) -> bool {
        ota::awaiting_verdict()
    }

    fn play(&self, level: u8) {
        audio::request(level);
    }

    fn set_volume(&self, level: u8) {
        audio::set_volume(level);
    }

    fn mic_press(&self) -> bool {
        audio::press()
    }

    fn mic_end(&self, released: bool) {
        if released {
            audio::release();
        } else {
            audio::cancel();
        }
    }

    fn mic_state(&self) -> Option<mic::State> {
        audio::mic_state()
    }

    fn storage(&self) -> StorageState {
        persist::state()
    }

    fn take_replay_notice(&self) -> ReplayNotice {
        persist::take_notice()
    }

    fn replay_pending(&self) -> bool {
        persist::replay_pending()
    }

    fn request_replay(&self) {
        persist::request_replay();
    }

    fn take_battery_change(&self) -> Option<Battery> {
        power::take_battery_change()
    }

    fn on_battery(&self) -> bool {
        power::on_battery()
    }

    fn sleep_blocker(&self) -> Option<Blocker> {
        power::current_blocker()
    }

    fn request_sleep(&self, automatic: bool) -> Result<(), Blocker> {
        if automatic {
            power::request_automatic()
        } else {
            power::request()
        }
    }

    fn sleep_requested(&self) -> bool {
        power::requested()
    }

    fn confirm_sleep(&self) -> Option<Result<(), Blocker>> {
        power::confirm_request()
    }

    fn soak_start(&self) -> Result<(), Refusal> {
        soak::start()
    }

    fn soak_stop(&self) {
        soak::stop();
    }

    fn soak_clear(&self) {
        soak::clear();
    }

    fn soak_active(&self) -> bool {
        soak::active()
    }

    fn soak(&self) -> Option<(Soak, u64)> {
        soak::snapshot()
    }

    fn ble_status(&self) -> BleStatus {
        ble::status()
    }
}
