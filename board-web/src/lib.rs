//! The board in a web page: the screens of `board-model` over a simulated board.

pub mod badge;
pub mod recorder;
pub mod screen;
pub mod sim;
pub mod sound;
pub mod store;

/// What the page calls. Each function reaches the one `Runtime` of the page.
#[cfg(target_arch = "wasm32")]
mod browser {
    use std::cell::RefCell;

    use js_sys::{Float32Array, Uint8ClampedArray};
    use wasm_bindgen::prelude::wasm_bindgen;

    use crate::{recorder::Sound, screen::Runtime, sim::Scenario, store};

    thread_local! {
        static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
    }

    fn with<T>(run: impl FnOnce(&mut Runtime) -> T) -> Option<T> {
        RUNTIME.with(|cell| cell.borrow_mut().as_mut().map(run))
    }

    /// Starts the simulated board. A second call is ignored. `saved` and `clip` are what the page
    /// kept, possibly empty or damaged, which gives the defaults.
    #[wasm_bindgen]
    pub fn start(now_ms: f64, saved: &str, clip: &str) -> Result<(), String> {
        if RUNTIME.with(|cell| cell.borrow().is_some()) {
            return Ok(());
        }
        let runtime = Runtime::new(
            now_ms as u64,
            store::decode(saved),
            store::decode_clip(clip),
        )
        .map_err(|err| err.to_string())?;
        RUNTIME.with(|cell| *cell.borrow_mut() = Some(runtime));
        Ok(())
    }

    /// One turn of the loop. `unix` is the computer clock, in seconds. The answer is the RGBA
    /// image, 466 by 466 pixels, when the screen changed.
    #[wasm_bindgen]
    pub fn frame(now_ms: f64, unix: f64) -> Option<Uint8ClampedArray> {
        with(|runtime| {
            runtime
                .frame(now_ms as u64, unix as u64)
                .map(Uint8ClampedArray::from)
        })
        .flatten()
    }

    /// `kind`: 0 down, 1 move, 2 up, 3 cancel.
    #[wasm_bindgen]
    pub fn pointer(kind: u8, x: f32, y: f32) {
        with(|runtime| runtime.pointer(kind, x, y));
    }

    #[wasm_bindgen]
    pub fn press(boot: bool) {
        with(|runtime| runtime.press(boot));
    }

    /// Acceleration in g: `x_g` moves the disk left or right, `y_g` up or down.
    #[wasm_bindgen]
    pub fn tilt(x_g: f32, y_g: f32) {
        with(|runtime| runtime.tilt(x_g, y_g));
    }

    #[wasm_bindgen]
    pub fn asleep() -> bool {
        with(|runtime| runtime.asleep()).unwrap_or(false)
    }

    #[wasm_bindgen]
    pub fn set_battery(present: bool, percent: u8, usb: bool) {
        with(|runtime| runtime.set_battery(present, percent, usb));
    }

    #[wasm_bindgen]
    pub fn set_ble(connected: bool) {
        with(|runtime| runtime.set_ble(connected));
    }

    /// 0 up to date, 1 new version, 2 download fails, 3 install rolled back.
    #[wasm_bindgen]
    pub fn set_scenario(code: u8) {
        let scenario = match code {
            1 => Scenario::NewVersion,
            2 => Scenario::DownloadFails,
            3 => Scenario::RolledBack,
            _ => Scenario::UpToDate,
        };
        with(|runtime| runtime.set_scenario(scenario));
    }

    /// The saved values as text, when they changed since the last call.
    #[wasm_bindgen]
    pub fn take_saved() -> Option<String> {
        with(Runtime::take_saved).flatten()
    }

    /// The last take as base64, when a new one was kept.
    #[wasm_bindgen]
    pub fn take_clip() -> Option<String> {
        with(Runtime::take_clip).flatten()
    }

    /// The next thing to do with the speaker: samples to play at 16 kHz, or an empty array to
    /// cut the sound. `undefined` when nothing is waiting.
    #[wasm_bindgen]
    pub fn next_sound() -> Option<Float32Array> {
        with(Runtime::next_sound)
            .flatten()
            .map(|sound| match sound {
                Sound::Play(samples) => Float32Array::from(samples.as_slice()),
                Sound::Stop => Float32Array::new_with_length(0),
            })
    }

    /// The page has a microphone (`true`), or lost it or cut it (`false`).
    #[wasm_bindgen]
    pub fn set_mic(available: bool) {
        with(|runtime| runtime.set_mic(available));
    }

    /// Whether a take is recording: the page sends the capture only then.
    #[wasm_bindgen]
    pub fn capturing() -> bool {
        with(|runtime| runtime.capturing()).unwrap_or(false)
    }

    /// A block of the capture: mono samples at `rate` Hz. Only a take keeps them.
    #[wasm_bindgen]
    pub fn capture(block: &[f32], rate: u32) {
        with(|runtime| runtime.capture(block, rate));
    }

    /// Forgets what the board kept and starts it again.
    #[wasm_bindgen]
    pub fn reset() {
        with(Runtime::reset);
    }
}
