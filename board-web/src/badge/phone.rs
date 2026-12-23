//! A fictitious phone: it answers the badge the way the real one will, after fixed delays.

use std::collections::VecDeque;

use board_model::badge::messages::{Conversation, Failure, FromPhone, Message, ToPhone, Turn};

/// What stands for the phone on the other side of the link. The relay will implement it too.
pub trait Phone {
    fn send(&mut self, now_ms: u64, message: ToPhone);
    /// The next message for the badge, one at a time.
    fn poll(&mut self, now_ms: u64) -> Option<FromPhone>;
}

const LINK_MS: u64 = 300;
const UNDERSTOOD_MS: u64 = 1_000;
const ANSWER_MS: u64 = 2_000;
const VOICE_MS: u64 = 15_000;
const CALL_IDLE_MS: u64 = 20_000;
const BLUETOOTH_BACK_MS: u64 = 5_000;
const PAIRING_MS: u64 = 5_000;
/// The current conversation is left this long after its last exchange, or its choice.
const CONVERSATION_MS: u64 = 600_000;
/// Longest text, in characters, that the badge shows before "Suite dans Open WebUI".
const LIMIT: usize = 1_200;
const TITLE_LIMIT: usize = 40;
const LISTED: usize = 10;
const SHOWN_MESSAGES: usize = 6;

const NAME: &str = "Pixel de poche";
const NEW_TITLE: &str = "Nouvelle conversation";

const SAYS: &str = "Le téléphone dit la réponse.";
const CUT: &str = "Voix coupée.";
const DISCREET: &str = "Réponse seulement écrite. Un appui long sur le texte la fait dire.";

/// The faults of the page, as `fault` receives them.
mod code {
    pub const NONE: u8 = 0;
    pub const UNREACHABLE: u8 = 1;
    pub const NO_NETWORK: u8 = 2;
    pub const BLUETOOTH: u8 = 3;
    pub const REFUSED: u8 = 4;
    pub const NOT_UNDERSTOOD: u8 = 5;
    pub const MODEL: u8 = 6;
    pub const SESSION: u8 = 7;
    pub const APPROVAL: u8 = 8;
}

/// Questions and answers, said in turn. The last one is longer than the badge shows.
const EXCHANGES: [(&str, &str); 3] = [
    (
        "Qu'est-ce que je peux cuisiner ce soir avec des courgettes et de la feta ?",
        "Tu peux préparer une poêlée de courgettes à la feta, prête en vingt minutes.\n\nCoupe les courgettes en demi-rondelles et fais-les dorer à feu vif dans un filet d'huile d'olive, sans les remuer trop souvent.\n\nAjoute une gousse d'ail hachée, puis émiette la feta hors du feu pour qu'elle garde sa texture.\n\nTermine avec du citron et de la menthe. Du riz ou des pâtes courtes complètent le plat.",
    ),
    (
        "Quel itinéraire à vélo me conseilles-tu pour dimanche ?",
        "Longe le canal sur une quinzaine de kilomètres, puis reviens par les petites routes du plateau.\n\nLe parcours est presque plat à l'aller et demande un peu plus d'effort au retour.",
    ),
    (
        "Comment faire un pain au levain à la maison ?",
        "Un pain au levain demande surtout du temps, et peu de travail de tes mains.\n\nLa veille au matin, rafraîchis ton levain avec le même poids de farine et d'eau tiède. Couvre le bocal et laisse-le à température ambiante jusqu'à ce qu'il ait doublé et que des bulles apparaissent sur les côtés.\n\nLe soir, mélange cinq cents grammes de farine avec trois cent cinquante grammes d'eau, puis laisse reposer une heure. Ajoute ensuite cent grammes de levain et dix grammes de sel. Pétris quelques minutes, jusqu'à ce que la pâte devienne lisse et se décolle du saladier.\n\nPendant les deux premières heures, replie la pâte sur elle-même toutes les trente minutes. Ce geste lui donne de la force sans la brusquer. Couvre-la ensuite et place-la au réfrigérateur pour toute la nuit.\n\nLe matin, renverse la pâte sur un plan fariné, façonne une boule bien tendue et dépose-la dans un panier garni d'un linge. Laisse-la lever encore une à deux heures, selon la chaleur de la pièce.\n\nFais chauffer le four à deux cent cinquante degrés avec une cocotte à l'intérieur. Retourne la pâte dans la cocotte brûlante, incise le dessus avec une lame, couvre et enfourne pour vingt-cinq minutes.\n\nRetire le couvercle, baisse à deux cent vingt degrés et poursuis la cuisson vingt minutes, jusqu'à obtenir une croûte bien brune. Laisse refroidir le pain sur une grille avant de le trancher, car la mie finit de se former pendant ce temps.",
    ),
];

const LISTING: [(&str, &str); LISTED] = [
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

struct Thread {
    listed: Conversation,
    messages: Vec<Message>,
}

/// The request being worked on.
struct Job {
    turn: Turn,
    due_ms: u64,
    /// The question and answer, once the phrase is understood.
    exchange: Option<usize>,
    muted: bool,
    /// The conversation of the request; `None` until a new one is created.
    target: Option<String>,
    /// The choice of conversation under which the request was made.
    choice: u32,
}

pub struct FakePhone {
    outbox: VecDeque<FromPhone>,
    /// Messages of the badge that wait for the link.
    held: VecDeque<ToPhone>,
    linked: bool,
    /// When the link comes up on its own: at start, and after a Bluetooth cut.
    link_at: Option<u64>,
    fault: u8,
    ear: bool,
    speaker: bool,
    threads: Vec<Thread>,
    current: Option<String>,
    /// When the current conversation was last used; unset until the first link.
    used_ms: Option<u64>,
    /// Counts the choices of a conversation by the badge.
    choice: u32,
    created: u32,
    exchanges: usize,
    job: Option<Job>,
    /// The turn whose answer can be said again.
    answered: Option<Turn>,
    voice: Option<(Turn, u64)>,
    note: &'static str,
    /// Number of the last `Start` received.
    turn: Turn,
    call: bool,
    listening: bool,
    active_ms: u64,
    pairing_until: Option<u64>,
}

impl Phone for FakePhone {
    fn send(&mut self, now_ms: u64, message: ToPhone) {
        if self.linked {
            self.handle(now_ms, message);
        } else {
            self.hold(message);
        }
    }

    fn poll(&mut self, now_ms: u64) -> Option<FromPhone> {
        self.advance(now_ms);
        self.outbox.pop_front()
    }
}

impl FakePhone {
    pub fn new(now_ms: u64) -> FakePhone {
        let threads: Vec<Thread> = (1..)
            .zip(LISTING)
            .map(|(n, (title, when))| Thread {
                listed: Conversation {
                    id: format!("c{n}"),
                    title: title.into(),
                    when: when.into(),
                },
                messages: history(n),
            })
            .collect();
        FakePhone {
            outbox: VecDeque::new(),
            held: VecDeque::new(),
            linked: false,
            link_at: Some(now_ms + LINK_MS),
            fault: code::NONE,
            ear: true,
            speaker: false,
            current: Some(threads[0].listed.id.clone()),
            threads,
            used_ms: None,
            choice: 0,
            created: 0,
            exchanges: 0,
            job: None,
            answered: None,
            voice: None,
            note: "",
            turn: 0,
            call: false,
            listening: false,
            active_ms: now_ms,
            pairing_until: None,
        }
    }

    /// What the phone does with the answer, said on the page.
    pub fn voice(&self) -> &'static str {
        self.note
    }

    /// The fault chosen on the page, which stays until the page removes it.
    pub fn fault(&mut self, now_ms: u64, fault: u8) {
        let old = self.fault;
        self.fault = if fault > code::APPROVAL {
            code::NONE
        } else {
            fault
        };
        if self.fault == code::UNREACHABLE {
            self.link_at = None;
            if self.linked {
                self.link_down();
            }
        } else if !self.linked
            && (old == code::UNREACHABLE || (old == code::BLUETOOTH && self.fault != old))
        {
            self.link_up(now_ms);
        }
    }

    /// Earphones, or else whether the loudspeaker may say the answer.
    pub fn output(&mut self, now_ms: u64, ear: bool, speaker: bool) {
        let was_discreet = self.discreet();
        (self.ear, self.speaker) = (ear, speaker);
        if !self.discreet() {
            if self.note == DISCREET {
                self.note = "";
            }
        } else if let (false, Some((turn, _))) = (was_discreet, self.voice) {
            self.voice = None;
            self.outbox.push_back(FromPhone::Speaking(turn, false));
            self.note = DISCREET;
            self.active_ms = now_ms;
        }
        if self.linked {
            self.outbox.push_back(self.identity());
        }
    }

    fn discreet(&self) -> bool {
        !self.ear && !self.speaker
    }

    fn identity(&self) -> FromPhone {
        FromPhone::Phone {
            name: NAME.into(),
            can_replay: self.discreet(),
        }
    }

    fn current_message(&self) -> FromPhone {
        let title = self
            .thread(self.current.as_deref())
            .map_or(NEW_TITLE, |thread| &thread.listed.title);
        FromPhone::Current {
            id: self.current.clone(),
            title: title.into(),
        }
    }

    fn thread(&self, id: Option<&str>) -> Option<&Thread> {
        self.threads
            .iter()
            .find(|thread| Some(thread.listed.id.as_str()) == id)
    }

    fn conversations(&self) -> FromPhone {
        let listed = self.threads.iter().take(LISTED);
        let list = listed.map(|thread| thread.listed.clone());
        FromPhone::Conversations(list.collect())
    }

    fn messages(&self) -> FromPhone {
        let all = self
            .thread(self.current.as_deref())
            .map_or(&[][..], |thread| &thread.messages);
        let last = &all[all.len().saturating_sub(SHOWN_MESSAGES)..];
        FromPhone::Messages(last.to_vec())
    }

    fn link_up(&mut self, now_ms: u64) {
        self.linked = true;
        self.link_at = None;
        self.used_ms.get_or_insert(now_ms);
        self.outbox.push_back(FromPhone::Link(true));
        // Before the held phrase leaves, which must not reach an old conversation.
        self.leave_if_old(now_ms);
        self.send_data();
        while let Some(message) = self.held.pop_front() {
            self.handle(now_ms, message);
        }
    }

    fn send_data(&mut self) {
        let data = [
            self.identity(),
            self.current_message(),
            self.conversations(),
        ];
        self.outbox.extend(data);
    }

    /// Nothing under way reaches the badge any more.
    fn link_down(&mut self) {
        self.linked = false;
        self.stop_work();
        self.outbox.clear();
        self.outbox.push_back(FromPhone::Link(false));
    }

    fn stop_work(&mut self) {
        self.job = None;
        self.voice = None;
        self.note = "";
        self.call = false;
        self.listening = false;
    }

    /// Keeps a message for later. A discarded phrase never leaves.
    fn hold(&mut self, message: ToPhone) {
        match message {
            // A new phrase replaces the one that waits.
            ToPhone::Start(_) => self
                .held
                .retain(|held| !matches!(held, ToPhone::Start(_) | ToPhone::Send(_))),
            ToPhone::Discard(turn) => self
                .held
                .retain(|held| !matches!(held, ToPhone::Start(t) | ToPhone::Send(t) if *t == turn)),
            // The call that heard this phrase is lost, and the phrase with it.
            ToPhone::Send(turn) if !self.held.contains(&ToPhone::Start(turn)) => return,
            _ => {}
        }
        self.held.push_back(message);
    }

    fn handle(&mut self, now_ms: u64, message: ToPhone) {
        match message {
            ToPhone::Start(turn) => self.start(now_ms, turn),
            ToPhone::Send(turn) => self.request(now_ms, turn),
            ToPhone::Discard(turn) => self.discard(turn),
            ToPhone::Mute(turn) => self.mute(now_ms, turn),
            ToPhone::Replay => self.replay(now_ms),
            ToPhone::Select(id) => self.select(now_ms, id),
            ToPhone::NewConversation => {
                self.leave();
                self.current = None;
                self.outbox.push_back(self.current_message());
                self.close_call();
            }
            ToPhone::AskMessages => self.outbox.push_back(self.messages()),
            ToPhone::ForgetPhone => self.forget(now_ms),
        }
    }

    fn start(&mut self, now_ms: u64, turn: Turn) {
        self.turn = turn;
        self.call = true;
        self.listening = true;
        self.active_ms = now_ms;
        self.silence();
    }

    /// The voice stops, and the awaited one will not start.
    fn silence(&mut self) {
        self.voice = None;
        self.note = "";
        if let Some(job) = self.job.as_mut() {
            job.muted = true;
        }
    }

    /// The badge moves to another conversation.
    fn leave(&mut self) {
        self.choice += 1;
        self.answered = None;
        self.silence();
    }

    fn request(&mut self, now_ms: u64, turn: Turn) {
        self.listening = false;
        self.active_ms = now_ms;
        self.job = Some(Job {
            turn,
            due_ms: now_ms + UNDERSTOOD_MS,
            exchange: None,
            muted: false,
            target: self.current.clone(),
            choice: self.choice,
        });
    }

    fn discard(&mut self, turn: Turn) {
        if self.job.as_ref().is_some_and(|job| job.turn == turn) {
            self.job = None;
        }
        if turn == self.turn {
            self.listening = false;
            self.close_call();
        }
    }

    fn close_call(&mut self) {
        if std::mem::take(&mut self.call) {
            self.outbox.push_back(FromPhone::CallClosed(self.turn));
        }
    }

    fn mute(&mut self, now_ms: u64, turn: Turn) {
        self.active_ms = now_ms;
        if self.voice.is_some_and(|(said, _)| said == turn) {
            self.voice = None;
            self.note = CUT;
        }
        if let Some(job) = self.job.as_mut().filter(|job| job.turn == turn) {
            job.muted = true;
        }
    }

    fn replay(&mut self, now_ms: u64) {
        if let (Some(turn), None) = (self.answered, self.voice) {
            self.active_ms = now_ms;
            self.speak(now_ms, turn);
        }
    }

    fn speak(&mut self, now_ms: u64, turn: Turn) {
        self.voice = Some((turn, now_ms + VOICE_MS));
        self.note = SAYS;
        self.outbox.push_back(FromPhone::Speaking(turn, true));
    }

    fn select(&mut self, now_ms: u64, id: String) {
        self.leave();
        self.current = Some(id);
        self.used_ms = Some(now_ms);
        let data = [self.current_message(), self.messages()];
        self.outbox.extend(data);
        self.close_call();
    }

    fn forget(&mut self, now_ms: u64) {
        self.stop_work();
        self.answered = None;
        // Any six digits do: nothing is really paired.
        let code = 100_000 + (now_ms.wrapping_mul(7_919) % 900_000) as u32;
        self.outbox.push_back(FromPhone::PairingCode(Some(code)));
        self.pairing_until = Some(now_ms + PAIRING_MS);
    }

    /// Plays what became due since the last turn.
    fn advance(&mut self, now_ms: u64) {
        if self.link_at.is_some_and(|at| now_ms >= at) && self.fault != code::UNREACHABLE {
            self.link_up(now_ms);
        }
        if self.pairing_until.is_some_and(|at| now_ms >= at) {
            self.pairing_until = None;
            self.outbox.push_back(FromPhone::PairingCode(None));
            // Without a link, the data leaves when it comes back.
            if self.linked {
                self.outbox.push_back(FromPhone::Link(true));
                self.send_data();
            }
        }
        self.end_voice(now_ms);
        if self.job.as_ref().is_some_and(|job| now_ms >= job.due_ms) {
            self.work(now_ms);
        }
        let busy = self.listening || self.job.is_some() || self.voice.is_some();
        if !busy && now_ms >= self.active_ms + CALL_IDLE_MS {
            self.close_call();
        }
        if !busy && !self.call && self.leave_if_old(now_ms) {
            self.outbox.push_back(self.current_message());
        }
    }

    /// Leaves a conversation unused for too long, and tells whether it did. The badge can
    /// only be told while linked.
    fn leave_if_old(&mut self, now_ms: u64) -> bool {
        let old = self
            .used_ms
            .is_some_and(|used| now_ms >= used + CONVERSATION_MS);
        let leaves = old && self.linked && self.current.is_some();
        if leaves {
            self.leave();
            self.current = None;
        }
        leaves
    }

    fn end_voice(&mut self, now_ms: u64) {
        let Some((turn, until)) = self.voice else {
            return;
        };
        if now_ms >= until {
            self.voice = None;
            self.note = "";
            self.active_ms = until;
            self.outbox.push_back(FromPhone::Speaking(turn, false));
        }
    }

    fn work(&mut self, now_ms: u64) {
        let Some(job) = self.job.take() else {
            return;
        };
        self.active_ms = now_ms;
        match job.exchange {
            None => self.understand(now_ms, job),
            Some(exchange) => self.answer(now_ms, job, exchange),
        }
    }

    fn understand(&mut self, now_ms: u64, mut job: Job) {
        let failure = match self.fault {
            code::NO_NETWORK => Some(Failure::NoNetwork),
            code::REFUSED => Some(Failure::VoiceUnavailable),
            code::NOT_UNDERSTOOD => Some(Failure::NotUnderstood),
            code::SESSION => Some(Failure::SessionExpired),
            _ => None,
        };
        if let Some(failure) = failure {
            self.outbox.push_back(FromPhone::Failed(job.turn, failure));
            return;
        }
        let exchange = self.exchanges % EXCHANGES.len();
        self.exchanges += 1;
        let question = EXCHANGES[exchange].0;
        if job.target.is_none() {
            job.target = Some(self.create(now_ms, question, job.choice));
        }
        self.outbox
            .push_back(FromPhone::Understood(job.turn, question.into()));
        job.exchange = Some(exchange);
        job.due_ms = now_ms + ANSWER_MS;
        self.job = Some(job);
    }

    /// A new conversation enters the list, and is the current one if the badge did not leave.
    fn create(&mut self, now_ms: u64, question: &str, choice: u32) -> String {
        self.created += 1;
        let id = format!("n{}", self.created);
        let listed = Conversation {
            id: id.clone(),
            title: shorten(question, TITLE_LIMIT).0,
            when: "Aujourd'hui".into(),
        };
        let messages = Vec::new();
        self.threads.insert(0, Thread { listed, messages });
        self.outbox.push_back(self.conversations());
        if choice == self.choice {
            self.current = Some(id.clone());
            self.used_ms = Some(now_ms);
            self.outbox.push_back(self.current_message());
        }
        id
    }

    fn answer(&mut self, now_ms: u64, job: Job, exchange: usize) {
        match self.fault {
            code::BLUETOOTH => {
                self.link_down();
                self.link_at = Some(now_ms + BLUETOOTH_BACK_MS);
            }
            code::MODEL => self
                .outbox
                .push_back(FromPhone::Failed(job.turn, Failure::ModelFailed)),
            code::APPROVAL => self.outbox.push_back(FromPhone::Approval(job.turn)),
            _ => self.reply(now_ms, &job, exchange),
        }
    }

    fn reply(&mut self, now_ms: u64, job: &Job, exchange: usize) {
        let (question, answer) = EXCHANGES[exchange];
        let (text, cut) = shorten(answer, LIMIT);
        self.record(job.target.as_deref(), question, &text);
        // The badge has left this conversation: the exchange is only written.
        if job.choice != self.choice {
            return;
        }
        self.used_ms = Some(now_ms);
        let turn = job.turn;
        self.outbox.push_back(FromPhone::Answer { turn, text, cut });
        self.answered = Some(turn);
        if self.discreet() {
            self.note = DISCREET;
        } else if job.muted {
            self.note = CUT;
        } else {
            self.speak(now_ms, turn);
        }
    }

    /// Adds the exchange to its conversation, which moves to the head of the list.
    fn record(&mut self, id: Option<&str>, question: &str, answer: &str) {
        let Some(index) = self
            .threads
            .iter()
            .position(|thread| Some(thread.listed.id.as_str()) == id)
        else {
            return;
        };
        let mut thread = self.threads.remove(index);
        thread.listed.when = "Aujourd'hui".into();
        thread.messages.push(message(true, question));
        thread.messages.push(message(false, answer));
        self.threads.insert(0, thread);
        self.outbox.push_back(self.conversations());
    }
}

fn message(mine: bool, text: &str) -> Message {
    Message {
        mine,
        text: text.into(),
    }
}

/// What conversation `n` of the list already holds.
fn history(n: u32) -> Vec<Message> {
    if n == 1 {
        let (question, answer) = EXCHANGES[0];
        let first = answer.lines().next().unwrap_or_default();
        return vec![
            message(true, "Il me reste des courgettes et de la feta."),
            message(false, "Une poêlée ou un gratin conviennent bien."),
            message(true, "Je n'ai pas beaucoup de temps."),
            message(false, "Choisis la poêlée, elle demande vingt minutes."),
            message(true, question),
            message(false, first),
        ];
    }
    vec![
        message(true, "Peux-tu m'aider sur ce sujet ?"),
        message(false, "Oui, dis-moi par quoi tu veux commencer."),
    ]
}

/// At most `max` characters, cut between two words, and whether something was cut.
fn shorten(text: &str, max: usize) -> (String, bool) {
    let Some((end, _)) = text.char_indices().nth(max) else {
        return (text.into(), false);
    };
    // The character after the limit tells whether the last word is whole.
    let after = text[end..].chars().next().map_or(0, char::len_utf8);
    let head = &text[..end + after];
    let end = head.rfind(char::is_whitespace).unwrap_or(end);
    (text[..end].trim_end().into(), true)
}

#[cfg(test)]
mod tests {
    use board_model::badge::messages::{Failure, FromPhone, ToPhone};

    use super::*;

    /// Everything the phone says up to `until`, one poll every 100 ms.
    fn hear(phone: &mut FakePhone, from: u64, until: u64) -> Vec<FromPhone> {
        let mut heard = Vec::new();
        for now in (from..=until).step_by(100) {
            heard.extend(std::iter::from_fn(|| phone.poll(now)));
        }
        heard
    }

    fn linked() -> FakePhone {
        let mut phone = FakePhone::new(0);
        hear(&mut phone, 0, 300);
        phone
    }

    fn ask(phone: &mut FakePhone, now: u64, turn: u32) {
        phone.send(now, ToPhone::Start(turn));
        phone.send(now, ToPhone::Send(turn));
    }

    fn listed(messages: &[FromPhone]) -> Option<&Vec<Conversation>> {
        messages.iter().rev().find_map(|message| match message {
            FromPhone::Conversations(list) => Some(list),
            _ => None,
        })
    }

    #[test]
    fn the_link_comes_up_with_the_data() {
        let mut phone = FakePhone::new(0);
        assert!(hear(&mut phone, 0, 200).is_empty());
        let heard = hear(&mut phone, 300, 300);
        assert!(matches!(
            &heard[..],
            [
                FromPhone::Link(true),
                FromPhone::Phone { can_replay: false, .. },
                FromPhone::Current { id: Some(_), title },
                FromPhone::Conversations(list),
            ] if title == "Dîner avec des courgettes" && list.len() == 10
        ));
    }

    #[test]
    fn discreet_never_speaks() {
        let mut phone = linked();
        phone.output(300, false, false);
        ask(&mut phone, 400, 1);
        let mut heard = hear(&mut phone, 400, 4_000);
        phone.send(4_000, ToPhone::Mute(9));
        heard.extend(hear(&mut phone, 4_000, 30_000));
        assert!(heard.iter().any(|m| matches!(m, FromPhone::Answer { .. })));
        assert!(heard.iter().any(|m| matches!(
            m,
            FromPhone::Phone {
                can_replay: true,
                ..
            }
        )));
        assert!(!heard.iter().any(|m| matches!(m, FromPhone::Speaking(..))));
        assert_eq!(phone.voice(), DISCREET);
    }

    #[test]
    fn the_voice_lasts_and_the_call_closes_after_it() {
        let mut phone = linked();
        ask(&mut phone, 1_000, 1);
        let heard = hear(&mut phone, 1_000, 4_000);
        assert!(heard.contains(&FromPhone::Speaking(1, true)));
        assert_eq!(phone.voice(), SAYS);
        assert!(!hear(&mut phone, 4_100, 18_900).contains(&FromPhone::Speaking(1, false)));
        assert!(hear(&mut phone, 19_000, 19_000).contains(&FromPhone::Speaking(1, false)));
        assert!(!hear(&mut phone, 19_100, 38_900).contains(&FromPhone::CallClosed(1)));
        assert!(hear(&mut phone, 39_000, 39_000).contains(&FromPhone::CallClosed(1)));
    }

    #[test]
    fn switching_to_discreet_cuts_the_voice() {
        let mut phone = linked();
        ask(&mut phone, 1_000, 1);
        hear(&mut phone, 1_000, 5_000);
        phone.output(5_000, false, false);
        assert!(hear(&mut phone, 5_000, 5_000).contains(&FromPhone::Speaking(1, false)));
        phone.send(6_000, ToPhone::Replay);
        assert!(hear(&mut phone, 6_000, 6_000).contains(&FromPhone::Speaking(1, true)));
        assert!(hear(&mut phone, 6_100, 21_000).contains(&FromPhone::Speaking(1, false)));
    }

    #[test]
    fn discard_and_select_close_the_call_at_once() {
        let mut phone = linked();
        phone.send(400, ToPhone::Start(1));
        assert!(hear(&mut phone, 400, 30_000).is_empty());
        phone.send(30_000, ToPhone::Discard(1));
        assert_eq!(hear(&mut phone, 30_000, 30_000), [FromPhone::CallClosed(1)]);

        ask(&mut phone, 31_000, 2);
        phone.send(31_100, ToPhone::Select(String::from("c2")));
        let heard = hear(&mut phone, 31_100, 31_100);
        assert!(heard.contains(&FromPhone::CallClosed(2)));
        assert!(matches!(&heard[0], FromPhone::Current { id: Some(id), .. } if id == "c2"));
        assert!(matches!(&heard[1], FromPhone::Messages(list) if !list.is_empty()));
    }

    #[test]
    fn held_messages_leave_when_the_link_returns_except_discarded_ones() {
        let mut phone = linked();
        phone.fault(400, 1);
        assert_eq!(hear(&mut phone, 400, 400), [FromPhone::Link(false)]);
        ask(&mut phone, 500, 1);
        phone.send(600, ToPhone::Discard(1));
        ask(&mut phone, 700, 2);
        assert!(hear(&mut phone, 700, 9_000).is_empty());
        phone.fault(9_000, 0);
        let heard = hear(&mut phone, 9_000, 13_000);
        assert_eq!(heard[0], FromPhone::Link(true));
        assert!(
            heard
                .iter()
                .any(|m| matches!(m, FromPhone::Understood(2, _)))
        );
        assert!(!heard.iter().any(|m| matches!(
            m,
            FromPhone::Understood(1, _) | FromPhone::Answer { turn: 1, .. }
        )));
    }

    #[test]
    fn a_new_conversation_is_listed_once_understood() {
        let mut phone = linked();
        phone.send(400, ToPhone::NewConversation);
        let heard = hear(&mut phone, 400, 400);
        assert!(matches!(&heard[..], [FromPhone::Current { id: None, .. }]));
        ask(&mut phone, 500, 1);
        assert!(listed(&hear(&mut phone, 500, 1_400)).is_none());
        let heard = hear(&mut phone, 1_500, 1_500);
        let list = listed(&heard).expect("the list with the new conversation");
        assert_eq!(list.len(), 10);
        let new = &list[0];
        assert!(heard.iter().any(|m| matches!(
            m,
            FromPhone::Current { id: Some(id), title } if *id == new.id && *title == new.title
        )));
    }

    #[test]
    fn an_exchange_moves_its_conversation_first() {
        let mut phone = linked();
        phone.send(400, ToPhone::Select(String::from("c3")));
        ask(&mut phone, 500, 1);
        let heard = hear(&mut phone, 500, 4_000);
        assert_eq!(listed(&heard).unwrap()[0].id, "c3");
        phone.send(4_000, ToPhone::AskMessages);
        let heard = hear(&mut phone, 4_000, 4_000);
        let [FromPhone::Messages(list)] = &heard[..] else {
            panic!("{heard:?}");
        };
        assert!(list.len() <= 6);
        assert!(list[list.len() - 2].mine);
    }

    #[test]
    fn a_new_request_replaces_the_previous_one() {
        let mut phone = linked();
        ask(&mut phone, 1_000, 1);
        ask(&mut phone, 1_500, 2);
        let heard = hear(&mut phone, 1_500, 6_000);
        assert!(
            !heard
                .iter()
                .any(|m| matches!(m, FromPhone::Understood(1, _)))
        );
        assert!(
            heard
                .iter()
                .any(|m| matches!(m, FromPhone::Answer { turn: 2, .. }))
        );
    }

    #[test]
    fn mute_ahead_of_the_answer() {
        let mut phone = linked();
        ask(&mut phone, 1_000, 1);
        phone.send(1_100, ToPhone::Mute(1));
        let heard = hear(&mut phone, 1_100, 6_000);
        assert!(!heard.iter().any(|m| matches!(m, FromPhone::Speaking(..))));
        assert_eq!(phone.voice(), CUT);
    }

    #[test]
    fn a_long_answer_is_cut_between_words() {
        let mut phone = linked();
        let mut answers = Vec::new();
        for turn in 1..=3 {
            let now = u64::from(turn) * 10_000;
            ask(&mut phone, now, turn);
            answers.extend(
                hear(&mut phone, now, now + 4_000).into_iter().filter_map(
                    |message| match message {
                        FromPhone::Answer { text, cut, .. } => Some((text, cut)),
                        _ => None,
                    },
                ),
            );
        }
        assert_eq!(answers.len(), 3);
        assert_ne!(answers[0].0, answers[1].0);
        let (text, cut) = &answers[2];
        let whole = EXCHANGES[2].1;
        assert!(*cut && !answers[0].1);
        assert!(text.chars().count() <= LIMIT);
        assert!(whole.starts_with(text.as_str()));
        assert!(whole[text.len()..].starts_with(char::is_whitespace));
    }

    #[test]
    fn faults_fail_the_turn() {
        for (code, failure) in [
            (2, Failure::NoNetwork),
            (4, Failure::VoiceUnavailable),
            (5, Failure::NotUnderstood),
            (6, Failure::ModelFailed),
            (7, Failure::SessionExpired),
        ] {
            let mut phone = linked();
            phone.fault(400, code);
            ask(&mut phone, 500, 1);
            let heard = hear(&mut phone, 500, 6_000);
            assert!(heard.contains(&FromPhone::Failed(1, failure)), "{code}");
            assert!(!heard.iter().any(|m| matches!(m, FromPhone::Answer { .. })));
        }
    }

    #[test]
    fn a_cut_bluetooth_link_returns_on_its_own() {
        let mut phone = linked();
        phone.fault(400, 3);
        ask(&mut phone, 1_000, 1);
        let heard = hear(&mut phone, 1_000, 4_000);
        assert!(
            heard
                .iter()
                .any(|m| matches!(m, FromPhone::Understood(1, _)))
        );
        assert_eq!(heard.last(), Some(&FromPhone::Link(false)));
        assert!(hear(&mut phone, 4_100, 8_900).is_empty());
        assert_eq!(hear(&mut phone, 9_000, 9_000)[0], FromPhone::Link(true));
    }

    #[test]
    fn removing_the_cut_restores_the_link_at_once() {
        let mut phone = linked();
        phone.fault(400, 3);
        ask(&mut phone, 1_000, 1);
        hear(&mut phone, 1_000, 4_000);
        phone.fault(4_100, 0);
        assert_eq!(hear(&mut phone, 4_100, 4_100)[0], FromPhone::Link(true));
    }

    #[test]
    fn forgetting_pairs_again() {
        let mut phone = linked();
        phone.send(1_000, ToPhone::ForgetPhone);
        let heard = hear(&mut phone, 1_000, 5_900);
        assert!(matches!(
            heard[..],
            [FromPhone::PairingCode(Some(100_000..=999_999))]
        ));
        let heard = hear(&mut phone, 6_000, 6_000);
        assert_eq!(
            heard[..2],
            [FromPhone::PairingCode(None), FromPhone::Link(true)]
        );
        assert!(listed(&heard).is_some());
    }
}
