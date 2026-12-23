//! The screens of the board: one `App` per Slint scene, driven by `step` once per loop turn. It
//! reaches the hardware only through `Board`.

use alloc::rc::Rc;
use core::cell::RefCell;

use log::error;

use slint::{
    ComponentHandle, LogicalPosition, PlatformError, Window,
    platform::{PointerEventButton, WindowEvent},
};

use crate::{
    Phase3,
    board::{Board, Key, TiltSample},
    power_logic::IdleTimer,
    status_views::{Shown, show_battery},
    tilt, tone, touch, volume,
    wifi_screen::{Screen, WifiScreen},
};

/// Events that `step` reads from each queue in one call.
const QUEUE_DEPTH: usize = 8;

/// What the target gives to one turn of the loop.
pub struct Inputs<'a> {
    pub touch: &'a mut dyn FnMut() -> Option<touch::Event>,
    pub key: &'a mut dyn FnMut() -> Option<Key>,
    pub tilt: Option<TiltSample>,
}

/// What the loop does after a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Continue,
    Sleep,
}

/// State that only `step` reads and writes.
struct Loop {
    idle: IdleTimer,
    shown: Shown,
    disk: [f32; 2],
}

pub struct App<B: Board + 'static> {
    ui: Phase3,
    board: Rc<B>,
    wifi: Rc<RefCell<WifiScreen<B>>>,
    state: RefCell<Loop>,
    nlms: bool,
}

impl<B: Board + 'static> App<B> {
    /// Builds the scene and connects its callbacks. The caller installs the Slint platform first,
    /// then gives the window its size and shows the scene.
    // Called once at start-up. The firmware calls it from a function of its own, which keeps the
    // large frame out of its async loop.
    #[allow(clippy::large_stack_frames)]
    pub fn new(board: B, nlms: bool) -> Result<App<B>, PlatformError> {
        let board = Rc::new(board);
        let ui = Phase3::new()?;
        ui.set_volume(i32::from(volume::get()));
        ui.set_nlms_mode(nlms);
        wire_board(&ui, &board);
        let wifi = Rc::new(RefCell::new(WifiScreen::new(board.clone())));
        wire_wifi(&ui, &wifi);
        Ok(App {
            ui,
            board,
            wifi,
            state: RefCell::new(Loop {
                idle: IdleTimer::new(),
                shown: Shown::new(),
                disk: [0.0; 2],
            }),
            nlms,
        })
    }

    pub fn ui(&self) -> &Phase3 {
        &self.ui
    }

    /// One turn of the loop. `now_ms` is the time since the boot.
    pub fn step(&self, now_ms: u64, inputs: Inputs<'_>) -> Step {
        match self.board.confirm_sleep() {
            Some(Ok(())) => return Step::Sleep,
            Some(Err(blocker)) => self.wifi.borrow_mut().show_notice(blocker.text()),
            None => {}
        }
        self.wifi.borrow_mut().now_ms = now_ms;
        slint::platform::update_timers_and_animations();
        let Inputs { touch, key, tilt } = inputs;
        let active = self.drain_inputs(touch, key);
        self.auto_sleep(now_ms, active);
        show_battery(&self.ui, &*self.board);
        self.state
            .borrow_mut()
            .shown
            .show_ble(&self.ui, &*self.board);
        self.wifi.borrow_mut().update(&self.ui);
        self.show_status();
        self.drain_tilt(tilt);
        Step::Continue
    }

    /// The soak screen, the microphone state and the storage, after the Wi-Fi menu.
    fn show_status(&self) {
        let mut state = self.state.borrow_mut();
        if self.ui.get_screen() == Screen::Soak as i32 {
            state.shown.show_soak(&self.ui, &*self.board);
        }
        let mic_state = self.board.mic_state().map_or(0, |state| state as i32 + 1);
        if self.ui.get_mic_state() != mic_state {
            self.ui.set_mic_state(mic_state);
        }
        state.shown.show_storage(&self.ui, &*self.board, self.nlms);
    }

    /// Handles the button and touch events and the volume, and tells whether the user did
    /// something. A finger held on the screen counts, even without new events.
    fn drain_inputs(
        &self,
        touch: &mut dyn FnMut() -> Option<touch::Event>,
        key: &mut dyn FnMut() -> Option<Key>,
    ) -> bool {
        let mut active = self.drain_keys(key);
        self.apply_volume();
        active |= self.drain_touch(touch);
        active | self.ui.get_touch_active()
    }

    fn drain_keys(&self, next: &mut dyn FnMut() -> Option<Key>) -> bool {
        let mut seen = false;
        for _ in 0..QUEUE_DEPTH {
            let Some(key) = next() else {
                break;
            };
            seen = true;
            match key {
                Key::Boot => self
                    .ui
                    .set_boot_count(self.ui.get_boot_count().saturating_add(1)),
                Key::Pwr => self
                    .ui
                    .set_pwr_count(self.ui.get_pwr_count().saturating_add(1)),
            }
            volume::set(tone::adjust(volume::get(), matches!(key, Key::Pwr)));
        }
        seen
    }

    /// Applies the last volume change, whether a button or the BLE link made it, to the audio and
    /// to the screen.
    fn apply_volume(&self) {
        if let Some(level) = volume::take_change() {
            self.board.set_volume(level);
            self.ui.set_volume(i32::from(level));
        }
    }

    /// Dispatches the queued touch events. No borrow of the application state is held here,
    /// because a dispatched event can run a callback that borrows it.
    fn drain_touch(&self, next: &mut dyn FnMut() -> Option<touch::Event>) -> bool {
        let mut seen = false;
        for _ in 0..QUEUE_DEPTH {
            let Some(event) = next() else {
                break;
            };
            seen = true;
            match event {
                touch::Event::Press(x, y) | touch::Event::Move(x, y) => {
                    self.ui.set_touch_x(f32::from(x));
                    self.ui.set_touch_y(f32::from(y));
                    self.ui.set_touch_active(true);
                }
                touch::Event::Release(..) | touch::Event::Cancel => {
                    self.ui.set_touch_active(false);
                }
            }
            if let Err(err) = dispatch_touch(self.ui.window(), event) {
                error!("Slint: pointer dispatch failed: {err}");
            }
        }
        seen
    }

    /// Counts the idle time and asks for a sleep when it ends.
    fn auto_sleep(&self, now_ms: u64, active: bool) {
        let blocked = self.board.sleep_blocker().is_some();
        let on_battery = self.board.on_battery();
        let expired = self
            .state
            .borrow_mut()
            .idle
            .step(now_ms, active, blocked, on_battery);
        if expired && !self.board.sleep_requested() {
            // A refusal is silent: the blocker was checked just above.
            let _ = self.board.request_sleep(true);
        }
    }

    fn drain_tilt(&self, sample: Option<TiltSample>) {
        if let Some(sample) = sample {
            let mut state = self.state.borrow_mut();
            state.disk = tilt::disk_step(state.disk, sample.accel_g, sample.bias_g);
            self.ui.set_disk_x(state.disk[0]);
            self.ui.set_disk_y(state.disk[1]);
        }
    }
}

pub(crate) fn dispatch_touch(window: &Window, event: touch::Event) -> Result<(), PlatformError> {
    let position = |x, y| LogicalPosition::new(f32::from(x), f32::from(y));
    let button = PointerEventButton::Left;
    let pointer_event = match event {
        touch::Event::Press(x, y) => WindowEvent::PointerPressed {
            position: position(x, y),
            button,
        },
        touch::Event::Move(x, y) => WindowEvent::PointerMoved {
            position: position(x, y),
        },
        touch::Event::Release(x, y) => WindowEvent::PointerReleased {
            position: position(x, y),
            button,
        },
        touch::Event::Cancel => WindowEvent::PointerExited,
    };
    window.dispatch_event_with_result(pointer_event)?;
    if matches!(event, touch::Event::Release(..)) {
        window.dispatch_event_with_result(WindowEvent::PointerExited)?;
    }
    Ok(())
}

/// Connects the callbacks that go straight to the board: the tone, the microphone and the replay.
fn wire_board<B: Board + 'static>(ui: &Phase3, board: &Rc<B>) {
    let b = board.clone();
    ui.on_play(move |level| b.play(level as u8));
    let b = board.clone();
    ui.on_mic_press(move || b.mic_press());
    let b = board.clone();
    ui.on_mic_end(move |released| b.mic_end(released));
    let b = board.clone();
    ui.on_replay(move || b.request_replay());
}

/// Connects the callbacks of the Wi-Fi menu.
fn wire_wifi<B: Board + 'static>(ui: &Phase3, wifi: &Rc<RefCell<WifiScreen<B>>>) {
    let state = wifi.clone();
    ui.on_open_wifi(move || state.borrow_mut().open_list());
    let state = wifi.clone();
    ui.on_rescan(move || state.borrow_mut().rescan());
    let state = wifi.clone();
    ui.on_pick(move |index| state.borrow_mut().pick(index as usize));
    let state = wifi.clone();
    ui.on_key(move |text| state.borrow_mut().key(&text));
    let state = wifi.clone();
    ui.on_erase(move || state.borrow_mut().erase());
    let state = wifi.clone();
    ui.on_toggle_shown(move || state.borrow_mut().toggle_shown());
    let state = wifi.clone();
    ui.on_connect(move || state.borrow_mut().connect());
    let state = wifi.clone();
    ui.on_cancel(move || state.borrow_mut().cancel());
    let state = wifi.clone();
    ui.on_forget(move || state.borrow_mut().forget());
    let state = wifi.clone();
    ui.on_open_update(move || state.borrow_mut().open_update());
    let state = wifi.clone();
    ui.on_check_update(move || state.borrow_mut().check_update());
    let state = wifi.clone();
    ui.on_install(move || state.borrow_mut().install());
    let state = wifi.clone();
    ui.on_close_update(move || state.borrow_mut().close_update());
    let state = wifi.clone();
    ui.on_soak_start(move || state.borrow_mut().soak_start());
    let state = wifi.clone();
    ui.on_soak_stop(move || state.borrow_mut().soak_stop());
    let state = wifi.clone();
    ui.on_soak_close(move || state.borrow_mut().soak_close());
    let state = wifi.clone();
    ui.on_sleep(move || state.borrow_mut().sleep());
}
