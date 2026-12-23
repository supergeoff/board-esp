//! The phone of the badge page when it is the relay of the Mac. The page carries the JSON texts
//! over its WebSocket, and the voice; this side keeps the messages and their order.

use std::collections::VecDeque;

use board_model::badge::messages::{Conversation, Failure, FromPhone, Message, ToPhone, Turn};
use serde_json::{Value, json};

use super::phone::Phone;

/// The lists that the badge shows are bounded.
const LISTED: usize = 10;
const SHOWN_MESSAGES: usize = 6;

#[derive(Default)]
pub struct RelayPhone {
    /// The socket of the page is open.
    open: bool,
    /// The relay has said `link` on it: only then do the messages of the badge leave.
    linked: bool,
    /// The relay shows a pairing code.
    pairing: bool,
    /// Messages for the badge.
    inbox: VecDeque<FromPhone>,
    /// Texts for the relay, which the page takes while the socket is open.
    outbox: VecDeque<String>,
    /// Messages of the badge that wait for the link.
    held: VecDeque<ToPhone>,
    /// Earphones and loudspeaker, said again each time the link comes up.
    output: Option<(bool, bool)>,
    /// Number of the last `Start` of the badge.
    turn: Turn,
}

impl Phone for RelayPhone {
    fn send(&mut self, _now_ms: u64, message: ToPhone) {
        if let ToPhone::Start(turn) = message {
            self.turn = turn;
        }
        if self.linked {
            self.outbox.push_back(encode(&message));
        } else {
            self.hold(message);
        }
    }

    fn poll(&mut self, _now_ms: u64) -> Option<FromPhone> {
        self.inbox.pop_front()
    }
}

impl RelayPhone {
    /// The page opened its socket and said hello, or lost it.
    pub fn link(&mut self, open: bool) {
        if open == self.open {
            return;
        }
        self.open = open;
        if open {
            self.outbox.extend(self.output.map(encode_output));
        } else {
            self.unlink();
            self.outbox.clear();
            self.inbox.push_back(FromPhone::Link(false));
        }
    }

    /// What the page had not taken waits again, under the same rules.
    fn unlink(&mut self) {
        self.linked = false;
        for text in std::mem::take(&mut self.outbox) {
            if let Some(message) = decode_own(&text) {
                self.hold(message);
            }
        }
    }

    /// A text of the relay. Tells whether it was a message for the badge.
    pub fn receive(&mut self, text: &str) -> bool {
        let message = serde_json::from_str(text).ok().and_then(|v| decode(&v));
        let Some(message) = message else {
            return false;
        };
        match message {
            FromPhone::Link(true) if !self.linked => self.relay_linked(),
            FromPhone::Link(false) => {
                self.unlink();
                self.inbox.push_back(message);
            }
            FromPhone::PairingCode(code) => {
                self.pairing = code.is_some();
                self.inbox.push_back(message);
            }
            _ => self.inbox.push_back(message),
        }
        true
    }

    fn relay_linked(&mut self) {
        self.linked = true;
        self.inbox.push_back(FromPhone::Link(true));
        // The end of a pairing may have been lost with the link: the badge would stay on it.
        if std::mem::take(&mut self.pairing) {
            self.inbox.push_back(FromPhone::PairingCode(None));
        }
        self.outbox.extend(self.held.drain(..).map(|m| encode(&m)));
    }

    /// The next text for the relay.
    pub fn take(&mut self) -> Option<String> {
        self.outbox.pop_front()
    }

    pub fn output(&mut self, ear: bool, speaker: bool) {
        self.output = Some((ear, speaker));
        if self.open {
            self.outbox.push_back(encode_output((ear, speaker)));
        }
    }

    /// The turn of the take under way, which numbers its voice.
    pub fn turn(&self) -> Turn {
        self.turn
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
}

fn encode_output((ear, speaker): (bool, bool)) -> String {
    json!({"type": "output", "ear": ear, "speaker": speaker}).to_string()
}

fn encode(message: &ToPhone) -> String {
    let value = match message {
        ToPhone::Start(turn) => json!({"type": "start", "turn": turn}),
        ToPhone::Send(turn) => json!({"type": "send", "turn": turn}),
        ToPhone::Discard(turn) => json!({"type": "discard", "turn": turn}),
        ToPhone::Mute(turn) => json!({"type": "mute", "turn": turn}),
        ToPhone::Replay => json!({"type": "replay"}),
        ToPhone::Select(id) => json!({"type": "select", "id": id}),
        ToPhone::NewConversation => json!({"type": "new_conversation"}),
        ToPhone::AskMessages => json!({"type": "ask_messages"}),
        ToPhone::ForgetPhone => json!({"type": "forget_phone"}),
    };
    value.to_string()
}

/// Reads back a text of `encode`. The output is not one: it is said again at each link.
fn decode_own(text: &str) -> Option<ToPhone> {
    let value: Value = serde_json::from_str(text).ok()?;
    let turn = || number(&value["turn"]);
    Some(match value["type"].as_str()? {
        "start" => ToPhone::Start(turn()?),
        "send" => ToPhone::Send(turn()?),
        "discard" => ToPhone::Discard(turn()?),
        "mute" => ToPhone::Mute(turn()?),
        "replay" => ToPhone::Replay,
        "select" => ToPhone::Select(string(&value["id"])?),
        "new_conversation" => ToPhone::NewConversation,
        "ask_messages" => ToPhone::AskMessages,
        "forget_phone" => ToPhone::ForgetPhone,
        _ => return None,
    })
}

fn number(value: &Value) -> Option<u32> {
    value.as_u64()?.try_into().ok()
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(String::from)
}

/// `null`, or what `read` accepts.
fn optional<T>(value: &Value, read: fn(&Value) -> Option<T>) -> Option<Option<T>> {
    if value.is_null() {
        Some(None)
    } else {
        read(value).map(Some)
    }
}

fn items<T>(value: &Value, max: usize, read: fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    value.as_array()?.iter().take(max).map(read).collect()
}

fn conversation(value: &Value) -> Option<Conversation> {
    Some(Conversation {
        id: string(&value["id"])?,
        title: string(&value["title"])?,
        when: string(&value["when"])?,
    })
}

fn said(value: &Value) -> Option<Message> {
    Some(Message {
        mine: value["mine"].as_bool()?,
        text: string(&value["text"])?,
    })
}

fn failure(value: &Value) -> Option<Failure> {
    Some(match value.as_str()? {
        "phone_missing" => Failure::PhoneMissing,
        "no_network" => Failure::NoNetwork,
        "link_lost" => Failure::LinkLost,
        "voice_unavailable" => Failure::VoiceUnavailable,
        "not_understood" => Failure::NotUnderstood,
        "model_failed" => Failure::ModelFailed,
        "session_expired" => Failure::SessionExpired,
        _ => return None,
    })
}

fn decode(value: &Value) -> Option<FromPhone> {
    let turn = || number(&value["turn"]);
    Some(match value["type"].as_str()? {
        "link" => FromPhone::Link(value["on"].as_bool()?),
        "phone" => FromPhone::Phone {
            name: string(&value["name"])?,
            can_replay: value["can_replay"].as_bool()?,
        },
        "current" => FromPhone::Current {
            id: optional(&value["id"], string)?,
            title: string(&value["title"])?,
        },
        "conversations" => FromPhone::Conversations(items(&value["items"], LISTED, conversation)?),
        "messages" => FromPhone::Messages(items(&value["items"], SHOWN_MESSAGES, said)?),
        "understood" => FromPhone::Understood(turn()?, string(&value["text"])?),
        "answer" => FromPhone::Answer {
            turn: turn()?,
            text: string(&value["text"])?,
            cut: value["cut"].as_bool()?,
        },
        "speaking" => FromPhone::Speaking(turn()?, value["on"].as_bool()?),
        "approval" => FromPhone::Approval(turn()?),
        "failed" => FromPhone::Failed(turn()?, failure(&value["failure"])?),
        "call_closed" => FromPhone::CallClosed(turn()?),
        "pairing_code" => FromPhone::PairingCode(optional(&value["code"], number)?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
