//! A platform that draws the badge in memory, and a way to every screen of it. The tests and
//! the `badge_shots` example share it.
#![allow(dead_code)] // Each of them uses a part of it.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use board_model::{
    badge::{
        app::BadgeApp,
        messages::{Conversation, Failure, FromPhone, Message},
        state::{Button, Effect},
    },
    touch,
};
use slint::{
    PlatformError,
    platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel},
    },
};

pub const SIZE: usize = 466;

thread_local! {
    static CLOCK_MS: Cell<u64> = const { Cell::new(0) };
    static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}

struct Memory;

impl Platform for Memory {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        WINDOW.with(|last| *last.borrow_mut() = Some(window.clone()));
        Ok(window)
    }

    fn duration_since_start(&self) -> Duration {
        Duration::from_millis(CLOCK_MS.get())
    }
}

/// A badge and its window, with the time that its scene sees.
pub struct Device {
    pub app: BadgeApp,
    window: Rc<MinimalSoftwareWindow>,
    pub now_ms: u64,
}

impl Device {
    pub fn new() -> Device {
        if !INSTALLED.replace(true) {
            slint::platform::set_platform(Box::new(Memory)).expect("platform");
        }
        // Slint's clock never goes back on a thread.
        let now_ms = CLOCK_MS.get();
        let app = BadgeApp::new(now_ms).expect("scene");
        let window = WINDOW
            .with(|last| last.borrow_mut().take())
            .expect("a window");
        Device {
            app,
            window,
            now_ms,
        }
    }

    /// Lets the time pass, drops the effects and draws, as the loop of a target does.
    pub fn wait(&mut self, ms: u64) {
        self.now_ms += ms;
        CLOCK_MS.set(self.now_ms);
        while self.app.step(self.now_ms).is_some() {}
        self.render();
    }

    /// One turn of a target whose frames last `ms`: the queued touch events, then the loop.
    pub fn turn(&mut self, ms: u64, events: impl IntoIterator<Item = touch::Event>) -> Vec<Effect> {
        self.now_ms += ms;
        CLOCK_MS.set(self.now_ms);
        for event in events {
            self.app.touch(self.now_ms, event);
        }
        let effects = std::iter::from_fn(|| self.app.step(self.now_ms)).collect();
        self.render();
        effects
    }

    pub fn touch(&mut self, event: touch::Event) {
        self.app.touch(self.now_ms, event);
    }

    /// A finger from one point to another, slow enough not to fling the content.
    pub fn drag(&mut self, from: (u16, u16), to: (u16, u16)) {
        self.touch(touch::Event::Press(from.0, from.1));
        for step in 1..=8i32 {
            self.wait(150);
            let at =
                |a: u16, b: u16| (i32::from(a) + (i32::from(b) - i32::from(a)) * step / 8) as u16;
            self.touch(touch::Event::Move(at(from.0, to.0), at(from.1, to.1)));
        }
        self.wait(150);
        self.touch(touch::Event::Release(to.0, to.1));
        self.wait(16);
    }

    pub fn tap(&mut self, x: u16, y: u16) {
        self.touch(touch::Event::Press(x, y));
        self.wait(120);
        self.touch(touch::Event::Release(x, y));
        self.wait(200);
    }

    pub fn phone(&mut self, message: FromPhone) {
        self.app.phone(self.now_ms, message);
    }

    pub fn press(&mut self, button: Button) {
        self.wait(100);
        self.app.button(self.now_ms, button);
    }

    /// The screen as RGB, after a turn of the loop.
    pub fn pixels(&mut self) -> Vec<[u8; 3]> {
        self.wait(16);
        self.render()
    }

    /// Whether a turn of the loop, `ms` later, asks for a new image.
    pub fn redraws(&mut self, ms: u64) -> bool {
        self.now_ms += ms;
        CLOCK_MS.set(self.now_ms);
        while self.app.step(self.now_ms).is_some() {}
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut vec![Rgb565Pixel(0); SIZE * SIZE], SIZE);
        })
    }

    /// The scene as it stands.
    pub fn render(&mut self) -> Vec<[u8; 3]> {
        let mut frame = vec![Rgb565Pixel(0); SIZE * SIZE];
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut frame, SIZE);
        });
        frame.iter().map(|pixel| rgb(pixel.0)).collect()
    }
}

fn rgb(pixel: u16) -> [u8; 3] {
    let (r, g, b) = (
        (pixel >> 11) as u8,
        ((pixel >> 5) & 63) as u8,
        (pixel & 31) as u8,
    );
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

/// The texts that fill the screens.
pub struct Texts {
    pub title: String,
    pub question: String,
    pub answer: String,
}

impl Texts {
    /// Those of the approved mockup.
    pub fn mockup() -> Texts {
        Texts {
            title: CONVERSATIONS[0].0.into(),
            question: QUESTION.into(),
            answer: ANSWER.join("\n\n"),
        }
    }
}

const QUESTION: &str = "Qu'est-ce que je peux cuisiner ce soir avec des courgettes et de la feta ?";
const ANSWER: [&str; 4] = [
    "Tu peux préparer une poêlée de courgettes à la feta, prête en vingt minutes.",
    "Coupe les courgettes en demi-rondelles et fais-les dorer à feu vif dans un filet d'huile d'olive, sans les remuer trop souvent.",
    "Ajoute une gousse d'ail hachée, puis émiette la feta hors du feu pour qu'elle garde sa texture.",
    "Termine avec du citron et de la menthe. Du riz ou des pâtes courtes complètent le plat.",
];
const CONVERSATIONS: [(&str, &str); 10] = [
    ("Dîner avec des courgettes", "Aujourd'hui"),
    ("Itinéraire à vélo du dimanche", "Aujourd'hui"),
    ("Idées de cadeau pour Camille", "Hier"),
    ("Réparer le volet du salon", "Hier"),
    ("Résumé de la réunion du quartier", "Il y a 2 jours"),
    ("Réglages de la carte ESP32", "Il y a 3 jours"),
    ("Semis de printemps", "Il y a 5 jours"),
    ("Comparer deux assurances", "La semaine dernière"),
    ("Recette de pain au levain", "La semaine dernière"),
    ("Week-end à Annecy", "Il y a 2 semaines"),
];

/// Every screen and every failure, named as in the mockup where it has them.
pub const SCREENS: [&str; 29] = [
    "accueil",
    "accueil-annulee",
    "accueil-hors-ligne",
    "ecoute",
    "traitement",
    "traitement-question",
    "traitement-sans-voix",
    "reponse",
    "reponse-voix",
    "reponse-discret",
    "conversations",
    "conversations-pretes",
    "conversations-sans-voix",
    "conversations-hors-ligne",
    "messages",
    "messages-pretes",
    "reglages",
    "reglages-pretes",
    "reglages-oublier",
    "association",
    "validation",
    "panne-telephone",
    "panne-reseau",
    "panne-bluetooth",
    "panne-service",
    "panne-comprehension",
    "panne-echec",
    "session",
    "veille",
];

fn linked(texts: &Texts) -> Device {
    let mut device = Device::new();
    device.app.power(device.now_ms, 82, false);
    device.phone(FromPhone::Link(true));
    device.phone(FromPhone::Phone {
        name: "Pixel de poche".into(),
        can_replay: false,
    });
    let conversations = CONVERSATIONS.iter().enumerate().map(|(i, &(title, when))| {
        let title = if i == 0 {
            texts.title.clone()
        } else {
            title.into()
        };
        Conversation {
            id: i.to_string(),
            title,
            when: when.into(),
        }
    });
    device.phone(FromPhone::Conversations(conversations.collect()));
    device.phone(FromPhone::Current {
        id: Some("0".into()),
        title: texts.title.clone(),
    });
    let spoken = [
        "Il me reste des courgettes et de la feta.",
        "Une poêlée ou un gratin conviennent bien.",
        "Je n'ai pas beaucoup de temps.",
        "Choisis la poêlée, elle demande vingt minutes.",
        QUESTION,
        ANSWER[0],
    ];
    let messages = spoken.iter().enumerate().map(|(i, &text)| Message {
        mine: i % 2 == 0,
        text: text.into(),
    });
    device.phone(FromPhone::Messages(messages.collect()));
    device
}

/// PWR, a phrase, PWR.
fn sent(device: &mut Device) {
    device.press(Button::Pwr);
    device.app.level(device.now_ms, 0.5);
    device.press(Button::Pwr);
}

fn answer(device: &mut Device, texts: &Texts) {
    device.phone(FromPhone::Understood(1, texts.question.clone()));
    device.phone(FromPhone::Answer {
        turn: 1,
        text: texts.answer.clone(),
        cut: true,
    });
}

/// A linked badge brought to one of `SCREENS`.
pub fn show(name: &str, texts: &Texts) -> Device {
    let mut device = match name {
        "panne-telephone" => Device::new(),
        _ => linked(texts),
    };
    device.wait(16);
    match name {
        "accueil" => {}
        "accueil-annulee" => {
            device.press(Button::Pwr);
            device.press(Button::Boot);
        }
        "accueil-hors-ligne" => device.phone(FromPhone::Link(false)),
        "ecoute" => {
            device.press(Button::Pwr);
            device.wait(4_000);
            device.app.level(device.now_ms, 0.7);
        }
        "reglages" | "reglages-oublier" => device.drag((233, 120), (233, 320)),
        "messages" => device.drag((233, 320), (233, 120)),
        "conversations" => device.drag((330, 233), (110, 233)),
        "conversations-hors-ligne" => {
            device.phone(FromPhone::Link(false));
            device.drag((330, 233), (110, 233));
        }
        "association" => device.phone(FromPhone::PairingCode(Some(482_915))),
        "veille" => device.wait(20_000),
        "panne-telephone" => {
            sent(&mut device);
            device.wait(11_000);
        }
        _ => after_sending(&mut device, name, texts),
    }
    if name == "reglages-oublier" {
        ask_forget(&mut device);
    }
    // A screen that the user sees has been drawn.
    device.wait(16);
    device
}

fn after_sending(device: &mut Device, name: &str, texts: &Texts) {
    sent(device);
    let failure = |failure| FromPhone::Failed(1, failure);
    match name {
        "traitement" => {}
        "traitement-question" => device.phone(FromPhone::Understood(1, texts.question.clone())),
        "traitement-sans-voix" => device.press(Button::Boot),
        "reponse" => answer(device, texts),
        "reponse-voix" => {
            answer(device, texts);
            device.phone(FromPhone::Speaking(1, true));
        }
        "reponse-discret" => {
            device.phone(FromPhone::Phone {
                name: "Pixel de poche".into(),
                can_replay: true,
            });
            answer(device, texts);
        }
        "conversations-pretes" => {
            device.drag((330, 233), (110, 233));
            answer(device, texts);
        }
        "messages-pretes" => {
            device.drag((233, 320), (233, 120));
            answer(device, texts);
        }
        "reglages-pretes" => {
            device.drag((233, 120), (233, 320));
            answer(device, texts);
        }
        "conversations-sans-voix" => {
            device.press(Button::Boot);
            device.drag((330, 233), (110, 233));
        }
        "validation" => device.phone(FromPhone::Approval(1)),
        "panne-reseau" => device.phone(failure(Failure::NoNetwork)),
        "panne-bluetooth" => device.phone(FromPhone::Link(false)),
        "panne-service" => device.phone(failure(Failure::VoiceUnavailable)),
        "panne-comprehension" => device.phone(failure(Failure::NotUnderstood)),
        "panne-echec" => device.phone(failure(Failure::ModelFailed)),
        "session" => device.phone(failure(Failure::SessionExpired)),
        _ => panic!("unknown screen {name}"),
    }
}

/// Scrolls the settings to their end and taps « Oublier le téléphone ».
fn ask_forget(device: &mut Device) {
    device.drag((233, 400), (233, 60));
    // Past the fling.
    device.wait(2_000);
    device.tap(233, 305);
}
