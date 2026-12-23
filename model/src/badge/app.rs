//! Links the badge state to its scene: touches and buttons in, effects out.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use log::error;
use slint::{
    ComponentHandle, ModelRc, PhysicalSize, PlatformError, SharedString, VecModel, Window,
};

use super::browse::ScrollEdge;
use super::gesture::{Gesture, Recognizer};
use super::messages::{Conversation, Failure, FromPhone, Message};
use super::state::{Badge, Button, Effect, Screen, View};
use super::text::{printable, title};
use crate::app::dispatch_touch;
use crate::touch;

mod ui {
    include!(concat!(env!("OUT_DIR"), "/badge.rs"));
}
pub use ui::{BadgeScene, ConversationRow, Fault, MessageRow, Page};

/// Side of the round screen, in pixels.
const SIZE: u32 = 466;
/// A content this close to an end is at that end.
const EDGE_PX: f32 = 3.0;

/// A touch on a line or a button of the scene.
enum Action {
    Choose(usize),
    AskForget,
    AnswerForget(bool),
}

/// What the finger touches, from its press to its release.
struct Press {
    edge: ScrollEdge,
    scroll: f32,
}

/// What the scene draws now, to redraw and to scroll back only when it changes.
#[derive(Default)]
struct Shown {
    screen: Option<(Screen, bool)>,
    answer: String,
    current: Option<String>,
    conversations: Vec<Conversation>,
    messages: Vec<Message>,
}

pub struct BadgeApp {
    ui: BadgeScene,
    badge: Badge,
    recognizer: Recognizer,
    actions: Rc<RefCell<VecDeque<Action>>>,
    press: Option<Press>,
    /// The touch that woke the badge does nothing else, up to its release.
    swallowing: bool,
    battery: u8,
    usb: bool,
    shown: Shown,
}

impl BadgeApp {
    /// Builds and shows the scene. The caller installs the Slint platform first.
    // Called once at start-up; the large frame is the generated scene's.
    #[allow(clippy::large_stack_frames)]
    pub fn new(now_ms: u64) -> Result<BadgeApp, PlatformError> {
        let ui = BadgeScene::new()?;
        let actions = Rc::new(RefCell::new(VecDeque::new()));
        wire(&ui, &actions);
        ui.window().set_size(PhysicalSize::new(SIZE, SIZE));
        ui.show()?;
        let mut app = BadgeApp {
            ui,
            badge: Badge::new(now_ms),
            recognizer: Recognizer::default(),
            actions,
            press: None,
            swallowing: false,
            battery: 0,
            usb: false,
            shown: Shown::default(),
        };
        app.sync(now_ms);
        Ok(app)
    }

    pub fn window(&self) -> &Window {
        self.ui.window()
    }

    /// The scene itself, for the tests of what it embeds.
    pub fn scene(&self) -> &BadgeScene {
        &self.ui
    }

    pub fn touch(&mut self, now_ms: u64, event: touch::Event) {
        if matches!(event, touch::Event::Press(..)) && self.wakes(now_ms) {
            self.swallowing = true;
            self.recognizer.touch(now_ms, &touch::Event::Cancel);
        }
        if self.swallowing {
            self.swallowing = !matches!(event, touch::Event::Release(..) | touch::Event::Cancel);
        } else {
            self.follow(now_ms, event);
        }
        self.sync(now_ms);
    }

    /// Every press postpones sleep, and tells whether the badge was asleep.
    fn wakes(&mut self, now_ms: u64) -> bool {
        self.badge.tick(now_ms);
        let slept = self.asleep();
        self.badge.wake(now_ms);
        slept
    }

    fn follow(&mut self, now_ms: u64, event: touch::Event) {
        if matches!(event, touch::Event::Press(..)) {
            self.press = Some(Press {
                edge: self.scroll_edge(),
                scroll: self.ui.get_scroll(),
            });
        }
        let gesture = self.recognizer.touch(now_ms, &event);
        self.point(event, gesture);
        self.apply(now_ms, gesture);
    }

    /// Gives the event to Slint. A finger that swiped or held releases nothing, unless it
    /// scrolled, where the scrolled area has already taken it from the lines.
    fn point(&mut self, event: touch::Event, gesture: Option<Gesture>) {
        let scrolled = self
            .press
            .as_ref()
            .is_some_and(|press| press.scroll != self.ui.get_scroll());
        let event = match event {
            touch::Event::Release(..)
                if !scrolled && !matches!(gesture, Some(Gesture::Tap(..))) =>
            {
                touch::Event::Cancel
            }
            event => event,
        };
        if let Err(err) = dispatch_touch(self.ui.window(), event) {
            error!("Slint: pointer dispatch failed: {err}");
        }
    }

    /// The gesture first, then what the scene reports.
    fn apply(&mut self, now_ms: u64, gesture: Option<Gesture>) {
        if let (Some(gesture), Some(press)) = (gesture, self.press.as_ref()) {
            self.badge.gesture(now_ms, &gesture, press.edge);
        }
        loop {
            // The borrow ends here: an action can change the scene.
            let action = self.actions.borrow_mut().pop_front();
            match action {
                Some(Action::Choose(row)) => self.badge.choose(now_ms, row),
                Some(Action::AskForget) => self.badge.ask_forget(now_ms),
                Some(Action::AnswerForget(yes)) => self.badge.answer_forget(now_ms, yes),
                None => break,
            }
        }
    }

    fn scroll_edge(&self) -> ScrollEdge {
        let scrolled = -self.ui.get_scroll();
        ScrollEdge {
            top: scrolled <= EDGE_PX,
            bottom: scrolled >= self.ui.get_scroll_max() - EDGE_PX,
        }
    }

    pub fn button(&mut self, now_ms: u64, button: Button) {
        self.badge.button(now_ms, button);
        self.sync(now_ms);
    }

    pub fn phone(&mut self, now_ms: u64, message: FromPhone) {
        self.badge.phone(now_ms, cleaned(message));
        self.sync(now_ms);
    }

    pub fn level(&mut self, now_ms: u64, level: f32) {
        self.badge.level(now_ms, level);
        self.sync(now_ms);
    }

    pub fn power(&mut self, now_ms: u64, percent: u8, usb: bool) {
        self.battery = percent;
        self.usb = usb;
        self.badge.set_usb(now_ms, usb);
        self.sync(now_ms);
    }

    /// One turn of the loop. Gives the effects one at a time, until `None`.
    pub fn step(&mut self, now_ms: u64) -> Option<Effect> {
        slint::platform::update_timers_and_animations();
        self.badge.tick(now_ms);
        if let Some(gesture) = self.recognizer.tick(now_ms) {
            self.apply(now_ms, Some(gesture));
        }
        self.sync(now_ms);
        self.badge.take_effect()
    }

    pub fn asleep(&self) -> bool {
        self.badge.screen() == Screen::Asleep
    }

    /// Copies the view into the scene. Slint ignores a value that did not change.
    fn sync(&mut self, now_ms: u64) {
        let screen = self.badge.screen();
        let ready = self.badge.answer_ready();
        let view = self.badge.view(now_ms);
        let ui = &self.ui;
        let mut renewed = self.shown.lists(ui, &view);
        renewed |= self.shown.answer(ui, view.text);
        renewed |= self.shown.opens((screen, view.confirm_forget));
        show_state(ui, screen, &view);
        show_texts(ui, &view);
        ui.set_battery(self.battery_text());
        ui.set_notice(notice(screen, &view, ready).into());
        if renewed {
            ui.set_scroll(0.0);
        }
    }

    fn battery_text(&self) -> SharedString {
        let charging = if self.usb { ", en charge" } else { "" };
        format!("{} %{charging}", self.battery).into()
    }
}

impl Shown {
    /// Gives the scene new lists when they changed, and tells whether the visible one did.
    fn lists(&mut self, ui: &BadgeScene, view: &View<'_>) -> bool {
        let first = self.screen.is_none();
        let mut renewed = false;
        let current = view.current.map(String::from);
        if first || self.conversations != view.conversations || self.current != current {
            renewed |= ui.get_page() == Page::Conversations;
            self.conversations = view.conversations.to_vec();
            self.current = current;
            ui.set_conversations(rows(&self.conversations, self.current.as_deref()));
        }
        if first || self.messages != view.messages {
            renewed |= ui.get_page() == Page::Messages;
            self.messages = view.messages.to_vec();
            ui.set_messages(bubbles(&self.messages));
        }
        renewed
    }

    fn answer(&mut self, ui: &BadgeScene, text: &str) -> bool {
        if self.answer == text {
            return false;
        }
        self.answer = String::from(text);
        ui.set_answer(text.into());
        true
    }

    fn opens(&mut self, screen: (Screen, bool)) -> bool {
        self.screen.replace(screen) != Some(screen)
    }
}

fn show_state(ui: &BadgeScene, screen: Screen, view: &View<'_>) {
    ui.set_page(page(screen));
    if let Screen::Failure(failure) = screen {
        ui.set_fault(fault(failure));
    }
    ui.set_offline(view.offline);
    ui.set_cancelled(view.cancelled);
    ui.set_level(view.level);
    ui.set_cut(view.cut);
    ui.set_muted(view.muted);
    ui.set_speaking(view.speaking);
    // A phone that can say the answer on demand stays silent until then.
    ui.set_discreet(view.can_replay && !view.offline);
    ui.set_confirm(view.confirm_forget);
}

fn show_texts(ui: &BadgeScene, view: &View<'_>) {
    ui.set_heading(view.title.into());
    ui.set_question(view.heard.into());
    let seconds = view.listening_ms / 1_000;
    ui.set_elapsed(format!("{}:{:02}", seconds / 60, seconds % 60).into());
    let code = view
        .pairing_code
        .map(|code| format!("{:03} {:03}", code / 1_000, code % 1_000));
    ui.set_code(code.unwrap_or_default().into());
    let link = if view.offline {
        "hors ligne"
    } else {
        "connecté"
    };
    let phone = match view.phone_name {
        "" => String::from(link),
        name => format!("{name}, {link}"),
    };
    ui.set_phone(phone.into());
}

/// The pill over a consulted screen.
fn notice(screen: Screen, view: &View<'_>, ready: bool) -> &'static str {
    let consulted = matches!(
        screen,
        Screen::Conversations | Screen::Messages | Screen::Settings
    );
    if !consulted || view.confirm_forget {
        ""
    } else if ready {
        "Réponse prête"
    } else if view.muted && view.main == Screen::Working {
        "Sans la voix"
    } else {
        ""
    }
}

fn rows(conversations: &[Conversation], current: Option<&str>) -> ModelRc<ConversationRow> {
    let new = ConversationRow {
        title: "Nouvelle conversation".into(),
        sub: SharedString::new(),
        selected: current.is_none(),
    };
    let listed = conversations.iter().map(|conversation| {
        let selected = current == Some(conversation.id.as_str());
        let sub = if selected {
            format!("Actuelle, {}", conversation.when.to_lowercase())
        } else {
            conversation.when.clone()
        };
        ConversationRow {
            title: conversation.title.as_str().into(),
            sub: sub.into(),
            selected,
        }
    });
    let rows: Vec<_> = core::iter::once(new).chain(listed).collect();
    ModelRc::new(VecModel::from(rows))
}

fn bubbles(messages: &[Message]) -> ModelRc<MessageRow> {
    let rows: Vec<_> = messages
        .iter()
        .map(|message| MessageRow {
            mine: message.mine,
            text: message.text.as_str().into(),
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

/// The texts of a message, made drawable.
// The lint measures a few strings and a vector, as for `FromPhone` itself.
#[allow(clippy::large_stack_frames)]
fn cleaned(message: FromPhone) -> FromPhone {
    match message {
        FromPhone::Phone { name, can_replay } => FromPhone::Phone {
            name: printable(&name),
            can_replay,
        },
        FromPhone::Current { id, title: name } => FromPhone::Current {
            id,
            title: title(&name),
        },
        FromPhone::Conversations(mut list) => {
            for conversation in &mut list {
                conversation.title = title(&conversation.title);
                conversation.when = printable(&conversation.when);
            }
            FromPhone::Conversations(list)
        }
        FromPhone::Messages(mut list) => {
            for message in &mut list {
                message.text = printable(&message.text);
            }
            FromPhone::Messages(list)
        }
        FromPhone::Understood(turn, text) => FromPhone::Understood(turn, printable(&text)),
        FromPhone::Answer { turn, text, cut } => FromPhone::Answer {
            turn,
            text: printable(&text),
            cut,
        },
        other => other,
    }
}

fn page(screen: Screen) -> Page {
    match screen {
        Screen::Home => Page::Home,
        Screen::Listening => Page::Listening,
        Screen::Working => Page::Working,
        Screen::Answer => Page::Answer,
        Screen::Failure(_) => Page::Failure,
        Screen::Approval => Page::Approval,
        Screen::Pairing => Page::Pairing,
        Screen::Conversations => Page::Conversations,
        Screen::Messages => Page::Messages,
        Screen::Settings => Page::Settings,
        Screen::Asleep => Page::Asleep,
    }
}

fn fault(failure: Failure) -> Fault {
    match failure {
        Failure::PhoneMissing => Fault::PhoneMissing,
        Failure::NoNetwork => Fault::NoNetwork,
        Failure::LinkLost => Fault::LinkLost,
        Failure::VoiceUnavailable => Fault::VoiceUnavailable,
        Failure::NotUnderstood => Fault::NotUnderstood,
        Failure::ModelFailed => Fault::ModelFailed,
        Failure::SessionExpired => Fault::SessionExpired,
    }
}

fn wire(ui: &BadgeScene, actions: &Rc<RefCell<VecDeque<Action>>>) {
    let queue = actions.clone();
    ui.on_chosen(move |row| {
        queue.borrow_mut().push_back(Action::Choose(row as usize));
    });
    let queue = actions.clone();
    ui.on_forget(move || queue.borrow_mut().push_back(Action::AskForget));
    let queue = actions.clone();
    ui.on_forgetting(move |yes| queue.borrow_mut().push_back(Action::AnswerForget(yes)));
}
