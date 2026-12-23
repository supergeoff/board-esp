//! State of the badge: buttons, phone messages, microphone level and time in, effects out.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use super::messages::{Conversation, Failure, FromPhone, Message, ToPhone, Turn};

/// The microphone closes after this long without speech.
pub const SILENCE_MS: u64 = 20_000;
/// A phone that is still unreachable this long after PWR is missing.
pub const PHONE_TIMEOUT_MS: u64 = 10_000;
/// How long "Phrase annulée" stays.
pub const CANCELLED_NOTE_MS: u64 = 3_000;
/// Level from which the microphone hears speech.
pub const SPEECH_LEVEL: f32 = 0.05;

pub(super) const NEW_CONVERSATION: &str = "Nouvelle conversation";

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
pub(crate) struct View<'a> {
    /// The screen of the exchange, which goes on under a consulted one.
    pub main: Screen,
    /// The conversation in use; `None` is a new one.
    pub current: Option<&'a str>,
    pub can_replay: bool,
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
    pub phone_name: &'a str,
    /// The last list received, readable without the phone.
    pub conversations: &'a [Conversation],
    pub messages: &'a [Message],
    /// "Hors ligne".
    pub offline: bool,
    /// "Oublier le téléphone ?".
    pub confirm_forget: bool,
}

pub struct Badge {
    pub(super) screen: Screen,
    effects: VecDeque<Effect>,
    last_turn: Turn,
    /// The turn whose messages still count.
    pub(super) turn: Option<Turn>,
    /// The last turn sent, whose voice may still start, even after a failure.
    pub(super) sent: Option<Turn>,
    /// The turn whose voice is being said, so that a button can cut it.
    pub(super) voice: Option<Turn>,
    /// The voice is heard now, as far as the badge knows: it keeps awake, unlike `voice`,
    /// which stays after a lost link so that a button can still cut it.
    pub(super) saying: bool,
    pub(super) linked: bool,
    opened_ms: u64,
    speech_ms: u64,
    spoken: bool,
    level: f32,
    cancelled_until_ms: u64,
    pub(super) muted: bool,
    title: String,
    pub(super) current: Option<String>,
    heard: String,
    text: String,
    cut: bool,
    pub(super) pairing_code: Option<u32>,
    /// The consulted screen, drawn over `screen`, which keeps going underneath.
    pub(super) browsing: Option<Screen>,
    /// An answer arrived behind the consulted screen.
    pub(super) ready: bool,
    pub(super) forgetting: bool,
    pub(super) asleep: bool,
    pub(super) usb: bool,
    /// From `Start` until the call closes.
    pub(super) call_open: bool,
    /// Last gesture, button, end of call or USB removal: sleep counts from it.
    pub(super) active_ms: u64,
    pub(super) phone_name: String,
    pub(super) can_replay: bool,
    pub(super) conversations: Vec<Conversation>,
    pub(super) messages: Vec<Message>,
}

impl Badge {
    pub fn new(now_ms: u64) -> Badge {
        Badge {
            screen: Screen::Home,
            effects: VecDeque::new(),
            last_turn: 0,
            turn: None,
            sent: None,
            voice: None,
            saying: false,
            linked: false,
            opened_ms: now_ms,
            speech_ms: now_ms,
            spoken: false,
            level: 0.0,
            cancelled_until_ms: 0,
            muted: false,
            title: String::from(NEW_CONVERSATION),
            current: None,
            heard: String::new(),
            text: String::new(),
            cut: false,
            pairing_code: None,
            browsing: None,
            ready: false,
            forgetting: false,
            asleep: false,
            usb: false,
            call_open: false,
            active_ms: now_ms,
            phone_name: String::new(),
            can_replay: false,
            conversations: Vec::new(),
            messages: Vec::new(),
        }
    }

    pub fn button(&mut self, now_ms: u64, button: Button) {
        let was_listening = self.screen == Screen::Listening;
        // BOOT drops an open take even on the frame where the silence would send it.
        if !(was_listening && button == Button::Boot) {
            self.tick(now_ms);
        }
        self.active_ms = now_ms;
        match button {
            Button::Boot if self.asleep => self.wake(now_ms),
            Button::Boot if self.forgetting => {}
            Button::Pwr if self.screen == Screen::Listening => self.close_mic(),
            // This press was meant to close the microphone, which `tick` has just done.
            Button::Pwr if was_listening => {}
            Button::Pwr if self.screen == Screen::Pairing => self.cut_voice(),
            Button::Pwr => self.open_mic(now_ms),
            Button::Boot => self.boot(now_ms),
        }
    }

    pub fn phone(&mut self, now_ms: u64, message: FromPhone) {
        self.tick(now_ms);
        match message {
            FromPhone::Link(linked) => self.link(now_ms, linked),
            FromPhone::PairingCode(code) => self.pairing(now_ms, code),
            FromPhone::Speaking(turn, on) => self.speaking(now_ms, turn, on),
            FromPhone::CallClosed(turn) if turn == self.last_turn => self.call_closed(now_ms),
            of_turn @ (FromPhone::Understood(..)
            | FromPhone::Answer { .. }
            | FromPhone::Approval(_)
            | FromPhone::Failed(..)) => self.progress(now_ms, of_turn),
            data => self.learn(data),
        }
    }

    /// What the phone knows: itself and the conversations.
    fn learn(&mut self, message: FromPhone) {
        match message {
            FromPhone::Phone { name, can_replay } => {
                self.phone_name = name;
                self.can_replay = can_replay;
            }
            FromPhone::Conversations(list) => self.conversations = list,
            FromPhone::Messages(list) => self.messages = list,
            FromPhone::Current { id, title } => self.follow_conversation(id, title),
            _ => {}
        }
    }

    /// How the request of a turn goes. A message of an old turn is ignored.
    fn progress(&mut self, now_ms: u64, message: FromPhone) {
        match message {
            FromPhone::Understood(turn, heard) if self.awaits(turn) => self.heard = heard,
            FromPhone::Answer { turn, text, cut } if self.awaits(turn) => {
                self.active_ms = now_ms;
                self.answer(text, cut);
            }
            FromPhone::Approval(turn) if self.awaits(turn) => {
                self.active_ms = now_ms;
                self.screen = Screen::Approval;
            }
            FromPhone::Failed(turn, failure) if self.turn == Some(turn) => {
                self.failed(now_ms, failure)
            }
            _ => {}
        }
    }

    /// The voice of a turn starts or ends.
    fn speaking(&mut self, now_ms: u64, turn: Turn, on: bool) {
        if on && self.sent == Some(turn) {
            self.voice = Some(turn);
            self.saying = true;
        } else if !on && self.voice == Some(turn) {
            self.drop_voice();
            self.active_ms = now_ms;
        }
    }

    fn call_closed(&mut self, now_ms: u64) {
        self.drop_voice();
        self.end_call(now_ms);
    }

    /// The phone tells which conversation is in use. When it leaves the one whose answer is
    /// shown, outside any exchange, the answer goes too: PWR would not go on with it.
    fn follow_conversation(&mut self, id: Option<String>, title: String) {
        // Naming a new conversation is not leaving it.
        let left = self.current.is_some() && self.current != id;
        let idle = self.voice.is_none() && self.browsing.is_none();
        if left && idle && self.screen == Screen::Answer {
            self.start_over(String::new());
        }
        self.current = id;
        self.title = title;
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
            self.fail(now_ms, Failure::PhoneMissing);
        } else if self.screen == Screen::Listening
            && now_ms.saturating_sub(self.speech_ms) >= SILENCE_MS
        {
            self.close_mic();
        }
        self.sleep_when_due(now_ms);
    }

    pub fn take_effect(&mut self) -> Option<Effect> {
        self.effects.pop_front()
    }

    /// The visible screen.
    pub fn screen(&self) -> Screen {
        if self.asleep {
            Screen::Asleep
        } else {
            self.browsing.unwrap_or(self.screen)
        }
    }

    pub(crate) fn view(&self, now_ms: u64) -> View<'_> {
        let listening = self.screen == Screen::Listening;
        View {
            main: self.screen,
            current: self.current.as_deref(),
            can_replay: self.can_replay,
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
            speaking: self.voice.is_some(),
            pairing_code: self.pairing_code,
            phone_name: &self.phone_name,
            conversations: &self.conversations,
            messages: &self.messages,
            offline: !self.linked,
            confirm_forget: self.forgetting,
        }
    }

    pub(super) fn send(&mut self, message: ToPhone) {
        self.effects.push_back(Effect::Phone(message));
    }

    /// A message of this turn counts, once the microphone is closed.
    fn awaits(&self, turn: Turn) -> bool {
        self.turn == Some(turn) && self.screen != Screen::Listening
    }

    /// Forgets the previous exchange: its messages no longer count.
    pub(super) fn end_turn(&mut self) {
        self.turn = None;
        self.muted = false;
        self.cancelled_until_ms = 0;
    }

    fn open_mic(&mut self, now_ms: u64) {
        self.cut_voice();
        self.sent = None;
        self.end_turn();
        self.asleep = false;
        self.leave_browsing();
        self.call_open = true;
        self.last_turn += 1;
        self.turn = Some(self.last_turn);
        self.opened_ms = now_ms;
        self.speech_ms = now_ms;
        self.spoken = false;
        self.level = 0.0;
        self.clear_exchange();
        self.screen = Screen::Listening;
        self.effects.push_back(Effect::Beep);
        self.send(ToPhone::Start(self.last_turn));
    }

    fn close_mic(&mut self) {
        match self.turn {
            Some(turn) if self.spoken => {
                self.send(ToPhone::Send(turn));
                self.sent = Some(turn);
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
        self.sent = None;
        self.end_turn();
        // Without a phone there is no call, and nothing would ever close it.
        self.call_open &= self.linked;
    }

    fn boot(&mut self, now_ms: u64) {
        match self.screen {
            Screen::Pairing => self.cut_voice(),
            Screen::Listening => {
                self.discard();
                self.cancelled_until_ms = now_ms.saturating_add(CANCELLED_NOTE_MS);
                self.screen = Screen::Home;
            }
            _ if self.voice.is_some() => self.mute(),
            Screen::Working if self.muted => {}
            Screen::Working => self.mute(),
            _ => self.new_conversation(),
        }
    }

    fn drop_voice(&mut self) -> Option<Turn> {
        self.saying = false;
        self.voice.take()
    }

    pub(super) fn cut_voice(&mut self) {
        if let Some(turn) = self.drop_voice() {
            self.send(ToPhone::Mute(turn));
        }
    }

    /// Cuts the voice being said, or else mutes the awaited one ahead of time.
    fn mute(&mut self) {
        if let Some(turn) = self.drop_voice().or(self.turn) {
            self.send(ToPhone::Mute(turn));
        }
        self.sent = None;
        self.muted = self.turn.is_some();
    }

    pub(super) fn new_conversation(&mut self) {
        self.start_over(String::from(NEW_CONVERSATION));
        self.send(ToPhone::NewConversation);
    }

    /// Home on another conversation, with nothing of the previous one.
    pub(super) fn start_over(&mut self, title: String) {
        self.sent = None;
        self.end_turn();
        self.title = title;
        self.current = None;
        self.clear_exchange();
        self.messages.clear();
        self.leave_browsing();
        self.screen = Screen::Home;
    }

    pub(super) fn clear_exchange(&mut self) {
        self.heard.clear();
        self.text.clear();
        self.cut = false;
    }

    fn answer(&mut self, text: String, cut: bool) {
        self.text = text;
        self.cut = cut;
        self.ready = self.browsing.is_some();
        self.screen = Screen::Answer;
    }

    fn fail(&mut self, now_ms: u64, failure: Failure) {
        // Even without a call, the failure stays long enough to be read.
        self.call_open = false;
        self.active_ms = now_ms;
        self.end_turn();
        self.screen = Screen::Failure(failure);
    }

    /// The phone gave up. An open microphone closes first.
    fn failed(&mut self, now_ms: u64, failure: Failure) {
        if self.screen == Screen::Listening {
            self.discard();
        }
        self.fail(now_ms, failure);
    }

    /// Losing the link ends the call. A link that was never there waits for the timeout in `tick`.
    fn link(&mut self, now_ms: u64, linked: bool) {
        let lost = self.linked && !linked;
        self.linked = linked;
        if !lost {
            return;
        }
        self.end_call(now_ms);
        if core::mem::take(&mut self.saying) {
            self.active_ms = now_ms;
        }
        match self.screen {
            Screen::Listening | Screen::Working | Screen::Approval => {
                self.failed(now_ms, Failure::LinkLost)
            }
            _ => {}
        }
    }

    fn pairing(&mut self, now_ms: u64, code: Option<u32>) {
        self.pairing_code = code;
        if code.is_some() {
            if self.screen == Screen::Listening {
                self.discard();
            }
            self.end_turn();
            self.end_call(now_ms);
            self.asleep = false;
            self.leave_browsing();
            self.screen = Screen::Pairing;
        } else if self.screen == Screen::Pairing {
            self.active_ms = now_ms;
            self.screen = Screen::Home;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use alloc::vec::Vec;

    pub(crate) fn drain(badge: &mut Badge) -> Vec<Effect> {
        core::iter::from_fn(|| badge.take_effect()).collect()
    }

    pub(crate) fn linked() -> Badge {
        let mut badge = Badge::new(0);
        badge.phone(0, FromPhone::Link(true));
        badge
    }

    /// Take 1 opened, spoken and sent.
    pub(crate) fn working() -> Badge {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        badge.level(100, 0.5);
        badge.button(200, Button::Pwr);
        drain(&mut badge);
        badge
    }

    pub(crate) fn answer(turn: Turn) -> FromPhone {
        let text = String::from("Oui.");
        FromPhone::Answer {
            turn,
            text,
            cut: false,
        }
    }

    pub(crate) fn answered() -> Badge {
        let mut badge = working();
        badge.phone(300, answer(1));
        badge
    }

    fn mute() -> Effect {
        Effect::Phone(ToPhone::Mute(1))
    }

    #[test]
    fn a_new_badge_shows_nothing_left_over() {
        let badge = Badge::new(0);
        let view = badge.view(0);
        assert!(!view.cancelled && !view.muted && !view.cut && !view.confirm_forget);
        assert_eq!(view.listening_ms, 0);
    }

    #[test]
    fn a_take_opened_at_the_first_instant_is_not_shown_as_cancelled() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        assert!(!badge.view(0).cancelled);
    }

    #[test]
    fn the_end_of_another_voice_does_not_end_this_one() {
        let mut badge = answered();
        badge.phone(400, FromPhone::Speaking(1, true));
        badge.phone(500, FromPhone::Speaking(99, false));
        assert!(badge.view(500).speaking);
        badge.phone(600, FromPhone::Speaking(99, true));
        assert!(badge.view(600).speaking);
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
        assert_eq!(silent.screen(), Screen::Home);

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
    fn boot_on_the_frame_of_the_silence_drops_the_phrase() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        badge.level(5_000, 0.5);
        drain(&mut badge);
        badge.button(5_000 + SILENCE_MS, Button::Boot);
        assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::Discard(1))]);
        assert_eq!(badge.screen(), Screen::Home);
        assert!(badge.view(5_000 + SILENCE_MS).cancelled);
    }

    fn current(id: Option<&str>) -> FromPhone {
        FromPhone::Current {
            id: id.map(String::from),
            title: String::from("Titre"),
        }
    }

    /// Take 1 answered in conversation `id`, the badge plugged in.
    fn answered_in(id: Option<&str>) -> Badge {
        let mut badge = linked();
        badge.set_usb(0, true);
        badge.phone(0, current(id));
        badge.button(0, Button::Pwr);
        badge.level(100, 0.5);
        badge.button(200, Button::Pwr);
        badge.phone(300, answer(1));
        drain(&mut badge);
        badge
    }

    #[test]
    fn an_answer_goes_with_the_conversation_the_phone_leaves() {
        for next in [None, Some("b")] {
            let mut badge = answered_in(Some("a"));
            badge.phone(600_000, current(next));
            assert_eq!(badge.screen(), Screen::Home);
            let view = badge.view(600_000);
            assert_eq!((view.current, view.title, view.text), (next, "Titre", ""));
            assert_eq!(drain(&mut badge), []);
        }
    }

    #[test]
    fn naming_the_conversation_of_the_exchange_keeps_the_answer() {
        for (before, after) in [(None, Some("n1")), (Some("a"), Some("a")), (None, None)] {
            let mut badge = answered_in(before);
            badge.phone(400, current(after));
            assert_eq!(badge.screen(), Screen::Answer);
            let view = badge.view(400);
            assert_eq!(
                (view.current, view.title, view.text),
                (after, "Titre", "Oui.")
            );
        }
    }

    #[test]
    fn another_conversation_does_not_interrupt_an_exchange() {
        let mut speaking = answered_in(Some("a"));
        speak(&mut speaking);
        speaking.phone(400, current(None));
        assert_eq!(speaking.screen(), Screen::Answer);

        let mut consulting = answered_in(Some("a"));
        consulting.browsing = Some(Screen::Settings);
        consulting.phone(400, current(None));
        assert_eq!(consulting.screen(), Screen::Settings);
        assert_eq!(consulting.view(400).text, "Oui.");
    }

    #[test]
    fn only_the_start_of_the_sent_turn_makes_a_voice() {
        for message in [FromPhone::Speaking(0, true), FromPhone::Speaking(1, false)] {
            let mut badge = answered();
            badge.phone(400, message);
            assert!(!badge.view(400).speaking);
            badge.button(500, Button::Boot);
            let new = Effect::Phone(ToPhone::NewConversation);
            assert_eq!(drain(&mut badge), [new]);
        }
    }

    #[test]
    fn a_button_applies_the_deadlines_that_passed_first() {
        // The phone is missing: PWR on that very frame does not send the phrase.
        let mut listening = Badge::new(0);
        listening.button(0, Button::Pwr);
        listening.level(100, 0.5);
        drain(&mut listening);
        listening.button(PHONE_TIMEOUT_MS, Button::Pwr);
        assert_eq!(drain(&mut listening), [Effect::Phone(ToPhone::Discard(1))]);
        assert_eq!(listening.screen(), Screen::Failure(Failure::PhoneMissing));

        // BOOT then starts over from the failure instead of muting the request.
        let mut waiting = Badge::new(0);
        waiting.button(0, Button::Pwr);
        waiting.level(100, 0.5);
        waiting.button(200, Button::Pwr);
        drain(&mut waiting);
        waiting.button(PHONE_TIMEOUT_MS, Button::Boot);
        assert_eq!(
            drain(&mut waiting),
            [
                Effect::Phone(ToPhone::Discard(1)),
                Effect::Phone(ToPhone::NewConversation)
            ]
        );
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
        badge.tick(25_000);
        assert_eq!(drain(&mut badge), []);
        assert_eq!(badge.screen(), Screen::Failure(Failure::PhoneMissing));

        let mut listening = Badge::new(0);
        listening.button(0, Button::Pwr);
        drain(&mut listening);
        listening.tick(PHONE_TIMEOUT_MS);
        assert_eq!(listening.screen(), Screen::Failure(Failure::PhoneMissing));
        assert_eq!(drain(&mut listening), [Effect::Phone(ToPhone::Discard(1))]);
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

    pub(crate) fn speak(badge: &mut Badge) {
        badge.phone(300, FromPhone::Speaking(1, true));
    }

    fn model_failed(badge: &mut Badge) {
        badge.phone(400, FromPhone::Failed(1, Failure::ModelFailed));
    }

    /// Take 1 whose voice goes on after its failure.
    fn speaking_after_failure(speaking_first: bool) -> Badge {
        let mut badge = working();
        if speaking_first {
            speak(&mut badge);
            model_failed(&mut badge);
        } else {
            model_failed(&mut badge);
            speak(&mut badge);
        }
        drain(&mut badge);
        badge
    }

    #[test]
    fn pwr_cuts_a_voice_that_outlives_the_failure() {
        for speaking_first in [true, false] {
            let mut badge = speaking_after_failure(speaking_first);
            badge.button(500, Button::Pwr);
            let start = Effect::Phone(ToPhone::Start(2));
            assert_eq!(drain(&mut badge), [mute(), Effect::Beep, start]);
        }
    }

    #[test]
    fn boot_cuts_a_voice_that_outlives_the_failure() {
        for speaking_first in [true, false] {
            let mut badge = speaking_after_failure(speaking_first);
            let screen = badge.screen();
            badge.button(500, Button::Boot);
            assert_eq!(drain(&mut badge), [mute()]);
            assert_eq!(badge.screen(), screen);
            badge.button(600, Button::Boot);
            let new = Effect::Phone(ToPhone::NewConversation);
            assert_eq!(drain(&mut badge), [new]);
        }
    }

    #[test]
    fn a_lost_link_does_not_forget_the_voice() {
        let mut badge = answered();
        speak(&mut badge);
        badge.phone(400, FromPhone::Link(false));
        badge.phone(500, FromPhone::Link(true));
        badge.button(600, Button::Boot);
        assert_eq!(drain(&mut badge), [mute()]);
    }

    #[test]
    fn a_voice_that_ended_is_not_cut() {
        for end in [FromPhone::Speaking(1, false), FromPhone::CallClosed(1)] {
            let mut badge = answered();
            speak(&mut badge);
            badge.phone(400, end);
            badge.button(500, Button::Boot);
            let new = Effect::Phone(ToPhone::NewConversation);
            assert_eq!(drain(&mut badge), [new]);
        }
    }

    #[test]
    fn pwr_does_nothing_while_pairing_but_cuts_the_voice() {
        for button in [Button::Pwr, Button::Boot] {
            let mut badge = answered();
            speak(&mut badge);
            badge.phone(400, FromPhone::PairingCode(Some(482_915)));
            badge.button(500, button);
            assert_eq!(drain(&mut badge), [mute()]);
            badge.button(600, button);
            assert_eq!(drain(&mut badge), []);
            assert_eq!(badge.screen(), Screen::Pairing);
        }
    }

    #[test]
    fn a_failure_while_listening_drops_the_take() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        drain(&mut badge);
        badge.phone(100, FromPhone::Failed(1, Failure::VoiceUnavailable));
        assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::Discard(1))]);
        assert_eq!(badge.screen(), Screen::Failure(Failure::VoiceUnavailable));
    }

    #[test]
    fn a_new_conversation_shows_nothing_of_the_old_one() {
        let mut badge = working();
        badge.phone(300, FromPhone::Understood(1, String::from("Une question")));
        let text = String::from("Oui.");
        let (turn, cut) = (1, true);
        badge.phone(400, FromPhone::Answer { turn, text, cut });
        badge.button(500, Button::Boot);
        let view = badge.view(500);
        assert_eq!((view.heard, view.text, view.cut), ("", "", false));
    }

    #[test]
    fn pwr_on_a_mic_that_just_closed_does_not_reopen_it() {
        let mut badge = linked();
        badge.button(0, Button::Pwr);
        badge.level(5_000, 0.5);
        drain(&mut badge);
        badge.button(5_000 + SILENCE_MS, Button::Pwr);
        assert_eq!(drain(&mut badge), [Effect::Phone(ToPhone::Send(1))]);
        assert_eq!(badge.screen(), Screen::Working);
    }

    #[test]
    fn a_link_lost_while_listening_or_waiting_for_approval() {
        let mut listening = linked();
        listening.button(0, Button::Pwr);
        drain(&mut listening);
        listening.phone(100, FromPhone::Link(false));
        assert_eq!(listening.screen(), Screen::Failure(Failure::LinkLost));
        assert_eq!(drain(&mut listening), [Effect::Phone(ToPhone::Discard(1))]);

        let mut approval = working();
        approval.phone(300, FromPhone::Approval(1));
        approval.phone(400, FromPhone::Link(false));
        assert_eq!(approval.screen(), Screen::Failure(Failure::LinkLost));
    }

    #[test]
    fn buttons_in_the_same_millisecond() {
        for (speech, sequence) in (0..16).flat_map(|s| [(false, s), (true, s)]) {
            let case = std::format!("{sequence:04b}, speech {speech}");
            let mut badge = linked();
            let press = |badge: &mut Badge, button| {
                badge.button(0, button);
                if speech {
                    badge.level(0, 0.5);
                }
            };
            for n in 0..4 {
                let boot = sequence & (1 << n) != 0;
                press(&mut badge, if boot { Button::Boot } else { Button::Pwr });
            }
            press(&mut badge, Button::Pwr);
            if badge.screen() != Screen::Listening {
                press(&mut badge, Button::Pwr);
            }
            assert_eq!(badge.screen(), Screen::Listening, "{case}");
            press(&mut badge, Button::Pwr);

            let mut open = None;
            for effect in drain(&mut badge) {
                match effect {
                    Effect::Phone(ToPhone::Start(turn)) => {
                        assert_eq!(open.replace(turn), None, "{case}");
                    }
                    Effect::Phone(ToPhone::Send(turn)) => {
                        assert!(speech, "{case}");
                        assert_eq!(open.take(), Some(turn), "{case}");
                    }
                    Effect::Phone(ToPhone::Discard(turn)) => {
                        assert_eq!(open.take(), Some(turn), "{case}");
                    }
                    _ => {}
                }
            }
            assert_eq!(open, None, "{case}");
        }
    }
}
