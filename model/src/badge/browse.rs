//! What the finger consults on top of the exchange, and sleep.

use alloc::string::String;

use super::gesture::Gesture;
use super::messages::ToPhone;
use super::state::{Badge, NEW_CONVERSATION, Screen};

/// The badge sleeps this long after the last gesture, button or call.
pub const SLEEP_MS: u64 = 15_000;

/// Whether the content under the finger is scrolled to each end. Both for fixed content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollEdge {
    pub top: bool,
    pub bottom: bool,
}

impl Badge {
    /// A finger on the screen. `scroll` tells whether a vertical swipe is free to open or close.
    pub fn gesture(&mut self, now_ms: u64, gesture: &Gesture, scroll: ScrollEdge) {
        self.tick(now_ms);
        self.active_ms = now_ms;
        if self.asleep {
            return self.wake(now_ms);
        }
        let scrolls = match gesture {
            Gesture::Up => !scroll.bottom,
            Gesture::Down => !scroll.top,
            _ => false,
        };
        if scrolls || self.forgetting {
            return;
        }
        match self.browsing {
            Some(consulted) => self.close(consulted, gesture),
            None if !matches!(self.screen, Screen::Listening | Screen::Pairing) => {
                self.open(gesture);
            }
            None => {}
        }
    }

    fn open(&mut self, gesture: &Gesture) {
        self.browsing = match gesture {
            Gesture::Left | Gesture::Right => Some(Screen::Conversations),
            Gesture::Up => {
                self.send(ToPhone::AskMessages);
                Some(Screen::Messages)
            }
            Gesture::Down => Some(Screen::Settings),
            Gesture::Hold(..) => return self.replay(),
            Gesture::Tap(..) => None,
        };
    }

    /// A horizontal swipe closes, and so does the swipe opposite to the one that opened.
    fn close(&mut self, consulted: Screen, gesture: &Gesture) {
        let back = matches!(
            (consulted, gesture),
            (_, Gesture::Left | Gesture::Right)
                | (Screen::Messages, Gesture::Down)
                | (Screen::Settings, Gesture::Up)
        );
        if back {
            self.leave_browsing();
        }
    }

    pub(super) fn leave_browsing(&mut self) {
        self.browsing = None;
        self.ready = false;
        self.forgetting = false;
    }

    /// The phone says the last answer again, which a button can then cut.
    fn replay(&mut self) {
        let ready = self.screen == Screen::Answer && self.can_replay && self.linked;
        if !ready || self.voice.is_some() {
            return;
        }
        self.muted = false;
        self.sent = self.turn;
        self.send(ToPhone::Replay);
    }

    /// "Réponse prête": an answer waits behind the consulted screen.
    pub fn answer_ready(&self) -> bool {
        self.ready && self.screen == Screen::Answer
    }

    /// A line of the list: 0 is a new conversation. It needs the phone.
    pub fn choose(&mut self, now_ms: u64, row: usize) {
        self.tick(now_ms);
        self.active_ms = now_ms;
        if self.screen() != Screen::Conversations || !self.linked {
            return;
        }
        let Some(index) = row.checked_sub(1) else {
            self.cut_voice();
            return self.new_conversation();
        };
        let Some(chosen) = self.conversations.get(index) else {
            return;
        };
        let (id, title) = (chosen.id.clone(), chosen.title.clone());
        self.cut_voice();
        self.start_over(title);
        self.current = Some(id.clone());
        self.send(ToPhone::Select(id));
    }

    pub fn ask_forget(&mut self, now_ms: u64) {
        self.tick(now_ms);
        if self.asleep {
            return;
        }
        self.active_ms = now_ms;
        self.forgetting = self.screen() == Screen::Settings;
    }

    pub fn answer_forget(&mut self, now_ms: u64, yes: bool) {
        self.tick(now_ms);
        if self.asleep {
            return;
        }
        self.active_ms = now_ms;
        let asked = core::mem::take(&mut self.forgetting);
        if asked && yes {
            self.forget();
        }
    }

    /// Back to pairing, with nothing left of the forgotten phone.
    fn forget(&mut self) {
        self.cut_voice();
        self.send(ToPhone::ForgetPhone);
        self.start_over(String::from(NEW_CONVERSATION));
        self.conversations.clear();
        self.phone_name.clear();
        self.can_replay = false;
        self.call_open = false;
        self.pairing_code = None;
        self.screen = Screen::Pairing;
    }

    /// The touch that wakes the badge, which does nothing else. The caller then cancels
    /// its `Recognizer`, so that the same finger makes no gesture.
    pub fn wake(&mut self, now_ms: u64) {
        self.active_ms = now_ms;
        if !core::mem::take(&mut self.asleep) {
            return;
        }
        self.sent = None;
        self.end_turn();
        self.clear_exchange();
        self.messages.clear();
        self.leave_browsing();
        self.screen = Screen::Home;
    }

    pub fn set_usb(&mut self, now_ms: u64, usb: bool) {
        self.tick(now_ms);
        if usb {
            self.wake(now_ms);
        } else if self.usb {
            self.active_ms = now_ms;
        }
        self.usb = usb;
    }

    pub(super) fn end_call(&mut self, now_ms: u64) {
        if core::mem::take(&mut self.call_open) {
            self.active_ms = now_ms;
        }
    }

    pub(super) fn sleep_when_due(&mut self, now_ms: u64) {
        let busy = self.usb
            || self.call_open
            // A replay is said outside any call.
            || self.saying
            || matches!(
                self.screen,
                Screen::Listening | Screen::Working | Screen::Pairing
            );
        if !busy && now_ms.saturating_sub(self.active_ms) >= SLEEP_MS {
            self.asleep = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::badge::messages::{Conversation, Failure, FromPhone, Message};
    use crate::badge::state::Button;
    use crate::badge::state::Effect;
    use crate::badge::state::tests::{answer, answered, drain, linked, speak, working};
    use alloc::string::String;
    use alloc::vec;

    const BOTH: ScrollEdge = ScrollEdge {
        top: true,
        bottom: true,
    };

    fn swipe(badge: &mut Badge, gesture: Gesture) {
        badge.gesture(1_000, &gesture, BOTH);
    }

    fn conversation(id: &str) -> Conversation {
        Conversation {
            id: String::from(id),
            title: String::from(id) + " titre",
            when: String::new(),
        }
    }

    fn with_list(mut badge: Badge) -> Badge {
        let list = vec![conversation("a"), conversation("b")];
        badge.phone(350, FromPhone::Conversations(list));
        badge
    }

    fn listing(badge: Badge) -> Badge {
        let mut badge = with_list(badge);
        swipe(&mut badge, Gesture::Left);
        drain(&mut badge);
        badge
    }

    fn phone(message: ToPhone) -> Effect {
        Effect::Phone(message)
    }

    #[test]
    fn swipes_open_and_close() {
        let mut badge = linked();
        for (open, close) in [
            (Gesture::Left, Gesture::Right),
            (Gesture::Right, Gesture::Right),
        ] {
            swipe(&mut badge, open);
            assert_eq!(badge.screen(), Screen::Conversations);
            swipe(&mut badge, close);
            assert_eq!(badge.screen(), Screen::Home);
        }
        assert_eq!(drain(&mut badge), []);
        swipe(&mut badge, Gesture::Up);
        assert_eq!(badge.screen(), Screen::Messages);
        assert_eq!(drain(&mut badge), [phone(ToPhone::AskMessages)]);
        swipe(&mut badge, Gesture::Down);
        assert_eq!(badge.screen(), Screen::Home);
        swipe(&mut badge, Gesture::Down);
        assert_eq!(badge.screen(), Screen::Settings);
        swipe(&mut badge, Gesture::Up);
        assert_eq!(badge.screen(), Screen::Home);
        for open in [Gesture::Up, Gesture::Down] {
            swipe(&mut badge, open);
            swipe(&mut badge, Gesture::Left);
            assert_eq!(badge.screen(), Screen::Home);
        }
    }

    #[test]
    fn a_swipe_scrolls_before_it_closes() {
        let scrolled = ScrollEdge {
            top: false,
            bottom: false,
        };
        let mut badge = linked();
        swipe(&mut badge, Gesture::Up);
        badge.gesture(1_000, &Gesture::Down, scrolled);
        assert_eq!(badge.screen(), Screen::Messages);

        let mut badge = answered();
        for gesture in [Gesture::Up, Gesture::Down] {
            badge.gesture(1_000, &gesture, scrolled);
            assert_eq!(badge.screen(), Screen::Answer);
        }
    }

    #[test]
    fn touch_is_ignored_while_listening() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        drain(&mut badge);
        for gesture in [
            Gesture::Left,
            Gesture::Up,
            Gesture::Down,
            Gesture::Tap(1, 1),
            Gesture::Hold(1, 1),
        ] {
            swipe(&mut badge, gesture);
            assert_eq!(badge.screen(), Screen::Listening);
        }
        assert_eq!(drain(&mut badge), []);
    }

    #[test]
    fn the_answer_waits_behind_a_consulted_screen() {
        let mut badge = listing(working());
        assert!(!badge.answer_ready());
        badge.phone(2_000, answer(1));
        assert_eq!(badge.screen(), Screen::Conversations);
        assert!(badge.answer_ready());
        swipe(&mut badge, Gesture::Left);
        assert_eq!(badge.screen(), Screen::Answer);
        assert!(!badge.answer_ready());
        // An answer already seen is not announced.
        swipe(&mut badge, Gesture::Left);
        assert!(!badge.answer_ready());
    }

    #[test]
    fn a_failure_is_not_an_answer_ready() {
        let mut badge = listing(working());
        badge.phone(400, FromPhone::Failed(1, Failure::NoNetwork));
        assert_eq!(badge.screen(), Screen::Conversations);
        assert!(!badge.answer_ready());
    }

    #[test]
    fn pwr_and_a_pairing_code_leave_a_consulted_screen() {
        let mut badge = listing(linked());
        badge.button(400, Button::Pwr);
        assert_eq!(badge.screen(), Screen::Listening);

        let mut badge = listing(linked());
        badge.phone(400, FromPhone::PairingCode(Some(482_915)));
        assert_eq!(badge.screen(), Screen::Pairing);
    }

    #[test]
    fn choosing_a_conversation() {
        let mut badge = listing(answered());
        badge.choose(400, 0);
        assert_eq!(drain(&mut badge), [phone(ToPhone::NewConversation)]);
        assert_eq!(badge.screen(), Screen::Home);

        let mut badge = listing(working());
        badge.choose(400, 3);
        assert_eq!(badge.screen(), Screen::Conversations);
        badge.choose(400, 2);
        let select = phone(ToPhone::Select(String::from("b")));
        assert_eq!(drain(&mut badge), [select]);
        assert_eq!(badge.screen(), Screen::Home);
        assert_eq!(badge.view(400).title, "b titre");
        badge.phone(500, answer(1));
        assert_eq!(badge.screen(), Screen::Home);
    }

    #[test]
    fn choosing_cuts_the_voice() {
        let mut badge = listing(answered());
        speak(&mut badge);
        badge.choose(400, 1);
        let select = phone(ToPhone::Select(String::from("a")));
        assert_eq!(drain(&mut badge), [phone(ToPhone::Mute(1)), select]);
        assert_eq!(badge.view(400).text, "");
    }

    #[test]
    fn boot_leaves_a_consulted_screen() {
        let mut badge = listing(linked());
        badge.button(400, Button::Boot);
        assert_eq!(drain(&mut badge), [phone(ToPhone::NewConversation)]);
        assert_eq!(badge.screen(), Screen::Home);

        for mut badge in [listing(answered()), listing(working())] {
            speak(&mut badge);
            badge.button(400, Button::Boot);
            assert_eq!(drain(&mut badge), [phone(ToPhone::Mute(1))]);
            assert_eq!(badge.screen(), Screen::Conversations);
        }

        let mut badge = listing(working());
        badge.button(400, Button::Boot);
        assert_eq!(drain(&mut badge), [phone(ToPhone::Mute(1))]);
        assert_eq!(badge.screen(), Screen::Conversations);
    }

    #[test]
    fn hold_replays_the_answer() {
        let hold = Gesture::Hold(1, 1);
        let mut badge = answered();
        swipe(&mut badge, hold);
        assert_eq!(drain(&mut badge), []);
        badge.phone(
            500,
            FromPhone::Phone {
                name: String::from("Pixel"),
                can_replay: true,
            },
        );
        swipe(&mut badge, hold);
        assert_eq!(drain(&mut badge), [phone(ToPhone::Replay)]);
        assert_eq!(badge.view(1_000).phone_name, "Pixel");

        // A muted answer can be replayed, then cut.
        badge.button(1_100, Button::Boot);
        assert_eq!(drain(&mut badge), [phone(ToPhone::NewConversation)]);
        let mut badge = working();
        badge.button(300, Button::Boot);
        badge.phone(300, answer(1));
        badge.phone(
            300,
            FromPhone::Phone {
                name: String::new(),
                can_replay: true,
            },
        );
        drain(&mut badge);
        swipe(&mut badge, hold);
        assert!(!badge.view(1_000).muted);
        assert_eq!(drain(&mut badge), [phone(ToPhone::Replay)]);
        badge.phone(1_100, FromPhone::Speaking(1, true));
        swipe(&mut badge, hold);
        assert_eq!(drain(&mut badge), []);
        badge.button(1_200, Button::Boot);
        assert_eq!(drain(&mut badge), [phone(ToPhone::Mute(1))]);
    }

    fn confirming() -> Badge {
        let mut badge = with_list(answered());
        swipe(&mut badge, Gesture::Down);
        badge.ask_forget(1_000);
        drain(&mut badge);
        assert!(badge.view(1_000).confirm_forget);
        badge
    }

    #[test]
    fn a_forgotten_phone_leaves_no_replay_and_no_call() {
        let mut badge = confirming();
        let phone = FromPhone::Phone {
            name: String::from("Mac"),
            can_replay: true,
        };
        badge.phone(1_050, phone);
        badge.answer_forget(1_100, true);
        badge.phone(1_200, FromPhone::PairingCode(None));
        assert!(!badge.view(1_200).can_replay);
        badge.tick(1_200 + SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);
    }

    #[test]
    fn forgetting_needs_a_confirmation() {
        let mut badge = confirming();
        badge.button(1_100, Button::Boot);
        swipe(&mut badge, Gesture::Up);
        assert_eq!(drain(&mut badge), []);
        assert_eq!(badge.screen(), Screen::Settings);

        badge.answer_forget(1_200, false);
        assert!(!badge.view(1_200).confirm_forget);
        assert_eq!(drain(&mut badge), []);

        badge.ask_forget(1_300);
        badge.answer_forget(1_400, true);
        assert_eq!(drain(&mut badge), [phone(ToPhone::ForgetPhone)]);
        assert_eq!(badge.screen(), Screen::Pairing);
        assert_eq!(badge.view(1_400).pairing_code, None);
        assert!(badge.view(1_400).conversations.is_empty());
        badge.phone(1_500, FromPhone::PairingCode(None));
        assert_eq!(badge.screen(), Screen::Home);
    }

    #[test]
    fn pwr_abandons_the_confirmation() {
        let mut badge = confirming();
        badge.button(1_100, Button::Pwr);
        assert_eq!(badge.screen(), Screen::Listening);
        assert!(!badge.view(1_100).confirm_forget);
        badge.answer_forget(1_200, true);
        assert_eq!(badge.screen(), Screen::Listening);
    }

    #[test]
    fn sleeps_after_the_call() {
        let mut badge = linked();
        badge.tick(SLEEP_MS - 1);
        assert_eq!(badge.screen(), Screen::Home);
        badge.tick(SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);

        let mut badge = linked();
        swipe(&mut badge, Gesture::Tap(1, 1));
        badge.tick(1_000 + SLEEP_MS - 1);
        assert_eq!(badge.screen(), Screen::Home);
        badge.tick(1_000 + SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);

        for end in [
            FromPhone::CallClosed(1),
            FromPhone::Link(false),
            FromPhone::Failed(1, Failure::ModelFailed),
        ] {
            let mut badge = answered();
            badge.tick(100_000);
            assert_eq!(badge.screen(), Screen::Answer);
            badge.phone(100_000, end);
            badge.tick(100_000 + SLEEP_MS - 1);
            assert_ne!(badge.screen(), Screen::Asleep);
            badge.tick(100_000 + SLEEP_MS);
            assert_eq!(badge.screen(), Screen::Asleep);
        }
    }

    #[test]
    fn never_sleeps_on_usb_or_while_busy() {
        let mut usb = linked();
        usb.set_usb(0, true);
        usb.tick(100_000);
        assert_eq!(usb.screen(), Screen::Home);
        usb.set_usb(100_000, false);
        usb.tick(100_000 + SLEEP_MS - 1);
        assert_eq!(usb.screen(), Screen::Home);
        usb.tick(100_000 + SLEEP_MS);
        assert_eq!(usb.screen(), Screen::Asleep);
        usb.set_usb(200_000, true);
        assert_eq!(usb.screen(), Screen::Home);

        let mut listening = linked();
        listening.button(0, Button::Pwr);
        listening.level(19_000, 0.5);
        listening.tick(30_000);
        assert_eq!(listening.screen(), Screen::Listening);

        let mut busy = working();
        busy.phone(300, FromPhone::CallClosed(1));
        busy.tick(100_000);
        assert_eq!(busy.screen(), Screen::Working);

        let mut pairing = linked();
        pairing.phone(0, FromPhone::PairingCode(Some(482_915)));
        pairing.tick(100_000);
        assert_eq!(pairing.screen(), Screen::Pairing);
    }

    #[test]
    fn a_take_dropped_without_a_phone_opens_no_call() {
        let mut badge = Badge::new(0);
        badge.button(0, Button::Pwr);
        badge.button(100, Button::Pwr);
        badge.tick(100 + SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);
    }

    #[test]
    fn a_replay_is_not_slept_through() {
        let mut badge = answered();
        badge.phone(400, FromPhone::CallClosed(1));
        badge.phone(500, FromPhone::Speaking(1, true));
        badge.tick(100_000);
        assert_eq!(badge.screen(), Screen::Answer);
        badge.phone(100_000, FromPhone::Speaking(1, false));
        badge.tick(100_000 + SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);
    }

    fn asleep() -> Badge {
        let mut badge = with_list(answered());
        let text = String::from("Une question");
        badge.phone(400, FromPhone::Understood(1, text.clone()));
        badge.phone(400, FromPhone::Messages(vec![Message { mine: true, text }]));
        badge.phone(400, FromPhone::CallClosed(1));
        badge.tick(400 + SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);
        drain(&mut badge);
        badge
    }

    #[test]
    fn wakes() {
        let woken: [fn(&mut Badge); 3] = [
            |b| b.button(100_000, Button::Boot),
            |b| b.wake(100_000),
            |b| b.gesture(100_000, &Gesture::Left, BOTH),
        ];
        for wake in woken {
            let mut badge = asleep();
            wake(&mut badge);
            assert_eq!(badge.screen(), Screen::Home);
            assert_eq!(drain(&mut badge), []);
            let view = badge.view(100_000);
            assert_eq!((view.heard, view.text), ("", ""));
            assert!(view.messages.is_empty());
            assert_eq!(view.conversations.len(), 2);
            badge.phone(100_100, answer(1));
            assert_eq!(badge.screen(), Screen::Home);
        }

        let mut badge = asleep();
        badge.button(100_000, Button::Pwr);
        assert_eq!(badge.screen(), Screen::Listening);
    }

    #[test]
    fn the_phone_does_not_wake_the_badge_except_to_pair() {
        let mut badge = asleep();
        badge.phone(100_000, FromPhone::Conversations(vec![conversation("c")]));
        assert_eq!(badge.screen(), Screen::Asleep);
        assert_eq!(badge.view(100_000).conversations.len(), 1);
        badge.phone(100_100, FromPhone::PairingCode(Some(482_915)));
        assert_eq!(badge.screen(), Screen::Pairing);
    }

    #[test]
    fn offline_list() {
        let mut badge = with_list(linked());
        assert!(!badge.view(0).offline);
        badge.phone(400, FromPhone::Link(false));
        swipe(&mut badge, Gesture::Left);
        assert!(badge.view(1_000).offline);
        assert_eq!(badge.view(1_000).conversations.len(), 2);
        badge.choose(1_100, 1);
        badge.choose(1_100, 0);
        assert_eq!(drain(&mut badge), []);
        assert_eq!(badge.screen(), Screen::Conversations);
    }

    #[test]
    fn a_late_answer_stays_on_screen() {
        for late in [
            answer(1),
            FromPhone::Approval(1),
            FromPhone::Failed(1, Failure::ModelFailed),
        ] {
            let mut badge = working();
            badge.phone(300, FromPhone::CallClosed(1));
            badge.phone(30_000, late);
            badge.tick(30_016);
            assert_ne!(badge.screen(), Screen::Asleep);
            badge.tick(30_000 + SLEEP_MS);
            assert_eq!(badge.screen(), Screen::Asleep);
        }
    }

    #[test]
    fn the_end_of_an_old_call_keeps_the_new_one_open() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        badge.button(1_000, Button::Boot);
        badge.button(1_200, Button::Pwr);
        badge.phone(1_300, FromPhone::CallClosed(1));
        badge.level(2_000, 0.5);
        badge.button(3_000, Button::Pwr);
        badge.phone(20_000, answer(2));
        badge.tick(100_000);
        assert_eq!(badge.screen(), Screen::Answer);
        badge.phone(100_000, FromPhone::CallClosed(2));
        badge.tick(100_000 + SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);
    }

    #[test]
    fn a_voice_cut_by_the_link_does_not_keep_awake() {
        let mut badge = answered();
        speak(&mut badge);
        badge.phone(1_000, FromPhone::Link(false));
        badge.phone(5_000, FromPhone::Link(true));
        drain(&mut badge);
        badge.tick(1_000 + SLEEP_MS - 1);
        assert_eq!(badge.screen(), Screen::Answer);
        badge.tick(1_000 + SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);
        // BOOT can still cut a voice that may go on.
        badge.button(20_000, Button::Boot);
        badge.button(20_100, Button::Boot);
        assert_eq!(drain(&mut badge), [phone(ToPhone::Mute(1))]);
    }

    #[test]
    fn a_badge_that_fell_asleep_forgets_nothing() {
        let mut badge = confirming();
        badge.phone(1_000, FromPhone::CallClosed(1));
        badge.answer_forget(1_050 + SLEEP_MS, true);
        assert_eq!(drain(&mut badge), []);
        assert_eq!(badge.screen(), Screen::Asleep);
    }

    #[test]
    fn the_end_of_pairing_counts_for_sleep() {
        let mut badge = linked();
        badge.phone(0, FromPhone::PairingCode(Some(482_915)));
        badge.phone(100_000, FromPhone::PairingCode(None));
        badge.tick(100_000 + SLEEP_MS - 1);
        assert_eq!(badge.screen(), Screen::Home);
        badge.tick(100_000 + SLEEP_MS);
        assert_eq!(badge.screen(), Screen::Asleep);
    }

    #[test]
    fn a_link_that_was_never_there_does_not_close_the_call() {
        let mut badge = Badge::new(0);
        badge.button(0, Button::Pwr);
        badge.level(50, 0.5);
        badge.button(100, Button::Pwr);
        badge.phone(200, FromPhone::Link(false));
        badge.phone(300, FromPhone::Link(true));
        badge.phone(400, answer(1));
        badge.tick(100_000);
        assert_eq!(badge.screen(), Screen::Answer);
    }

    #[test]
    fn replay_needs_the_phone() {
        let mut badge = answered();
        badge.phone(
            400,
            FromPhone::Phone {
                name: String::new(),
                can_replay: true,
            },
        );
        badge.phone(500, FromPhone::Link(false));
        drain(&mut badge);
        swipe(&mut badge, Gesture::Hold(1, 1));
        assert_eq!(drain(&mut badge), []);
    }
}
