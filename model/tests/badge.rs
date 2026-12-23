//! Tests of `BadgeApp` over a window drawn in memory.
#![cfg(all(feature = "badge", feature = "std"))]

mod common;

use board_model::{
    badge::{
        app::Page,
        messages::{FromPhone, ToPhone},
        state::{Button, Effect},
        text::CHARSET,
    },
    touch,
};
use common::{Device, SCREENS, SIZE, Texts, show};

const BACKGROUND: [u8; 3] = [8, 8, 8];
const BLACK: [u8; 3] = [0, 0, 0];

fn distance(index: usize) -> f64 {
    let (x, y) = ((index % SIZE) as f64, (index / SIZE) as f64);
    (x + 0.5 - 233.0).hypot(y + 0.5 - 233.0)
}

// The round mask hides what is drawn outside the disc, so only the band inside its edge can
// tell a text that the screen would cut.
#[test]
fn every_screen_draws_inside_the_circle() {
    let texts = Texts {
        title: "Un titre très long ".repeat(11)[..200].into(),
        question: "Une question sans fin, ".repeat(12),
        answer: "Une réponse qui continue. ".repeat(47)[..1_200].into(),
    };
    for name in SCREENS {
        let pixels = show(name, &texts).pixels();
        if name == "veille" {
            assert!(pixels.iter().all(|&p| p == BLACK), "{name}: not black");
            continue;
        }
        assert!(pixels.iter().any(|&p| p != BACKGROUND), "{name}: blank");
        // A scrolled content may run under the edge; a fixed text may not.
        let scrolls = ["conversations", "messages", "reglages-pretes", "reglages"]
            .iter()
            .any(|list| name.starts_with(list) && name != "reglages-oublier");
        let edge = pixels
            .iter()
            .enumerate()
            .all(|(i, &p)| !(229.0..=232.0).contains(&distance(i)) || p == BACKGROUND);
        assert!(scrolls || edge, "{name}: a text reaches the edge");
    }
}

#[test]
fn every_screen_is_reached() {
    let page = |name| show(name, &Texts::mockup()).app.scene().get_page();
    assert_eq!(page("accueil"), Page::Home);
    assert_eq!(page("ecoute"), Page::Listening);
    assert_eq!(page("traitement-question"), Page::Working);
    assert_eq!(page("reponse"), Page::Answer);
    assert_eq!(page("conversations-pretes"), Page::Conversations);
    assert_eq!(page("messages"), Page::Messages);
    assert_eq!(page("reglages"), Page::Settings);
    assert_eq!(page("panne-telephone"), Page::Failure);
    assert_eq!(page("veille"), Page::Asleep);
    let forget = show("reglages-oublier", &Texts::mockup());
    assert!(forget.app.scene().get_confirm());
}

#[test]
fn french_letters_have_glyphs() {
    let mut device = Device::new();
    assert_eq!(device.app.scene().get_charset(), CHARSET);
    let mut draw = |letter: char| {
        device.app.scene().set_heading(String::from(letter).into());
        device.render()
    };
    // Not in the charset: nothing is drawn for it.
    let missing = draw('ж');
    for letter in "àâäçéèêëîïôöùûüÿœæÀÂÇÉÈÊËÎÏÔÙÛŒ«»’€…°".chars()
    {
        assert!(CHARSET.contains(letter), "{letter} is not accepted");
    }
    for letter in CHARSET.chars().filter(|&c| c != ' ') {
        assert!(draw(letter) != missing, "{letter} draws nothing");
    }
}

fn drain(device: &mut Device) -> Vec<Effect> {
    std::iter::from_fn(|| device.app.step(device.now_ms)).collect()
}

/// The list of conversations, its effects dropped.
fn listing() -> Device {
    let mut device = show("conversations", &Texts::mockup());
    drain(&mut device);
    device
}

#[test]
fn a_tap_chooses_a_line() {
    let mut device = listing();
    device.touch(touch::Event::Press(233, 120));
    device.touch(touch::Event::Release(233, 120));
    assert_eq!(
        drain(&mut device),
        [Effect::Phone(ToPhone::NewConversation)]
    );
    assert_eq!(device.app.scene().get_page(), Page::Home);
}

#[test]
fn a_swipe_that_scrolls_chooses_nothing() {
    let mut device = listing();
    device.drag((233, 320), (233, 120));
    assert_eq!(drain(&mut device), []);
    assert_eq!(device.app.scene().get_page(), Page::Conversations);
    assert!(device.app.scene().get_scroll() < 0.0);
    // Scrolled, so a downward swipe scrolls back and does not leave.
    device.drag((233, 120), (233, 320));
    assert_eq!(device.app.scene().get_page(), Page::Conversations);
}

#[test]
fn a_horizontal_swipe_closes_without_choosing() {
    let mut device = listing();
    device.drag((110, 120), (330, 120));
    assert_eq!(drain(&mut device), []);
    assert_eq!(device.app.scene().get_page(), Page::Home);
}

#[test]
fn a_new_content_starts_at_the_top() {
    let mut device = listing();
    device.drag((233, 320), (233, 120));
    assert!(device.app.scene().get_scroll() < 0.0);
    device.app.power(device.now_ms, 40, false);
    device.wait(1_000);
    assert!(
        device.app.scene().get_scroll() < 0.0,
        "a battery change moved it"
    );
    device.phone(FromPhone::Conversations(Vec::new()));
    assert_eq!(device.app.scene().get_scroll(), 0.0);

    let mut device = show("reponse", &Texts::mockup());
    device.drag((233, 320), (233, 120));
    assert!(device.app.scene().get_scroll() < 0.0);
    device.drag((330, 233), (110, 233));
    device.drag((110, 233), (330, 233));
    assert_eq!(device.app.scene().get_scroll(), 0.0);
}

#[test]
fn the_touch_that_wakes_does_nothing_else() {
    let mut device = show("veille", &Texts::mockup());
    drain(&mut device);
    device.drag((330, 233), (110, 233));
    assert_eq!(device.app.scene().get_page(), Page::Home);
    assert!(!device.app.asleep());
    assert_eq!(drain(&mut device), []);
    device.drag((330, 233), (110, 233));
    assert_eq!(device.app.scene().get_page(), Page::Conversations);
}

#[test]
fn a_finger_on_the_screen_postpones_sleep() {
    let mut device = Device::new();
    device.wait(14_000);
    device.touch(touch::Event::Press(233, 233));
    device.wait(14_000);
    assert!(!device.app.asleep());
}

#[test]
fn the_forget_button_asks_then_forgets() {
    let mut device = show("reglages-oublier", &Texts::mockup());
    drain(&mut device);
    assert!(device.app.scene().get_confirm());
    // « Oublier », the first of the two buttons.
    let mut y = 233;
    while device.app.scene().get_confirm() && y < 420 {
        device.tap(233, y);
        y += 20;
    }
    assert_eq!(device.app.scene().get_page(), Page::Pairing);
}

#[test]
fn a_button_press_shows_the_next_screen() {
    let mut device = show("accueil", &Texts::mockup());
    device.press(Button::Pwr);
    assert_eq!(device.app.scene().get_page(), Page::Listening);
}

#[test]
fn an_idle_screen_is_not_drawn_again() {
    for name in ["accueil", "conversations", "reglages", "reponse", "veille"] {
        let mut device = show(name, &Texts::mockup());
        device.wait(100);
        assert!(!device.redraws(100), "{name} is drawn again");
    }
}

#[test]
fn an_answer_behind_the_list_leaves_it_where_it_is() {
    let mut device = show("traitement", &Texts::mockup());
    device.drag((330, 233), (110, 233));
    device.drag((233, 320), (233, 120));
    device.wait(2_000);
    let scroll = device.app.scene().get_scroll();
    assert!(scroll < 0.0);
    device.phone(FromPhone::Answer {
        turn: 1,
        text: "Oui.".into(),
        cut: false,
    });
    device.wait(16);
    assert_eq!(device.app.scene().get_scroll(), scroll);
}

#[test]
fn a_new_current_conversation_leaves_the_list_where_it_is() {
    let mut device = listing();
    device.drag((233, 320), (233, 120));
    device.wait(2_000);
    let scroll = device.app.scene().get_scroll();
    assert!(scroll < 0.0);
    device.phone(FromPhone::Current {
        id: Some("3".into()),
        title: "Autre".into(),
    });
    device.wait(16);
    assert_eq!(device.app.scene().get_scroll(), scroll);
}

/// The loop of a target, one turn every 16 ms.
fn run(device: &mut Device, ms: u64) {
    for _ in 0..ms / 16 {
        device.wait(16);
    }
    device.wait(ms % 16);
}

/// A list flung by a fast swipe, `frame_ms` per turn, still moving.
fn flung(frame_ms: u64) -> Device {
    let mut device = listing();
    device.turn(frame_ms, [touch::Event::Press(233, 350)]);
    device.turn(frame_ms, [touch::Event::Move(233, 283)]);
    // The last move and the release come in the same turn: Slint flings nothing when they
    // are more than 40 ms apart.
    let last = [
        touch::Event::Move(233, 217),
        touch::Event::Release(233, 150),
    ];
    device.turn(frame_ms, last);
    device.turn(frame_ms, []);
    let before = device.app.scene().get_scroll();
    device.turn(frame_ms, []);
    assert!(device.app.scene().get_scroll() < before, "no inertia");
    device
}

/// A finger put down for `held_ms` on a line, and what it did up to half a second later.
fn touch_a_line(device: &mut Device, frame_ms: u64, held_ms: u64) -> Vec<Effect> {
    let mut effects = device.turn(frame_ms, [touch::Event::Press(233, 200)]);
    for _ in 1..held_ms / frame_ms {
        effects.extend(device.turn(frame_ms, []));
    }
    effects.extend(device.turn(frame_ms, [touch::Event::Release(233, 200)]));
    for _ in 0..500 / frame_ms {
        effects.extend(device.turn(frame_ms, []));
    }
    effects
}

#[test]
fn the_touch_that_stops_a_fling_chooses_nothing() {
    for (frame_ms, held_ms) in [(16, 60), (16, 150), (60, 60), (60, 150)] {
        let mut device = flung(frame_ms);
        let effects = touch_a_line(&mut device, frame_ms, held_ms);
        assert_eq!(effects, [], "frames of {frame_ms} ms, held {held_ms} ms");
        assert_eq!(device.app.scene().get_page(), Page::Conversations);
    }
}

#[test]
fn a_list_at_rest_after_a_fling_lets_a_line_be_chosen() {
    for frame_ms in [16, 60] {
        let mut device = flung(frame_ms);
        let mut scroll = 0.0;
        while scroll != device.app.scene().get_scroll() {
            scroll = device.app.scene().get_scroll();
            // Long enough for the end of the fling to move it, whatever the frame.
            for _ in 0..300 / frame_ms {
                device.turn(frame_ms, []);
            }
        }
        let effects = touch_a_line(&mut device, frame_ms, 60);
        assert_eq!(effects.len(), 1, "frames of {frame_ms} ms: {effects:?}");
        assert_eq!(device.app.scene().get_page(), Page::Home);
    }
}

#[test]
fn a_list_that_changes_under_the_finger_chooses_nothing() {
    let mut device = listing();
    device.touch(touch::Event::Press(233, 160));
    device.wait(20);
    device.phone(FromPhone::Conversations(Vec::new()));
    device.wait(20);
    device.touch(touch::Event::Release(233, 160));
    device.wait(200);
    assert_eq!(drain(&mut device), []);
    assert_eq!(device.app.scene().get_page(), Page::Conversations);
}

#[test]
fn an_answer_under_the_finger_chooses_nothing() {
    let mut device = show("traitement", &Texts::mockup());
    device.drag((330, 233), (110, 233));
    drain(&mut device);
    device.touch(touch::Event::Press(233, 160));
    device.wait(20);
    device.phone(FromPhone::Answer {
        turn: 1,
        text: "Oui.".into(),
        cut: false,
    });
    device.wait(20);
    device.touch(touch::Event::Release(233, 160));
    device.wait(200);
    assert_eq!(drain(&mut device), []);
    assert_eq!(device.app.scene().get_page(), Page::Conversations);
}

#[test]
fn a_held_button_acts_at_its_release() {
    let mut device = show("reglages-oublier", &Texts::mockup());
    device.touch(touch::Event::Press(233, 245));
    run(&mut device, 750);
    device.touch(touch::Event::Release(233, 245));
    device.wait(200);
    assert_eq!(device.app.scene().get_page(), Page::Pairing);
}

#[test]
fn a_second_device_does_not_turn_the_clock_back() {
    let mut first = Device::new();
    first.wait(1_000);
    assert!(Device::new().now_ms >= first.now_ms);
}
