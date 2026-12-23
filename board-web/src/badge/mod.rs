//! The voice badge in a web page, with a fictitious phone. It shares the wasm binary and the
//! Slint platform of the demonstration page; a page starts only one of the two.

pub mod phone;
pub mod runtime;

/// What the badge page calls. Each function reaches the one `Runtime` of the page.
#[cfg(target_arch = "wasm32")]
mod browser {
    use std::cell::RefCell;

    use js_sys::Uint8ClampedArray;
    use wasm_bindgen::prelude::wasm_bindgen;

    use super::runtime::Runtime;

    thread_local! {
        static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
    }

    fn with<T>(run: impl FnOnce(&mut Runtime) -> T) -> Option<T> {
        RUNTIME.with(|cell| cell.borrow_mut().as_mut().map(run))
    }

    /// Starts the badge. A second call is ignored.
    #[wasm_bindgen]
    pub fn badge_start(now_ms: f64) -> Result<(), String> {
        if RUNTIME.with(|cell| cell.borrow().is_some()) {
            return Ok(());
        }
        let runtime = Runtime::new(now_ms as u64).map_err(|err| err.to_string())?;
        RUNTIME.with(|cell| *cell.borrow_mut() = Some(runtime));
        Ok(())
    }

    /// One turn of the loop. The answer is the RGBA image, 466 by 466 pixels, when the screen
    /// changed.
    #[wasm_bindgen]
    pub fn badge_frame(now_ms: f64) -> Option<Uint8ClampedArray> {
        with(|runtime| runtime.frame(now_ms as u64).map(Uint8ClampedArray::from)).flatten()
    }

    /// `kind`: 0 down, 1 move, 2 up, 3 cancel.
    #[wasm_bindgen]
    pub fn badge_pointer(kind: u8, x: f32, y: f32) {
        with(|runtime| runtime.pointer(kind, x, y));
    }

    #[wasm_bindgen]
    pub fn badge_press(boot: bool) {
        with(|runtime| runtime.press(boot));
    }

    /// Microphone level, from 0.0 to 1.0.
    #[wasm_bindgen]
    pub fn badge_level(level: f32) {
        with(|runtime| runtime.level(level));
    }

    #[wasm_bindgen]
    pub fn badge_power(percent: u8, usb: bool) {
        with(|runtime| runtime.power(percent, usb));
    }

    /// 0 none, 1 phone unreachable, 2 no network, 3 Bluetooth cut, 4 call refused, 5 not
    /// understood, 6 model failed, 7 session expired, 8 approval asked.
    #[wasm_bindgen]
    pub fn badge_fault(code: u8) {
        with(|runtime| runtime.fault(code));
    }

    /// Earphones, or else whether the loudspeaker may say the answer.
    #[wasm_bindgen]
    pub fn badge_output(ear: bool, speaker: bool) {
        with(|runtime| runtime.output(ear, speaker));
    }

    /// The name of the screen.
    #[wasm_bindgen]
    pub fn badge_status() -> String {
        with(|runtime| String::from(runtime.status())).unwrap_or_default()
    }

    /// Whether the microphone opened since the last call.
    #[wasm_bindgen]
    pub fn badge_take_beep() -> bool {
        with(Runtime::take_beep).unwrap_or(false)
    }

    /// What the phone does with the answer, or nothing.
    #[wasm_bindgen]
    pub fn badge_voice() -> String {
        with(|runtime| String::from(runtime.voice())).unwrap_or_default()
    }
}
