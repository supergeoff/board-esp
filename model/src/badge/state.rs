//! State of the badge: buttons, phone messages, microphone level and time in, effects out.

use alloc::collections::VecDeque;
use alloc::string::String;

use super::messages::{Failure, FromPhone, ToPhone, Turn};

/// The microphone closes after this long without speech.
pub const SILENCE_MS: u64 = 20_000;
/// A phone that is still unreachable this long after PWR is missing.
pub const PHONE_TIMEOUT_MS: u64 = 10_000;
/// How long "Phrase annulée" stays.
pub const CANCELLED_NOTE_MS: u64 = 3_000;
/// Level from which the microphone hears speech.
pub const SPEECH_LEVEL: f32 = 0.05;

const NEW_CONVERSATION: &str = "Nouvelle conversation";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Pwr,
    Boot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Phone(ToPhone),
    Beep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Home,
    Listening,
    Working,
    Answer,
    Failure(Failure),
    Approval,
    Pairing,
    Conversations,
    Messages,
    Settings,
    Asleep,
}

/// What the scene draws.
#[allow(dead_code)] // The scene reads it next.
pub(crate) struct View<'a> {
    pub title: &'a str,
    /// The phrase as the phone understood it.
    pub heard: &'a str,
    pub text: &'a str,
    /// The answer goes on in the chat.
    pub cut: bool,
    pub level: f32,
    pub listening_ms: u64,
    /// "Phrase annulée".
    pub cancelled: bool,
    /// "Sans la voix".
    pub muted: bool,
    pub speaking: bool,
    pub pairing_code: Option<u32>,
}

pub struct Badge {
    screen: Screen,
    effects: VecDeque<Effect>,
    last_turn: Turn,
    /// The turn whose messages still count.
    turn: Option<Turn>,
    linked: bool,
    opened_ms: u64,
    speech_ms: u64,
    spoken: bool,
    level: f32,
    cancelled_until_ms: u64,
    muted: bool,
    speaking: bool,
    title: String,
    heard: String,
    text: String,
    cut: bool,
    pairing_code: Option<u32>,
}

impl Badge {
    pub fn new(now_ms: u64) -> Badge {
        Badge {
            screen: Screen::Home,
            effects: VecDeque::new(),
            last_turn: 0,
            turn: None,
            linked: false,
            opened_ms: now_ms,
            speech_ms: now_ms,
            spoken: false,
            level: 0.0,
            cancelled_until_ms: 0,
            muted: false,
            speaking: false,
            title: String::from(NEW_CONVERSATION),
            heard: String::new(),
            text: String::new(),
            cut: false,
            pairing_code: None,
        }
    }

    pub fn button(&mut self, now_ms: u64, button: Button) {
        self.tick(now_ms);
        match button {
            Button::Pwr if self.screen == Screen::Listening => self.close_mic(),
            Button::Pwr => self.open_mic(now_ms),
            Button::Boot => self.boot(now_ms),
        }
    }

    pub fn phone(&mut self, now_ms: u64, message: FromPhone) {
        self.tick(now_ms);
        match message {
            FromPhone::Link(linked) => self.link(linked),
            FromPhone::Current { title, .. } => self.title = title,
            FromPhone::Understood(turn, heard) if self.awaits(turn) => self.heard = heard,
            FromPhone::Answer { turn, text, cut } if self.awaits(turn) => self.answer(text, cut),
            FromPhone::Speaking(turn, on) if self.awaits(turn) => self.speaking = on && !self.muted,
            FromPhone::Approval(turn) if self.awaits(turn) => self.screen = Screen::Approval,
            FromPhone::Failed(turn, failure) if self.turn == Some(turn) => self.fail(failure),
            FromPhone::CallClosed => self.speaking = false,
            FromPhone::PairingCode(code) => self.pairing(code),
            _ => {}
        }
    }

    /// Microphone level, from 0.0 to 1.0.
    pub fn level(&mut self, now_ms: u64, level: f32) {
        self.tick(now_ms);
        if self.screen != Screen::Listening {
            return;
        }
        self.level = level;
        if level >= SPEECH_LEVEL {
            self.spoken = true;
            self.speech_ms = now_ms;
        }
    }

    pub fn tick(&mut self, now_ms: u64) {
        let waiting = matches!(self.screen, Screen::Listening | Screen::Working);
        if waiting && !self.linked && now_ms.saturating_sub(self.opened_ms) >= PHONE_TIMEOUT_MS {
            self.discard();
            self.fail(Failure::PhoneMissing);
        } else if self.screen == Screen::Listening
            && now_ms.saturating_sub(self.speech_ms) >= SILENCE_MS
        {
            self.close_mic();
        }
    }

    pub fn take_effect(&mut self) -> Option<Effect> {
        self.effects.pop_front()
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    #[allow(dead_code)] // The scene reads it next.
    pub(crate) fn view(&self, now_ms: u64) -> View<'_> {
        let listening = self.screen == Screen::Listening;
        View {
            title: &self.title,
            heard: &self.heard,
            text: &self.text,
            cut: self.cut,
            level: if listening { self.level } else { 0.0 },
            listening_ms: if listening {
                now_ms.saturating_sub(self.opened_ms)
            } else {
                0
            },
            cancelled: now_ms < self.cancelled_until_ms,
            muted: self.muted,
            speaking: self.speaking,
            pairing_code: self.pairing_code,
        }
    }

    fn send(&mut self, message: ToPhone) {
        self.effects.push_back(Effect::Phone(message));
    }

    /// A message of this turn counts, once the microphone is closed.
    fn awaits(&self, turn: Turn) -> bool {
        self.turn == Some(turn) && self.screen != Screen::Listening
    }

    /// Forgets the previous exchange: its messages no longer count.
    fn end_turn(&mut self) {
        self.turn = None;
        self.muted = false;
        self.speaking = false;
        self.cancelled_until_ms = 0;
    }

    fn open_mic(&mut self, now_ms: u64) {
        if let (true, Some(turn)) = (self.speaking, self.turn) {
            self.send(ToPhone::Mute(turn));
        }
        self.end_turn();
        self.last_turn += 1;
        self.turn = Some(self.last_turn);
        self.opened_ms = now_ms;
        self.speech_ms = now_ms;
        self.spoken = false;
        self.level = 0.0;
        self.heard.clear();
        self.text.clear();
        self.cut = false;
        self.screen = Screen::Listening;
        self.effects.push_back(Effect::Beep);
        self.send(ToPhone::Start(self.last_turn));
    }

    fn close_mic(&mut self) {
        match self.turn {
            Some(turn) if self.spoken => {
                self.send(ToPhone::Send(turn));
                self.screen = Screen::Working;
            }
            _ => {
                self.discard();
                self.screen = Screen::Home;
            }
        }
    }

    fn discard(&mut self) {
        if let Some(turn) = self.turn {
            self.send(ToPhone::Discard(turn));
        }
        self.end_turn();
    }

    fn boot(&mut self, now_ms: u64) {
        match self.screen {
            Screen::Pairing => {}
            Screen::Listening => {
                self.discard();
                self.cancelled_until_ms = now_ms.saturating_add(CANCELLED_NOTE_MS);
                self.screen = Screen::Home;
            }
            Screen::Working if self.muted => {}
            Screen::Working => self.mute(),
            _ if self.speaking => self.mute(),
            _ => self.new_conversation(),
        }
    }

    fn mute(&mut self) {
        if let Some(turn) = self.turn {
            self.send(ToPhone::Mute(turn));
        }
        self.muted = true;
        self.speaking = false;
    }

    fn new_conversation(&mut self) {
        self.end_turn();
        self.title = String::from(NEW_CONVERSATION);
        self.screen = Screen::Home;
        self.send(ToPhone::NewConversation);
    }

    fn answer(&mut self, text: String, cut: bool) {
        self.text = text;
        self.cut = cut;
        self.screen = Screen::Answer;
    }

    fn fail(&mut self, failure: Failure) {
        self.end_turn();
        self.screen = Screen::Failure(failure);
    }

    /// Losing the link ends the call. A link that was never there waits for the timeout in `tick`.
    fn link(&mut self, linked: bool) {
        let lost = self.linked && !linked;
        self.linked = linked;
        if !lost {
            return;
        }
        self.speaking = false;
        match self.screen {
            Screen::Listening => {
                self.discard();
                self.fail(Failure::LinkLost);
            }
            Screen::Working | Screen::Approval => self.fail(Failure::LinkLost),
            _ => {}
        }
    }

    fn pairing(&mut self, code: Option<u32>) {
        self.pairing_code = code;
        if code.is_some() {
            if self.screen == Screen::Listening {
                self.discard();
            }
            self.end_turn();
            self.screen = Screen::Pairing;
        } else if self.screen == Screen::Pairing {
            self.screen = Screen::Home;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn drain(badge: &mut Badge) -> Vec<Effect> {
        core::iter::from_fn(|| badge.take_effect()).collect()
    }

    fn linked() -> Badge {
        let mut badge = Badge::new(0);
        badge.phone(0, FromPhone::Link(true));
        badge
    }

    /// Take 1 opened, spoken and sent.
    fn working() -> Badge {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        badge.level(100, 0.5);
        badge.button(200, Button::Pwr);
        drain(&mut badge);
        badge
    }

    fn answer(turn: Turn) -> FromPhone {
        let text = String::from("Oui.");
        FromPhone::Answer {
            turn,
            text,
            cut: false,
        }
    }

    fn answered() -> Badge {
        let mut badge = working();
        badge.phone(300, answer(1));
        badge
    }

    fn mute() -> Effect {
        Effect::Phone(ToPhone::Mute(1))
    }

    #[test]
    fn pwr_opens_then_sends() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        assert_eq!(badge.screen(), Screen::Listening);
        assert_eq!(
            drain(&mut badge),
            [Effect::Beep, Effect::Phone(ToPhone::Start(1))]
        );
        badge.level(500, SPEECH_LEVEL);
        assert_eq!(badge.view(700).level, SPEECH_LEVEL);
        assert_eq!(badge.view(700).listening_ms, 700);
        badge.button(900, Button::Pwr);
        assert_eq!(badge.screen(), Screen::Working);
        assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::Send(1))]);
    }

    #[test]
    fn a_silent_take_is_not_sent() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        drain(&mut badge);
        badge.level(10, SPEECH_LEVEL - 0.01);
        badge.button(20, Button::Pwr);
        assert_eq!(badge.screen(), Screen::Home);
        assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::Discard(1))]);
    }

    #[test]
    fn boot_discards_the_phrase() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        badge.level(100, 0.5);
        drain(&mut badge);
        badge.button(1_000, Button::Boot);
        assert_eq!(badge.screen(), Screen::Home);
        assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::Discard(1))]);
        assert!(badge.view(1_000 + CANCELLED_NOTE_MS - 1).cancelled);
        assert!(!badge.view(1_000 + CANCELLED_NOTE_MS).cancelled);
        badge.phone(1_100, answer(1));
        assert_eq!(badge.screen(), Screen::Home);
    }

    #[test]
    fn boot_mutes_the_coming_answer() {
        let mut badge = working();
        badge.button(300, Button::Boot);
        assert_eq!(drain(&mut badge), [mute()]);
        assert_eq!(badge.screen(), Screen::Working);
        assert!(badge.view(300).muted);
        badge.button(400, Button::Boot);
        assert_eq!(drain(&mut badge), []);
        badge.phone(500, answer(1));
        badge.phone(500, FromPhone::Speaking(1, true));
        assert_eq!(badge.screen(), Screen::Answer);
        assert_eq!(badge.view(500).text, "Oui.");
        assert!(!badge.view(500).speaking);
    }

    #[test]
    fn boot_cuts_the_voice_then_starts_over() {
        let mut badge = answered();
        badge.phone(400, FromPhone::Speaking(1, true));
        badge.button(500, Button::Boot);
        assert_eq!(drain(&mut badge), [mute()]);
        assert_eq!(badge.screen(), Screen::Answer);
        badge.button(600, Button::Boot);
        assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::NewConversation)]);
        assert_eq!(badge.screen(), Screen::Home);
        assert_eq!(badge.view(600).title, "Nouvelle conversation");
        badge.phone(700, answer(1));
        assert_eq!(badge.screen(), Screen::Home);
    }

    #[test]
    fn boot_starts_over_from_any_idle_screen() {
        let mut failed = working();
        failed.phone(300, FromPhone::Failed(1, Failure::NoNetwork));
        let mut approval = working();
        approval.phone(300, FromPhone::Approval(1));
        assert_eq!(approval.screen(), Screen::Approval);

        for mut badge in [linked(), failed, approval] {
            badge.button(400, Button::Boot);
            assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::NewConversation)]);
            assert_eq!(badge.screen(), Screen::Home);
        }
    }

    #[test]
    fn boot_does_nothing_while_pairing() {
        let mut badge = linked();
        badge.phone(0, FromPhone::PairingCode(Some(482_915)));
        assert_eq!(badge.screen(), Screen::Pairing);
        badge.button(100, Button::Boot);
        assert_eq!(drain(&mut badge), []);
        assert_eq!(badge.screen(), Screen::Pairing);
        badge.phone(200, FromPhone::PairingCode(None));
        assert_eq!(badge.screen(), Screen::Home);
    }

    #[test]
    fn pwr_interrupts_the_answer() {
        let mut badge = answered();
        badge.phone(400, FromPhone::Speaking(1, true));
        badge.button(500, Button::Pwr);
        let start = Effect::Phone(ToPhone::Start(2));
        assert_eq!(drain(&mut badge), [mute(), Effect::Beep, start]);
        assert_eq!(badge.screen(), Screen::Listening);
    }

    #[test]
    fn forgotten_mic_closes() {
        let mut silent = linked();
        silent.button(0, Button::Pwr);
        drain(&mut silent);
        silent.tick(SILENCE_MS - 1);
        assert_eq!(silent.screen(), Screen::Listening);
        silent.tick(SILENCE_MS);
        assert_eq!(drain(&mut silent), [Effect::Phone(ToPhone::Discard(1))]);

        let mut spoken = linked();
        spoken.button(0, Button::Pwr);
        spoken.level(5_000, 0.5);
        drain(&mut spoken);
        spoken.tick(5_000 + SILENCE_MS - 1);
        assert_eq!(spoken.screen(), Screen::Listening);
        spoken.tick(5_000 + SILENCE_MS);
        assert_eq!(drain(&mut spoken), [Effect::Phone(ToPhone::Send(1))]);
        assert_eq!(spoken.screen(), Screen::Working);
    }

    #[test]
    fn missing_phone_drops_the_phrase() {
        let mut badge = Badge::new(0);
        badge.button(1_000, Button::Pwr);
        badge.level(2_000, 0.5);
        badge.button(3_000, Button::Pwr);
        drain(&mut badge);
        badge.tick(1_000 + PHONE_TIMEOUT_MS - 1);
        assert_eq!(badge.screen(), Screen::Working);
        badge.tick(1_000 + PHONE_TIMEOUT_MS);
        assert_eq!(badge.screen(), Screen::Failure(Failure::PhoneMissing));
        assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::Discard(1))]);
        badge.phone(20_000, FromPhone::Link(true));
        badge.tick(30_000);
        assert_eq!(drain(&mut badge), []);
        assert_eq!(badge.screen(), Screen::Failure(Failure::PhoneMissing));
    }

    #[test]
    fn a_link_in_time_keeps_the_phrase() {
        let mut badge = Badge::new(0);
        badge.button(0, Button::Pwr);
        badge.phone(PHONE_TIMEOUT_MS - 1, FromPhone::Link(true));
        badge.tick(PHONE_TIMEOUT_MS);
        assert_eq!(badge.screen(), Screen::Listening);
    }

    #[test]
    fn lost_link_is_shown() {
        let mut badge = working();
        badge.phone(300, FromPhone::Link(false));
        assert_eq!(badge.screen(), Screen::Failure(Failure::LinkLost));
    }

    #[test]
    fn stale_turns_are_ignored() {
        let mut badge = working();
        badge.button(300, Button::Pwr);
        badge.level(400, 0.5);
        badge.button(500, Button::Pwr);
        drain(&mut badge);
        for message in [
            FromPhone::Understood(1, String::from("ancien")),
            answer(1),
            FromPhone::Failed(1, Failure::ModelFailed),
            FromPhone::Speaking(1, true),
            FromPhone::Approval(1),
        ] {
            badge.phone(600, message);
        }
        let view = badge.view(600);
        assert_eq!(badge.screen(), Screen::Working);
        assert_eq!((view.heard, view.text, view.speaking), ("", "", false));
        badge.phone(700, FromPhone::Understood(2, String::from("neuf")));
        assert_eq!(badge.view(700).heard, "neuf");
    }

    #[test]
    fn buttons_in_the_same_millisecond() {
        for sequence in 0..16 {
            let mut badge = linked();
            for press in 0..4 {
                let boot = sequence & (1 << press) != 0;
                badge.button(0, if boot { Button::Boot } else { Button::Pwr });
            }
            let sent = |effect: &Effect| matches!(effect, Effect::Phone(ToPhone::Send(_)));
            assert!(!drain(&mut badge).iter().any(sent), "{sequence:04b}");
            badge.button(0, Button::Pwr);
            if badge.screen() != Screen::Listening {
                badge.button(0, Button::Pwr);
            }
            assert_eq!(badge.screen(), Screen::Listening, "{sequence:04b}");
        }
    }
}
