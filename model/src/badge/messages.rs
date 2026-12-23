//! Messages between the badge and the phone.

use alloc::string::String;
use alloc::vec::Vec;

/// Number of a take of the microphone. An answer with an old number is ignored.
pub type Turn = u32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToPhone {
    /// PWR opened the microphone.
    Start(Turn),
    /// PWR closed it: send the phrase.
    Send(Turn),
    /// Drop the phrase.
    Discard(Turn),
    /// Cuts the voice, or mutes it ahead of time.
    Mute(Turn),
    Replay,
    Select(String),
    NewConversation,
    AskMessages,
    ForgetPhone,
}

// The derived code is what the lint measures: a few strings and a vector, no large buffer.
#[allow(clippy::large_stack_frames)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromPhone {
    Link(bool),
    Phone {
        name: String,
        can_replay: bool,
    },
    Current {
        id: Option<String>,
        title: String,
    },
    /// Ten at most.
    Conversations(Vec<Conversation>),
    /// Six at most.
    Messages(Vec<Message>),
    Understood(Turn, String),
    Answer {
        turn: Turn,
        text: String,
        cut: bool,
    },
    Speaking(Turn, bool),
    Approval(Turn),
    Failed(Turn, Failure),
    /// The call closed. The number is the one of the last `Start` the phone had received then,
    /// so that the end of an old call does not close a newer one.
    CallClosed(Turn),
    PairingCode(Option<u32>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub when: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub mine: bool,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    PhoneMissing,
    NoNetwork,
    LinkLost,
    VoiceUnavailable,
    NotUnderstood,
    ModelFailed,
    SessionExpired,
}
