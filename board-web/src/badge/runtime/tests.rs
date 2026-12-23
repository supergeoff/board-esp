use slint::Model;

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

const FIRST: &str = "Dîner avec des courgettes";
const TEN_MINUTES: u64 = 600_000;
/// A line of the list under the one of the current conversation.
const OTHER_LINE_Y: f32 = 330.0;

impl Sim {
    fn tap(&mut self, x: f32, y: f32) {
        self.runtime.pointer(0, x, y);
        self.run(50);
        self.runtime.pointer(2, x, y);
        self.run(100);
    }

    /// Runs while the phone has nothing to say about an answer.
    fn silent(&mut self, ms: u64) {
        for _ in 0..ms / 50 {
            self.run(50);
            assert_eq!(self.runtime.voice(), "", "at {}", self.now);
        }
    }

    /// The last messages of the current conversation, read on their screen.
    fn messages(&mut self) -> Vec<String> {
        // Wakes a sleeping badge, and does nothing on an awake one.
        self.tap(233.0, 233.0);
        // A long answer scrolls to its end before a swipe opens the messages.
        for _ in 0..5 {
            if self.status() != "Derniers messages" {
                self.swipe((233.0, 340.0), (233.0, 120.0));
                self.run(500);
            }
        }
        assert_eq!(self.status(), "Derniers messages");
        let rows = self.runtime.scene().get_messages();
        let texts = rows.iter().map(|row| row.text.to_string()).collect();
        self.swipe((120.0, 233.0), (340.0, 233.0));
        texts
    }

    fn listed(&self) -> Vec<String> {
        let rows = self.runtime.scene().get_conversations();
        rows.iter().map(|row| row.title.to_string()).collect()
    }

    fn heading(&self) -> String {
        self.runtime.scene().get_heading().to_string()
    }

    fn open_list(&mut self) {
        self.swipe((340.0, 233.0), (120.0, 233.0));
        assert_eq!(self.status(), "Conversations");
    }

    /// Taps from the bottom up, or from the top down, until `done`.
    fn tap_until(&mut self, upwards: bool, done: impl Fn(&Sim) -> bool) {
        for step in 0..30 {
            let offset = step as f32 * 12.0;
            let y = if upwards {
                440.0 - offset
            } else {
                80.0 + offset
            };
            self.tap(233.0, y);
            if done(self) {
                return;
            }
        }
        panic!("nothing under the finger does it");
    }

    /// Time that passes while the page does not draw.
    fn jump(&mut self, ms: u64) {
        self.now += ms;
        self.run(100);
    }
}

/// A sim and what its conversation held before the test.
fn with_history() -> (Sim, Vec<String>) {
    let mut sim = Sim::new();
    let before = sim.messages();
    (sim, before)
}

#[test]
fn boot_drops_the_phrase() {
    let (mut sim, before) = with_history();
    sim.speak();
    sim.runtime.press(true);
    sim.silent(5_000);
    assert_eq!(sim.status(), "Accueil");
    assert_eq!(sim.messages(), before);
}

#[test]
fn an_abandoned_phrase_is_not_sent_when_the_phone_returns() {
    let (mut sim, before) = with_history();
    sim.runtime.fault(1);
    sim.run(100);
    sim.ask();
    sim.run(10_500);
    sim.runtime.fault(0);
    sim.silent(25_000);
    assert_eq!(sim.messages(), before);
}

#[test]
fn a_second_phrase_replaces_the_held_one() {
    let (mut sim, before) = with_history();
    sim.runtime.fault(1);
    sim.run(100);
    sim.ask();
    sim.run(1_000);
    sim.ask();
    sim.run(10_500);
    sim.runtime.fault(0);
    sim.silent(25_000);
    assert_eq!(sim.messages(), before);
}

#[test]
fn dropping_a_second_phrase_leaves_nothing_held() {
    let (mut sim, before) = with_history();
    sim.runtime.fault(1);
    sim.run(100);
    sim.ask();
    sim.run(1_000);
    sim.speak();
    sim.runtime.press(true);
    sim.run(12_000);
    sim.runtime.fault(0);
    sim.silent(25_000);
    assert_eq!(sim.messages(), before);
}

#[test]
fn a_phrase_whose_call_was_lost_is_not_sent() {
    let (mut sim, before) = with_history();
    sim.speak();
    sim.runtime.press(false);
    sim.runtime.fault(1);
    sim.run(3_000);
    sim.runtime.fault(0);
    sim.silent(40_000);
    assert_eq!(sim.messages(), before);
}

#[test]
fn a_new_conversation_closes_the_call() {
    let mut sim = Sim::new();
    sim.ask();
    sim.run(3_500);
    sim.runtime.press(true);
    sim.run(100);
    sim.runtime.press(true);
    sim.run(15_500);
    assert_eq!(sim.status(), "Veille");
}

#[test]
fn a_new_conversation_is_listed_once_understood() {
    let mut sim = Sim::new();
    sim.runtime.press(true);
    sim.ask();
    sim.run(500);
    assert_eq!(sim.listed()[1], FIRST);
    sim.run(1_000);
    assert!(sim.listed()[1].starts_with("Qu'est-ce que je peux"));
    assert_eq!(sim.listed().len(), 11);
    assert_eq!(sim.heading(), sim.listed()[1]);
}

#[test]
fn a_long_answer_is_cut() {
    let mut sim = Sim::new();
    for long in [false, false, true] {
        sim.ask();
        sim.run(3_500);
        assert_eq!(sim.runtime.scene().get_cut(), long);
    }
    assert!(sim.runtime.scene().get_answer().chars().count() <= 1_200);
}

#[test]
fn choosing_during_the_work_keeps_the_old_answer_quiet() {
    let mut sim = Sim::new();
    sim.ask();
    sim.open_list();
    sim.tap(233.0, OTHER_LINE_Y);
    assert_eq!(sim.status(), "Accueil");
    assert_ne!(sim.heading(), FIRST);
    sim.silent(10_000);
    assert_eq!(sim.runtime.scene().get_answer(), "");
}

#[test]
fn a_conversation_pushed_out_of_the_list_keeps_its_exchanges() {
    let mut sim = Sim::new();
    // The last line of the list, chosen while a new conversation is about to push it out.
    let last = sim.listed()[10].clone();
    sim.runtime.press(true);
    sim.ask();
    sim.open_list();
    // Scrolling there would outlast the work: the scene's own callback chooses the line.
    sim.runtime.scene().invoke_chosen(10);
    sim.runtime.pointer(3, 0.0, 0.0);
    sim.run(100);
    assert_eq!(sim.heading(), last);
    sim.run(2_000);
    let before = sim.messages();
    sim.ask();
    sim.run(3_500);
    sim.runtime.press(true);
    sim.run(100);
    assert_eq!(sim.messages().len(), before.len() + 2);
}

#[test]
fn the_answer_can_be_said_after_a_lost_link() {
    let mut sim = Sim::new();
    sim.runtime.output(false, false);
    sim.ask();
    sim.run(3_500);
    sim.runtime.fault(1);
    sim.run(200);
    sim.runtime.fault(0);
    sim.run(200);
    sim.runtime.pointer(0, 233.0, 233.0);
    sim.run(1_000);
    sim.runtime.pointer(2, 233.0, 233.0);
    sim.run(100);
    assert!(sim.runtime.scene().get_speaking());
    sim.runtime.output(false, false);
    sim.run(100);
    assert!(
        sim.runtime.scene().get_speaking(),
        "it was discreet already"
    );
}

#[test]
fn boot_does_not_cut_a_voice_lost_with_the_link() {
    let mut sim = Sim::new();
    sim.ask();
    sim.run(3_500);
    assert!(sim.runtime.scene().get_speaking());
    sim.runtime.fault(1);
    sim.run(200);
    sim.runtime.fault(0);
    sim.run(200);
    assert!(!sim.runtime.scene().get_speaking());
    sim.runtime.press(true);
    sim.run(100);
    assert_eq!(sim.status(), "Accueil");
}

#[test]
fn forgetting_the_phone_pairs_it_again() {
    let mut sim = Sim::new();
    sim.swipe((233.0, 120.0), (233.0, 340.0));
    assert_eq!(sim.status(), "Réglages");
    // A single swipe: another one at the end would close the settings.
    sim.swipe((233.0, 380.0), (233.0, 80.0));
    sim.run(500);
    sim.tap_until(true, |sim| sim.runtime.scene().get_confirm());
    sim.tap_until(false, |sim| sim.status() == "Association");
    assert_eq!(sim.runtime.scene().get_code().len(), 7);
    sim.run(5_500);
    assert_eq!(sim.status(), "Accueil");
    assert_eq!(sim.listed().len(), 11);
}

#[test]
fn the_badge_sleeps_after_the_call_ends() {
    let mut sim = Sim::new();
    sim.ask();
    // 3 s of work, 15 s of voice, 20 s of call, then 15 s.
    sim.run(3_000 + 15_000 + 20_000 + 13_000);
    assert_eq!(sim.status(), "Réponse");
    sim.run(3_000);
    assert_eq!(sim.status(), "Veille");
}

#[test]
fn ten_minutes_after_the_start_the_conversation_is_left() {
    let mut sim = Sim::new();
    sim.jump(TEN_MINUTES - 1_000);
    assert_eq!(sim.heading(), FIRST);
    sim.jump(1_000);
    assert_eq!(sim.heading(), "Nouvelle conversation");
    assert_eq!(sim.status(), "Veille");
}

#[test]
fn ten_minutes_count_from_the_last_exchange() {
    let mut sim = Sim::new();
    sim.jump(300_000);
    sim.tap(233.0, 233.0);
    sim.ask();
    sim.run(40_000);
    sim.jump(TEN_MINUTES - 60_000);
    assert_eq!(sim.heading(), FIRST);
    sim.jump(60_000);
    assert_eq!(sim.heading(), "Nouvelle conversation");
}

#[test]
fn ten_minutes_count_from_a_choice() {
    let mut sim = Sim::new();
    sim.jump(300_000);
    sim.tap(233.0, 233.0);
    sim.open_list();
    sim.tap(233.0, OTHER_LINE_Y);
    let chosen = sim.heading();
    assert_ne!(chosen, FIRST);
    sim.jump(TEN_MINUTES - 2_000);
    assert_eq!(sim.heading(), chosen);
    sim.jump(2_000);
    assert_eq!(sim.heading(), "Nouvelle conversation");
}

#[test]
fn a_phrase_held_past_ten_minutes_starts_a_new_conversation() {
    let (mut sim, before) = with_history();
    sim.runtime.fault(1);
    sim.run(100);
    sim.jump(TEN_MINUTES);
    sim.ask();
    sim.runtime.fault(0);
    sim.run(5_000);
    assert!(sim.listed()[1].starts_with("Qu'est-ce que je peux"));
    assert_eq!(sim.heading(), sim.listed()[1]);
    assert_eq!(sim.listed()[2], FIRST);
    // Back to the first conversation: it got nothing.
    sim.open_list();
    sim.runtime.scene().invoke_chosen(2);
    sim.runtime.pointer(3, 0.0, 0.0);
    sim.run(100);
    assert_eq!(sim.heading(), FIRST);
    assert_eq!(sim.messages(), before);
}

#[test]
fn a_question_goes_through_the_relay() {
    let mut sim = Sim::new();
    sim.runtime.use_phone(true).unwrap();
    sim.runtime.relay_link(true);
    assert!(sim.runtime.relay_receive(r#"{"type":"link","on":true}"#));
    sim.run(100);
    assert_eq!(
        sim.runtime.relay_take().as_deref(),
        Some(r#"{"ear":true,"speaker":false,"type":"output"}"#)
    );
    sim.ask();
    assert_eq!(sim.runtime.relay_turn(), 1);
    let start = sim.runtime.relay_take().unwrap();
    assert!(start.contains("start"), "{start}");
    assert!(sim.runtime.relay_take().unwrap().contains("send"));
    sim.runtime
        .relay_receive(r#"{"type":"answer","turn":1,"text":"Oui.","cut":false}"#);
    sim.run(100);
    assert_eq!(sim.status(), "Réponse");
    // A simulated fault does not act on the relay.
    sim.runtime.fault(1);
    sim.run(100);
    assert_eq!(sim.status(), "Réponse");
    assert_eq!(sim.runtime.voice(), "");
}

#[test]
fn another_phone_makes_a_new_badge_with_the_same_settings() {
    let mut sim = Sim::new();
    sim.runtime.power(12, true);
    sim.runtime.output(false, false);
    sim.ask();
    sim.runtime.use_phone(true).unwrap();
    sim.run(100);
    assert_eq!(sim.status(), "Accueil");
    assert_eq!(sim.runtime.relay_turn(), 0);
    assert!(sim.runtime.scene().get_battery().starts_with("12 %"));
    sim.runtime.relay_link(true);
    let output = sim.runtime.relay_take().unwrap();
    assert!(output.contains(r#""ear":false"#), "{output}");
    sim.runtime.use_phone(false).unwrap();
    assert_eq!(sim.runtime.relay_take(), None);
    // The discreet output holds on the fictitious phone too.
    sim.run(500);
    sim.ask();
    sim.run(3_500);
    assert!(sim.runtime.scene().get_discreet());
}

#[test]
fn a_take_survives_a_socket_lost_before_the_relay_is_linked() {
    let mut sim = Sim::new();
    sim.runtime.use_phone(true).unwrap();
    sim.speak();
    sim.runtime.relay_link(true);
    sim.run(100);
    // The page takes what may leave, and the socket closes before the relay says `link`.
    while sim.runtime.relay_take().is_some() {}
    sim.runtime.relay_link(false);
    sim.run(100);
    sim.runtime.press(false);
    sim.run(100);
    assert_eq!(sim.status(), "Traitement");
    sim.runtime.relay_link(true);
    sim.runtime.relay_receive(r#"{"type":"link","on":true}"#);
    sim.run(100);
    let sent: Vec<String> = std::iter::from_fn(|| sim.runtime.relay_take()).collect();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(
        sent[1].contains("start") && sent[2].contains("send"),
        "{sent:?}"
    );
}

#[test]
fn a_new_loop_is_off_usb_silent_and_without_a_turn() {
    let mut sim = Sim::new();
    assert!(!sim.runtime.take_beep());
    assert_eq!(sim.runtime.relay_turn(), 0);
    sim.runtime.use_phone(true).unwrap();
    sim.run(100);
    assert!(!sim.runtime.scene().get_battery().contains("en charge"));
}

#[test]
fn a_first_frame_that_finds_the_badge_asleep_is_black() {
    let mut runtime = Runtime::new(0).unwrap();
    let image = runtime.frame(60_000).map(<[u8]>::to_vec);
    assert_eq!(runtime.status(), "Veille");
    assert_eq!(image.unwrap()[..4], [0, 0, 0, 255]);
}

#[test]
fn a_finger_beyond_the_screen_stops_at_its_last_pixel() {
    // From 386, the last pixel is 79 away: one short of a swipe.
    let mut sim = Sim::new();
    sim.swipe((386.0, 233.0), (1_000.0, 233.0));
    assert_eq!(sim.status(), "Accueil");
    sim.swipe((385.0, 233.0), (1_000.0, 233.0));
    assert_eq!(sim.status(), "Conversations");
}
