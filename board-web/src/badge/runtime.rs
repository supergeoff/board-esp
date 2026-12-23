//! The loop of the badge page: what the page does goes to `BadgeApp`, its effects go to the
//! phone, the phone's messages come back, and the scene is drawn like the demonstration's.

use std::rc::Rc;

use board_model::{
    badge::{
        app::{BadgeApp, Fault, Page},
        state::{Button, Effect},
    },
    touch,
};
use slint::{
    PlatformError,
    platform::software_renderer::{MinimalSoftwareWindow, Rgb565Pixel},
};

use super::phone::{FakePhone, Phone};
use crate::screen::{CLOCK_MS, SIZE, new_window, render};

/// The battery until the page sets it.
const BATTERY_PERCENT: u8 = 82;

pub struct Runtime {
    app: BadgeApp,
    phone: FakePhone,
    window: Rc<MinimalSoftwareWindow>,
    pixels: Vec<Rgb565Pixel>,
    rgba: Vec<u8>,
    now_ms: u64,
    beep: bool,
    /// The black image of the sleeping badge has been sent.
    black_sent: bool,
}

impl Runtime {
    pub fn new(now_ms: u64) -> Result<Runtime, PlatformError> {
        CLOCK_MS.set(now_ms);
        let window = new_window();
        let mut app = BadgeApp::new(now_ms)?;
        app.power(now_ms, BATTERY_PERCENT, false);
        Ok(Runtime {
            app,
            phone: FakePhone::new(now_ms),
            window,
            pixels: vec![Rgb565Pixel(0); SIZE * SIZE],
            rgba: vec![255; SIZE * SIZE * 4],
            now_ms,
            beep: false,
            black_sent: false,
        })
    }

    /// One turn of the loop. Gives the RGBA image when the screen changed.
    pub fn frame(&mut self, now_ms: u64) -> Option<&[u8]> {
        self.now_ms = now_ms.max(self.now_ms);
        CLOCK_MS.set(self.now_ms);
        self.exchange();
        if self.app.asleep() {
            return self.black_frame();
        }
        self.black_sent = false;
        render(&self.window, &mut self.pixels, &mut self.rgba).then_some(&self.rgba[..])
    }

    /// Passes effects and messages both ways until neither side has more.
    fn exchange(&mut self) {
        let now = self.now_ms;
        loop {
            while let Some(effect) = self.app.step(now) {
                match effect {
                    Effect::Phone(message) => self.phone.send(now, message),
                    Effect::Beep => self.beep = true,
                }
            }
            let Some(message) = self.phone.poll(now) else {
                return;
            };
            self.app.phone(now, message);
        }
    }

    fn black_frame(&mut self) -> Option<&[u8]> {
        if std::mem::replace(&mut self.black_sent, true) {
            return None;
        }
        for out in self.rgba.as_chunks_mut::<4>().0 {
            *out = [0, 0, 0, 255];
        }
        // The scene must be drawn whole again once the badge wakes.
        self.window.request_redraw();
        Some(&self.rgba)
    }

    /// A mouse or finger event: 0 down, 1 move, 2 up, 3 cancel.
    pub fn pointer(&mut self, kind: u8, x: f32, y: f32) {
        let at = |v: f32| v.clamp(0.0, (SIZE - 1) as f32) as u16;
        let event = match kind {
            0 => touch::Event::Press(at(x), at(y)),
            1 => touch::Event::Move(at(x), at(y)),
            2 => touch::Event::Release(at(x), at(y)),
            _ => touch::Event::Cancel,
        };
        self.app.touch(self.now_ms, event);
    }

    pub fn press(&mut self, boot: bool) {
        let button = if boot { Button::Boot } else { Button::Pwr };
        self.app.button(self.now_ms, button);
    }

    /// Microphone level, from 0.0 to 1.0.
    pub fn level(&mut self, level: f32) {
        self.app.level(self.now_ms, level);
    }

    pub fn power(&mut self, percent: u8, usb: bool) {
        self.app.power(self.now_ms, percent, usb);
    }

    pub fn fault(&mut self, code: u8) {
        self.phone.fault(self.now_ms, code);
    }

    pub fn output(&mut self, ear: bool, speaker: bool) {
        self.phone.output(self.now_ms, ear, speaker);
    }

    pub fn voice(&self) -> &'static str {
        self.phone.voice()
    }

    /// Whether the microphone opened since the last call.
    pub fn take_beep(&mut self) -> bool {
        std::mem::take(&mut self.beep)
    }

    /// The name of the screen, as the validated mock-up writes it.
    pub fn status(&self) -> &'static str {
        let scene = self.app.scene();
        match scene.get_page() {
            Page::Home => "Accueil",
            Page::Listening => "Écoute",
            Page::Working => "Traitement",
            Page::Answer => "Réponse",
            Page::Failure => fault_name(scene.get_fault()),
            Page::Approval => "Validation",
            Page::Pairing => "Association",
            Page::Conversations => "Conversations",
            Page::Messages => "Derniers messages",
            Page::Settings => "Réglages",
            Page::Asleep => "Veille",
        }
    }

    #[cfg(test)]
    fn scene(&self) -> &board_model::badge::app::BadgeScene {
        self.app.scene()
    }
}

fn fault_name(fault: Fault) -> &'static str {
    match fault {
        Fault::PhoneMissing => "Téléphone injoignable",
        Fault::NoNetwork => "Pas de réseau",
        Fault::LinkLost => "Bluetooth coupé",
        Fault::VoiceUnavailable => "Appel refusé",
        Fault::NotUnderstood => "Non compris",
        Fault::ModelFailed => "Échec du modèle",
        Fault::SessionExpired => "Session expirée",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sim {
        runtime: Runtime,
        now: u64,
    }

    impl Sim {
        fn new() -> Sim {
            let runtime = Runtime::new(0).unwrap();
            let mut sim = Sim { runtime, now: 0 };
            sim.run(500);
            sim
        }

        /// Turns of the loop, 50 ms apart.
        fn run(&mut self, ms: u64) {
            let end = self.now + ms;
            while self.now < end {
                self.now += 50;
                self.runtime.frame(self.now);
            }
        }

        fn speak(&mut self) {
            self.runtime.press(false);
            self.run(100);
            self.runtime.level(0.5);
            self.run(100);
        }

        fn ask(&mut self) {
            self.speak();
            self.runtime.press(false);
            self.run(100);
        }

        fn status(&self) -> &'static str {
            self.runtime.status()
        }

        fn swipe(&mut self, from: (f32, f32), to: (f32, f32)) {
            self.runtime.pointer(0, from.0, from.1);
            self.run(50);
            self.runtime.pointer(1, to.0, to.1);
            self.run(50);
            self.runtime.pointer(2, to.0, to.1);
            self.run(100);
        }
    }

    #[test]
    fn a_question_and_its_answer() {
        let mut sim = Sim::new();
        assert_eq!(sim.status(), "Accueil");
        sim.runtime.press(false);
        sim.run(100);
        assert_eq!(sim.status(), "Écoute");
        assert!(sim.runtime.take_beep());
        assert!(!sim.runtime.take_beep());
        sim.runtime.level(0.5);
        sim.runtime.press(false);
        sim.run(100);
        assert_eq!(sim.status(), "Traitement");
        sim.run(1_000);
        assert!(sim.runtime.scene().get_question().contains("courgettes"));
        sim.run(2_000);
        assert_eq!(sim.status(), "Réponse");
        assert!(sim.runtime.scene().get_answer().contains("feta"));
        assert!(sim.runtime.scene().get_speaking());
        assert_eq!(sim.runtime.voice(), "Le téléphone dit la réponse.");
        sim.run(15_000);
        assert!(!sim.runtime.scene().get_speaking());
        assert_eq!(sim.runtime.voice(), "");
    }

    #[test]
    fn boot_drops_the_phrase() {
        let mut sim = Sim::new();
        sim.speak();
        sim.runtime.press(true);
        sim.run(5_000);
        assert_eq!(sim.status(), "Accueil");
        assert_eq!(sim.runtime.scene().get_answer(), "");
    }

    #[test]
    fn every_fault_shows_its_screen() {
        for (code, after, status) in [
            (1, 10_500, "Téléphone injoignable"),
            (2, 1_500, "Pas de réseau"),
            (3, 3_500, "Bluetooth coupé"),
            (4, 1_500, "Appel refusé"),
            (5, 1_500, "Non compris"),
            (6, 3_500, "Échec du modèle"),
            (7, 1_500, "Session expirée"),
            (8, 3_500, "Validation"),
        ] {
            let mut sim = Sim::new();
            sim.runtime.fault(code);
            sim.run(100);
            sim.ask();
            sim.run(after);
            assert_eq!(sim.status(), status, "fault {code}");
        }
    }

    #[test]
    fn an_abandoned_phrase_is_not_sent_when_the_phone_returns() {
        let mut sim = Sim::new();
        sim.runtime.fault(1);
        sim.run(100);
        sim.ask();
        sim.run(10_500);
        sim.runtime.fault(0);
        sim.run(5_000);
        assert_eq!(sim.status(), "Téléphone injoignable");
        assert_eq!(sim.runtime.scene().get_answer(), "");
    }

    #[test]
    fn a_long_press_says_a_discreet_answer() {
        let mut sim = Sim::new();
        sim.runtime.output(false, false);
        sim.ask();
        sim.run(3_500);
        assert!(!sim.runtime.scene().get_speaking());
        assert!(sim.runtime.scene().get_discreet());
        sim.runtime.pointer(0, 233.0, 233.0);
        sim.run(1_000);
        sim.runtime.pointer(2, 233.0, 233.0);
        sim.run(100);
        assert!(sim.runtime.scene().get_speaking());
    }

    #[test]
    fn a_swipe_opens_the_messages() {
        let mut sim = Sim::new();
        sim.swipe((233.0, 340.0), (233.0, 120.0));
        assert_eq!(sim.status(), "Derniers messages");
    }

    #[test]
    fn a_sleeping_badge_sends_one_black_image() {
        let mut sim = Sim::new();
        let mut images = Vec::new();
        for now in (600..20_000).step_by(50) {
            if let Some(image) = sim.runtime.frame(now) {
                images.push(
                    image
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|p| *p == [0, 0, 0, 255]),
                );
            }
        }
        assert_eq!(sim.status(), "Veille");
        assert_eq!(images.iter().filter(|black| **black).count(), 1);
        assert_eq!(images.last(), Some(&true));
        sim.runtime.press(true);
        let image = sim.runtime.frame(20_050).expect("the screen again");
        assert!(
            image
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| *p != [0, 0, 0, 255])
        );
    }
}
