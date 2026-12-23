//! The screens on a canvas. The page uses the board's own renderer, Slint's software renderer in
//! RGB565 with the embedded fonts, so that the pixels match the firmware's. This file holds the
//! platform, the window, the queues of events and the loop that drives `App`.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

use board_model::{
    app::{App, Inputs, Step},
    board::{Key, TiltSample},
    touch, volume,
};
use slint::{
    ComponentHandle, PhysicalSize, PlatformError,
    platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel},
    },
};

use crate::{
    recorder::Sound,
    sim::{Saved, Scenario, SimBoard},
    store,
};

/// Side of the round screen, in pixels.
pub const SIZE: usize = 466;
/// The board samples the tilt every 33 ms at most, whatever the display rate.
const TILT_PERIOD_MS: u64 = 33;
/// Events that the page keeps between two frames.
const QUEUE_LIMIT: usize = 16;

thread_local! {
    /// Time of the page, for Slint's animations.
    pub(crate) static CLOCK_MS: Cell<u64> = const { Cell::new(0) };
    /// The window that the next scene takes.
    static NEXT_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}

struct Page;

impl Platform for Page {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = NEXT_WINDOW
            .with(|next| next.borrow_mut().take())
            .unwrap_or_else(|| MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer));
        Ok(window)
    }

    fn duration_since_start(&self) -> Duration {
        Duration::from_millis(CLOCK_MS.get())
    }
}

/// Installs the platform once, and prepares a fresh window for the next scene.
pub(crate) fn new_window() -> Rc<MinimalSoftwareWindow> {
    if !INSTALLED.replace(true) {
        // Fails only when a platform exists already, which the flag above rules out.
        let _ = slint::platform::set_platform(Box::new(Page));
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    NEXT_WINDOW.with(|next| *next.borrow_mut() = Some(window.clone()));
    window
}

/// What the page controls set on the simulated board, kept to set it again after a restart.
struct Settings {
    battery: (bool, u8, bool),
    ble: bool,
    scenario: Scenario,
    /// The page has a microphone.
    mic: bool,
}

pub struct Runtime {
    board: SimBoard,
    app: Option<App<SimBoard>>,
    window: Rc<MinimalSoftwareWindow>,
    pixels: Vec<Rgb565Pixel>,
    rgba: Vec<u8>,
    touches: VecDeque<touch::Event>,
    keys: VecDeque<Key>,
    accel_g: [f32; 2],
    last_tilt_ms: u64,
    now_ms: u64,
    boot_ms: u64,
    sleeping: bool,
    black_pending: bool,
    /// The touch that woke the board is not counted, and neither is its end.
    swallow_touch: bool,
    settings: Settings,
    /// The clip that the board keeps, kept across restarts.
    clip: Option<Vec<u8>>,
    /// A clip that the page has not saved yet.
    clip_pending: Option<Vec<u8>>,
    /// The saved values as the page last stored them.
    written: String,
    /// The speaker must be cut before the next sound, since the board was replaced.
    cut_sound: bool,
}

impl Runtime {
    /// `saved` and `clip` are what the page kept: the values of the board, and the file of the
    /// last take.
    pub fn new(now_ms: u64, saved: Saved, clip: Option<Vec<u8>>) -> Result<Runtime, PlatformError> {
        let window = new_window();
        let board = SimBoard::new(Saved::default(), 0);
        let mut runtime = Runtime {
            board,
            app: None,
            window,
            pixels: vec![Rgb565Pixel(0); SIZE * SIZE],
            rgba: vec![255; SIZE * SIZE * 4],
            touches: VecDeque::new(),
            keys: VecDeque::new(),
            accel_g: [0.0; 2],
            last_tilt_ms: 0,
            now_ms,
            boot_ms: now_ms,
            sleeping: false,
            black_pending: false,
            swallow_touch: false,
            settings: Settings {
                battery: (true, 80, true),
                ble: false,
                scenario: Scenario::UpToDate,
                mic: false,
            },
            clip,
            clip_pending: None,
            written: store::encode(&saved),
            cut_sound: false,
        };
        CLOCK_MS.set(now_ms);
        runtime.boot(saved)?;
        Ok(runtime)
    }

    /// Starts the board again from what it kept. The old scene is destroyed before the new one
    /// exists, so a single scene answers.
    fn boot(&mut self, saved: Saved) -> Result<(), PlatformError> {
        self.app = None;
        self.window = new_window();
        volume::set(saved.volume);
        let _ = volume::take_change();
        self.board = SimBoard::with_clip(saved, self.clip.clone(), 0);
        self.board.set_mic(self.settings.mic);
        self.cut_sound = true;
        let (present, percent, usb) = self.settings.battery;
        self.board.set_battery(present, percent, usb);
        self.board.set_ble(self.settings.ble);
        self.board.set_scenario(self.settings.scenario);
        let app = App::new(self.board.clone(), false)?;
        self.window
            .set_size(PhysicalSize::new(SIZE as u32, SIZE as u32));
        app.ui().show()?;
        self.app = Some(app);
        self.touches.clear();
        self.keys.clear();
        self.boot_ms = self.now_ms;
        self.sleeping = false;
        Ok(())
    }

    /// One turn of the loop. Gives the RGBA image when the screen changed.
    pub fn frame(&mut self, now_ms: u64, unix: u64) -> Option<&[u8]> {
        self.now_ms = now_ms.max(self.now_ms);
        CLOCK_MS.set(self.now_ms);
        if self.sleeping {
            return self.black_frame();
        }
        self.board.advance(self.now_ms - self.boot_ms, unix);
        self.keep_new_clip();
        if self.board.restart_due() && self.boot(self.board.saved()).is_err() {
            return None;
        }
        if self.step() == Some(Step::Sleep) {
            self.sleeping = true;
            self.cut_sound = true;
            self.black_pending = true;
            return self.black_frame();
        }
        self.draw()
    }

    fn step(&mut self) -> Option<Step> {
        let app = self.app.as_ref()?;
        let tilt = (self.now_ms >= self.last_tilt_ms + TILT_PERIOD_MS).then(|| {
            self.last_tilt_ms = self.now_ms;
            TiltSample {
                accel_g: self.accel_g,
                bias_g: [0.0; 2],
            }
        });
        let touches = &mut self.touches;
        let keys = &mut self.keys;
        Some(app.step(
            self.now_ms - self.boot_ms,
            Inputs {
                touch: &mut || touches.pop_front(),
                key: &mut || keys.pop_front(),
                tilt,
            },
        ))
    }

    fn draw(&mut self) -> Option<&[u8]> {
        render(&self.window, &mut self.pixels, &mut self.rgba).then_some(&self.rgba[..])
    }

    /// The sleeping screen, sent once.
    fn black_frame(&mut self) -> Option<&[u8]> {
        if !std::mem::take(&mut self.black_pending) {
            return None;
        }
        for out in self.rgba.chunks_exact_mut(4) {
            out.copy_from_slice(&[0, 0, 0, 255]);
        }
        Some(&self.rgba)
    }

    /// A mouse or finger event: 0 down, 1 move, 2 up, 3 cancel. Touching the sleeping screen
    /// wakes the board.
    pub fn pointer(&mut self, kind: u8, x: f32, y: f32) {
        if self.sleeping {
            if kind == 0 {
                self.wake();
                self.swallow_touch = true;
            }
            return;
        }
        if self.swallow_touch {
            self.swallow_touch = kind < 2;
            return;
        }
        let at = |v: f32| v.clamp(0.0, (SIZE - 1) as f32) as u16;
        let event = match kind {
            0 => touch::Event::Press(at(x), at(y)),
            1 => touch::Event::Move(at(x), at(y)),
            2 => touch::Event::Release(at(x), at(y)),
            _ => touch::Event::Cancel,
        };
        self.queue_touch(event);
    }

    /// Keeps the last position of a drag instead of every intermediate one.
    fn queue_touch(&mut self, event: touch::Event) {
        let drag = matches!(event, touch::Event::Move(..));
        if drag && matches!(self.touches.back(), Some(touch::Event::Move(..))) {
            self.touches.pop_back();
        }
        if self.touches.len() < QUEUE_LIMIT || !drag {
            self.touches.push_back(event);
        }
    }

    /// A button press. On the sleeping board it wakes without being counted.
    pub fn press(&mut self, boot: bool) {
        if self.sleeping {
            self.wake();
        } else if self.keys.len() < QUEUE_LIMIT {
            self.keys.push_back(if boot { Key::Boot } else { Key::Pwr });
        }
    }

    fn wake(&mut self) {
        let _ = self.boot(self.board.saved());
    }

    /// Forgets everything the board kept, the clip and the microphone included, and starts it
    /// again. The page erases its own storage.
    pub fn reset(&mut self) {
        self.clip = None;
        self.clip_pending = None;
        self.settings.mic = false;
        self.written = store::encode(&Saved::default());
        let _ = self.boot(Saved::default());
    }

    fn keep_new_clip(&mut self) {
        if let Some(file) = self.board.take_clip_change() {
            self.clip = Some(file.clone());
            self.clip_pending = Some(file);
        }
    }

    /// The saved values as text, when they changed since the page last took them.
    pub fn take_saved(&mut self) -> Option<String> {
        let text = store::encode(&self.board.saved());
        (text != self.written).then(|| {
            self.written.clone_from(&text);
            text
        })
    }

    /// A new clip as base64, once.
    pub fn take_clip(&mut self) -> Option<String> {
        self.clip_pending
            .take()
            .map(|file| store::encode_clip(&file))
    }

    /// The next thing to do with the speaker.
    pub fn next_sound(&mut self) -> Option<Sound> {
        if std::mem::take(&mut self.cut_sound) {
            return Some(Sound::Stop);
        }
        self.board.take_sound()
    }

    /// The page has a microphone, or lost it.
    pub fn set_mic(&mut self, available: bool) {
        self.settings.mic = available;
        self.board.set_mic(available);
    }

    /// A take is recording, so the page may send the capture.
    pub fn capturing(&self) -> bool {
        self.board.capturing()
    }

    /// A block of the capture, mono, at `rate` Hz.
    pub fn capture(&mut self, block: &[f32], rate: u32) {
        self.board.push_capture(block, rate);
    }

    pub fn asleep(&self) -> bool {
        self.sleeping
    }

    /// Acceleration in g: `x_g` moves the disk left or right, `y_g` up or down.
    pub fn tilt(&mut self, x_g: f32, y_g: f32) {
        self.accel_g = [y_g, x_g];
    }

    pub fn set_battery(&mut self, present: bool, percent: u8, usb: bool) {
        self.settings.battery = (present, percent, usb);
        self.board.set_battery(present, percent, usb);
    }

    pub fn set_ble(&mut self, connected: bool) {
        self.settings.ble = connected;
        self.board.set_ble(connected);
    }

    pub fn set_scenario(&mut self, scenario: Scenario) {
        self.settings.scenario = scenario;
        self.board.set_scenario(scenario);
    }
}

/// Draws the scene into `rgba` when it changed, and tells whether it did.
pub(crate) fn render(
    window: &MinimalSoftwareWindow,
    pixels: &mut [Rgb565Pixel],
    rgba: &mut [u8],
) -> bool {
    let drawn = window.draw_if_needed(|renderer| {
        renderer.render(pixels, SIZE);
    });
    if drawn {
        for (out, pixel) in rgba.chunks_exact_mut(4).zip(pixels.iter()) {
            out.copy_from_slice(&expand(pixel.0));
        }
    }
    drawn
}

/// RGB565 to RGBA, each component widened by repeating its high bits.
fn expand(pixel: u16) -> [u8; 4] {
    let (r, g, b) = (
        (pixel >> 11) as u8,
        ((pixel >> 5) & 63) as u8,
        (pixel & 31) as u8,
    );
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2, 255]
}

#[cfg(test)]
mod tests {
    use board_model::board::Board;

    use super::*;

    #[test]
    fn expansion_reaches_both_ends() {
        assert_eq!(expand(0), [0, 0, 0, 255]);
        assert_eq!(expand(0xFFFF), [255, 255, 255, 255]);
    }

    #[test]
    fn first_frame_is_drawn_and_the_next_is_not() {
        let mut runtime = Runtime::new(0, Saved::default(), None).unwrap();
        let first = runtime.frame(0, 0).map(<[u8]>::len);
        assert_eq!(first, Some(SIZE * SIZE * 4));
        assert!(runtime.frame(10, 0).is_none());
    }

    #[test]
    fn waking_swallows_the_touch_and_its_release() {
        let mut runtime = Runtime::new(0, Saved::default(), None).unwrap();
        runtime.frame(0, 0);
        runtime.board.request_sleep(false).unwrap();
        assert!(runtime.frame(100, 0).is_some());
        assert!(runtime.asleep());
        assert!(runtime.frame(200, 0).is_none());
        runtime.pointer(0, 233.0, 233.0);
        assert!(!runtime.asleep());
        runtime.pointer(1, 240.0, 233.0);
        runtime.pointer(2, 240.0, 233.0);
        assert!(runtime.touches.is_empty());
        runtime.pointer(0, 233.0, 233.0);
        assert_eq!(runtime.touches.len(), 1);
    }

    #[test]
    fn a_button_wakes_without_counting() {
        let mut runtime = Runtime::new(0, Saved::default(), None).unwrap();
        runtime.frame(0, 0);
        runtime.board.request_sleep(false).unwrap();
        runtime.frame(100, 0);
        runtime.press(true);
        assert!(!runtime.asleep());
        assert!(runtime.keys.is_empty());
    }

    #[test]
    fn saved_values_are_written_only_on_change() {
        let mut runtime = Runtime::new(0, Saved::default(), None).unwrap();
        runtime.frame(0, 0);
        assert_eq!(runtime.take_saved(), None);
        runtime.board.set_volume(3);
        assert!(runtime.take_saved().unwrap().contains("volume=3"));
        assert_eq!(runtime.take_saved(), None);
    }

    #[test]
    fn the_board_starts_from_what_the_page_kept() {
        let saved = Saved {
            volume: 4,
            ..Saved::default()
        };
        let mut runtime = Runtime::new(0, saved.clone(), None).unwrap();
        runtime.frame(0, 0);
        assert_eq!(runtime.board.saved(), saved);
        assert_eq!(runtime.take_saved(), None);
    }

    #[test]
    fn a_kept_take_reaches_the_page_and_survives_a_wake() {
        let mut runtime = Runtime::new(0, Saved::default(), None).unwrap();
        runtime.set_mic(true);
        assert!(runtime.board.mic_press());
        runtime.capture(&vec![0.5; 16_001], 16_000);
        runtime.board.mic_end(true);
        runtime.frame(3_000, 0);
        let text = runtime.take_clip().expect("a clip to save");
        assert_eq!(runtime.take_clip(), None);
        assert!(store::decode_clip(&text).is_some());
        runtime.wake();
        assert!(matches!(
            runtime.board.storage(),
            board_model::board::StorageState::Ready { clip: true, .. }
        ));
        assert_eq!(
            runtime.board.mic_state(),
            Some(board_model::mic::State::Idle)
        );
        assert_eq!(runtime.next_sound(), Some(Sound::Stop));
    }

    #[test]
    fn reset_forgets_the_clip_and_the_microphone() {
        let clip = store::clip_file(&[1; 8]);
        let mut runtime = Runtime::new(0, Saved::default(), Some(clip)).unwrap();
        runtime.set_mic(true);
        runtime.board.set_volume(3);
        runtime.reset();
        assert_eq!(runtime.board.mic_state(), None);
        assert_eq!(runtime.board.saved(), Saved::default());
        assert_eq!(runtime.board.clip(), None);
        assert_eq!(runtime.take_saved(), None);
        assert_eq!(runtime.take_clip(), None);
    }

    #[test]
    fn sleeping_cuts_the_sound() {
        let mut runtime = Runtime::new(0, Saved::default(), None).unwrap();
        runtime.frame(0, 0);
        while runtime.next_sound().is_some() {}
        runtime.board.request_sleep(false).unwrap();
        runtime.frame(100, 0);
        assert!(runtime.asleep());
        assert_eq!(runtime.next_sound(), Some(Sound::Stop));
    }
}
